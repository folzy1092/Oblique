// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-PIN-BAR-01. Read-only bounded pinned-message projection.
//!
//! The adapter must admit a current, ordinary readable peer; use the existing
//! ordered TL recovery path for updatePinnedMessages/updatePinnedChannelMessages;
//! on either update invalidate the current search result and requery only after
//! an explicit visible-panel request. Do not infer the order or completeness of a
//! pinned search from an update's IDs. On logout, loss of rights, HistoryReset,
//! route change, or a stale/hidden view, revoke before any further use.
//! No RPC, text, media or persistent content is retained by this module.

use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicU64, Ordering},
};

pub const MAX_PINS: usize = 128;
static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    User,
    BasicGroup,
    Channel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Key {
    account: u64,
    generation: u64,
    peer: i64,
    kind: Kind,
}

impl Key {
    pub fn new(account: u64, generation: u64, peer: i64, kind: Kind) -> Option<Self> {
        let valid = match kind {
            Kind::User => peer > 0,
            Kind::BasicGroup => (-999_999_999_999..0).contains(&peer),
            Kind::Channel => peer < -1_000_000_000_000 && peer != i64::MIN,
        };
        (matches!(account, 1..=100) && generation != 0 && valid).then_some(Self {
            account,
            generation,
            peer,
            kind,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ticket {
    key: Key,
    stamp: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpdateKind {
    Ordinary,
    Channel,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Snapshot {
    ids: Vec<i32>,
    complete: bool,
}

impl Snapshot {
    /// Validated server order, never sorted or extrapolated locally.
    pub fn ids(&self) -> &[i32] {
        &self.ids
    }
    pub fn complete(&self) -> bool {
        self.complete
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct Pins {
    key: Key,
    pending: Option<Ticket>,
    snapshot: Option<Snapshot>,
}

impl Pins {
    pub fn new(key: Key) -> Self {
        Self {
            key,
            pending: None,
            snapshot: None,
        }
    }

    /// The caller must pass the actual current authorized display scope.
    /// No new lookup is permitted on a hidden, closed, or ineligible peer.
    pub fn begin(&mut self, current: Key, admitted: bool) -> Option<Ticket> {
        if current != self.key || !admitted {
            self.revoke();
            return None;
        }
        let stamp = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .ok();
        self.pending = stamp.map(|stamp| Ticket {
            key: current,
            stamp,
        });
        self.snapshot = None;
        self.pending
    }

    /// Supply one bounded, validated result for the exact pending request.
    /// Reject malformed or oversize pages atomically. Partial snapshots never
    /// imply absence of additional pins; the adapter owns pagination.
    pub fn finish(&mut self, ticket: Ticket, ids: &[i32], complete: bool) -> bool {
        if self.pending != Some(ticket) {
            return false;
        }
        self.pending = None;
        self.snapshot = None;
        if ids.len() > MAX_PINS {
            return false;
        }
        let mut unique = BTreeSet::new();
        if ids.iter().any(|&id| id <= 0 || !unique.insert(id)) {
            return false;
        }
        self.snapshot = Some(Snapshot {
            ids: ids.to_vec(),
            complete,
        });
        true
    }

    /// The adapter must validate the update's peer and TL kind. A matching
    /// update invalidates even a currently pending request; a new request
    /// receives a fresh process-unique ticket, so late results cannot revive it.
    pub fn update(&mut self, current: Key, kind: UpdateKind) -> bool {
        let correct = matches!(
            (self.key.kind, kind),
            (Kind::User | Kind::BasicGroup, UpdateKind::Ordinary)
                | (Kind::Channel, UpdateKind::Channel)
        );
        if current != self.key || !correct {
            return false;
        }
        self.revoke();
        true
    }

    /// Unknown differs from an authoritative empty complete snapshot.
    /// Even a valid result is inaccessible outside the current authorized view.
    pub fn shown(&mut self, current: Key, admitted: bool) -> Option<&Snapshot> {
        if current != self.key || !admitted {
            self.revoke();
            return None;
        }
        self.snapshot.as_ref()
    }

    pub fn revoke(&mut self) {
        self.pending = None;
        self.snapshot = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn k(generation: u64, peer: i64, kind: Kind) -> Key {
        Key::new(1, generation, peer, kind).unwrap()
    }

    #[test]
    fn unknown_and_empty_are_distinct_and_server_order_kept() {
        let key = k(1, 42, Kind::User);
        let mut p = Pins::new(key);
        assert!(p.shown(key, true).is_none());
        let t = p.begin(key, true).unwrap();
        assert!(p.finish(t, &[], true));
        assert!(p.shown(key, true).unwrap().complete());
        assert!(p.shown(key, true).unwrap().ids().is_empty());
        let t = p.begin(key, true).unwrap();
        assert!(p.finish(t, &[9, 3, 5], false));
        assert_eq!(p.shown(key, true).unwrap().ids(), &[9, 3, 5]);
        assert!(!p.shown(key, true).unwrap().complete());
    }

    #[test]
    fn update_invalidates_current_and_pending_without_inference() {
        let key = k(1, 42, Kind::User);
        let mut p = Pins::new(key);
        let t = p.begin(key, true).unwrap();
        assert!(p.update(key, UpdateKind::Ordinary));
        assert!(!p.finish(t, &[2], true));
        assert!(p.shown(key, true).is_none());
        let t2 = p.begin(key, true).unwrap();
        assert!(p.finish(t2, &[8], true));
        assert!(p.update(key, UpdateKind::Ordinary));
        assert!(p.shown(key, true).is_none());
    }

    #[test]
    fn scope_kind_and_late_results_are_distinct() {
        let key = k(1, -1_000_000_000_004, Kind::Channel);
        let other = k(2, key.peer, key.kind);
        let mut p = Pins::new(key);
        let t = p.begin(key, true).unwrap();
        assert!(!p.update(other, UpdateKind::Channel));
        assert!(!p.update(key, UpdateKind::Ordinary));
        assert!(p.finish(t, &[2], true));
        assert!(p.shown(other, true).is_none());
        let t2 = p.begin(key, true).unwrap();
        let mut fresh = Pins::new(key);
        fresh.begin(key, true).unwrap();
        assert!(!fresh.finish(t2, &[8], true));
    }

    #[test]
    fn malformed_and_oversize_never_partially_publish() {
        let key = k(1, -5, Kind::BasicGroup);
        let mut p = Pins::new(key);
        for ids in [vec![2, 2], vec![1, 0], vec![-1], (1..=129).collect()] {
            let t = p.begin(key, true).unwrap();
            assert!(!p.finish(t, &ids, true));
            assert!(p.shown(key, true).is_none());
            assert!(!p.finish(t, &[3], true));
        }
    }

    #[test]
    fn hidden_or_revoked_state_drops_old_ticket_and_result() {
        let key = k(1, 42, Kind::User);
        let mut p = Pins::new(key);
        let t = p.begin(key, true).unwrap();
        assert!(p.shown(key, false).is_none());
        assert!(!p.finish(t, &[9], true));
        let t = p.begin(key, true).unwrap();
        assert!(p.finish(t, &[3], true));
        assert!(p.shown(key, false).is_none());
        assert!(p.shown(key, true).is_none());
        assert!(p.begin(key, false).is_none());
    }

    #[test]
    fn invalid_scope_peer_kind_and_generation_rejected() {
        for (account, generation, peer, kind) in [
            (0, 1, 42, Kind::User),
            (101, 1, 42, Kind::User),
            (1, 0, 42, Kind::User),
            (1, 1, -1, Kind::User),
            (1, 1, 1, Kind::BasicGroup),
            (1, 1, -4, Kind::Channel),
            (1, 1, i64::MIN, Kind::Channel),
        ] {
            assert!(Key::new(account, generation, peer, kind).is_none());
        }
    }
}
