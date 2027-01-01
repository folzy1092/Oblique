// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only aggregates. No participant lists, chosen state, mutation tickets
//! or access decisions leave the worker. Packet dates only suppress ambiguous
//! display updates; they are not authoritative revisions for sending reactions.
use crate::{Event, Message, MessageId, PeerId, chats, session::AccountSession};
use grammers_client::tl::{enums as e, types as t};
use grammers_session::{
    Session,
    types::{PeerId as Id, PeerInfo},
};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::SystemTime;

pub const ORDINARY_REACTIONS: &[&str] = &["👍", "👎", "❤️", "🔥", "🥰", "👏", "😁", "🤔"];
pub type ReactionCounts = Vec<(&'static str, i32)>;

pub(crate) fn counts(snapshot: &e::MessageReactions) -> Option<ReactionCounts> {
    let e::MessageReactions::Reactions(raw) = snapshot;
    if raw.min
        || raw.reactions_as_tags
        || raw.top_reactors.is_some()
        || raw.results.len() > ORDINARY_REACTIONS.len()
    {
        return None;
    }
    let mut result = Vec::with_capacity(raw.results.len());
    for e::ReactionCount::Count(entry) in &raw.results {
        let e::Reaction::Emoji(emoji) = &entry.reaction else {
            return None;
        };
        let text = match emoji.emoticon.as_str() {
            "❤" => "❤️",
            text => text,
        };
        let &name = ORDINARY_REACTIONS.iter().find(|&&known| known == text)?;
        // A private two-person chat has at most two users per reaction.
        if !(1..=2).contains(&entry.count) || result.iter().any(|&(old, _)| old == name) {
            return None;
        }
        result.push((name, entry.count));
    }
    Some(result)
}

pub(crate) fn snapshot(raw: &e::Message, owner: i64) -> Option<ReactionCounts> {
    let e::Message::Message(m) = raw else {
        return None;
    };
    let e::Peer::User(peer) = &m.peer_id else {
        return None;
    };
    let sender = if m.out { owner } else { peer.user_id };
    if peer.user_id == owner
        || m.id <= 0
        || m.date <= 0
        || m.from_scheduled
        || m.offline
        || m.reply_to.is_some()
        || m.saved_peer_id.is_some()
        || m.from_id
            .as_ref()
            .is_some_and(|id| !matches!(id, e::Peer::User(u) if u.user_id == sender))
    {
        return None;
    }
    Some(m.reactions.as_ref().and_then(counts).unwrap_or_default())
}

#[derive(Default)]
pub(crate) struct Page {
    rows: HashMap<i32, Option<ReactionCounts>>,
}

impl Page {
    pub(crate) async fn collect(
        session: &AccountSession,
        peer: PeerId,
        messages: &[e::Message],
        owner: i64,
    ) -> Option<Self> {
        // Missing optional metadata suppresses counts without failing history.
        let cached = session.peer(Id::user(peer.0)?).await.ok().flatten()?;
        if !matches!(
            cached,
            PeerInfo::User {
                id,
                bot: Some(false),
                is_self: Some(false),
                auth: Some(_),
            } if id == peer.0 && id != owner
        ) {
            return None;
        }
        let mut rows = HashMap::with_capacity(messages.len());
        for raw in messages {
            let (_, id) = chats::row_key(raw);
            rows.entry(id)
                .and_modify(|previous| *previous = None)
                .or_insert_with(|| snapshot(raw, owner));
        }
        Some(Self { rows })
    }
}

// One notification per affected chat per batch, even for thousands of
// repeated updates. An explicit empty replacement removes any old count.
#[derive(Default)]
pub(crate) struct Changes(BTreeMap<i64, BTreeMap<i32, ReactionCounts>>);

impl Changes {
    fn set(&mut self, peer: PeerId, id: i32, counts: ReactionCounts) {
        self.0.entry(peer.0).or_default().insert(id, counts);
    }

    pub(crate) fn deleted(&mut self, ids: &[i32]) {
        self.0.retain(|_, rows| {
            for id in ids {
                rows.remove(id);
            }
            !rows.is_empty()
        });
    }

    pub(crate) fn events(self, page: bool) -> impl Iterator<Item = Event> {
        self.0.into_iter().map(move |(peer, mut changes)| {
            let peer = PeerId(peer);
            if !page && changes.len() == 1 {
                let (id, counts) = changes.pop_first().unwrap();
                Event::ReactionCounts {
                    peer,
                    id: MessageId(id),
                    counts,
                }
            } else {
                Event::PageReactionCounts {
                    peer,
                    rows: changes
                        .into_iter()
                        .map(|(id, counts)| (MessageId(id), counts))
                        .collect(),
                }
            }
        })
    }
}

pub(crate) fn now() -> i32 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .and_then(|d| i32::try_from(d.as_secs()).ok())
        .unwrap_or(i32::MAX)
}

