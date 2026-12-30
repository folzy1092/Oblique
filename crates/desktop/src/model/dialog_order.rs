// SPDX-License-Identifier: GPL-3.0-or-later
//! Live activity of loaded dialogs only. Message IDs are local to a peer.
use super::{Dialog, Message, MessageId, Model, PeerId};
use oblique_telegram::{GroupInfo, TextKind};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

struct Head {
    id: MessageId,
    date: i32,
    arrival: u64,
    revision: u64,
    acknowledged: bool,
}

#[derive(Default)]
pub(super) struct Order {
    // At most one entry per loaded dialog, independent of the event rate.
    heads: HashMap<PeerId, Head>,
    sequence: u64,
    applied: u64,
}

impl Order {
    pub(super) fn observe(&mut self, dialog: &Dialog, row: &Message, recovered: bool) {
        if dialog.pinned
            || row.id.0 <= 0
            || row.id.0 < dialog.top_message.0
            || matches!(dialog.group.as_deref(), Some(GroupInfo::Unavailable))
        {
            return;
        }
        if row.id == dialog.top_message {
            // A confirmed send initially lacks the server timestamp. Its
            // first matching authoritative SentAt or projection supplies it.
            if row.outgoing && row.text_kind != TextKind::Acknowledged {
                self.confirm_ack_date(dialog, row.id, row.date);
            }
            return;
        }
        if row.edited && !recovered {
            self.heads.remove(&row.peer);
            return;
        }
        self.sequence += 1;
        self.heads.insert(
            row.peer,
            Head {
                id: row.id,
                date: row.date,
                arrival: self.sequence,
                revision: self.sequence,
                acknowledged: row.outgoing && row.text_kind == TextKind::Acknowledged,
            },
        );
    }

    /// The acknowledged top can exist without a loaded timeline. Do not
    /// order stale, pinned or revoked heads, or accept a second timestamp.
    pub(super) fn confirm_ack_date(&mut self, dialog: &Dialog, id: MessageId, date: i32) {
        if date <= 0
            || id.0 <= 0
            || dialog.top_message != id
            || dialog.pinned
            || matches!(dialog.group.as_deref(), Some(GroupInfo::Unavailable))
        {
            return;
        }
        if let Some(head) = self.heads.get_mut(&dialog.peer)
            && head.id == id
            && head.acknowledged
        {
            self.sequence += 1;
            head.revision = self.sequence;
            head.date = date;
            head.acknowledged = false;
        }
    }

    pub(super) fn reset(&mut self, peer: Option<PeerId>) {
        if let Some(peer) = peer {
            self.heads.remove(&peer);
        } else {
            *self = Self::default();
        }
    }

    pub(super) fn deleted(&mut self, peer: Option<PeerId>, ids: &[MessageId]) {
        if let Some(peer) = peer {
            if self.heads.get(&peer).is_some_and(|h| ids.contains(&h.id)) {
                self.heads.remove(&peer);
            }
        } else if !self.heads.is_empty() && !ids.is_empty() {
            // Peerless deletes never address a channel's message ID space.
            let ids: HashSet<_> = ids.iter().copied().collect();
            self.heads
                .retain(|p, h| p.0 <= -1_000_000_000_000 || !ids.contains(&h.id));
        }
    }

    fn pending(&self, peer: PeerId) -> bool {
        self.heads
            .get(&peer)
            .is_some_and(|h| h.revision > self.applied)
    }
}

impl Model {
    pub(crate) fn apply_dialog_order(&mut self) {
        if self.dialog_order.sequence == self.dialog_order.applied {
            return;
        }

        // If the top visible peer itself moves, keep the first stationary
        // neighbor at its previous screen Y rather than following the peer.
        let moving = self
            .dialog_anchor
            .as_ref()
            .filter(|a| self.dialog_order.pending(a.peer));
        let neighbor = moving.and_then(|a| {
            let index = self.indices.get(&a.peer)?;
            let row = self.filtered.binary_search(index).ok()?;
            self.filtered[row + 1..]
                .iter()
                .enumerate()
                .find_map(|(offset, &i)| {
                    let peer = self.dialogs[i].peer;
                    (!self.dialog_order.pending(peer)).then_some((peer, offset + 1))
                })
        });
        let replace_anchor = moving.is_some();
        // A promotion cannot change any slot below the last known live
        // head, and traffic in the archive cannot move an inbox slot.
        let mut end = [0; 2];
        let mut dirty = [false; 2];
        for (&peer, head) in &self.dialog_order.heads {
            if let Some(&i) = self.indices.get(&peer)
                && self.dialogs[i].top_message == head.id
                && !self.dialogs[i].pinned
            {
                let folder = usize::from(self.dialogs[i].archived);
                end[folder] = end[folder].max(i + 1);
                dirty[folder] |= head.revision > self.dialog_order.applied;
            }
        }
        let inbox = dirty[0] && self.order_folder(false, end[0]);
        let archive = dirty[1] && self.order_folder(true, end[1]);
        self.dialog_order.applied = self.dialog_order.sequence;
        if inbox || archive {
            self.refilter();
        }
        if replace_anchor && let Some(anchor) = &mut self.dialog_anchor {
            let replacement = neighbor.and_then(|(peer, distance)| {
                let row = self.filtered.binary_search(&self.indices[&peer]).ok()?;
                self.filtered.get(row.checked_sub(distance)?)
            });
            if let Some(&i) = replacement {
                anchor.peer = self.dialogs[i].peer;
            } else {
                self.dialog_anchor = None;
            }
        }
    }

    fn order_folder(&mut self, archived: bool, end: usize) -> bool {
        let mut slots = Vec::new();
        let mut arrivals = Vec::new();
        let mut dated = Vec::new();
        let mut stationary = Vec::new();
        let mut rest = Vec::new();
        for (i, d) in self.dialogs[..end].iter().enumerate() {
            if d.pinned || d.archived != archived {
                continue;
            }
            slots.push(i);
            let head = self
                .dialog_order
                .heads
                .get(&d.peer)
                .filter(|h| h.id == d.top_message);
            if let Some(h) = head.filter(|h| h.revision > self.dialog_order.applied) {
                if h.date > 0 {
                    dated.push(((Reverse(h.date), i), d.peer));
                }
                arrivals.push((h.arrival, (h.date <= 0).then_some(d.peer)));
            } else {
                rest.push(d.peer);
                if let Some(h) = head.filter(|h| h.date > 0) {
                    stationary.push(((Reverse(h.date), i), rest.len()));
                }
            }
        }
        // Only pending rows move. Previously dated rows are already ordered,
        // and losing evidence for any of them must not move its neighbors.
        // List position breaks equal-date ties, never a cross-peer ID.
        arrivals.sort_by_key(|&(rank, _)| Reverse(rank));
        dated.sort_by_key(|&(key, _)| key);
        let mut known = dated.into_iter();
        let mut order = Vec::with_capacity(slots.len());
        let mut start = 0;
        for (_, undated) in arrivals {
            if let Some(peer) = undated {
                order.push(peer);
                continue;
            }
            let (key, peer) = known.next().unwrap();
            let n = stationary.partition_point(|&(old, _)| old < key);
            if n > 0 {
                let through = stationary[n - 1].1;
                order.extend_from_slice(&rest[start..through]);
                start = through;
            }
            order.push(peer);
        }
        order.extend_from_slice(&rest[start..]);
        let mut changed = false;
        for (i, peer) in slots.into_iter().zip(order) {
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
}

#[cfg(test)]
mod tests;
