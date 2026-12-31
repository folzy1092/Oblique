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
pub(super) struct NewIncoming(HashMap<(crate::PeerId, crate::MessageId), bool>);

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
            Empty(_) | TooLong(_) => return Self::default(),
        };
        let e::updates::State::State(state) = state;
        Self::collect(rows, updates, encrypted, from, state.pts, false)
    }

    pub(super) fn channel(page: &e::updates::ChannelDifference, from: i32) -> Self {
        let e::updates::ChannelDifference::Difference(d) = page else {
            return Self::default();
        };
        // validate_page verifies the exact requested channel before delivery.
        Self::collect(&d.new_messages, &d.other_updates, 0, from, d.pts, true)
    }

    fn collect(
        rows: &[e::Message],
        updates: &[e::Update],
        encrypted: usize,
        from: i32,
        through: i32,
        channel: bool,
    ) -> Self {
        let mut result = Self::default();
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
        let e::Message::Message(m) = row else { return };
        if m.id <= 0 || matches!(m.peer_id, e::Peer::Channel(_)) != channel {
            return;
        }
        let Ok(peer) = chats::peer_id(&m.peer_id) else {
            return;
        };
        // Contradictory copies never establish a new incoming delivery,
        // regardless of the order in which the two vectors were populated.
        let confirmed = fresh && !m.out;
        *self.0.entry((peer, crate::MessageId(m.id))).or_insert(true) &= confirmed;
    }

    pub(super) fn contains(&self, message: &crate::Message) -> bool {
        message.edited
            && !message.outgoing
            && self.0.get(&(message.peer, message.id)) == Some(&true)
    }
}

#[derive(Default)]
struct Versions {
    // Rank edits by pts, snapshots by edit_date (new_messages has no pts).
    edit: Option<(bool, i32, i32, usize)>,
    snapshot: Option<(bool, i32, i32, usize)>,
    // Of every copy on the page, for the one that stays.
    limits: Restriction,
}

impl Versions {
    fn winner(&self) -> Option<usize> {
        match (self.edit, self.snapshot) {
            (Some((blocked, _, date, edit)), Some((restricted, at, _, snapshot))) => {
                // A snapshot can already contain a later revision. With no
                // proof of that, keep the explicit edit, even at zero pts.
                // Neither a newer copy nor a missing date cancels a restriction.
                if !blocked && (restricted || (date > 0 && at > date)) {
                    Some(snapshot)
                } else {
                    Some(edit)
                }
            }
            (Some((_, _, _, i)), None) | (None, Some((_, _, _, i))) => Some(i),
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
        // Prefer a restricted copy: it can lack what a milder one shows.
        let (limits, edited_at) = match row {
            e::Message::Message(m) => (Restriction::of(m), m.edit_date.unwrap_or_default()),
            _ => (Restriction::default(), 0),
        };
        let restricted = limits.any() || edit && !matches!(row, e::Message::Message(_));
        keep[i] = false;
        let candidates = versions.entry((peer, id)).or_default();
        candidates.limits.join(limits);
        let (slot, rank) = if edit {
            (&mut candidates.edit, (restricted, pts, edited_at, i))
        } else {
            (&mut candidates.snapshot, (restricted, edited_at, pts, i))
        };
        *slot = (*slot).max(Some(rank));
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
            if let e::Message::Message(m) = row {
                candidates.limits.impose(m);
            }
        }
    }
    // Preserve relative order and metadata of all remaining updates,
    // including acknowledgements, inbox counts and channel events.
    let mut keep = keep.into_iter();
    updates.retain(|_| keep.next().unwrap());
    rows.retain(|_| keep.next().unwrap());
    Ok(())
}
