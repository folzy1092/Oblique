// SPDX-License-Identifier: GPL-3.0-or-later
//! Grammers 0.12 applies other_updates first and appends new_messages last
//! on both full and sliced account differences. Select the final projection
//! before either list can publish stale text or restore a deleted row.
use super::{Failure, chats, e};
use crate::content::Restriction;
use std::collections::{HashMap, HashSet};

fn within_limit(rows: usize, updates: usize, encrypted: usize) -> bool {
    rows.saturating_add(updates).saturating_add(encrypted) <= 10_000
}

/// Evidence of delivery before reconciliation suppresses superseded rows.
/// Exists for one page only. Never retain the originals or their contents.
#[derive(Default)]
pub(super) struct NewIncoming {
    rows: HashMap<(crate::PeerId, crate::MessageId), Evidence>,
    /// There was a page at all, whatever it brings.
    pub(super) missed: bool,
}

#[derive(Clone, Copy)]
struct Evidence {
    /// Every copy says that this delivery is the first one.
    new: bool,
    /// And that it came from somebody else.
    incoming: bool,
}

impl NewIncoming {
    pub(super) fn common(page: &e::updates::Difference, from: i32) -> Self {
        use e::updates::Difference::*;
        let (rows, updates, encrypted, state) = match page {
            Difference(d) => (
                &d.new_messages,
                &d.other_updates,
                d.new_encrypted_messages.len(),
                &d.state,
            ),
            Slice(d) => (
                &d.new_messages,
                &d.other_updates,
                d.new_encrypted_messages.len(),
                &d.intermediate_state,
            ),
            Empty(_) | TooLong(_) => return Self::missed(),
        };
        let e::updates::State::State(state) = state;
        Self::collect(rows, updates, encrypted, from, state.pts, false)
    }

    pub(super) fn channel(page: &e::updates::ChannelDifference, from: i32) -> Self {
        let e::updates::ChannelDifference::Difference(d) = page else {
            return Self::missed();
        };
        // validate_page verifies the exact requested channel before delivery.
        Self::collect(&d.new_messages, &d.other_updates, 0, from, d.pts, true)
    }

    fn missed() -> Self {
        Self {
            missed: true,
            ..Self::default()
        }
    }

    fn collect(
        rows: &[e::Message],
        updates: &[e::Update],
        encrypted: usize,
        from: i32,
        through: i32,
        channel: bool,
    ) -> Self {
        let mut result = Self::missed();
        if from < 0 || through <= from || !within_limit(rows.len(), updates.len(), encrypted) {
            return result;
        }
        for row in rows {
            result.observe(row, channel, true);
        }
        for update in updates {
            // Channel updates inside a common difference can be discarded
            // independently by Grammers. They cannot establish delivery.
            let (row, pts, count) = match update {
                e::Update::NewMessage(u) if !channel => (&u.message, u.pts, u.pts_count),
                e::Update::NewChannelMessage(u) if channel => (&u.message, u.pts, u.pts_count),
                _ => continue,
            };
            result.observe(
                row,
                channel,
                from < pts && pts <= through && count > 0 && count <= pts,
            );
        }
        result
    }

    fn observe(&mut self, row: &e::Message, channel: bool, fresh: bool) {
        let (id, peer, out) = match row {
            e::Message::Message(m) => (m.id, &m.peer_id, m.out),
            e::Message::Service(m) => (m.id, &m.peer_id, m.out),
            e::Message::Empty(_) => return,
        };
        if id <= 0 || matches!(peer, e::Peer::Channel(_)) != channel {
            return;
        }
        let Ok(peer) = chats::peer_id(peer) else {
            return;
        };
        // Contradictory copies never establish a new incoming delivery,
        // regardless of the order in which the two vectors were populated.
        let row = self.rows.entry((peer, crate::MessageId(id)));
        let row = row.or_insert(Evidence {
            new: true,
            incoming: true,
        });
        row.new &= fresh;
        row.incoming &= fresh && !out;
    }

    /// Whether the message has just been delivered, if this page tells.
    pub(super) fn delivered(&self, message: &crate::Message) -> Option<bool> {
        let row = self.rows.get(&(message.peer, message.id));
        row.map(|row| row.new)
    }

    pub(super) fn contains(&self, message: &crate::Message) -> bool {
        message.edited
            && !message.outgoing
            && self
                .rows
                .get(&(message.peer, message.id))
                .is_some_and(|row| row.incoming)
    }
}

