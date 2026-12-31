// SPDX-License-Identifier: GPL-3.0-or-later
//! Two independent, explicitly opened pinned-message bars. The worker owns
//! the ordered bounded pin lookup and current rights checks. Desktop keeps
//! only its admitted IDs; no preview, network request, read or mutation here.
use oblique_telegram::{Failure, MessageId, PeerId, Scope};
use std::collections::BTreeSet;
use std::sync::{
    Arc, Weak,
    atomic::{AtomicU64, Ordering},
};

const MAX_PINS: usize = 128;
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);
fn next_request() -> Option<u64> {
    NEXT_REQUEST
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pane {
    Primary,
    Secondary,
}
impl Pane {
    pub(crate) fn wire(self) -> u8 {
        match self {
            Self::Primary => 0,
            Self::Secondary => 1,
        }
    }
    pub(crate) fn from_wire(pane: u8) -> Option<Self> {
        match pane {
            0 => Some(Self::Primary),
            1 => Some(Self::Secondary),
            _ => None,
        }
    }
    fn index(self) -> usize {
        usize::from(self.wire())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Key {
    pub scope: Scope,
    pub pane: Pane,
    pub peer: PeerId,
    /// Local history epoch is a separate invalidation fence, never a worker
    /// request identity or a guess at pinned order.
    pub history_epoch: u64,
}

impl Key {
    fn valid(self) -> bool {
        (1..=100).contains(&self.scope.account.0)
            && self.scope.generation != 0
            && self.peer.0 != 0
            && self.peer.0 != i64::MIN
            && self.peer.0 != -1_000_000_000_000
    }
}

pub(crate) enum Demand {
    Read {
        key: Key,
        request: u64,
        ticket: Weak<()>,
    },
    Close {
        key: Key,
        request: u64,
        ticket: Weak<()>,
    },
    /// The caller must revalidate the row and scope again and open the
    /// passive read-only context. Never mark history read or unpin anything.
    Navigate {
        key: Key,
        request: u64,
        message: MessageId,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Loading,
    Unknown,
    NeedsRefresh,
    Ready,
    Failed,
}

pub(crate) struct Failed {
    pub scope: Scope,
    pub pane: u8,
    pub request: u64,
    pub peer: PeerId,
    pub error: Failure,
}

pub(crate) struct Reply {
    pub scope: Scope,
    pub pane: u8,
    pub request: u64,
    pub peer: PeerId,
    pub ids: Option<Vec<MessageId>>,
    pub complete: bool,
    pub needs_refresh: bool,
}

struct Snapshot {
    ids: Vec<MessageId>,
    complete: bool,
}

struct Active {
    key: Key,
    request: u64,
    lease: Option<Arc<()>>,
    phase: Phase,
    snapshot: Option<Snapshot>,
    rows: Vec<oblique_telegram::Message>,
    selected: usize,
    error: Option<Failure>,
    secondary_width: Option<f32>,
}

impl Active {
    fn stop_lease(&mut self) -> Option<Demand> {
        let lease = self.lease.take()?;
        Some(Demand::Close {
            key: self.key,
            request: next_request()?,
            ticket: Arc::downgrade(&lease),
        })
    }

    fn unknown(&mut self, phase: Phase, error: Option<Failure>) {
        self.snapshot = None;
        self.rows.clear();
        self.selected = 0;
        self.phase = phase;
        self.error = error;
    }

    fn matches(&self, scope: Scope, pane: Pane, request: u64, peer: PeerId) -> bool {
        self.key.scope == scope
            && self.key.pane == pane
            && self.key.peer == peer
            && self.request == request
            && self.lease.is_some()
    }
}

/// A borrowed, current view. IDs are inaccessible outside exact pane/scope
/// and current admitted history epoch. Selection does not trigger a fetch.
pub(crate) struct Shown<'a> {
    pub phase: Phase,
    pub ids: Option<&'a [MessageId]>,
    pub complete: bool,
    pub selected: usize,
    pub error: Option<Failure>,
}

#[derive(Default)]
pub(crate) struct Bars {
    panes: [Option<Active>; 2],
}

impl Bars {
    fn active(&self, key: Key) -> Option<&Active> {
        self.panes[key.pane.index()]
            .as_ref()
            .filter(|a| a.key == key)
    }
    fn active_mut(&mut self, key: Key) -> Option<&mut Active> {
        self.panes[key.pane.index()]
            .as_mut()
            .filter(|a| a.key == key)
    }

    pub(crate) fn is_open(&self, pane: Pane) -> bool {
        self.panes[pane.index()].is_some()
    }

    /// User explicitly opens the bar. No automatic first request from paint.
    /// A duplicate same-view opening cannot start a second request.
    pub(crate) fn open(&mut self, key: Key, admitted: bool) -> Vec<Demand> {
        if !key.valid() || !admitted {
            return self.close(key.pane).into_iter().collect();
        }
        if self.active(key).is_some() {
            return vec![];
        }
        self.begin(key)
    }

    /// User explicitly refreshes a still-current panel. Old lease drops
    /// before the new request. No timer/reconnect/pin update invokes this.
    pub(crate) fn refresh(&mut self, key: Key, admitted: bool) -> Vec<Demand> {
        if !key.valid() || !admitted {
            return self.close(key.pane).into_iter().collect();
        }
        if self.active(key).is_none_or(|a| a.phase == Phase::Loading) {
            return vec![];
        }
        self.begin(key)
    }

    fn begin(&mut self, key: Key) -> Vec<Demand> {
        let mut commands = Vec::with_capacity(2);
        commands.extend(self.close(key.pane));
        let Some(request) = next_request() else {
            return commands;
        };
        let lease = Arc::new(());
        let ticket = Arc::downgrade(&lease);
        self.panes[key.pane.index()] = Some(Active {
            key,
            request,
            lease: Some(lease),
            phase: Phase::Loading,
            snapshot: None,
            rows: Vec::new(),
            selected: 0,
            error: None,
            secondary_width: None,
        });
        commands.push(Demand::Read {
            key,
            request,
            ticket,
        });
        commands
    }

    /// The secondary bar was actually opened at this viewport width. A
    /// resize before the next layout revokes rather than guessing split visibility.
    pub(crate) fn note_width(&mut self, key: Key, width: f32) {
        if key.pane == Pane::Secondary
            && width.is_finite()
            && width > 0.0
            && let Some(a) = self.active_mut(key)
        {
            a.secondary_width = Some(width);
        }
    }

    pub(crate) fn reconcile_width(&mut self, width: f32) -> Option<Demand> {
        let invalid = self.panes[Pane::Secondary.index()]
            .as_ref()
            .is_some_and(|a| {
                a.secondary_width
                    .is_none_or(|old| !width.is_finite() || (old - width).abs() > 0.5)
            });
        if invalid {
            self.close(Pane::Secondary)
        } else {
            None
        }
    }

    pub(crate) fn rows(
        &mut self,
        scope: Scope,
        pane: u8,
        request: u64,
        peer: PeerId,
        rows: Vec<oblique_telegram::Message>,
    ) {
        if let Some(pane) = Pane::from_wire(pane)
            && let Some(a) = self.panes[pane.index()].as_mut()
            && a.matches(scope, pane, request, peer)
        {
            a.rows = rows;
        }
    }

    pub(crate) fn row(&self, key: Key, id: MessageId) -> Option<&oblique_telegram::Message> {
        self.active(key)?.rows.iter().find(|row| row.id == id)
    }

    pub(crate) fn contains(&self, scope: Scope, peer: PeerId, message: MessageId) -> bool {
        self.panes.iter().flatten().any(|a| {
            a.key.scope == scope
                && a.key.peer == peer
                && a.snapshot
                    .as_ref()
                    .is_some_and(|s| s.ids.contains(&message))
        })
    }

    pub(crate) fn close(&mut self, pane: Pane) -> Option<Demand> {
        self.panes[pane.index()]
            .take()
            .and_then(|mut a| a.stop_lease())
    }

    /// Call on every scope/route/privacy change, even if the bar is not
    /// rendered. Inappropriate key/hidden pane destroys its lease and IDs.
    /// The App must invoke this at sticky raw focus/lock/hide transitions
    /// before poll, not merely compare final UI state.
    pub(crate) fn reconcile(&mut self, current: [Option<Key>; 2]) -> Vec<Demand> {
        let mut result = Vec::new();
        for pane in [Pane::Primary, Pane::Secondary] {
            let slot = pane.index();
            if self.panes[slot]
                .as_ref()
                .is_some_and(|a| current[slot] != Some(a.key) || !a.key.valid())
            {
                result.extend(self.close(pane));
            }
        }
        result
    }

    pub(crate) fn close_all(&mut self) -> Vec<Demand> {
        self.reconcile([None, None])
    }

    /// Local history reset/deletion/rights transition invalidates the entire
    /// snapshot, never derives a new order from IDs in an update. Old lease
    /// drops so a late answer cannot resurrect content; refresh is explicit.
    pub(crate) fn invalidate(&mut self, scope: Scope, peer: Option<PeerId>) -> Vec<Demand> {
        let mut commands = Vec::new();
        for a in self.panes.iter_mut().flatten() {
            if a.key.scope == scope && peer.is_none_or(|peer| peer == a.key.peer) {
                commands.extend(a.stop_lease());
                a.unknown(Phase::NeedsRefresh, None);
            }
        }
        commands
    }

    /// Account-wide deletion IDs apply only to users/basic groups, never
    /// channel-local message IDs. Pending reads in the affected namespace
    /// are conservatively invalidated; unrelated known snapshots stay intact.
    pub(crate) fn deleted(
        &mut self,
        scope: Scope,
        peer: Option<PeerId>,
        ids: &[MessageId],
    ) -> Vec<Demand> {
        let mut commands = Vec::new();
        for a in self.panes.iter_mut().flatten() {
            let matches = peer.map_or(a.key.peer.0 > -1_000_000_000_000, |peer| peer == a.key.peer);
            // Second trial: what the worker reads after a deletion is newer.
            let affected = a
                .snapshot
                .as_ref()
                .is_some_and(|s| s.ids.iter().any(|id| ids.contains(id)));
            if a.key.scope == scope && matches && affected && !ids.is_empty() {
                commands.extend(a.stop_lease());
                a.unknown(Phase::NeedsRefresh, None);
            }
        }
        commands
    }

    /// Authenticated worker snapshot. Some(empty,true) is authoritative empty;
    /// Some(empty,false) is incomplete. None is unknown/invalidation, never
    /// absence. A same-request invalidation wins over a late concrete reply.
    /// Invalid/malformed data discards old snapshot and lease, atomically.
    pub(crate) fn reply(&mut self, current: Option<Key>, reply: Reply) -> Option<Demand> {
        let pane = Pane::from_wire(reply.pane)?;
        let a = self.panes[pane.index()].as_mut()?;
        if !a.matches(reply.scope, pane, reply.request, reply.peer) {
            return None;
        }
        if current != Some(a.key) {
            return self.close(pane);
        }
        if reply.needs_refresh {
            // A certified transient failure can carry the prior admitted
            // IDs with complete=false. Never render them as current; discard
            // them here and preserve the subsequent exact PinsFailed error.
            let malformed = reply.complete
                || reply.ids.as_ref().is_some_and(|ids| {
                    let mut unique = BTreeSet::new();
                    ids.len() > MAX_PINS || ids.iter().any(|id| id.0 <= 0 || !unique.insert(id.0))
                });
            if malformed {
                a.unknown(Phase::Failed, Some(Failure::Protocol));
            } else {
                a.unknown(Phase::NeedsRefresh, None);
            }
            return a.stop_lease();
        }
        let Some(ids) = reply.ids else {
            let phase = if reply.complete {
                Phase::Failed
            } else {
                Phase::Unknown
            };
            a.unknown(phase, reply.complete.then_some(Failure::Protocol));
            return a.stop_lease();
        };
        if a.phase != Phase::Loading {
            // Exact repeat is harmless. A different same-request concrete
            // snapshot is not the worker's invalidation contract; fail closed.
            if a.snapshot
                .as_ref()
                .is_some_and(|s| s.ids == ids && s.complete == reply.complete)
            {
                return None;
            }
            a.unknown(Phase::Failed, Some(Failure::Protocol));
            return a.stop_lease();
        }
        let mut unique = BTreeSet::new();
        if ids.len() > MAX_PINS || ids.iter().any(|id| id.0 <= 0 || !unique.insert(id.0)) {
            a.unknown(Phase::Failed, Some(Failure::Protocol));
            return a.stop_lease();
        }
        a.snapshot = Some(Snapshot {
            ids,
            complete: reply.complete,
        });
        a.phase = Phase::Ready;
        a.selected = 0;
        a.error = None;
        None
    }

    /// Exact worker failure; no automatic retry. The failed lease is dropped.
    pub(crate) fn failed(&mut self, current: Option<Key>, event: Failed) -> Option<Demand> {
        let Failed {
            scope,
            pane,
            request,
            peer,
            error,
        } = event;
        let pane = Pane::from_wire(pane)?;
        let a = self.panes[pane.index()].as_mut()?;
        let exact = a.key.scope == scope
            && a.key.pane == pane
            && a.key.peer == peer
            && a.request == request;
        if !exact || (a.lease.is_none() && !matches!(a.phase, Phase::Unknown | Phase::NeedsRefresh))
        {
            return None;
        }
        if current != Some(a.key) {
            return self.close(pane);
        }
        a.unknown(Phase::Failed, Some(error));
        a.stop_lease()
    }

    pub(crate) fn shown(&self, current: Key, admitted: bool) -> Option<Shown<'_>> {
        if !admitted {
            return None;
        }
        let a = self.active(current)?;
        Some(Shown {
            phase: a.phase,
            ids: a.snapshot.as_ref().map(|s| s.ids.as_slice()),
            complete: a.snapshot.as_ref().is_some_and(|s| s.complete),
            selected: a.selected,
            error: a.error,
        })
    }

    pub(crate) fn select(&mut self, current: Key, admitted: bool, index: usize) -> bool {
        if !admitted {
            return false;
        }
        let Some(a) = self.active_mut(current) else {
            return false;
        };
        if a.snapshot.as_ref().is_none_or(|s| index >= s.ids.len()) {
            return false;
        }
        a.selected = index;
        true
    }

    /// Only current selected admitted pin; the supplied local policy must
    /// know the actual readable row. A neutral unavailable placeholder never
    /// produces a navigation demand.
    pub(crate) fn navigate(
        &self,
        current: Key,
        admitted: bool,
        readable: impl FnOnce(MessageId) -> bool,
    ) -> Option<Demand> {
        if !admitted {
            return None;
        }
        let a = self.active(current)?;
        let id = *a.snapshot.as_ref()?.ids.get(a.selected)?;
        (a.lease.is_some() && readable(id)).then_some(Demand::Navigate {
            key: current,
            request: a.request,
            message: id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::AccountId;
    fn key(pane: Pane, generation: u64, peer: i64) -> Key {
        Key {
            scope: Scope {
                account: AccountId(1),
                generation,
            },
            pane,
            peer: PeerId(peer),
            history_epoch: 0,
        }
    }
    fn request(bars: &mut Bars, key: Key) -> (u64, Weak<()>) {
        let commands = bars.open(key, true);
        let [
            Demand::Read {
                request, ticket, ..
            },
        ] = commands.as_slice()
        else {
            panic!("no read")
        };
        (*request, ticket.clone())
    }
    fn reply(
        key: Key,
        request: u64,
        ids: Option<Vec<i32>>,
        complete: bool,
        needs_refresh: bool,
    ) -> Reply {
        Reply {
            scope: key.scope,
            pane: key.pane.wire(),
            request,
            peer: key.peer,
            ids: ids.map(|v| v.into_iter().map(MessageId).collect()),
            complete,
            needs_refresh,
        }
    }
    #[test]
    fn unknown_empty_partial_and_server_order_are_distinct() {
        let k = key(Pane::Primary, 1, 7);
        let mut bars = Bars::default();
        let (r, _) = request(&mut bars, k);
        assert!(bars.shown(k, true).unwrap().ids.is_none());
        assert!(bars.open(k, true).is_empty());
        assert!(
            bars.reply(Some(k), reply(k, r, Some(vec![]), true, false))
                .is_none()
        );
        let shown = bars.shown(k, true).unwrap();
        assert_eq!(shown.ids, Some(&[][..]));
        assert!(shown.complete);
        let changes = bars.refresh(k, true);
        let [
            Demand::Close { request: close, .. },
            Demand::Read { request, .. },
        ] = changes.as_slice()
        else {
            panic!("no refresh")
        };
        assert!(*close > r && *request > *close);
        let _ = bars.reply(
            Some(k),
            reply(k, *request, Some(vec![9, 3, 7]), false, false),
        );
        let shown = bars.shown(k, true).unwrap();
        assert_eq!(
            shown.ids.unwrap(),
            &[MessageId(9), MessageId(3), MessageId(7)]
        );
        assert!(!shown.complete);
        assert!(bars.select(k, true, 1));
        assert!(bars.navigate(k, true, |_| false).is_none());
        assert!(matches!(
            bars.navigate(k, true, |id| id == MessageId(3)),
            Some(Demand::Navigate {
                message: MessageId(3),
                ..
            })
        ));
    }
    #[test]
    fn two_panes_and_sticky_revocation_are_exact() {
        let a = key(Pane::Primary, 1, 7);
        let b = key(Pane::Secondary, 1, 9);
        let mut bars = Bars::default();
        let (ra, wa) = request(&mut bars, a);
        let (rb, wb) = request(&mut bars, b);
        let _ = bars.reply(Some(a), reply(a, ra, Some(vec![1]), true, false));
        let _ = bars.reply(Some(b), reply(b, rb, Some(vec![2]), true, false));
        assert_eq!(bars.reconcile([Some(a), None]).len(), 1);
        assert_eq!(wb.strong_count(), 0);
        assert_eq!(wa.strong_count(), 1);
        assert!(bars.shown(b, true).is_none());
        assert!(
            bars.reply(Some(b), reply(b, rb, Some(vec![3]), true, false))
                .is_none()
        );
        assert_eq!(bars.close_all().len(), 1);
        assert_eq!(wa.strong_count(), 0);
        assert!(bars.shown(a, true).is_none());
    }
    #[test]
    fn secondary_resize_revokes_only_secondary_lease() {
        let a = key(Pane::Primary, 1, 7);
        let b = key(Pane::Secondary, 1, 9);
        let mut bars = Bars::default();
        let (_, wa) = request(&mut bars, a);
        let (_, wb) = request(&mut bars, b);
        bars.note_width(b, 1250.0);
        assert!(bars.reconcile_width(1250.5).is_none());
        assert!(bars.reconcile_width(1249.0).is_some());
        assert_eq!(wb.strong_count(), 0);
        assert_eq!(wa.strong_count(), 1);
    }

    #[test]
    fn invalidation_blocks_late_reply_and_refresh_is_explicit() {
        let k = key(Pane::Primary, 1, 7);
        let mut bars = Bars::default();
        let (r, w) = request(&mut bars, k);
        assert!(matches!(
            bars.reply(Some(k), reply(k, r, None, false, true)),
            Some(Demand::Close { .. })
        ));
        assert_eq!(w.strong_count(), 0);
        assert!(bars.shown(k, true).unwrap().phase == Phase::NeedsRefresh);
        assert!(
            bars.reply(Some(k), reply(k, r, Some(vec![9]), true, false))
                .is_none()
        );
        assert!(bars.shown(k, true).unwrap().ids.is_none());
        assert_eq!(bars.refresh(k, true).len(), 1);
    }
    #[test]
    fn transient_prior_ids_are_withheld_but_exact_failure_is_preserved() {
        let k = key(Pane::Primary, 1, 7);
        let mut bars = Bars::default();
        let (r, w) = request(&mut bars, k);
        assert!(
            bars.reply(Some(k), reply(k, r, Some(vec![9]), false, true))
                .is_some()
        );
        assert_eq!(w.strong_count(), 0);
        let shown = bars.shown(k, true).unwrap();
        assert!(shown.phase == Phase::NeedsRefresh && shown.ids.is_none());
        assert!(
            bars.failed(
                Some(k),
                Failed {
                    scope: k.scope,
                    pane: k.pane.wire(),
                    request: r,
                    peer: k.peer,
                    error: Failure::Timeout
                }
            )
            .is_none()
        );
        let shown = bars.shown(k, true).unwrap();
        assert!(
            shown.phase == Phase::Failed
                && shown.ids.is_none()
                && shown.error == Some(Failure::Timeout)
        );
        assert_eq!(bars.refresh(k, true).len(), 1);
    }

    #[test]
    fn malformed_or_wrong_scope_fails_closed() {
        let k = key(Pane::Primary, 1, 7);
        let mut bars = Bars::default();
        let (r, w) = request(&mut bars, k);
        assert!(
            bars.reply(
                Some(k),
                reply(key(Pane::Primary, 2, 7), r, Some(vec![8]), true, false)
            )
            .is_none()
        );
        assert!(bars.shown(k, true).unwrap().phase == Phase::Loading);
        assert!(
            bars.reply(Some(k), reply(k, r, Some(vec![8, 8]), true, false))
                .is_some()
        );
        assert_eq!(w.strong_count(), 0);
        assert!(bars.shown(k, true).unwrap().ids.is_none());
        assert!(bars.shown(k, true).unwrap().phase == Phase::Failed);
    }
    #[test]
    fn deletion_and_epoch_changes_revoke_without_mutating_order() {
        let k = key(Pane::Primary, 1, 7);
        let mut bars = Bars::default();
        let (r, w) = request(&mut bars, k);
        let _ = bars.reply(Some(k), reply(k, r, Some(vec![10, 5]), true, false));
        assert_eq!(bars.invalidate(k.scope, Some(k.peer)).len(), 1);
        assert_eq!(w.strong_count(), 0);
        assert!(bars.shown(k, true).unwrap().ids.is_none());
        let changed = Key {
            history_epoch: 1,
            ..k
        };
        assert!(bars.reconcile([Some(changed), None]).is_empty());
        assert!(!bars.is_open(Pane::Primary));
    }
}
