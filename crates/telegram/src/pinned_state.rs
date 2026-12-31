// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-PIN-BAR-01. Read-only bounded pinned-message projection.
//!
//! The adapter must admit a current, ordinary readable peer; use the existing
//! ordered TL recovery path for updatePinnedMessages/updatePinnedChannelMessages;
//! and ordered deletion updates. Cancel stale searches while retaining only
//! still-admitted known IDs. Never publish an unverified new pin. Requery on
//! an explicit visible-panel request; a transient RPC failure retains known
//! admitted IDs, but marks the snapshot for refresh. On logout, loss of rights,
//! changed protection policy, HistoryReset, route change or stale/hidden view,
//! revoke before further use. Adapters must revoke on newly known restrictions
//! and recheck current admission before presentation.
//! No RPC, text, media or persistent content is retained by this module.

use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicU64, Ordering},
};

pub const MAX_PINS: usize = 128;
const MAX_UPDATE_IDS: usize = 10_000;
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Delta {
    Pin,
    Unpin,
    Delete,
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
    needs_refresh: bool,
}

impl Pins {
    pub fn new(key: Key) -> Self {
        Self {
            key,
            pending: None,
            snapshot: None,
            needs_refresh: true,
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
        // A refresh is not a revocation. Keep previously admitted IDs until
        // a fresh result, a known removal/restriction, or a rights loss.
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
        self.needs_refresh = true;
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
        self.needs_refresh = false;
        true
    }

    /// The matching request failed transiently (e.g. timeout/flood wait).
    /// Caller confirms current rights and protection policy before using this.
    /// A malformed/contradictory response instead requires revoke().
    #[cfg(test)]
    pub fn fail(&mut self, ticket: Ticket) -> bool {
        if self.pending != Some(ticket) {
            return false;
        }
        self.pending = None;
        self.needs_refresh = true;
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.complete = false;
        }
        true
    }

    pub fn needs_refresh(&self) -> bool {
        self.needs_refresh
    }

    fn matches_kind(&self, current: Key, kind: UpdateKind) -> bool {
        current == self.key
            && matches!(
                (self.key.kind, kind),
                (Kind::User | Kind::BasicGroup, UpdateKind::Ordinary)
                    | (Kind::Channel, UpdateKind::Channel)
            )
    }

