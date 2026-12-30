// SPDX-License-Identifier: GPL-3.0-or-later
//! One local generation, two ordered producers. A submitted draft carries
//! its original request number while newer edits occupy the second field. Snapshots
//! queued before submission already carry a number no larger than that
//! request. No comparison with restored message text is needed.
use super::{Model, PeerId};
use oblique_store::{DraftMark, DraftVersion, Error};

impl Model {
    pub(super) fn mark_submission(&mut self, peer: PeerId, request: u64) -> DraftMark {
        let slot = self.scope.account.0;
        // Storage can be paused after an error, so a save is not guaranteed
        // to run between submissions. Keep all outstanding receipts alive.
        if self.draft_versions.len() >= 4096 {
            self.draft_versions
                .retain(|peer, version| self.send_requested.contains_key(peer) || version.in_use());
        }
        self.draft_versions
            .entry(peer)
            .or_insert_with(|| DraftVersion::new(slot, peer.0))
            .at(request)
    }

    pub fn draft_marks(&mut self) -> Result<Vec<DraftMark>, Error> {
        let drafts = self.resume.drafts(&self.drafts);
        if drafts.len() > 4096 && drafts.values().filter(|s| !s.is_empty()).count() > 4096 {
            return Err(Error::Invalid);
        }
        let slot = self.scope.account.0;
        let next = self.next_request.checked_add(1).ok_or(Error::Invalid)?;
        self.draft_versions.retain(|peer, version| {
            drafts.contains_key(&peer.0)
                || self.send_requested.contains_key(peer)
                || version.in_use()
        });
        let mut marks = Vec::with_capacity(drafts.len().min(4096));
        for (&id, text) in drafts {
            if text.is_empty() {
                continue;
            }
            let peer = PeerId(id);
            if self.resume.view.second(peer).is_some() {
                self.pairs.snapshotted.insert(peer);
            }
            let revision = self
                .send_requested
                .get(&peer)
                .filter(|s| s.persistent)
                .map_or(next, |s| s.request);
            marks.push(
                self.draft_versions
                    .entry(peer)
                    .or_insert_with(|| DraftVersion::new(slot, id))
                    .at(revision),
            );
        }
        Ok(marks)
    }

    /// A worker can terminate after the transaction and before Pending
    /// reaches the UI. Settle the exact receipt before saving a suspended
    /// view, never a retyped draft or a peer's previous safe text.
    pub(super) fn settle_consumed(&mut self, only: Option<PeerId>) {
        let mut consumed = Vec::new();
        for (&peer, submitted) in &self.send_requested {
            // A synchronous rejection on another pane must leave the
            // in-flight reply and its editor together until its own event.
            if only.is_none_or(|affected| affected == peer)
                && submitted.persistent
                && self
                    .draft_versions
                    .get(&peer)
                    .is_some_and(|v| v.consumed(submitted.request))
            {
                consumed.push(peer);
            }
        }
        for peer in consumed {
            self.send_requested.remove(&peer);
            self.retire_sent_draft(peer);
        }
    }
}

#[cfg(test)]
mod tests;
