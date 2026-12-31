//! A worker batch can contain 10,000 unordered, repeated message IDs.
use super::{
    Dialog, DialogFilter, MessageId, Model, PeerId, Timeline, dialog_search, has_unread,
    unread_recovery::Recent,
};

#[cfg(test)]
mod tests;

impl Timeline {
    fn remove_rows(
        &mut self,
        mut ids: &[MessageId],
        dialog: Option<&mut Dialog>,
        recent: &mut Recent,
    ) {
        // Restrict the merge to the affected ID interval. The common single
        // deletion outside the loaded window needs no full scan.
        let (Some(first), Some(last)) = (ids.first(), ids.last()) else {
            return;
        };
        let start = self.rows.partition_point(|row| row.id.0 < first.0);
        let end = self.rows.partition_point(|row| row.id.0 <= last.0);
        if start == end {
            return;
        }
        // A stale read cursor can leave old, already read rows above it.
        // At most the newest unread_count incoming rows can still count.
        let unread_from = dialog.as_ref().and_then(|d| {
            if d.unread == 0 || last.0 <= d.read_inbox_max_id.0 {
                return None;
            }
            if self.rows.len() - start <= d.unread as usize {
                return Some(d.read_inbox_max_id.0.saturating_add(1));
            }
            self.rows
                .range(start..)
                .rev()
                .take_while(|row| row.id.0 > d.read_inbox_max_id.0)
                .filter(|row| recent.countable(row))
                .take(d.unread as usize)
                .last()
                .map(|row| row.id.0)
        });
        let mut removed = 0u32;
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
            } else if recent.remove_loaded(&self.rows[i])
                && unread_from.is_some_and(|first| id.0 >= first)
            {
                removed += 1;
            }
        }
        if keep < end {
            // All removed rows are now together. Shift the shorter side once.
            self.drain_rows(keep..end);
            self.reindex(anchor);
            if let Some(dialog) = dialog {
                dialog.unread = dialog.unread.saturating_sub(removed);
            }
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
        let mut refilter = Vec::new();
        for (&id, timeline) in &mut self.timelines {
            if applies(id) {
                if let Some(&index) = self.indices.get(&id) {
                    let dialog = &mut self.dialogs[index];
                    let was_unread = has_unread(dialog);
                    timeline.remove_rows(&ids, Some(dialog), &mut self.recent);
                    if self.dialog_filter == DialogFilter::Unread
                        && was_unread != has_unread(dialog)
                    {
                        refilter.push(index);
                    }
                } else {
                    timeline.remove_rows(&ids, None, &mut self.recent);
                }
                timeline.remove_matches(|m| deleted(&m.id));
            }
        }
        // Loaded rows are already marked removed. A live delivery can also
        // have advanced a chat that was never opened or has been evicted.
        for (id, message) in self.recent.delete_unloaded(peer, &ids) {
            if let Some(&index) = self.indices.get(&id) {
                let dialog = &mut self.dialogs[index];
                if message.0 > dialog.read_inbox_max_id.0 && dialog.unread > 0 {
                    dialog.unread -= 1;
                    if self.dialog_filter == DialogFilter::Unread && !has_unread(dialog) {
                        refilter.push(index);
                    }
                }
            }
        }
        for index in refilter {
            self.refresh_filter_row(index);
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
            // Its timer must not take a second unit later.
            d.head = Default::default();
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
