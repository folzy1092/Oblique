// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-PIN-BAR-02: bounded TL adapter. No RPC, read marker or UI mutation.
//! The actor must supply the actual current access and display policy at every
//! call, capture the page request offset before awaiting, and invalidate on
//! HistoryReset, logout, route change, changed restrictions and rights loss.
//! Ordinary deletion IDs apply only within the authenticated ordinary message
//! ID space; never apply them to channels. No newly pinned ID is shown without
//! a fresh validated message projection.

use super::{Delta, Key, Kind, MAX_PINS, Pins, Ticket, UpdateKind};
use crate::{
    Failure, PeerId, chats,
    content::Restriction,
    session::{channel_id, chat_id},
};
use grammers_client::tl::{enums as e, functions as f};
use grammers_session::types::PeerId as Id;
use std::collections::BTreeSet;

const PAGE: usize = 50;
const MAX_PAGES: usize = 3;

pub(crate) fn request(
    key: Key,
    peer: e::InputPeer,
    offset: i32,
) -> Result<f::messages::Search, Failure> {
    let target = match (&peer, key.kind) {
        (e::InputPeer::User(u), Kind::User) => Id::user(u.user_id),
        (e::InputPeer::Chat(c), Kind::BasicGroup) => chat_id(c.chat_id),
        (e::InputPeer::Channel(c), Kind::Channel) => channel_id(c.channel_id),
        _ => None,
    }
    .and_then(Id::bot_api_dialog_id);
    if offset < 0 || target != Some(key.peer) {
        return Err(Failure::Protocol);
    }
    Ok(f::messages::Search {
        peer,
        q: String::new(),
        from_id: None,
        saved_peer_id: None,
        saved_reaction: None,
        top_msg_id: None,
        filter: e::MessagesFilter::InputMessagesFilterPinned,
        min_date: 0,
        max_date: 0,
        offset_id: offset,
        add_offset: 0,
        limit: PAGE as i32,
        max_id: 0,
        min_id: 0,
        hash: 0,
    })
}