    /// Apply only an ordered TL event from the same authenticated scope.
    /// Pin events cancel stale searches but do not add unverified IDs or
    /// derive local ordering. Unpin and delete remove exactly the known IDs.
    /// Ordinary deletion events carry no peer: the authenticated worker
    /// supplies its current same-account/generation ordinary scope; their
    /// message IDs are account-wide, never channel IDs.
    pub fn apply_delta(
        &mut self,
        current: Key,
        kind: UpdateKind,
        delta: Delta,
        ids: &[i32],
    ) -> bool {
        if !self.matches_kind(current, kind) {
            return false;
        }
        let mut unique = BTreeSet::new();
        if ids.is_empty()
            || ids.len() > MAX_UPDATE_IDS
            || ids.iter().any(|&id| id <= 0 || !unique.insert(id))
        {
            self.revoke();
            return false;
        }
        // A well-formed ordinary deletion unrelated to every shown ID is
        // not an invalidation of this panel. An unknown new pin still is.
        if delta != Delta::Pin
            && self.pending.is_none()
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| !s.ids.iter().any(|id| unique.contains(id)))
        {
            return true;
        }
        self.pending = None;
        self.needs_refresh = true;
        if let Some(snapshot) = &mut self.snapshot {
            if delta != Delta::Pin {
                snapshot.ids.retain(|id| !unique.contains(id));
            }
            // No claim of completeness or updated order until a fresh scan.
            snapshot.complete = false;
        }
        true
    }

    /// New restricted/hidden rows discovered during a valid refresh must
    /// disappear immediately rather than survive until final pagination.
    /// Ticket matching prevents a late page from redacting a newer snapshot.
    fn redact_pending(&mut self, ticket: Ticket, ids: &BTreeSet<i32>) {
        if self.pending == Some(ticket)
            && let Some(snapshot) = &mut self.snapshot
        {
            let previous = snapshot.ids.len();
            snapshot.ids.retain(|id| !ids.contains(id));
            if snapshot.ids.len() != previous {
                snapshot.complete = false;
                self.needs_refresh = true;
            }
        }
    }

    /// The adapter must validate the update's peer and TL kind. A matching
    /// update invalidates even a currently pending request; a new request
    /// receives a fresh process-unique ticket, so late results cannot revive it.
    #[cfg(test)]
    pub fn update(&mut self, current: Key, kind: UpdateKind) -> bool {
        if !self.matches_kind(current, kind) {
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
        self.needs_refresh = true;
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
    #[test]
    fn refresh_failure_preserves_admitted_snapshot_and_rejects_late_pages() {
        let key = k(1, 42, Kind::User);
        let mut p = Pins::new(key);
        let first = p.begin(key, true).unwrap();
        assert!(p.finish(first, &[9, 3], true));
        assert!(!p.needs_refresh());
        let next = p.begin(key, true).unwrap();
        assert_eq!(p.shown(key, true).unwrap().ids(), &[9, 3]);
        assert!(p.fail(next));
        assert!(p.needs_refresh());
        assert!(!p.finish(next, &[7], true));
        assert_eq!(p.shown(key, true).unwrap().ids(), &[9, 3]);
        let newest = p.begin(key, true).unwrap();
        assert!(!p.fail(next));
        assert!(p.finish(newest, &[7], true));
        assert!(!p.needs_refresh());
    }

    #[test]
    fn ordered_unpin_delete_and_pin_preserve_only_known_ids() {
        let key = k(1, 42, Kind::User);
        let mut p = Pins::new(key);
        let t = p.begin(key, true).unwrap();
        assert!(p.finish(t, &[9, 5, 3], true));
        let old = p.begin(key, true).unwrap();
        assert!(p.apply_delta(key, UpdateKind::Ordinary, Delta::Delete, &[5]));
        assert!(!p.finish(old, &[9, 5, 3], true));
        assert_eq!(p.shown(key, true).unwrap().ids(), &[9, 3]);
        assert!(p.apply_delta(key, UpdateKind::Ordinary, Delta::Unpin, &[9]));
        assert!(p.apply_delta(key, UpdateKind::Ordinary, Delta::Pin, &[7]));
        let snapshot = p.shown(key, true).unwrap();
        assert_eq!(snapshot.ids(), &[3]);
        assert!(!snapshot.complete());
        assert!(p.needs_refresh());
        let t = p.begin(key, true).unwrap();
        assert!(p.finish(t, &[7, 3], true));
        assert_eq!(p.shown(key, true).unwrap().ids(), &[7, 3]);
    }

    #[test]
    fn scope_kind_and_invalid_delta_fail_closed() {
        let key = k(1, -1_000_000_000_004, Kind::Channel);
        let other = k(2, key.peer, key.kind);
        let mut p = Pins::new(key);
        let t = p.begin(key, true).unwrap();
        assert!(p.finish(t, &[9], true));
        assert!(!p.apply_delta(other, UpdateKind::Channel, Delta::Delete, &[9]));
        assert!(!p.apply_delta(key, UpdateKind::Ordinary, Delta::Delete, &[9]));
        assert_eq!(p.shown(key, true).unwrap().ids(), &[9]);
        let old = p.begin(key, true).unwrap();
        assert!(!p.apply_delta(key, UpdateKind::Channel, Delta::Unpin, &[9, 9]));
        assert!(!p.finish(old, &[9], true));
        assert!(p.shown(key, true).is_none());
    }

    #[test]
    fn newly_restricted_row_is_redacted_before_refresh_finishes() {
        let key = k(1, 42, Kind::User);
        let mut p = Pins::new(key);
        let t = p.begin(key, true).unwrap();
        assert!(p.finish(t, &[9, 3], true));
        let refresh = p.begin(key, true).unwrap();
        p.redact_pending(t, &BTreeSet::from([9]));
        assert_eq!(p.shown(key, true).unwrap().ids(), &[9, 3]);
        p.redact_pending(refresh, &BTreeSet::from([3]));
        assert_eq!(p.shown(key, true).unwrap().ids(), &[9]);
        assert!(p.fail(refresh));
        assert_eq!(p.shown(key, true).unwrap().ids(), &[9]);
    }
}

pub(crate) mod actor;
pub(crate) mod wire;
