// SPDX-License-Identifier: GPL-3.0-or-later
//! Native editor proof and durable mark reservation for explicit cloud drafts.
//! The App owns writer-idle/foreground admission; Model owns local revision,
//! account scope and the same per-peer DraftVersion as autosave/submission.

use super::{Model, PeerId};
use oblique_store::{DraftMark, DraftVersion, Error};
use oblique_telegram::{IncomingCall, Scope, cloud_drafts::Current};

pub(crate) fn actionable_call(hint: &IncomingCall, scope: Scope, owner: i64) -> bool {
    hint.belongs_to(scope, owner) && !hint.video && !hint.spent() && !hint.remaining().is_zero()
}

/// Monotonic revision for one Model generation. Zero is terminal overflow;
/// never silently wrap to an older proof, including after an identical edit.
pub(super) struct Revision(u64);
impl Default for Revision {
    fn default() -> Self {
        Self(1)
    }
}
impl Revision {
    fn advance(&mut self) {
        if self.0 != 0 {
            self.0 = self.0.checked_add(1).unwrap_or(0);
        }
    }
}

/// A checked editor revision and the private ordinary-editor boundary.
/// Host separately proves current foreground/drawn pane, raw input, writer
/// receipts, exact owner and visible local body. Never made from worker echo.
#[derive(Clone, Copy)]
pub(crate) struct EditorProof {
    pub(crate) revision: u64,
    pub(crate) ordinary: bool,
}

impl Model {
    pub(crate) fn cloud_draft_bump(&mut self) {
        self.cloud_draft_revision.advance();
    }

    pub(crate) fn cloud_draft_competing_call(&self) -> bool {
        self.owner_peer().is_some_and(|owner| {
            self.incoming_call
                .as_ref()
                .is_some_and(|hint| actionable_call(hint, self.scope, owner.0))
        })
    }

    pub(crate) fn cloud_draft_proof(&self, peer: PeerId) -> EditorProof {
        EditorProof {
            revision: self.cloud_draft_revision.0,
            ordinary: self.cloud_draft_revision.0 != 0
                && (1..=0xff_ffff_ffff).contains(&peer.0)
                && self
                    .owner_peer()
                    .is_some_and(|owner| owner.0 > 0 && owner != peer)
                && self.pin_peer_supported(peer)
                && self.online()
                && self.drafts_ready
                && !self.sync_delayed
                && !self.away
                && !self.cloud_draft_competing_call()
                && !self.links.modal_open()
                && !self.contacts.people.modal_open()
                && !self.resume.has_staged_drafts()
                && self.resume.view.second(peer).is_none()
                && !self.pair_is_being_saved(peer)
                && !self.send_requested.contains_key(&peer)
                // A staged predecessor can have left a promised next send.
                // App polls before running send_next; its exact editor is
                // still submission-bound even after send_requested clears.
                && !self.sends_next(peer)
                && !self.replies.contains_key(&peer)
                && self.send_options(peer) == oblique_telegram::SendOptions::default()
                && !self.text_selection.has_pending(peer)
                && !self.text_selection.blocked(peer)
                && self.draft_review(peer).is_none()
                && self.guard.pending.is_none()
                && !self.guard.transient(peer),
        }
    }

    /// The caller has drained the *actual* local snapshot writer (including
    /// absent-peer snapshots) and freshly revalidated the complete visible
    /// editor. This reservation is metadata only, not a save or a message.
    /// Earlier draft_marks uses next_request+1 even if no submit has run;
    /// reserve at +2 and leave room for the next ordinary snapshot.
    pub(crate) fn reserve_cloud_draft_mark(
        &mut self,
        current: Current,
    ) -> Result<(u64, DraftMark), Error> {
        let peer = current.key.peer;
        let proof = self.cloud_draft_proof(peer);
        if !current.key.valid()
            || current.key.scope != self.scope
            || self.owner_peer() != Some(PeerId(current.key.owner))
            || !current.ordinary
            || self.draft_changed
            || !proof.ordinary
            || current.revision != proof.revision
            || !self.drawn.contains(&Some(peer))
            || (self.primary != Some(peer) && self.secondary != Some(peer))
            || self.waits(peer).is_some()
            || !self.dialog(peer).is_some_and(|d| d.group.is_none())
            || !crate::chats::may_copy(self, peer)
        {
            return Err(Error::Invalid);
        }
        let request = self.next_request.checked_add(3).ok_or(Error::Invalid)? - 1;
        // Match ordinary submission's bounded metadata retention. No mark
        // in an outstanding save or send can be discarded/re-created.
        if self.draft_versions.len() >= 4096 && !self.draft_versions.contains_key(&peer) {
            self.draft_versions.retain(|p, version| {
                self.send_requested.contains_key(p)
                    || version.in_use()
                    || self.drafts.contains_key(&p.0)
            });
            if self.draft_versions.len() >= 4096 {
                return Err(Error::Invalid);
            }
        }
        let mark = self
            .draft_versions
            .entry(peer)
            .or_insert_with(|| DraftVersion::new(self.scope.account.0, peer.0))
            .at(request);
        self.next_request = request;
        Ok((request, mark))
    }
}

#[cfg(test)]
mod tests;
