// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit ordinary incoming voice decline. Never call, accept or send
//! signaling/media. A missing terminal response proves no outcome.
use super::Connected;
use crate::{
    Auth, DeclineIntent, DeclineOutcome, Failure, PeerId, Scope, chats, wire::CheckedReadError,
};
use grammers_client::tl::{enums as e, functions as f};
use grammers_session::{
    Session,
    types::{PeerId as Id, PeerInfo},
    updates::UpdatesLike,
};
use std::time::Duration;

impl Connected<'_> {
    fn decline_identity(&self) -> Result<(Scope, i64), Failure> {
        if self.auth != Auth::Authorized {
            return Err(Failure::State);
        }
        let scope = Scope {
            account: self.account.id,
            generation: self.account.generation.ok_or(Failure::Stale)?,
        };
        let owner = self.wire.session.owner()?.ok_or(Failure::Identity)?;
        Ok((scope, owner))
    }
    fn decline_clear(&self) -> bool {
        self.wire.mutation_clear() && !self.search_sync_uncertain()
    }

    pub(super) fn decline_peer_allowed(&self, peer: i64) -> bool {
        self.typing.allows(peer)
    }

    /// Called only after the output slots are reserved. Owner lookup can
    /// block on the session mutex, so inspect it *before* the final ordered
    /// transport/consent fence. No mutex or await follows that last fence.
    pub(super) fn decline_publication(
        &mut self,
        intent: &DeclineIntent,
    ) -> (bool, Option<Failure>) {
        let (identity, fatal) = match self.decline_identity() {
            Ok(identity) => (Some(identity), None),
            Err(error) if fatal_decline_error(&error) => (None, Some(error)),
            Err(_) => (None, None),
        };
        if !identity.is_some_and(|(scope, owner)| self.calls.notice_current(scope, owner)) {
            self.calls.clear_hint();
        } else if self
            .calls
            .offered_peer()
            .is_some_and(|peer| !self.decline_peer_allowed(peer))
        {
            self.calls.revoke_offer();
        }
        // Definitive result check after notice processing. The owner was
        // read first; neither this snapshot nor the atomic consent blocks.
        let ordered = self.decline_clear();
        if !ordered {
            self.calls.revoke_offer();
        }
        (
            ordered && identity.is_some_and(|(scope, owner)| intent.claimed_for(scope, owner)),
            fatal,
        )
    }

    pub(super) async fn decline_incoming(
        &mut self,
        intent: &DeclineIntent,
    ) -> Result<(DeclineOutcome, Option<Failure>), Failure> {
        let (scope, owner) = self.decline_identity()?;
        if !self.decline_clear() {
            return Err(Failure::Stale);
        }
        let peer = self
            .calls
            .eligible_peer(scope, owner, intent)
            .ok_or(Failure::Stale)?;
        // The latest account exclusions and independently authenticated peer
        // record, never the displayed name, establish ordinary user admission.
        let id = Id::user(peer).ok_or(Failure::Denied)?;
        let known = self.wire.session.peer(id).await?;
        if !matches!(known,Some(PeerInfo::User {id,bot:Some(false),is_self:Some(false),auth:Some(_)}) if id==peer)
            || !self.decline_peer_allowed(peer)
        {
            return Err(Failure::Denied);
        }
        tokio::task::yield_now().await;
        if self.decline_identity()? != (scope, owner)
            || !self.decline_clear()
            || !self.decline_peer_allowed(peer)
        {
            return Err(Failure::Stale);
        }
        // Exported-message search rights require positive chat history, which
        // is not a precondition for an ordinary incoming voice request. Read
        // the independently bound current caller's rights instead. No message
        // content, read receipt, profile projection or other mutation.
        let target = chats::resolve(&self.wire, PeerId(peer)).await?;
        if target.id.bot_api_dialog_id() != Some(peer)
            || self.decline_identity()? != (scope, owner)
            || !self.decline_clear()
            || self.calls.eligible_peer(scope, owner, intent) != Some(peer)
            || !self.decline_peer_allowed(peer)
        {
            return Err(Failure::Stale);
        }
        let request = f::users::GetFullUser { id: target.into() };
        let rights = self
            .wire
            .within(Duration::from_secs(5), async {
                self.wire
                    .checked_read_origin(&request)
                    .await
                    .map_err(|error| match error {
                        CheckedReadError::Transport(failure) => failure,
                        CheckedReadError::Payload(Failure::Unsupported) => Failure::Unsupported,
                        CheckedReadError::Payload(_) => Failure::Unconfirmed,
                    })
            })
            .await;
        let rights = match rights {
            Ok(rights) => rights,
            Err(Failure::FloodWait(seconds)) => {
                self.scoped_wait(seconds, None)?;
                return Err(Failure::FloodWait(seconds));
            }
            Err(error) => return Err(error),
        };
        tokio::task::yield_now().await;
        if self.decline_identity()? != (scope, owner)
            || !self.decline_clear()
            || self.calls.eligible_peer(scope, owner, intent) != Some(peer)
            || !self.decline_peer_allowed(peer)
        {
            return Err(Failure::Stale);
        }
        if let Err(error) = ordinary_call_rights(&rights, peer) {
            self.calls.revoke_offer();
            return Err(error);
        }
        // No await before the dispatch fence and typed invocation. The UI
        // consent and worker-local operation each have one atomic/owned claim.
        let dispatch = self.calls.begin_decline(scope, owner, peer, intent)?;
        let answer = self.wire.checked(&dispatch.request).await;
        let same_identity = self
            .decline_identity()
            .is_ok_and(|current| current == (scope, owner));
        let terminal = same_identity
            && self.decline_clear()
            && answer
                .as_ref()
                .is_ok_and(|reply| dispatch.terminal_reply(reply));
        let outcome = self.calls.finish_decline(&dispatch, terminal);
        let followup_error = match answer {
            Ok(reply) if same_identity => {
                // Keep unrelated included updates; use the existing recovery
                // path, never publish their raw contents as a call receipt.
                self.update(Box::new(UpdatesLike::Updates(reply)))
                    .await
                    .err()
            }
            Err(Failure::FloodWait(seconds)) => self.scoped_wait(seconds, None).err(),
            Err(error) if fatal_decline_error(&error) => Some(error),
            _ => None,
        };
        let outcome = if followup_error.is_some() {
            DeclineOutcome::Unconfirmed
        } else {
            outcome
        };
        Ok((outcome, followup_error))
    }
}