/// Apply only events already accepted by the actor's ordered update recovery
/// for this account/generation. Recheck current display permission and policy.
pub(crate) fn update(
    pins: &mut Pins,
    current: Key,
    admitted: bool,
    raw: &e::Update,
) -> Result<bool, Failure> {
    if pins.key != current {
        return Ok(false);
    }
    if !admitted {
        pins.revoke();
        return Ok(false);
    }
    let (peer, kind, delta, ids) = match raw {
        e::Update::PinnedMessages(u) => {
            if matches!(u.peer, e::Peer::Channel(_)) {
                return Err(Failure::Protocol);
            }
            (
                Some(chats::peer_id(&u.peer)?),
                UpdateKind::Ordinary,
                if u.pinned { Delta::Pin } else { Delta::Unpin },
                u.messages.as_slice(),
            )
        }
        e::Update::PinnedChannelMessages(u) => (
            Some(
                channel_id(u.channel_id)
                    .and_then(|id| id.bot_api_dialog_id())
                    .map(PeerId)
                    .ok_or(Failure::Protocol)?,
            ),
            UpdateKind::Channel,
            if u.pinned { Delta::Pin } else { Delta::Unpin },
            u.messages.as_slice(),
        ),
        e::Update::DeleteMessages(u) => (
            None,
            UpdateKind::Ordinary,
            Delta::Delete,
            u.messages.as_slice(),
        ),
        e::Update::DeleteChannelMessages(u) => (
            Some(
                channel_id(u.channel_id)
                    .and_then(|id| id.bot_api_dialog_id())
                    .map(PeerId)
                    .ok_or(Failure::Protocol)?,
            ),
            UpdateKind::Channel,
            Delta::Delete,
            u.messages.as_slice(),
        ),
        _ => return Ok(false),
    };
    if peer.is_some_and(|p| p.0 != current.peer) || !pins.matches_kind(current, kind) {
        return Ok(false);
    }
    if !pins.apply_delta(current, kind, delta, ids) {
        return Err(Failure::Protocol);
    }
    Ok(true)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Step {
    Continue(i32),
    Finished,
}

struct ProjectedPage {
    rows: Vec<(i32, bool)>,
    total: Option<usize>,
    full: bool,
    incomplete: bool,
}

pub(crate) struct Pages {
    key: Key,
    ticket: Ticket,
    offset: i32,
    pages: usize,
    seen: BTreeSet<i32>,
    visible: Vec<i32>,
    omitted: bool,
}

impl Pages {
    pub(crate) fn start(pins: &mut Pins, current: Key, admitted: bool) -> Option<Self> {
        Some(Self {
            key: current,
            ticket: pins.begin(current, admitted)?,
            offset: 0,
            pages: 0,
            seen: BTreeSet::new(),
            visible: Vec::new(),
            omitted: false,
        })
    }

    pub(crate) fn admitted(&self, id: i32) -> bool {
        self.visible.contains(&id)
    }

    /// The caller must pass the saved offset from this exact RPC and
    /// authoritative row admission (including current streamer policy).
    /// Hidden rows can advance the internal cursor but never become pin IDs.
    pub(crate) fn accept(
        &mut self,
        pins: &mut Pins,
        current: Key,
        admitted: bool,
        requested: i32,
        response: &e::messages::Messages,
        eligible: impl Fn(&e::Message) -> bool,
    ) -> Result<Step, Failure> {
        if pins.pending != Some(self.ticket) {
            return Err(Failure::Protocol);
        }
        if current != self.key || !admitted || requested != self.offset {
            pins.revoke();
            return Err(Failure::Protocol);
        }
        let result = self.project(response, eligible).and_then(|page| {
            self.omitted |= page.incomplete;
            self.add(pins, &page.rows, page.total, page.full)
        });
        if result.is_err() && pins.pending == Some(self.ticket) {
            pins.revoke();
        }
        result
    }

    /// A transport/server error without a response does not itself revoke
    /// prior admitted pins. Pass current policy, never infer rights from error.
    #[cfg(test)]
    pub(crate) fn fail(&self, pins: &mut Pins, current: Key, admitted: bool) -> bool {
        if pins.pending != Some(self.ticket) {
            return false;
        }
        if current != self.key || !admitted {
            pins.revoke();
            return false;
        }
        pins.fail(self.ticket)
    }

    fn project(
        &self,
        response: &e::messages::Messages,
        eligible: impl Fn(&e::Message) -> bool,
    ) -> Result<ProjectedPage, Failure> {
        let (raw, total, full) = match response {
            e::messages::Messages::Messages(m) => (&m.messages, None, true),
            e::messages::Messages::Slice(m) => {
                (&m.messages, checked_count(m.count, m.inexact)?, false)
            }
            e::messages::Messages::ChannelMessages(m) if self.key.kind == Kind::Channel => {
                (&m.messages, checked_count(m.count, m.inexact)?, false)
            }
            _ => return Err(Failure::Protocol),
        };
        if raw.len() > PAGE {
            return Err(Failure::Protocol);
        }
        let mut rows = Vec::with_capacity(raw.len());
        for message in raw {
            let (peer, id) = chats::row_key(message);
            // An anonymous deleted row could be a stricter duplicate of
            // any already admitted ID. Its ownership cannot be inferred.
            if chats::peer_id(peer.ok_or(Failure::Protocol)?)?.0 != self.key.peer {
                return Err(Failure::Protocol);
            }
            let visible = matches!(message, e::Message::Message(_))
                && !Restriction::of_any(message).any()
                && eligible(message);
            rows.push((id, visible));
        }
        // An inexact slice never certifies global completeness. A hidden
        // row also means the bounded visible projection is incomplete.
        let incomplete = (!full && total.is_none()) || rows.iter().any(|&(_, visible)| !visible);
        Ok(ProjectedPage {
            rows,
            total,
            full,
            incomplete,
        })
    }

    fn add(
        &mut self,
        pins: &mut Pins,
        rows: &[(i32, bool)],
        total: Option<usize>,
        full: bool,
    ) -> Result<Step, Failure> {
        if pins.pending != Some(self.ticket) || rows.len() > PAGE || self.pages >= MAX_PAGES {
            return Err(Failure::Protocol);
        }
        let mut previous = if self.offset == 0 {
            None
        } else {
            Some(self.offset)
        };
        let mut page_ids = BTreeSet::new();
        for &(id, _) in rows {
            // Search uses offset_id in descending message order. Fail closed
            // rather than guess a continuation for an anomalous response.
            if id <= 0
                || previous.is_some_and(|p| id >= p)
                || self.seen.contains(&id)
                || !page_ids.insert(id)
            {
                return Err(Failure::Protocol);
            }
            previous = Some(id);
        }
        let shrank = total.is_some_and(|count| count < self.seen.len() + rows.len());
        // Pins may disappear between pages. Stop with the admitted subset
        // and never claim that the now smaller total is authoritative.
        self.omitted |= shrank;
        // A newly hidden row may still exist in the old displayed snapshot.
        // Remove it immediately, including if a later page times out.
        let hidden = rows
            .iter()
            .filter_map(|&(id, visible)| (!visible).then_some(id))
            .collect();
        pins.redact_pending(self.ticket, &hidden);
        self.pages += 1;
        self.seen.extend(page_ids);
        for &(id, visible) in rows {
            if !visible || self.visible.len() == MAX_PINS {
                self.omitted = true;
            } else {
                self.visible.push(id);
            }
        }
        let exact_end = full || shrank || total == Some(self.seen.len());
        if exact_end || rows.is_empty() || self.pages == MAX_PAGES || self.visible.len() == MAX_PINS
        {
            let complete = exact_end && !self.omitted;
            if pins.finish(self.ticket, &self.visible, complete) {
                return Ok(Step::Finished);
            }
            return Err(Failure::Protocol);
        }
        self.offset = previous.ok_or(Failure::Protocol)?;
        Ok(Step::Continue(self.offset))
    }
}

fn checked_count(count: i32, inexact: bool) -> Result<Option<usize>, Failure> {
    let count = usize::try_from(count).map_err(|_| Failure::Protocol)?;
    Ok((!inexact).then_some(count))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn state() -> (Pins, Key) {
        let key = Key::new(1, 1, 42, Kind::User).unwrap();
        (Pins::new(key), key)
    }
    #[test]
    fn typed_peer_and_filter_are_exact() {
        let (_, key) = state();
        let user = |id| {
            e::InputPeer::User(grammers_client::tl::types::InputPeerUser {
                user_id: id,
                access_hash: 1,
            })
        };
        let q = request(key, user(42), 7).unwrap();
        assert_eq!(q.offset_id, 7);
        assert!(matches!(
            q.filter,
            e::MessagesFilter::InputMessagesFilterPinned
        ));
        assert!(request(key, user(43), 0).is_err());
        assert!(request(key, user(42), -1).is_err());
    }

    #[test]
    fn typed_update_invalidates_only_matching_peer() {
        use grammers_client::tl::types as t;
        let (mut pins, key) = state();
        let mut p = Pages::start(&mut pins, key, true).unwrap();
        let raw = |id| {
            e::Update::PinnedMessages(t::UpdatePinnedMessages {
                pinned: true,
                peer: e::Peer::User(t::PeerUser { user_id: id }),
                messages: vec![9],
                pts: 1,
                pts_count: 1,
            })
        };
        assert!(!update(&mut pins, key, true, &raw(43)).unwrap());
        assert!(update(&mut pins, key, true, &raw(42)).unwrap());
        assert!(p.add(&mut pins, &[(9, true)], Some(1), true).is_err());
        assert!(pins.shown(key, true).is_none());
    }

    #[test]
    fn bounded_pages_keep_raw_cursor_and_never_show_hidden_ids() {
        let (mut pins, key) = state();
        let mut p = Pages::start(&mut pins, key, true).unwrap();
        assert_eq!(
            p.add(&mut pins, &[(9, true), (8, false)], Some(3), false)
                .unwrap(),
            Step::Continue(8)
        );
        assert_eq!(
            p.add(&mut pins, &[(7, true)], Some(3), false).unwrap(),
            Step::Finished
        );
        let s = pins.shown(key, true).unwrap();
        assert_eq!(s.ids(), &[9, 7]);
        assert!(!s.complete());
    }
    #[test]
    fn explicit_empty_is_distinct_from_unknown() {
        let (mut pins, key) = state();
        let mut p = Pages::start(&mut pins, key, true).unwrap();
        assert_eq!(
            p.add(&mut pins, &[], Some(0), false).unwrap(),
            Step::Finished
        );
        assert!(pins.shown(key, true).unwrap().complete());
        let mut p = Pages::start(&mut pins, key, true).unwrap();
        assert_eq!(p.add(&mut pins, &[], None, false).unwrap(), Step::Finished);
        assert!(!pins.shown(key, true).unwrap().complete());
    }
    #[test]
    fn typed_inexact_slice_never_certifies_completeness() {
        use grammers_client::tl::types as t;
        let (mut pins, key) = state();
        let mut pages = Pages::start(&mut pins, key, true).unwrap();
        let response = e::messages::Messages::Slice(t::messages::MessagesSlice {
            inexact: true,
            count: 0,
            next_rate: None,
            offset_id_offset: None,
            search_flood: None,
            messages: vec![],
            topics: vec![],
            chats: vec![],
            users: vec![],
        });
        assert!(pages.project(&response, |_| true).unwrap().incomplete);
        assert_eq!(
            pages
                .accept(&mut pins, key, true, 0, &response, |_| true)
                .unwrap(),
            Step::Finished
        );
        assert!(!pins.shown(key, true).unwrap().complete());
    }

    #[test]
    fn duplicate_or_ascending_rows_are_rejected_before_publication() {
        let (mut pins, key) = state();
        let mut p = Pages::start(&mut pins, key, true).unwrap();
        assert!(
            p.add(&mut pins, &[(8, true), (8, true)], None, false)
                .is_err()
        );
        assert!(
            p.add(&mut pins, &[(7, true), (8, true)], None, false)
                .is_err()
        );
        assert!(pins.shown(key, true).is_none());
        assert!(p.seen.is_empty());
    }
    #[test]
    fn caps_never_claim_complete_results() {
        let (mut pins, key) = state();
        let mut p = Pages::start(&mut pins, key, true).unwrap();
        for page in 0..MAX_PAGES {
            let rows: Vec<_> = (0..PAGE)
                .map(|i| (1000 - (page * PAGE + i) as i32, true))
                .collect();
            p.add(&mut pins, &rows, Some(500), false).unwrap();
        }
        let s = pins.shown(key, true).unwrap();
        assert_eq!(s.ids().len(), MAX_PINS);
        assert!(!s.complete());
    }
    #[test]
    fn exact_count_rejects_negative_and_too_small() {
        assert!(checked_count(-1, false).is_err());
        assert_eq!(checked_count(12, true).unwrap(), None);
        let (mut pins, key) = state();
        let mut p = Pages::start(&mut pins, key, true).unwrap();
        assert_eq!(
            p.add(&mut pins, &[(8, true)], Some(0), false).unwrap(),
            Step::Finished
        );
        assert_eq!(pins.shown(key, true).unwrap().ids(), &[8]);
        assert!(!pins.shown(key, true).unwrap().complete());
    }
    #[test]
    fn typed_deletion_unpin_and_unknown_new_pin_do_not_flash_bar() {
        use grammers_client::tl::types as t;
        let (mut pins, key) = state();
        let initial = pins.begin(key, true).unwrap();
        assert!(pins.finish(initial, &[9, 7, 5], true));
        let mut pending = Pages::start(&mut pins, key, true).unwrap();
        let deletion = e::Update::DeleteMessages(t::UpdateDeleteMessages {
            messages: vec![7],
            pts: 2,
            pts_count: 1,
        });
        assert!(update(&mut pins, key, true, &deletion).unwrap());
        assert!(
            pending
                .add(&mut pins, &[(9, true), (7, true)], Some(2), true)
                .is_err()
        );
        assert_eq!(pins.shown(key, true).unwrap().ids(), &[9, 5]);
        let raw = |pinned, id| {
            e::Update::PinnedMessages(t::UpdatePinnedMessages {
                pinned,
                peer: e::Peer::User(t::PeerUser { user_id: 42 }),
                messages: vec![id],
                pts: 3,
                pts_count: 1,
            })
        };
        assert!(update(&mut pins, key, true, &raw(false, 9)).unwrap());
        assert!(update(&mut pins, key, true, &raw(true, 11)).unwrap());
        assert_eq!(pins.shown(key, true).unwrap().ids(), &[5]);
        assert!(pins.needs_refresh());
        let refreshed = Pages::start(&mut pins, key, true).unwrap();
        assert!(refreshed.fail(&mut pins, key, true));
        assert_eq!(pins.shown(key, true).unwrap().ids(), &[5]);
        assert!(!update(&mut pins, key, false, &raw(true, 11)).unwrap());
        assert!(pins.shown(key, true).is_none());
    }

    #[test]
    fn ordinary_delete_cannot_remove_channel_pin_and_channel_delete_matches_peer() {
        use grammers_client::tl::types as t;
        let key = Key::new(1, 1, -1_000_000_000_004, Kind::Channel).unwrap();
        let mut pins = Pins::new(key);
        let first = pins.begin(key, true).unwrap();
        assert!(pins.finish(first, &[9], true));
        let ordinary = e::Update::DeleteMessages(t::UpdateDeleteMessages {
            messages: vec![9],
            pts: 2,
            pts_count: 1,
        });
        assert!(!update(&mut pins, key, true, &ordinary).unwrap());
        let channel = |channel_id| {
            e::Update::DeleteChannelMessages(t::UpdateDeleteChannelMessages {
                channel_id,
                messages: vec![9],
                pts: 3,
                pts_count: 1,
            })
        };
        assert!(!update(&mut pins, key, true, &channel(5)).unwrap());
        assert_eq!(pins.shown(key, true).unwrap().ids(), &[9]);
        assert!(update(&mut pins, key, true, &channel(4)).unwrap());
        assert!(pins.shown(key, true).unwrap().ids().is_empty());
    }

    #[test]
    fn hidden_old_row_removed_during_refresh_even_if_next_page_fails() {
        let (mut pins, key) = state();
        let old = pins.begin(key, true).unwrap();
        assert!(pins.finish(old, &[9, 7], true));
        let mut refresh = Pages::start(&mut pins, key, true).unwrap();
        assert_eq!(pins.shown(key, true).unwrap().ids(), &[9, 7]);
        assert_eq!(
            refresh
                .add(&mut pins, &[(9, false)], Some(2), false)
                .unwrap(),
            Step::Continue(9)
        );
        assert_eq!(pins.shown(key, true).unwrap().ids(), &[7]);
        assert!(refresh.fail(&mut pins, key, true));
        assert_eq!(pins.shown(key, true).unwrap().ids(), &[7]);
        assert!(pins.needs_refresh());
    }
}
