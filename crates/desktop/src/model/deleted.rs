//! A worker batch can contain 10,000 unordered, repeated message IDs.
use super::{Dialog, MessageId, Model, PeerId, Timeline, dialog_search};

impl Timeline {
    fn remove_rows(&mut self, mut ids: &[MessageId]) {
        // Restrict the merge to the affected ID interval. The common single
        // deletion needs no full scan, even if the row isn't loaded.
        let (Some(first), Some(last)) = (ids.first(), ids.last()) else {
            return;
        };
        let start = self.rows.partition_point(|row| row.id.0 < first.0);
        let end = self.rows.partition_point(|row| row.id.0 <= last.0);
        if start == end {
            return;
        }
        let anchor = self.anchor_index();
        let mut keep = start;
        for i in start..end {
            let id = self.rows[i].id;
            while ids.first().is_some_and(|v| v.0 < id.0) {
                ids = &ids[1..];
            }
            if ids.first() != Some(&id) {
                if keep != i {
                    self.rows.swap(keep, i);
                }
                keep += 1;
            }
        }
        if keep < end {
            // All removed rows are now together. Shift the shorter side once.
            self.drain_rows(keep..end);
            self.reindex(anchor);
        }
    }
}

impl Model {
    pub(super) fn deleted(&mut self, peer: Option<PeerId>, mut ids: Vec<MessageId>) {
        if ids.is_empty() {
            return;
        }
        ids.sort_unstable_by_key(|id| id.0);
        ids.dedup();
        // Peerless deletes apply only to the account-wide non-channel ID space.
        let applies = |id: PeerId| peer.map_or(id.0 > -1_000_000_000_000, |p| p == id);
        let deleted = |id: &MessageId| ids.binary_search_by_key(&id.0, |i| i.0).is_ok();
        if self
            .change
            .as_ref()
            .is_some_and(|v| applies(v.peer) && deleted(&v.id))
        {
            self.change = None;
        }
        for (&id, timeline) in &mut self.timelines {
            if applies(id) {
                timeline.remove_rows(&ids);
                timeline.remove_matches(|m| deleted(&m.id));
            }
        }
        // A pre-stage rejection must not bring a deleted reply target back.
        for (&id, submitted) in &mut self.send_requested {
            if applies(id) && submitted.reply.as_ref().is_some_and(deleted) {
                submitted.reply = None;
            }
        }
        // Reply targets outlive the cached history, just like drafts.
        if let Some(peer) = peer {
            if self.replies.get(&peer).is_some_and(deleted) {
                self.replies.remove(&peer);
            }
        } else {
            self.replies
                .retain(|&id, target| !applies(id) || !deleted(target));
        }

        // Clearing previews can only remove filter hits. Check the title of
        // each affected hit, without lowercasing unrelated titles or previews.
        let query = self.filter_lower.as_str();
        let mut clear = |d: &mut Dialog| {
            d.preview.clear();
            // A live top deleted before the replacement page arrives can no
            // longer take precedence over that page's authoritative head.
            if let Some(live) = self.live_heads.get_mut(&d.peer) {
                *live = false;
            }
        };
        if let Some(peer) = peer {
            if let Some(&i) = self.indices.get(&peer)
                && deleted(&self.dialogs[i].top_message)
            {
                let d = &mut self.dialogs[i];
                clear(d);
                if !query.is_empty()
                    && let Ok(at) = self.filtered.binary_search(&i)
                    && !dialog_search::contains(&d.title, query)
                {
                    self.filtered.remove(at);
                }
            }
        } else {
            for d in &mut self.dialogs {
                if applies(d.peer) && deleted(&d.top_message) {
                    clear(d);
                }
            }
            if !query.is_empty() {
                self.filtered.retain(|&i| {
                    let d = &self.dialogs[i];
                    !applies(d.peer)
                        || !deleted(&d.top_message)
                        || dialog_search::contains(&d.title, query)
                });
            }
        }
    }
}