#[derive(Default)]
struct Versions {
    // Rank edits by pts, snapshots by edit_date (new_messages has no pts).
    // Nothing can follow an edit that empties the message.
    edit: Option<(bool, i32, i32, usize)>,
    snapshot: Option<(i32, i32, usize)>,
    // Of every copy on the page, for the one that stays.
    limits: Restriction,
}

impl Versions {
    fn winner(&self) -> Option<usize> {
        match (self.edit, self.snapshot) {
            (Some((_, _, date, edit)), Some((at, _, snapshot))) => {
                // A snapshot can already contain a later revision. With no
                // proof of that, keep the explicit edit, even at zero pts. An
                // edit that empties the message has no date. The limits of the
                // other copy are not lost with it.
                if date > 0 && at > date {
                    Some(snapshot)
                } else {
                    Some(edit)
                }
            }
            (Some((_, _, _, i)), None) | (None, Some((_, _, i))) => Some(i),
            (None, None) => None,
        }
    }
}

pub(super) fn reconcile(response: &mut e::updates::Difference) -> Result<(), Failure> {
    use e::updates::Difference::*;
    let (updates, rows, encrypted) = match response {
        Difference(d) => (
            &mut d.other_updates,
            &mut d.new_messages,
            d.new_encrypted_messages.len(),
        ),
        Slice(d) => (
            &mut d.other_updates,
            &mut d.new_messages,
            d.new_encrypted_messages.len(),
        ),
        Empty(_) | TooLong(_) => return Ok(()),
    };
    if !within_limit(rows.len(), updates.len(), encrypted) {
        return Err(Failure::Protocol);
    }

    // Only the account ID space is shared by direct chats and basic groups.
    // Edits name a peer. DeleteMessages, in contrast, contains only IDs.
    let mut present = HashSet::new();
    let mut versions = HashMap::<_, Versions>::new();
    let mut keep = vec![true; updates.len() + rows.len()];
    let changes = updates.iter().enumerate().filter_map(|(i, u)| match u {
        e::Update::EditMessage(u) => Some((i, &u.message, true, u.pts)),
        e::Update::NewMessage(u) => Some((i, &u.message, false, u.pts)),
        _ => None,
    });
    let originals = rows
        .iter()
        .enumerate()
        .map(|(i, row)| (updates.len() + i, row, false, 0));
    for (i, row, edit, pts) in changes.chain(originals) {
        let (peer, id) = chats::row_key(row);
        let Some(peer) = peer else {
            // A peerless new placeholder has no projection. A peerless edit
            // would be indistinguishable from an account-wide revocation.
            if edit {
                return Err(Failure::Protocol);
            }
            continue;
        };
        if matches!(peer, e::Peer::Channel(_)) {
            continue;
        }
        let peer = chats::peer_id(peer)?;
        if id <= 0 || pts < 0 {
            return Err(Failure::Protocol);
        }
        present.insert(id);
        let edited_at = match row {
            e::Message::Message(m) => m.edit_date.unwrap_or_default(),
            _ => 0,
        };
        keep[i] = false;
        let candidates = versions.entry((peer, id)).or_default();
        candidates.limits.join(Restriction::of_any(row));
        if edit {
            let emptied = !matches!(row, e::Message::Message(_));
            let rank = Some((emptied, pts, edited_at, i));
            candidates.edit = candidates.edit.max(rank);
        } else {
            candidates.snapshot = candidates.snapshot.max(Some((edited_at, pts, i)));
        }
    }

    for update in updates.iter() {
        if let e::Update::DeleteMessages(d) = update {
            if d.messages.len() > 10_000 || d.messages.iter().any(|id| *id <= 0) {
                return Err(Failure::Protocol);
            }
            for id in &d.messages {
                present.remove(id);
            }
        }
    }
    for ((_, id), candidates) in versions {
        if present.contains(&id)
            && let Some(index) = candidates.winner()
        {
            keep[index] = true;
            let row = match index.checked_sub(updates.len()) {
                Some(index) => &mut rows[index],
                None => match &mut updates[index] {
                    e::Update::EditMessage(u) => &mut u.message,
                    e::Update::NewMessage(u) => &mut u.message,
                    _ => continue,
                },
            };
            candidates.limits.impose(row);
        }
    }
    // Preserve relative order and metadata of all remaining updates,
    // including acknowledgements, inbox counts and channel events.
    let mut keep = keep.into_iter();
    updates.retain(|_| keep.next().unwrap());
    rows.retain(|_| keep.next().unwrap());
    Ok(())
}
