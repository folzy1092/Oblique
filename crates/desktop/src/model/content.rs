// SPDX-License-Identifier: GPL-3.0-or-later
//! Limits of single messages: the date on which a row has to be gone, stricter
//! copies of a loaded row, and what counts as unread. MawGram 005e8da8,
//! Data::Session::checkTTLs and History::inboxRead.
use super::{Dialog, Message, MessageId, Model, PeerId, Timeline};
use oblique_telegram::{GroupInfo, Head};
use std::time::{Duration, SystemTime};

pub(super) fn sooner(a: Option<i32>, b: Option<i32>) -> Option<i32> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// What a row holds outside of its slot in the queue.
pub(super) fn row_bytes(row: &Message) -> usize {
    row.text.capacity() + row.extra.heap_bytes()
}

/// The message which stands in the list.
pub(super) fn shown(dialog: &Dialog) -> MessageId {
    dialog.head.id.unwrap_or(dialog.top_message)
}

/// Give `row` the limits of another copy as well. The words are those of the
/// stricter copy: they were projected with its limits in mind.
pub(super) fn tighten(row: &mut Message, other: &Message) {
    let limits = |m: &Message| (m.extra.protected, m.extra.expires);
    let (protected, expires) = limits(row);
    let closed = other.extra.kind.withheld() && !row.extra.kind.withheld();
    if closed || (protected, expires) == (false, None) && limits(other) != (false, None) {
        *row = other.clone();
    }
    row.extra.protected |= protected | other.extra.protected;
    row.extra.expires = sooner(expires, other.extra.expires);
    if row.extra.protected || row.extra.expires.is_some() || row.extra.kind.withheld() {
        row.extra.inline = None;
    }
}

impl Timeline {
    pub(super) fn watch(&mut self, row: &Message) {
        self.next_expiry = sooner(self.next_expiry, row.extra.expires);
    }

    pub(crate) fn has(&self, id: MessageId) -> bool {
        let row = self.rows.binary_search_by_key(&id.0, |row| row.id.0);
        row.is_ok()
    }

    /// A search answer and the loaded history can hold copies of one message.
    /// Neither may show more than the other.
    pub(super) fn agree(&mut self, found: &mut [Message]) {
        for hit in found {
            if let Ok(i) = self.rows.binary_search_by_key(&hit.id.0, |row| row.id.0) {
                let mut row = self.rows[i].clone();
                tighten(&mut row, hit);
                tighten(hit, &row);
                if row != self.rows[i] {
                    self.upsert(row);
                }
            }
            self.renew_answered(hit);
            self.watch(hit);
        }
    }

    fn expired(&mut self, date: i32) -> Vec<MessageId> {
        let mut gone = Vec::new();
        self.next_expiry = None;
        let copies = self.results.iter().chain(&self.search.neighbors);
        let rows = self.rows.iter().chain(copies);
        let rows = rows.map(|row| (row.id, row.extra.expires));
        for (id, end) in rows.chain(self.answers.expiries()) {
            match end {
                Some(end) if end <= date => gone.push(id),
                end => self.next_expiry = sooner(self.next_expiry, end),
            }
        }
        gone
    }
}

#[cfg(feature = "lab")]
impl Model {
    pub(crate) fn stand_loads(&mut self, wanted: &[oblique_telegram::WantedPicture]) {
        for one in wanted {
            let result = stand::load(one).ok_or(oblique_telegram::PictureFailure::Gone);
            self.loads.told(one.picture.id(), one.file, result);
        }
    }

    pub(crate) fn stand_answers(
        &self,
        ids: &[MessageId],
    ) -> Vec<(MessageId, Option<oblique_telegram::Answered>)> {
        let answer = |id: &MessageId| {
            let row = stand::unloaded().into_iter().find(|row| row.id == *id);
            (*id, row.map(|row| row.answered()))
        };
        ids.iter().map(answer).collect()
    }
}

impl Model {
    pub(super) fn watch_preview(&mut self, expires: Option<i32>) {
        self.next_expiry = sooner(self.next_expiry, expires);
    }

