// SPDX-License-Identifier: GPL-3.0-or-later
//! Ordered, explicit worker lane for ordinary direct cloud drafts. No local
//! editor text is sent by an inspection. No learned peers/content, hidden
//! read, outbox staging, autosave, automatic retry or remote CAS promise.

use super::Connected;
use crate::{
    Auth, Failure, Scope, chats,
    cloud_drafts::{Current, Error, Key, Live, Outcome, Remote, Upload, wire as draft},
    session::AccountSession,
    wire::CheckedReadError,
};
use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::types::PeerId as TelegramPeer;
use std::{
    sync::{Arc, Weak},
    time::Duration,
};
use zeroize::Zeroize;

const READ_BUDGET: Duration = Duration::from_secs(12);

#[cfg(test)]
thread_local! {
    static AFTER_PERMISSION: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
}
#[cfg(test)]
pub(super) fn after_permission_for_test(action: impl FnOnce() + 'static) {
    AFTER_PERMISSION.with(|slot| {
        assert!(slot.borrow_mut().replace(Box::new(action)).is_none());
    });
}
#[cfg(test)]
fn after_permission() {
    let action = AFTER_PERMISSION.with(|slot| slot.borrow_mut().take());
    if let Some(action) = action {
        action();
    }
}

/// Issued once by the active editor for either an inspection/readback or a
/// confirmed write. Echo this unchanged in the scoped receipt.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Request {
    pub serial: u64,
    pub current: Current,
}

/// The ordered actor owns one sequence for its verified account generation.
/// Keep it outside any individual asynchronous command; no serial may be
/// admitted a second time, even when the previous operation was refused.
#[derive(Default)]
pub(super) struct Sequence {
    identity: Option<(Scope, i64)>,
    last: u64,
    active: Option<Arc<()>>,
    // Keep one metadata-only watched key even after the panel retires its
    // lease: an independent cloud update invalidates an equality statement.
    watched: Option<Key>,
    // One previously published fresh read for this editor, consumed on write.
    // No remote or local body retained here.
    armed: Option<Current>,
    identity_conflict: bool,
}

pub(super) struct Claim {
    request: Request,
    lease: Weak<()>,
    admitted: Weak<()>,
}

impl Sequence {
    pub(super) fn retire(&mut self, peer: Option<crate::PeerId>) {
        if peer.is_none() || self.watched.is_some_and(|key| Some(key.peer) == peer) {
            drop(self.active.take());
            self.watched = None;
            self.armed = None;
        }
    }

    fn retire_for_recovery(&mut self) -> Option<Key> {
        let key = self.watched;
        self.retire(None);
        key
    }

    pub(super) fn watched_for(&self, scope: Scope, owner: i64) -> bool {
        self.watched
            .is_some_and(|key| key.scope == scope && key.owner == owner)
    }

    pub(super) fn retire_for_competing(&mut self, scope: Scope, owner: i64) -> Option<Key> {
        if self.watched_for(scope, owner) {
            self.retire_for_recovery()
        } else {
            None
        }
    }

    pub(super) fn hint(
        &mut self,
        scope: Option<Scope>,
        owner: i64,
        update: &t::UpdateDraftMessage,
    ) -> Option<Key> {
        self.identity?;
        if scope.map(|scope| (scope, owner)) != self.identity {
            self.retire(None);
            self.identity_conflict = true;
            return None;
        }
        let key = self
            .watched
            .filter(|key| draft::update_hint(*key, update))?;
        // Never learn or carry the draft body from a socket update.
        drop(self.active.take());
        self.armed = None;
        Some(key)
    }

    fn issue_write(
        &mut self,
        scope: Scope,
        session: &AccountSession,
        request: Request,
        ticket: &Weak<()>,
    ) -> Result<Claim, Failure> {
        if self.armed.take() != Some(request.current) {
            return Err(Failure::Stale);
        }
        self.issue(scope, session, request, ticket)
    }

