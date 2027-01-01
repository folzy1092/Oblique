//! A worker batch can contain 10,000 unordered, repeated message IDs.
use super::{
    Dialog, DialogFilter, MessageId, Model, PeerId, Timeline, content, dialog_search, has_unread,
    unread_recovery::Recent,
};

#[cfg(test)]
mod tests;

impl Timeline {
    /// The chat shows this part of its history, and the message is not in it.
    pub(crate) fn lacks(&self, id: MessageId) -> bool {
        let from = self.rows.front().map(|row| row.id.0);
        !self.refreshing_head
            && self.covered(id)
            && !self.has(id)
            && (self.end || from.is_some_and(|first| first < id.0))
    }

    pub(super) fn remove_rows(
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
    /// The messages have gone, because the server said so or because their time
    /// has come. The second also happens without a connection.
    pub(super) fn remove_messages(&mut self, peer: Option<PeerId>, ids: Vec<MessageId>) {
        self.folders.recount();
        crate::chats::pinned_bar::deleted(self, peer, &ids);
        if let Some(cancel) = self.global_search.deleted(self.scope, peer, &ids) {
            let streamer = crate::streamer::Streamer::default();
            crate::chats::global_search::dispatch(self, streamer, cancel);
        }
        self.folders.plan.deleted(peer, &ids);
        self.pairs.revoke(peer, Some(&ids));
        let active: Vec<_> = self
            .replies
            .keys()
            .copied()
            .filter(|p| {
                peer.is_none_or(|target| target == *p) && self.resume.view.second(*p).is_some()
            })
            .collect();
        self.deleted(peer, ids);
        for p in active {
            if !self.replies.contains_key(&p) {
                self.reconnect.require_reply(p);
            }
        }
        if self.folders.custom(self.scope) {
            self.folders.dirty = true;
        }
        self.revoke_stale();
    }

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
            crate::actions::lost(self);
        }
        // Only the server's total can contain a message which was never loaded
        // or delivered here. Before the lines below forget what they knew.
        let listed = match peer {
            Some(peer) => self.indices.get(&peer).copied().into_iter().collect(),
            None => Vec::from_iter(0..self.dialogs.len()),
        };
        let listed = listed.into_iter().filter(|&i| {
            let d = &self.dialogs[i];
            applies(d.peer) && deleted(&content::shown(d))
        });
        let listed: Vec<_> = listed.collect();
        let mut refilter = Vec::new();
        for &index in &listed {
            let dialog = &mut self.dialogs[index];
            let (peer, id) = (dialog.peer, content::shown(dialog));
            if dialog.head.counts
                && id.0 > dialog.read_inbox_max_id.0
                && dialog.unread > 0
                && self.timelines.get(&peer).is_none_or(|t| !t.has(id))
                && !self.recent.known(peer, id)
            {
                dialog.unread -= 1;
                if self.dialog_filter == DialogFilter::Unread && !has_unread(dialog) {
                    refilter.push(index);
                }
            }
        }
        let mut closed = Vec::new();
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
                timeline.lose_answered(&ids);
                if timeline.remove_matches(|m| deleted(&m.id)) {
                    closed.push(id);
                }
            }
        }
        for id in closed {
            self.say_gone(id);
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

        for &index in &listed {
            let d = &mut self.dialogs[index];
            d.preview.clear();
            // Its timer must not take a second unit later.
            d.head = Default::default();
            // A live top deleted before the replacement page arrives can no
            // longer take precedence over that page's authoritative head.
            if let Some(live) = self.live_heads.get_mut(&d.peer) {
                *live = false;
            }
        }
        // Clearing previews can only remove filter hits. Check the title of
        // each affected hit, without lowercasing unrelated titles or previews.
        let query = self.filter_lower.as_str();
        if !query.is_empty() {
            let titled = |i: usize| dialog_search::contains(&self.dialogs[i].title, query);
            if let [index] = listed[..] {
                if let Ok(at) = self.filtered.binary_search(&index)
                    && !titled(index)
                {
                    self.filtered.remove(at);
                }
            } else {
                self.filtered
                    .retain(|&i| listed.binary_search(&i).is_err() || titled(i));
            }
        }
        // An earlier message can stand there now, and match again.
        for index in listed {
            let peer = self.dialogs[index].peer;
            if self.earlier_preview(peer) && !self.filter_lower.is_empty() {
                self.refresh_filter_row(index);
            }
        }
    }
}