#[derive(Default)]
struct Row {
    through: i32,
    shown: bool,
    // Keep only bounded visible aggregates, never user identities.
    values: ReactionCounts,
    confirmed: bool,
}

impl Row {
    fn replace(&mut self, date: Option<i32>, values: ReactionCounts) -> Option<ReactionCounts> {
        // Equal-second identical full packets (including an own RPC replay) are
        // not conflicting evidence. A contradictory tie clears rather than guesses.
        if date == Some(self.through)
            && self.shown
            && values.len() == self.values.len()
            && values.iter().all(|value| self.values.contains(value))
        {
            return None;
        }
        if self.confirmed && date.is_some_and(|at| at < self.through) {
            return None;
        }
        let visible = date.is_some_and(|at| at > self.through) && !values.is_empty();
        self.through = self.through.max(date.unwrap_or_else(now));
        let clear = self.shown;
        self.shown = visible;
        self.confirmed = false;
        self.values = if visible { values.clone() } else { Vec::new() };
        if visible {
            Some(values)
        } else {
            clear.then(Vec::new)
        }
    }

    fn confirm(&mut self, date: i32, values: ReactionCounts) {
        self.through = date;
        self.shown = !values.is_empty();
        self.values = values;
        self.confirmed = true;
    }
}

const CHATS: usize = 12;
const ROWS: usize = 512;
type Rows = BTreeMap<i32, Row>;

/// Only the newest eligible rows of recently loaded direct histories.
/// Forget all watches on logout, and explicitly clear any evicted badges.
#[derive(Default)]
pub(crate) struct Watches(VecDeque<(PeerId, Rows)>, Option<Grant>);

struct Grant {
    scope: crate::Scope,
    peer: PeerId,
    id: MessageId,
    ticket: std::sync::Weak<()>,
    snapshot: crate::ReactionSnapshot,
}

impl Watches {
    pub(crate) fn target(&self, peer: PeerId, id: MessageId) -> bool {
        self.0
            .iter()
            .find(|x| x.0 == peer)
            .is_some_and(|entry| entry.1.contains_key(&id.0))
    }

    pub(crate) fn grant(
        &mut self,
        scope: crate::Scope,
        peer: PeerId,
        id: MessageId,
        ticket: std::sync::Weak<()>,
        snapshot: crate::ReactionSnapshot,
    ) {
        self.1 = (self.target(peer, id) && snapshot.editable && ticket.strong_count() > 0)
            .then_some(Grant {
                scope,
                peer,
                id,
                ticket,
                snapshot,
            });
    }

    pub(crate) fn consume(
        &mut self,
        scope: crate::Scope,
        peer: PeerId,
        id: MessageId,
        ticket: &std::sync::Weak<()>,
        intent: &crate::ReactionIntent,
    ) -> bool {
        self.1.take().is_some_and(|grant| {
            grant.scope == scope
                && grant.peer == peer
                && grant.id == id
                && ticket.strong_count() > 0
                && grant.ticket.ptr_eq(ticket)
                && intent.matches(&grant.snapshot)
                && self.target(peer, id)
        })
    }

    pub(crate) fn revoke_unless(&mut self, view: &crate::reaction_presence::Foreground) {
        if self
            .1
            .as_ref()
            .is_some_and(|g| !view.admits(g.scope, g.peer, g.id, &g.ticket))
        {
            self.revoke();
        }
    }

    pub(crate) fn revoke(&mut self) {
        self.1 = None;
    }

    fn rows(&mut self, peer: PeerId) -> Option<&mut Rows> {
        self.0.iter_mut().find(|x| x.0 == peer).map(|x| &mut x.1)
    }

    fn remove(&mut self, index: usize, changes: &mut Changes) {
        let (peer, rows) = self.0.remove(index).unwrap();
        if self.1.as_ref().is_some_and(|grant| grant.peer == peer) {
            self.revoke();
        }
        for (id, row) in rows {
            if row.shown {
                changes.set(peer, id, vec![]);
            }
        }
    }

    pub(crate) fn clear_shown(&mut self, changes: &mut Changes) {
        self.revoke();
        let through = now();
        for (peer, rows) in &mut self.0 {
            for (&id, row) in rows.iter_mut() {
                if row.shown {
                    changes.set(*peer, id, vec![]);
                    row.shown = false;
                    row.values.clear();
                    row.confirmed = false;
                    row.through = row.through.max(through);
                }
            }
        }
    }

    pub(crate) fn retain(&mut self, allowed: impl Fn(PeerId) -> bool, changes: &mut Changes) {
        for index in (0..self.0.len()).rev() {
            if !allowed(self.0[index].0) {
                self.remove(index, changes);
            }
        }
    }

    pub(crate) fn deleted(&mut self, peer: Option<PeerId>, ids: &[i32]) {
        if self
            .1
            .as_ref()
            .is_some_and(|grant| peer.is_none_or(|p| p == grant.peer) && ids.contains(&grant.id.0))
        {
            self.revoke();
        }
        for (watched, rows) in &mut self.0 {
            if peer.is_none_or(|p| p == *watched) {
                for id in ids {
                    rows.remove(id);
                }
            }
        }
    }