// First native-independent action is deliberately conservative: no blocked,
// protected/ephemeral or paid/bot context. This is a new bounded personal
// call action, not permission to read/forward any messages.
fn ordinary_call_rights(response: &e::users::UserFull, peer: i64) -> Result<(), Failure> {
    let e::users::UserFull::Full(full) = response;
    let e::UserFull::Full(info) = &full.full_user;
    if info.id != peer || full.users.len().saturating_add(full.chats.len()) > 10_000 {
        return Err(Failure::Unconfirmed);
    }
    let mut matched = full.users.iter().filter(|u| u.id() == peer);
    let Some(e::User::User(user)) = matched.next() else {
        return Err(Failure::Unconfirmed);
    };
    if matched.next().is_some() {
        return Err(Failure::Unconfirmed);
    }
    let e::PeerSettings::Settings(settings) = &info.settings;
    if user.min
        || user.is_self
        || user.bot
        || user.deleted
        || user.restricted
        || user.restriction_reason.is_some()
        || user.access_hash.is_none()
        || user.contact_require_premium
        || user.send_paid_messages_stars.is_some()
        || info.blocked
        || info.bot_info.is_some()
        || info.contact_require_premium
        || info.noforwards_my_enabled
        || info.noforwards_peer_enabled
        || info.ttl_period.is_some()
        || info.send_paid_messages_stars.is_some()
        || settings.charge_paid_message_stars.is_some()
    {
        return Err(Failure::Denied);
    }
    Ok(())
}

/// Connection-fatal errors follow the same actor policy as other scoped
/// operations. After dispatch they are separated from the uncertain outcome.
pub(super) fn fatal_decline_error(error: &Failure) -> bool {
    matches!(
        error,
        Failure::Revoked
            | Failure::ConflictingSession
            | Failure::Identity
            | Failure::Protocol
            | Failure::Vault(_)
            | Failure::Credentials
    )
}