    pub(super) fn issue(
        &mut self,
        scope: Scope,
        session: &AccountSession,
        request: Request,
        ticket: &Weak<()>,
    ) -> Result<Claim, Failure> {
        // A new attempt supersedes the older comparison. Only a published
        // positive read can arm its replacement.
        self.armed = None;
        let verified_owner = match session.owner() {
            Ok(Some(owner)) => owner,
            Ok(None) => {
                self.retire(None);
                return Err(Failure::Stale);
            }
            Err(error) => {
                self.retire(None);
                return Err(error.into());
            }
        };
        let identity = (scope, verified_owner);
        // If the actor unexpectedly changes owner or scope without a fresh
        // generation, its previously admitted receipts/claims expire too.
        if self.identity.is_some_and(|known| known != identity) {
            self.retire(None);
            self.identity_conflict = true;
        }
        if self.identity_conflict {
            return Err(Failure::Stale);
        }
        if request.current.key.scope != scope
            || request.current.key.owner != verified_owner
            || TelegramPeer::user(verified_owner).is_none()
            || !request.current.key.valid()
            || !request.current.ordinary
            || request.current.revision == 0
            || request.serial <= self.last
            || ticket.strong_count() == 0
        {
            return Err(Failure::Stale);
        }
        self.identity = Some(identity);
        self.last = request.serial;
        self.watched = Some(request.current.key);
        let active = Arc::new(());
        let admitted = Arc::downgrade(&active);
        drop(self.active.replace(active));
        Ok(Claim {
            request,
            lease: ticket.clone(),
            admitted,
        })
    }
}

/// A completed read is still private proof, not a row/event ready for
/// publication. The command adapter must reserve its UI receipt and give
/// the transport a turn, then call take immediately before permit.send.
pub(super) struct ReadReceipt {
    claim: Claim,
    owner: i64,
    remote: Remote,
}

impl ReadReceipt {
    pub(super) fn take(self, connection: &Connected<'_>) -> Result<(Request, Remote), Failure> {
        connection.draft_live(&self.claim, self.owner)?;
        Ok((self.claim.request, self.remote))
    }
}

/// An explicit write is not replayed even on a timeout or unknown response.
/// The caller echoes the outcome and separately propagates a genuine
/// transport failure to normal account/recovery handling.
pub(super) struct WriteReceipt {
    claim: Claim,
    pub(super) request: Request,
    pub(super) outcome: Outcome,
    pub(super) transport: Option<Failure>,
}

impl WriteReceipt {
    /// A valid mutation may already have landed on the original account.
    /// After event queue backpressure a stale positive ACK is only ambiguous,
    /// never evidence of the current identity or an instruction to retry.
    pub(super) fn take(self, connection: &Connected<'_>) -> Result<(Request, Outcome), Failure> {
        if let Some(error) = self.transport {
            return Err(error);
        }
        let outcome = match connection.draft_live(&self.claim, self.request.current.key.owner) {
            Ok(_) => self.outcome,
            Err(Failure::Stale | Failure::Denied) => Outcome::Unconfirmed,
            Err(error) => return Err(error),
        };
        Ok((self.request, outcome))
    }
}

struct Fresh {
    owner: i64,
    input: e::InputPeer,
    proof: draft::Proof,
}

struct Save(f::messages::SaveDraft);
impl Drop for Save {
    fn drop(&mut self) {
        self.0.message.zeroize();
    }
}

fn local_error(error: Error) -> Failure {
    match error {
        Error::Invalid => Failure::Input,
        Error::Unsupported => Failure::Unsupported,
        Error::Stale => Failure::Stale,
        Error::Changed => Failure::Changed,
        Error::Denied => Failure::Denied,
    }
}

fn read_error(error: CheckedReadError) -> Failure {
    match error {
        CheckedReadError::Transport(error) => error,
        CheckedReadError::Payload(Failure::Unsupported) => Failure::Unsupported,
        CheckedReadError::Payload(_) => Failure::Unconfirmed,
    }
}

