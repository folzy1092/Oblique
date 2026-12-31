// SPDX-License-Identifier: GPL-3.0-or-later
//! The order of the chat list, after MawGram 0.7.0 dialogs/dialogs_entry.cpp and
//! history/history.cpp: the pinned chats in their own order, then the others by
//! the date of the last message. Without that message a chat keeps its place
//! until Telegram names the one before it.
//!
//! MawGram also counts the dates of cloud drafts and of the chats inside a
//! community. Oblique receives neither, so only a chat with news is moved and
//! all others stay in the order in which the server has listed them.
use super::{MessageId, Model, PeerId};
use oblique_telegram::folder_projection::DialogMetadata;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// The ID of the last message and its date.
type Activity = (i32, i32);

#[derive(Default)]
struct Move {
    /// The later of two chats with the same date is above the other. Zero if
    /// nothing has happened in the chat itself.
    turn: u64,
    /// What has given the chat its present place.
    from: Option<Activity>,
}

/// The dates themselves are in the metadata of the folders and nowhere else.
#[derive(Default)]
pub(crate) struct Order {
    /// Chats to place before the next frame.
    moved: HashMap<PeerId, Move>,
    turn: u64,
    /// Chats which stand where their date and not a page has put them.
    placed: HashSet<PeerId>,
    /// Chats whose last message Telegram has to name again.
    pub(crate) outdated: HashSet<PeerId>,
    #[cfg(test)]
    pub(crate) runs: usize,
}

impl Order {
    /// What a chat goes by after this news about its last message.
    pub(crate) fn settle(
        &mut self,
        peer: PeerId,
        old: Option<Activity>,
        new: Option<Activity>,
    ) -> Option<Activity> {
        let Some(known) = old else {
            // The page which listed the chat has given it a place, but
            // something may have happened since.
            if new.is_some() && self.outdated.remove(&peer) {
                self.listed(peer);
            }
            return new;
        };
        let Some(new) = new else {
            self.outdated.insert(peer);
            // It came and went between two frames, so the chat has not moved.
            let taken_back = self.moved.remove(&peer).and_then(|change| change.from);
            return taken_back.or(old);
        };
        // A message never gets another date. An older one is the last again
        // only after a deletion.
        let doubted = self.outdated.remove(&peer);
        if new == known || new.0 <= known.0 && !doubted {
            return old;
        }
        self.happened(peer, old);
        Some(new)
    }

    pub(crate) fn happened(&mut self, peer: PeerId, from: Option<Activity>) {
        self.turn += 1;
        let change = self.moved.entry(peer).or_default();
        change.turn = self.turn;
        change.from = change.from.or(from);
    }

    /// Its date may ask for another place although nothing has happened there.
    pub(super) fn listed(&mut self, peer: PeerId) {
        self.moved.entry(peer).or_default();
    }

    /// The rows of a new page are newer than these.
    pub(crate) fn place_below(&mut self, newest: i32, facts: &HashMap<PeerId, DialogMetadata>) {
        for peer in &self.placed {
            let date = facts.get(peer).and_then(|facts| facts.activity);
            if date.is_some_and(|(_, date)| date < newest) {
                self.moved.entry(*peer).or_default();
            }
        }
    }

    pub(crate) fn forget(&mut self, peer: PeerId) {
        self.moved.remove(&peer);
        self.placed.remove(&peer);
        self.outdated.remove(&peer);
    }

    pub(super) fn is_placed(&self, peer: PeerId) -> bool {
        self.placed.contains(&peer)
    }
}

impl Model {
    /// A message which is not an edit. The worker reports the same date later,
    /// but only after it has read the folders once.
    pub(super) fn arrived(&mut self, peer: PeerId, id: MessageId, date: i32) {
        let known = self.folders.date(peer).is_some();
        if self.dialog(peer).is_some_and(|dialog| {
            // The last message of a page once more is no news.
            id.0 > dialog.top_message.0 || known && id == dialog.top_message
        }) {
            self.folders.arrived(peer, id.0, date);
        }
    }

    /// The user's own message moves its chat before Telegram has dated it.
    pub(super) fn sending(&mut self, peer: PeerId) {
        if !self.indices.contains_key(&peer) {
            return;
        }
        let now = self.clock.now().or_else(|| {
            let now = std::time::SystemTime::now();
            now.duration_since(std::time::UNIX_EPOCH).ok()
        });
        let now = now.and_then(|now| i32::try_from(now.as_secs()).ok());
        self.folders.sending(peer, now.unwrap_or(i32::MAX));
    }

