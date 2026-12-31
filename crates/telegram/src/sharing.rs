// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether a private chat lets its messages be taken out. Each of the two people
//! can switch that off. The server says so in the full record of the person and
//! in a service line, and not necessarily on each message. MawGram 005e8da8,
//! UserData::allowsForwarding and History::applyServiceChanges.
use crate::{Event, PeerId};
use grammers_client::tl::{enums as e, types as t};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError},
};

/// Matches the session's own bound on known peers.
const LIMIT: usize = 40_000;
/// Newer than every service line in the loaded history.
const NOW: i32 = i32::MAX;

struct Fact {
    person: i64,
    closed: bool,
    /// The service line which says it, or `NOW`.
    at: i32,
    /// It has just happened, so it follows even what was true `NOW`.
    live: bool,
    // Only an authoritative full answer or current live update admits search.
    current: bool,
}

/// What the latest answers say, until the account worker collects it.
#[derive(Default)]
pub(crate) struct Facts(RefCell<Vec<Fact>>);

impl Facts {
    pub(crate) fn full(&self, user: &t::UserFull) {
        self.0.borrow_mut().push(Fact {
            person: user.id,
            closed: user.noforwards_my_enabled || user.noforwards_peer_enabled,
            at: NOW,
            live: false,
            current: true,
        });
    }

    /// Lines of an answer can be older than what is known already.
    pub(crate) fn rows(&self, rows: &[e::Message]) {
        let facts = rows.iter().filter_map(|raw| fact(raw, false, false));
        self.0.borrow_mut().extend(facts);
    }
}

/// `new_value` is the state of the whole chat after the change.
fn fact(raw: &e::Message, live: bool, current: bool) -> Option<Fact> {
    let e::Message::Service(m) = raw else {
        return None;
    };
    let (e::Peer::User(user), e::MessageAction::NoForwardsToggle(change)) = (&m.peer_id, &m.action)
    else {
        return None;
    };
    Some(Fact {
        person: user.user_id,
        closed: change.new_value,
        at: m.id,
        live,
        current,
    })
}

/// Chats which the window knows as closed from an earlier worker.
pub(crate) type Earlier = Arc<Mutex<HashSet<PeerId>>>;

/// For one owner, across connections, like the copy which the window has.
#[derive(Default)]
pub(crate) struct Loaded {
    known: RefCell<HashMap<i64, (bool, i32, bool)>>,
    pub(crate) earlier: Earlier,
}

impl Loaded {
    /// The lines of a packet or of a gap, in their order.
    pub(crate) fn changes<'a>(
        &self,
        updates: impl Iterator<Item = &'a e::Update>,
        current: bool,
    ) -> Option<Event> {
        self.learn(updates.filter_map(|update| match update {
            e::Update::NewMessage(u) => fact(&u.message, true, current),
            _ => None,
        }))
    }

    pub(crate) fn answer(&self, facts: &Facts) -> Option<Event> {
        self.learn(facts.0.take().into_iter())
    }

    fn learn(&self, facts: impl Iterator<Item = Fact>) -> Option<Event> {
        let mut known = self.known.borrow_mut();
        let earlier = self.earlier.lock().unwrap_or_else(PoisonError::into_inner);
        // The state before and after. Another unknown chat is open in the window.
        let mut seen = HashMap::<i64, (bool, bool)>::new();
        for fact in facts {
            let state = known.get(&fact.person).copied();
            if !fact.live && fact.at != NOW && state.is_some_and(|(_, at, _)| at >= fact.at) {
                continue;
            }
            let earlier = || earlier.contains(&PeerId(fact.person));
            let before = state.map_or_else(earlier, |(closed, _, _)| closed);
            seen.entry(fact.person).or_insert((before, before)).1 = fact.closed;
            // Without room for it the window still hears that a chat is closed.
            if state.is_some() || known.len() < LIMIT {
                known.insert(fact.person, (fact.closed, fact.at, fact.current));
            }
        }
        let news = seen
            .into_iter()
            .filter(|(_, (before, after))| before != after);
        let news: Vec<_> = news.map(|(id, (_, now))| (PeerId(id), now)).collect();
        (!news.is_empty()).then_some(Event::Sharing(news))
    }

    pub(crate) fn knows(&self, peer: PeerId) -> bool {
        let known = self.known.borrow();
        known.get(&peer.0).is_some_and(|(_, at, _)| *at != 0)
    }

    /// Search admits no private peer until the cached conversation policy
    /// positively says sharing is open and no earlier closed fact remains.
    pub(crate) fn search_allowed(&self, peer: PeerId) -> bool {
        peer.0 > 0
            && self
                .known
                .borrow()
                .get(&peer.0)
                .is_some_and(|(closed, at, current)| !closed && *at != 0 && *current)
            && !self
                .earlier
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&peer)
    }

    /// Membership of the bounded policy cache, independent of freshness.
    /// A history reset changes timestamps/current bits, not identity membership.
    pub(crate) fn has_peer_entry(&self, peer: PeerId) -> bool {
        self.known.borrow().contains_key(&peer.0)
    }

    /// A fresh hard refusal concerns only this peer. Preserve the ordinary
    /// sharing state and ordering, but it no longer authorizes search hits.
    pub(crate) fn invalidate_search_peer(&self, peer: PeerId) {
        if let Some((_, _, current)) = self.known.borrow_mut().get_mut(&peer.0) {
            *current = false;
        }
    }

    /// A reconnect or unresolved update gap loses search authority without
    /// changing the ordinary sharing projection or its chronological ordering.
    pub(crate) fn invalidate_search_freshness(&self) {
        self.known
            .borrow_mut()
            .values_mut()
            .for_each(|(_, _, current)| *current = false);
    }

    /// Lines can be missing now. The next ones of any age may say what is true.
    pub(crate) fn missed(&self) {
        self.known
            .borrow_mut()
            .values_mut()
            .for_each(|(_, at, current)| {
                *at = 0;
                *current = false;
            });
    }

    pub(crate) fn clear(&self) {
        let mut earlier = self.earlier.lock().unwrap_or_else(PoisonError::into_inner);
        earlier.clear();
        self.known.borrow_mut().clear();
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;

    fn observation(closed: bool, at: i32, live: bool, current: bool) -> Fact {
        Fact {
            person: 6,
            closed,
            at,
            live,
            current,
        }
    }

    #[test]
    fn historic_open_never_grants_search_after_gap() {
        let loaded = Loaded::default();
        let peer = PeerId(6);
        loaded.learn([observation(false, 1, false, false)].into_iter());
        assert!(!loaded.search_allowed(peer));
        loaded.learn([observation(false, NOW, false, true)].into_iter());
        assert!(loaded.search_allowed(peer));
        loaded.missed();
        assert!(!loaded.search_allowed(peer));
        loaded.learn([observation(false, 2, false, false)].into_iter());
        assert!(!loaded.search_allowed(peer));
        loaded.learn([observation(false, 3, true, false)].into_iter());
        assert!(!loaded.search_allowed(peer));
        loaded.learn([observation(false, 4, true, true)].into_iter());
        assert!(loaded.search_allowed(peer));
        loaded.learn([observation(true, 5, false, false)].into_iter());
        assert!(!loaded.search_allowed(peer));
        loaded.learn([observation(false, 6, false, false)].into_iter());
        assert!(!loaded.search_allowed(peer));
        loaded.learn([observation(false, NOW, false, true)].into_iter());
        assert!(loaded.search_allowed(peer));
        loaded.clear();
        assert!(!loaded.search_allowed(peer));
    }
}