    pub(crate) fn history(
        &mut self,
        peer: PeerId,
        messages: &[Message],
        page: Option<Page>,
    ) -> Changes {
        let mut changes = Changes::default();
        let Some(mut page) = page else {
            self.retain(|p| p != peer, &mut changes);
            return changes;
        };
        if let Some(i) = self.0.iter().position(|x| x.0 == peer) {
            let entry = self.0.remove(i).unwrap();
            self.0.push_back(entry);
        } else {
            if self.0.len() == CHATS {
                self.remove(0, &mut changes);
            }
            self.0.push_back((peer, Rows::new()));
        }
        let at = Some(now());
        for message in messages {
            let snapshot = page.rows.remove(&message.id.0).flatten();
            self.message(message, snapshot, at, &mut changes);
        }
        changes
    }

    pub(crate) fn message(
        &mut self,
        message: &Message,
        snapshot: Option<ReactionCounts>,
        date: Option<i32>,
        changes: &mut Changes,
    ) {
        let peer = message.peer;
        let id = message.id.0;
        if self
            .1
            .as_ref()
            .is_some_and(|grant| grant.peer == peer && grant.id.0 == id)
        {
            self.revoke();
        }
        let Some(rows) = self.rows(peer) else { return };
        let Some(values) =
            snapshot.filter(|_| message.text_kind.ordinary() && message.document.is_none())
        else {
            if rows.remove(&id).is_some_and(|row| row.shown) {
                changes.set(peer, id, vec![]);
            }
            return;
        };
        let row = rows.entry(id).or_default();
        if let Some(counts) = row.replace(date, values) {
            changes.set(peer, id, counts);
        }
        if rows.len() > ROWS
            && let Some((old, row)) = rows.pop_first()
            && row.shown
        {
            changes.set(peer, old, vec![]);
        }
    }

    /// Only call after a matching, authorized, exact successful mutation and
    /// after the actor has processed its ordered privacy/rights fences.
    pub(crate) fn confirm(
        &mut self,
        peer: PeerId,
        id: MessageId,
        date: i32,
        values: ReactionCounts,
    ) -> Option<Changes> {
        if date <= 0 {
            return None;
        }
        let row = self.rows(peer)?.get_mut(&id.0)?;
        row.confirm(date, values.clone());
        let mut changes = Changes::default();
        changes.set(peer, id.0, values);
        Some(changes)
    }

    pub(crate) fn update(
        &mut self,
        update: t::UpdateMessageReactions,
        date: Option<i32>,
        changes: &mut Changes,
    ) {
        let e::Peer::User(user) = update.peer else {
            return;
        };
        let peer = PeerId(user.user_id);
        if self
            .1
            .as_ref()
            .is_some_and(|grant| grant.peer == peer && grant.id.0 == update.msg_id)
        {
            self.revoke();
        }
        let Some(row) = self
            .rows(peer)
            .and_then(|rows| rows.get_mut(&update.msg_id))
        else {
            return;
        };
        let values = if update.top_msg_id.is_none() && update.saved_peer_id.is_none() {
            counts(&update.reactions).unwrap_or_default()
        } else {
            vec![]
        };
        if let Some(counts) = row.replace(date, values) {
            changes.set(peer, update.msg_id, counts);
        }
    }
}

#[cfg(test)]
mod convergence_tests {
    use super::*;

    #[test]
    fn exact_same_second_duplicate_keeps_visible_row() {
        let mut row = Row::default();
        assert_eq!(
            row.replace(Some(10), vec![("👍", 1)]),
            Some(vec![("👍", 1)])
        );
        assert_eq!(row.replace(Some(10), vec![("👍", 1)]), None);
        assert!(row.shown);
        assert_eq!(row.replace(Some(10), vec![("🔥", 1)]), Some(vec![]));
        assert!(!row.shown);
    }

    #[test]
    fn exact_confirmation_wins_older_and_equal_replay_but_conflict_clears() {
        let mut row = Row::default();
        row.replace(Some(999_999), vec![("🔥", 1)]);
        row.confirm(10, vec![("👍", 1)]);
        assert_eq!(row.replace(Some(9), vec![("🔥", 1)]), None);
        assert_eq!(row.replace(Some(10), vec![("👍", 1)]), None);
        assert!(row.shown);
        assert_eq!(row.replace(Some(10), vec![("🔥", 1)]), Some(vec![]));
        assert!(!row.shown);
        assert_eq!(
            row.replace(Some(11), vec![("👏", 1)]),
            Some(vec![("👏", 1)])
        );
        row.confirm(12, vec![]);
        assert_eq!(row.replace(Some(11), vec![("👏", 1)]), None);
        assert_eq!(row.replace(Some(12), vec![]), None);
        assert!(!row.shown);
    }
}
