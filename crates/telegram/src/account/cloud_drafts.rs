// SPDX-License-Identifier: GPL-3.0-or-later
//! Ordered, explicit worker lane for ordinary direct cloud drafts. No local
//! editor text is sent by an inspection. No learned peers/content, hidden
//! read, outbox staging, autosave, automatic retry or remote CAS promise.

use super::Connected;
use crate::{
    Auth, Failure, Scope, chats,
    cloud_drafts::{Current, Error, Live, Outcome, Remote, Upload, wire as draft},
    session::AccountSession,
    wire::CheckedReadError,
};
use grammers_client::tl::{enums as e, functions as f};
use grammers_session::types::PeerId as TelegramPeer;
use std::{
    sync::{Arc, Weak},
    time::Duration,
};
use zeroize::Zeroize;

const READ_BUDGET: Duration = Duration::from_secs(12);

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
}

pub(super) struct Claim {
    request: Request,
    lease: Weak<()>,
    admitted: Weak<()>,
}

impl Sequence {
    pub(super) fn issue(
        &mut self,
        scope: Scope,
        session: &AccountSession,
        request: Request,
        ticket: &Weak<()>,
    ) -> Result<Claim, Failure> {
        let verified_owner = match session.owner() {
            Ok(Some(owner)) => owner,
            Ok(None) => {
                drop(self.active.take());
                return Err(Failure::Stale);
            }
            Err(error) => {
                drop(self.active.take());
                return Err(error.into());
            }
        };
        let identity = (scope, verified_owner);
        // If the actor unexpectedly changes owner or scope without a fresh
        // generation, its previously admitted receipts/claims expire too.
        if self.identity.is_some_and(|known| known != identity) {
            drop(self.active.take());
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
    pub(super) request: Request,
    pub(super) outcome: Outcome,
    pub(super) transport: Option<Failure>,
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
            || self.wire.session.owner()? != Some(owner)
            || self.search_sync_uncertain()
            || !self.wire.mutation_clear()
            || claim.lease.strong_count() == 0
            || claim.admitted.strong_count() == 0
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
            outcome,
            transport,
        })
    }
}
