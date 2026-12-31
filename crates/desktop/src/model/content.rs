// SPDX-License-Identifier: GPL-3.0-or-later
//! Limits of single messages: the date on which a row has to be gone, stricter
//! copies of a loaded row, and what counts as unread. MawGram 005e8da8,
//! Data::Session::checkTTLs and History::inboxRead.
use super::{DialogFilter, Event, Message, MessageId, Model, Timeline};
use oblique_telegram::GroupInfo;
use std::time::Duration;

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
}

impl Timeline {
    pub(super) fn watch(&mut self, row: &Message) {
        self.next_expiry = sooner(self.next_expiry, row.extra.expires);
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
            self.watch(hit);
        }
    }

    fn expired(&mut self, date: i32) -> Vec<MessageId> {
        let mut gone = Vec::new();
        self.next_expiry = None;
        let copies = self.results.iter().chain(&self.search.neighbors);
        for row in self.rows.iter().chain(copies) {
            match row.extra.expires {
                Some(end) if end <= date => gone.push(row.id),
                end => self.next_expiry = sooner(self.next_expiry, end),
            }
        }
        gone
    }
}

impl Model {
    pub(super) fn watch_preview(&mut self, expires: Option<i32>) {
        self.next_expiry = sooner(self.next_expiry, expires);
    }

    /// Remove everything whose time has come, as if the server had deleted it.
    /// It does not tell: each client watches the timers by itself. Returns the
    /// wait for the next one.
    pub(crate) fn expire(&mut self) -> Option<Duration> {
        // Without the server's time nothing is known to be over.
        let now = self.clock.now()?;
        let date = i32::try_from(now.as_secs()).unwrap_or(i32::MAX);
        let due = |next: Option<i32>| next.is_some_and(|next| next <= date);

        let mut gone = Vec::new();
        for (&peer, t) in &mut self.timelines {
            if due(t.next_expiry) {
                gone.push((peer, t.expired(date)));
            }
        }
        // Most chats of the list have no loaded history, only a preview.
        let mut unloaded = Vec::new();
        if due(self.next_expiry) {
            self.next_expiry = None;
            for dialog in &mut self.dialogs {
                let end = dialog.head.expires;
                if !due(end) {
                    self.next_expiry = sooner(self.next_expiry, end);
                    continue;
                }
                let (peer, id) = (dialog.peer, dialog.top_message);
                let loaded = self
                    .timelines
                    .get(&peer)
                    .is_some_and(|t| t.rows.binary_search_by_key(&id.0, |row| row.id.0).is_ok());
                if dialog.head.counts && !loaded && !self.recent.known(peer, id) {
                    unloaded.push((peer, id));
                }
                dialog.head = Default::default();
                gone.push((peer, vec![id]));
            }
        }
        for (peer, ids) in gone {
            let peer = Some(peer);
            self.ingest(self.scope, Event::Deleted { peer, ids });
        }
        // Only the server's total contains such a message.
        for (peer, id) in unloaded {
            let index = self.indices[&peer];
            let dialog = &mut self.dialogs[index];
            if id.0 > dialog.read_inbox_max_id.0 && dialog.unread > 0 {
                dialog.unread -= 1;
                if self.folders.custom(self.scope) || self.dialog_filter == DialogFilter::Unread {
                    self.refresh_filter_row(index);
                }
            }
        }
        let waiting = self.folders.plan.expire(date);
        let next = self.timelines.values().map(|t| t.next_expiry);
        let next = next.fold(sooner(self.next_expiry, waiting), sooner)?;
        let next = Duration::from_secs(next.try_into().unwrap_or(0));
        Some(next.saturating_sub(now))
    }

    /// Whether a new message adds to the number of its chat. Own notes are read
    /// at once, and nobody reads a group that has become a supergroup.
    pub(super) fn adds_unread(&self, row: &Message) -> bool {
        let moved = self
            .dialog(row.peer)
            .is_some_and(|d| matches!(d.group.as_deref(), Some(GroupInfo::Migrated)));
        let notes = self.notify_defaults.owner == Some(row.peer);
        row.counts() && !moved && (!notes || row.extra.scheduled)
    }
}

#[cfg(feature = "lab")]
pub(super) mod stand;
#[cfg(test)]
mod tests;