    /// Once before a frame, however many messages have come.
    pub(crate) fn apply_dialog_order(&mut self) {
        if self.folders.order.moved.is_empty() {
            return;
        }
        #[cfg(test)]
        {
            self.folders.order.runs += 1;
        }
        let moved = std::mem::take(&mut self.folders.order.moved);
        self.hold_view(|peer| moved.contains_key(&peer));
        let mut changed = self.folders.custom(self.scope);
        for archived in [false, true] {
            changed |= self.place(archived, &moved);
        }
        if changed {
            self.refilter();
        }
    }

    /// Gives the moved chats of one list the rows which their dates ask for.
    fn place(&mut self, archived: bool, moved: &HashMap<PeerId, Move>) -> bool {
        let dialogs = &self.dialogs;
        let movable = |&i: &usize| dialogs[i].archived == archived && !dialogs[i].pinned;
        let folders = &self.folders;
        let dated: Vec<_> = moved
            .keys()
            .copied()
            .filter(|peer| self.indices.get(peer).is_some_and(movable))
            .filter(|&peer| folders.date(peer).is_some())
            .collect();
        if dated.is_empty() {
            return false;
        }
        // Any other chat counts as no older than those below it. Its own date
        // may be unknown, or a draft may keep it higher.
        let mut below = 0;
        let mut rows: Vec<_> = (0..dialogs.len())
            .rev()
            .filter(movable)
            .map(|i| {
                let peer = dialogs[i].peer;
                let date = folders.date(peer);
                match moved.get(&peer).zip(date) {
                    Some((change, date)) => (Reverse(date), Reverse(change.turn), i, peer),
                    None => {
                        below = below.max(date.unwrap_or(0));
                        (Reverse(below), Reverse(0), i, peer)
                    }
                }
            })
            .collect();
        self.folders.order.placed.extend(dated);
        let places: Vec<_> = rows.iter().rev().map(|row| row.2).collect();
        rows.sort_unstable_by_key(|row| (row.0, row.1, row.2));
        let mut changed = false;
        for (i, (.., peer)) in places.into_iter().zip(rows) {
            let j = self.indices[&peer];
            if i != j {
                self.dialogs.swap(i, j);
                self.indices.insert(peer, i);
                self.indices.insert(self.dialogs[j].peer, j);
                changed = true;
            }
        }
        changed
    }

    /// If the chat at the top of the view is about to move away, the next one
    /// which stays keeps its place on the screen instead.
    pub(super) fn hold_view(&mut self, moves: impl Fn(PeerId) -> bool) {
        let Some(top) = self.dialog_anchor.as_ref().map(|anchor| anchor.peer) else {
            return;
        };
        if !moves(top) {
            return;
        }
        let row = self.indices.get(&top);
        let row = row.and_then(|&i| self.filtered_position(i));
        let next = row.and_then(|row| {
            let peers = self.filtered[row..].iter().map(|&i| self.dialogs[i].peer);
            peers.enumerate().find(|&(_, peer)| !moves(peer))
        });
        if let Some(anchor) = &mut self.dialog_anchor
            && let Some((rows, peer)) = next
        {
            anchor.peer = peer;
            anchor.above += rows;
        } else {
            self.dialog_anchor = None;
        }
    }

    /// All pins of one list in the order which another device has given them.
    pub(super) fn pinned_in_order(&mut self, archived: bool, pins: &[PeerId]) {
        let ranks: HashMap<_, _> = pins.iter().copied().zip(0..).collect();
        for dialog in &mut self.dialogs {
            let pinned = ranks.contains_key(&dialog.peer);
            if pinned {
                dialog.archived = archived;
            } else if dialog.archived == archived && dialog.pinned {
                self.folders.order.happened(dialog.peer, None);
            } else {
                continue;
            }
            dialog.pinned = pinned;
        }
        self.dialogs
            .sort_by_key(|dialog| ranks.get(&dialog.peer).copied().unwrap_or(usize::MAX));
        self.reorder();
    }
}

#[cfg(test)]
mod tests;
