//! Inactive chats share a soft budget for message slots and text buffers.
//! Only an older prefix can be fetched again with History { before }. Keep
//! the anchor, the preceding row used for markers, and every newer message.
use super::{Message, MessageId, Model, PeerId, Timeline, content};
use std::ops::Range;

#[cfg(test)]
mod tests;

const MAX_TIMELINES: usize = 12;
const INACTIVE_BYTES: usize = 16 * 1024 * 1024;
const KEEP_ROWS: usize = 50;

impl Timeline {
    fn history_bytes(&self) -> usize {
        self.rows.capacity() * size_of::<Message>() + self.text_bytes + self.reaction_bytes()
    }

    pub(super) fn drain_rows(&mut self, range: Range<usize>) {
        for row in self.rows.drain(range) {
            self.reactions.remove(&row.id);
            self.text_bytes -= content::row_bytes(&row);
        }
        // A bulk delete can leave an empty multi-megabyte queue. Leave
        // growth space and avoid reallocating on individual deletions.
        let len = self.rows.len();
        if self.rows.capacity() >= 1024 && len <= self.rows.capacity() / 2 {
            self.rows.shrink_to(len + len / 8);
        }
        if self.reactions.capacity() >= 256 && self.reactions.len() < self.reactions.capacity() / 4
        {
            self.reactions.shrink_to_fit();
        }
        self.restore = true;
    }

    fn trim_prefix(&mut self, unread_after: Option<MessageId>, reply: Option<MessageId>) {
        if self.renewal.is_some() {
            return;
        }
        let mut count = self.rows.len().saturating_sub(KEEP_ROWS);
        if let Some((id, _)) = self.anchor {
            let index = self.rows.partition_point(|m| m.id.0 < id.0);
            count = count.min(index.saturating_sub(1));
        }
        // Partial read acknowledgements can only subtract incoming rows
        // still known to the model. Keep the unread boundary intact.
        if let Some(id) = unread_after {
            let index = self.rows.partition_point(|m| m.id.0 <= id.0);
            count = count.min(index.saturating_sub(1));
        }
        if count == 0 {
            return;
        }
        // Preserve the reply context and loaded search jump targets. A
        // sparse search hit outside the window must not pin unrelated rows.
        for id in reply.into_iter().chain(self.results.iter().map(|m| m.id)) {
            if let Ok(index) = self.rows.binary_search_by_key(&id.0, |m| m.id.0) {
                count = count.min(index.saturating_sub(1));
                if count == 0 {
                    return;
                }
            }
        }
        self.drain_rows(0..count);
        self.heights.discard_prefix(count);
        self.before = self.rows.front().map(|m| m.id);
        self.end = false;
    }

    pub(super) fn live(&mut self, message: Message) {
        // Only a history page can extend the confirmed prefix.
        if !self.end && self.before.is_some_and(|id| message.id.0 < id.0) {
            return;
        }
        self.upsert(message);
    }
}

impl Model {
    fn idle_timeline(&self, peer: PeerId) -> bool {
        self.primary != Some(peer)
            && self.secondary != Some(peer)
            && self
                .timelines
                .get(&peer)
                .is_some_and(|t| !t.loading && !t.finding)
            && self.reads.get(&peer).is_none_or(|r| r.failed)
            && !self.send_requested.contains_key(&peer)
    }

    pub(crate) fn trim_timelines(&mut self) {
        if self.timelines.len()
            <= usize::from(self.primary.is_some()) + usize::from(self.secondary.is_some())
        {
            return;
        }
        // Keep pending timelines until completion, even during rapid navigation.
        // A pending read needs the original interval to compute the unread count.
        // An unanswered reply can release rows before its target but must
        // retain the target until sending, cancellation or deletion.
        while self.timeline_order.len() > MAX_TIMELINES {
            let Some(index) = self
                .timeline_order
                .iter()
                .position(|&id| self.idle_timeline(id) && !self.replies.contains_key(&id))
            else {
                break;
            };
            let peer = self.timeline_order.remove(index).unwrap();
            self.remember_unread(peer);
            self.timelines.remove(&peer);
        }

        // A lab fixture has no server backing for the messages it generated.
        #[cfg(feature = "lab")]
        if self.offline_fixture {
            return;
        }
        self.trim_histories(INACTIVE_BYTES);
    }

    fn trim_histories(&mut self, budget: usize) {
        let mut bytes: usize = self
            .timelines
            .iter()
            .filter(|&(&peer, _)| self.primary != Some(peer) && self.secondary != Some(peer))
            .map(|(_, t)| t.history_bytes())
            .sum();
        for &peer in &self.timeline_order {
            if bytes <= budget {
                break;
            }
            if self.idle_timeline(peer) {
                let unread_after = self
                    .dialog(peer)
                    .filter(|d| d.unread > 0)
                    .map(|d| d.read_inbox_max_id);
                let t = self.timelines.get_mut(&peer).unwrap();
                let before = t.history_bytes();
                t.trim_prefix(unread_after, self.replies.get(&peer).copied());
                bytes -= before - t.history_bytes();
            }
        }
    }
}