    /// Show this message in the list.
    pub(super) fn describe(&mut self, index: usize, preview: String, mut head: Head) {
        use oblique_telegram::Who;
        let dialog = &mut self.dialogs[index];
        if head.id.is_some()
            && head.id == dialog.head.id
            && matches!(&head.who, Who::Person(name, _) if name.is_empty())
        {
            head.who = dialog.head.who.clone();
        }
        let hidden = dialog.group.as_deref().is_some_and(GroupInfo::hide_preview);
        dialog.preview = if hidden { String::new() } else { preview };
        let expires = head.expires;
        dialog.head = head;
        self.watch_preview(expires);
    }

    /// An answer can bring a stricter copy of the message in the list.
    pub(super) fn renew_preview(&mut self, peer: PeerId) {
        let (Some(&index), Some(t)) = (self.indices.get(&peer), self.timelines.get(&peer)) else {
            return;
        };
        let dialog = &self.dialogs[index];
        if let Some(id) = dialog.head.id
            && let Ok(i) = t.rows.binary_search_by_key(&id.0, |row| row.id.0)
            && let (preview, head) = (t.rows[i].preview(), t.rows[i].head())
            && (preview != dialog.preview || head != dialog.head)
        {
            self.describe(index, preview, head);
            if !self.filter_lower.is_empty() {
                self.refresh_filter_row(index);
            }
        }
    }

    /// The message in the list has gone. Show the last one which is still here.
    pub(super) fn earlier_preview(&mut self, peer: PeerId) -> bool {
        let (Some(&index), Some(t)) = (self.indices.get(&peer), self.timelines.get(&peer)) else {
            return false;
        };
        let Some(row) = t.rows.back() else {
            return false;
        };
        let (preview, head) = (row.preview(), row.head());
        self.describe(index, preview, head);
        true
    }

    /// Remove everything whose time has come, as if the server had deleted it.
    /// It does not tell: each client watches the timers by itself. Returns the
    /// wait for the next one.
    pub(crate) fn expire(&mut self) -> Option<Duration> {
        // Until the server has named its time, this computer has to do, and it
        // knows how long it has slept. A wrong clock can hide a message until
        // the history is read again.
        let local = || SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let now = self.clock.after_sleep().or_else(|| local().ok())?;
        let date = i32::try_from(now.as_secs()).unwrap_or(i32::MAX);
        let due = |next: Option<i32>| next.is_some_and(|next| next <= date);

        let mut gone = Vec::new();
        for (&peer, t) in &mut self.timelines {
            if due(t.next_expiry) {
                let ids = t.expired(date);
                if !ids.is_empty() {
                    gone.push((peer, ids));
                }
            }
        }
        // Most chats of the list have no loaded history, only a preview.
        if due(self.next_expiry) {
            self.next_expiry = None;
            for dialog in &self.dialogs {
                let end = dialog.head.expires;
                if due(end) {
                    gone.push((dialog.peer, vec![shown(dialog)]));
                } else {
                    self.next_expiry = sooner(self.next_expiry, end);
                }
            }
        }
        let found = self.global_search.expired(date);
        gone.extend(found.map(|(peer, id)| (peer, vec![id])));
        if !gone.is_empty() {
            self.stale_passes = 2;
        }
        for (peer, ids) in gone {
            // Not as an event: without a connection those are dropped.
            self.remove_messages(Some(peer), ids);
        }
        let waiting = self.folders.plan.expire(date);
        let next = self.timelines.values().map(|t| t.next_expiry);
        let found = self.global_search.next_expiry();
        let next = next
            .chain([found, waiting])
            .fold(self.next_expiry, sooner)?;
        let next = Duration::from_secs(next.try_into().unwrap_or(0));
        Some(next.saturating_sub(now))
    }

    /// The group has become a supergroup, which is another chat.
    pub(crate) fn moved(&self, peer: PeerId) -> bool {
        self.dialog(peer)
            .is_some_and(|d| matches!(d.group.as_deref(), Some(GroupInfo::Migrated)))
    }

    /// Whether a new message adds to the number of its chat. Own notes are read
    /// at once, and nobody reads a group that has become a supergroup.
    pub(super) fn adds_unread(&self, row: &Message) -> bool {
        let notes = self.notify_defaults.owner == Some(row.peer);
        row.counts() && !self.moved(row.peer) && (!notes || row.extra.scheduled)
    }
}

#[cfg(feature = "lab")]
pub(super) mod stand;
#[cfg(test)]
mod tests;