impl Connected<'_> {
    /// Scope and identity are the actual actor's, never borrowed from the UI.
    /// The immutable gate deliberately neither consumes nor reorders queued
    /// packets, including draft changes, refusals and pending update recovery.
    pub(super) fn draft_call_competes(&self, scope: Scope, owner: i64) -> bool {
        self.calls.hint().is_some_and(|hint| {
            hint.belongs_to(scope, owner)
                && !hint.video
                && !hint.spent()
                && !hint.remaining().is_zero()
        })
    }

    fn draft_live<'b>(&self, claim: &'b Claim, owner: i64) -> Result<Live<'b>, Failure> {
        let current = claim.request.current;
        let actual = Scope {
            account: self.account.id,
            generation: self.account.generation.ok_or(Failure::Stale)?,
        };
        if actual != current.key.scope
            || !current.key.valid()
            || owner != current.key.owner
            || self.auth != Auth::Authorized
            || !current.ordinary
            || current.revision == 0
        {
            return Err(Failure::Stale);
        }
        let peer = current.key.peer;
        if TelegramPeer::user(owner).is_none()
            || TelegramPeer::user(peer.0).is_none()
            || peer.0 == owner
            || !self.typing.allows(peer.0)
            || !self
                .account
                .sharing
                .earlier
                .lock()
                .is_ok_and(|closed| !closed.contains(&peer))
        {
            return Err(Failure::Denied);
        }
        // The exclusion lock above is shared with the foreground. It may
        // block while the lease is dropped, session owner changes, or a new
        // packet/refusal arrives. All final fences must follow that lock
        // (and the owner's own lock) with no further blocking shared state.
        #[cfg(test)]
        after_permission();
        if self.draft_call_competes(actual, owner) {
            return Err(Failure::Stale);
        }
        if self.wire.session.owner()? != Some(owner)
            || self.search_sync_uncertain()
            || !self.wire.mutation_clear()
            || claim.lease.strong_count() == 0
            || claim.admitted.strong_count() == 0
        {
            return Err(Failure::Stale);
        }
        // Earlier permission refusals deny; the fresh full user proofs below
        // are mandatory and alone furnish positive authority.
        Ok(Live {
            current,
            owner,
            ordered: true,
            rights: true,
            ticket: &claim.lease,
        })
    }

    async fn draft_proof(&self, claim: &Claim) -> Result<Fresh, Failure> {
        // The owner is the one admitted with the original user choice, not
        // a new identity discovered when an old upload is dispatched.
        let owner = claim.request.current.key.owner;
        self.draft_live(claim, owner)?;
        let key = claim.request.current.key;
        let reads = async {
            let reference = chats::resolve(&self.wire, key.peer).await?;
            self.draft_live(claim, owner)?;
            if reference.id.bot_api_dialog_id() != Some(key.peer.0) {
                return Err(Failure::Unconfirmed);
            }
            let input: e::InputPeer = reference.into();
            let rights_request = f::users::GetFullUser {
                id: reference.into(),
            };
            let before = self
                .wire
                .checked_read_origin(&rights_request)
                .await
                .map_err(read_error)?;
            let live = self.draft_live(claim, owner)?;
            // Reject before requesting a private draft, not merely after it
            // has been received in a three-response proof.
            draft::rights(&before, live).map_err(local_error)?;
            let request = draft::dialog_request(key, input.clone()).map_err(local_error)?;
            let dialog: draft::DialogRead = self
                .wire
                .checked_read_origin(&request)
                .await
                .map_err(read_error)?
                .into();
            self.draft_live(claim, owner)?;
            let after = self
                .wire
                .checked_read_origin(&rights_request)
                .await
                .map_err(read_error)?;
            let live = self.draft_live(claim, owner)?;
            let proof = draft::observe(claim.request.current, live, &before, dialog, &after)
                .map_err(local_error)?;
            self.draft_live(claim, owner)?;
            Ok(Fresh {
                owner,
                input,
                proof,
            })
        };
        let fresh = tokio::select! {
            biased;
            () = crate::profile::closed(&claim.lease) => Err(Failure::Stale),
            () = crate::profile::closed(&claim.admitted) => Err(Failure::Stale),
            result = self.wire.within(READ_BUDGET, reads) => result,
        }?;
        self.draft_live(claim, owner)?;
        Ok(fresh)
    }

    pub(super) async fn cloud_draft_read(&self, claim: Claim) -> Result<ReadReceipt, Failure> {
        let Fresh { owner, proof, .. } = self.draft_proof(&claim).await?;
        self.draft_live(&claim, owner)?;
        Ok(ReadReceipt {
            claim,
            owner,
            remote: proof.into_remote(),
        })
    }

    pub(super) async fn cloud_draft_write(
        &self,
        claim: Claim,
        upload: Upload,
    ) -> Result<WriteReceipt, Failure> {
        if upload.current() != claim.request.current {
            return Err(Failure::Stale);
        }
        let Fresh {
            owner,
            input,
            proof,
        } = self.draft_proof(&claim).await?;
        tokio::task::yield_now().await;
        let live = self.draft_live(&claim, owner)?;
        let save = Save(draft::take_request(upload, live, proof, input).map_err(local_error)?);
        self.draft_live(&claim, owner)?;
        // Do not cancel or bound this mutation with the read timer, nor
        // retry after a refused/ambiguous result. An accepted write can
        // still be immediately superseded by another user's device.
        let result = self.wire.checked_read_origin(&save.0).await;
        let (outcome, transport) = match result {
            Ok(ack) => (Outcome::from_ack(Some(ack)), None),
            Err(CheckedReadError::Payload(_)) => (Outcome::Unconfirmed, None),
            Err(CheckedReadError::Transport(error)) => (Outcome::Unconfirmed, Some(error)),
        };
        Ok(WriteReceipt {
            request: claim.request,
            claim,
            outcome,
            transport,
        })
    }
    pub(super) async fn inspect_cloud_draft(
        &mut self,
        request: Request,
        ticket: &Weak<()>,
    ) -> Result<(), Failure> {
        let scope = Scope {
            account: self.account.id,
            generation: self.account.generation.ok_or(Failure::Stale)?,
        };
        let claim = self
            .cloud_draft_sequence
            .issue(scope, &self.wire.session, request, ticket)?;
        let receipt = self.cloud_draft_read(claim).await?;
        let permit = self
            .account
            .events
            .reserve()
            .await
            .map_err(|_| Failure::Stopped)?;
        tokio::task::yield_now().await;
        let (request, remote) = receipt.take(self)?;
        self.cloud_draft_sequence.armed = Some(request.current);
        permit.send(crate::Event::CloudDraftRead {
            request,
            result: Ok(remote),
        });
        self.account.notify();
        Ok(())
    }

    pub(super) async fn save_cloud_draft(
        &mut self,
        request: Request,
        ticket: &Weak<()>,
        upload: Upload,
    ) -> Result<(), Failure> {
        let scope = Scope {
            account: self.account.id,
            generation: self.account.generation.ok_or(Failure::Stale)?,
        };
        let claim =
            self.cloud_draft_sequence
                .issue_write(scope, &self.wire.session, request, ticket)?;
        let receipt = self.cloud_draft_write(claim, upload).await?;
        // Let the actor's existing scoped failure path propagate a genuine
        // transport error exactly once, including reconnect/wait policy. The
        // UI treats a failed write as uncertain, not as a retry instruction.
        if let Some(error) = receipt.transport {
            return Err(error);
        }
        let permit = self
            .account
            .events
            .reserve()
            .await
            .map_err(|_| Failure::Stopped)?;
        tokio::task::yield_now().await;
        let (request, outcome) = receipt.take(self)?;
        permit.send(crate::Event::CloudDraftWritten {
            request,
            result: Ok(outcome),
        });
        self.account.notify();
        Ok(())
    }

    /// A short, successful difference can recover an ordinary DraftMessage
    /// without any visible SyncDelayed or HistoryReset. Invalidate the exact
    /// already displayed comparison before fetching that difference and
    /// retire its one-shot write proof; the recovered body is never projected.
    pub(super) async fn cloud_draft_recovery(&mut self) -> Result<(), Failure> {
        if let Some(key) = self.cloud_draft_sequence.retire_for_recovery() {
            self.account.emit(crate::Event::CloudDraftHint(key)).await?;
        }
        Ok(())
    }

    pub(super) async fn cloud_draft_hint(
        &mut self,
        owner: i64,
        update: &t::UpdateDraftMessage,
    ) -> Result<(), Failure> {
        let scope = self.account.generation.map(|generation| Scope {
            account: self.account.id,
            generation,
        });
        if let Some(key) = self.cloud_draft_sequence.hint(scope, owner, update) {
            self.account.emit(crate::Event::CloudDraftHint(key)).await?;
        }
        Ok(())
    }
}
