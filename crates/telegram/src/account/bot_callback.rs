// SPDX-License-Identifier: GPL-3.0-or-later
//! Ordered direct-bot callback actor. One explicit ordinary current button
//! may dispatch once; no background requests, outbox, caching or replay.
use super::Connected;
use crate::{
    Auth, Event, Failure, Scope,
    bot_callback::{Answer, Intent, Key},
    chats,
    wire::CheckedReadError,
};
use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::{
    Session,
    types::{PeerId as TelegramPeer, PeerInfo},
};
use std::{sync::Weak, time::Duration};
use zeroize::Zeroizing;

#[path = "../bot_callback/wire.rs"]
mod proof;

const READ_BUDGET: Duration = Duration::from_secs(10);

fn scoped_read_error(error: CheckedReadError) -> Failure {
    match error {
        CheckedReadError::Transport(error) => error,
        CheckedReadError::Payload(Failure::Unsupported) => Failure::Unsupported,
        CheckedReadError::Payload(_) => Failure::Unconfirmed,
    }
}

impl Connected<'_> {
    /// No positive authority from a label or a typing hint (that lane
    /// intentionally excludes bots). Current authenticated bot identity is
    /// independently proven before any private read. Shared permission and
    /// owner locks precede the definitive transport and weak lease fence.
    fn bot_callback_live(&self, key: Key, ticket: &Weak<()>) -> Result<Scope, Failure> {
        let scope = Scope {
            account: self.account.id,
            generation: self.account.generation.ok_or(Failure::Stale)?,
        };
        if self.auth != Auth::Authorized || scope != key.scope || !key.valid() {
            return Err(Failure::Stale);
        }
        if self
            .restrictions
            .get(&(key.peer.0, key.message.0))
            .is_some_and(|(_, r)| r.any())
            || !self
                .account
                .sharing
                .earlier
                .lock()
                .is_ok_and(|closed| !closed.contains(&key.peer))
            || !self.account.reaction_view.vacant()
            || self.account.moderation_view.borrow().is_some()
            || self.draft_call_competes(scope, key.owner)
        {
            return Err(Failure::Denied);
        }
        // Keep the positive pane observation through the synchronous owner
        // check. No await or mutable model access while this guard is held.
        let shown = self.account.shown.borrow();
        if shown[usize::from(key.secondary)] != Some(key.peer) {
            return Err(Failure::Stale);
        }
        let owner = self.wire.session.owner()?.ok_or(Failure::Identity)?;
        if owner != key.owner
            || self.search_sync_uncertain()
            || !self.wire.mutation_clear()
            || ticket.strong_count() == 0
        {
            return Err(Failure::Stale);
        }
        Ok(scope)
    }

    async fn bot_callback_preflight(
        &self,
        intent: &Intent,
        ticket: &Weak<()>,
    ) -> Result<(e::InputPeer, Zeroizing<Vec<u8>>), Failure> {
        let key = intent.key();
        self.bot_callback_live(key, ticket)?;
        let user = TelegramPeer::user(key.peer.0).ok_or(Failure::Denied)?;
        let reads = async {
            // A cached full exact bot peer with usable auth is a locator, not
            // permission. The three fresh reads below establish current facts.
            if !matches!(self.wire.session.peer(user).await?,Some(PeerInfo::User{id,bot:Some(true),is_self:Some(false),auth:Some(_)}) if id==key.peer.0)
            {
                return Err(Failure::Denied);
            }
            self.bot_callback_live(key, ticket)?;
            let reference = chats::resolve(&self.wire, key.peer).await?;
            self.bot_callback_live(key, ticket)?;
            if reference.id.bot_api_dialog_id() != Some(key.peer.0) {
                return Err(Failure::Unconfirmed);
            }
            let input: e::InputPeer = reference.into();
            let full = f::users::GetFullUser {
                id: reference.into(),
            };
            let before = self
                .wire
                .checked_read_origin(&full)
                .await
                .map_err(scoped_read_error)?;
            tokio::task::yield_now().await;
            self.bot_callback_live(key, ticket)?;
            proof::rights(&before, key)?;
            let message = proof::MessageRead(
                self.wire
                    .checked_read_origin(&f::messages::GetMessages {
                        id: vec![t::InputMessageId { id: key.message.0 }.into()],
                    })
                    .await
                    .map_err(scoped_read_error)?,
            );
            tokio::task::yield_now().await;
            self.bot_callback_live(key, ticket)?;
            let data = proof::prove(&message, intent)?;
            let after = self
                .wire
                .checked_read_origin(&full)
                .await
                .map_err(scoped_read_error)?;
            tokio::task::yield_now().await;
            self.bot_callback_live(key, ticket)?;
            proof::rights(&after, key)?;
            self.bot_callback_live(key, ticket)?;
            Ok((input, data))
        };
        tokio::select! {
            biased;
            ()=crate::profile::closed(ticket)=>Err(Failure::Stale),
            result=self.wire.within(READ_BUDGET,reads)=>result,
        }
    }

    pub(super) async fn press_bot_callback(
        &mut self,
        serial: u64,
        intent: &Intent,
        ticket: &Weak<()>,
    ) -> Result<(), Failure> {
        let key = intent.key();
        let scope = self.bot_callback_live(key, ticket)?;
        if !self
            .bot_callback_sequence
            .admit(serial, intent, scope, key.owner, ticket)
        {
            return Err(Failure::Stale);
        }
        let (input, data) = self.bot_callback_preflight(intent, ticket).await?;
        tokio::task::yield_now().await;
        let dispatch = proof::Dispatch::new(key, input, data)?;
        self.bot_callback_live(key, ticket)?;
        // Definitive fence above, then exactly one typed invocation. No
        // application retries/time-based reissue/cache or outbox intent.
        let result = match self.wire.checked_read_origin(&dispatch.0).await {
            Ok(raw) => Answer::from_wire(raw).ok_or(Failure::Unconfirmed),
            Err(CheckedReadError::Payload(_)) => Err(Failure::Unconfirmed),
            // Genuine transport/flood/auth errors preserve the account's
            // existing error/recovery path, rather than retrying the click.
            Err(CheckedReadError::Transport(error)) => return Err(error),
        };
        let permit = self
            .account
            .events
            .reserve()
            .await
            .map_err(|_| Failure::Stopped)?;
        tokio::task::yield_now().await;
        let result = match result {
            Ok(answer) => match self.bot_callback_live(key, ticket) {
                Ok(_) => Ok(answer),
                // The operation may have reached the bot. A stale local
                // receipt is ambiguous, not evidence that it is safe to repeat.
                Err(Failure::Denied | Failure::Stale) => Err(Failure::Unconfirmed),
                Err(error) => return Err(error),
            },
            Err(error) => Err(error),
        };
        permit.send(Event::BotCallbackAnswered {
            request: serial,
            key,
            result,
        });
        self.account.notify();
        Ok(())
    }
}
