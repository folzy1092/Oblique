// SPDX-License-Identifier: GPL-3.0-or-later
//! Two independently leased pinned-message bars. The worker owns
//! the bounded pin order and privacy-checked preview. Desktop never keeps
//! a preview outside the exact visible pane/scope or mutates a pin.
use oblique_telegram::{Failure, MessageId, PeerId, PinPreview, Scope};
use std::collections::BTreeSet;
use std::sync::{
    Arc, Weak,
    atomic::{AtomicU64, Ordering},
};

const MAX_PINS: usize = 128;
const MAX_PREVIEW_BYTES: usize = 640;
const MAX_PENDING_CHANGES: usize = 512;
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
    fn same_chat(self, other: Self) -> bool {
        self.scope == other.scope && self.pane == other.pane && self.peer == other.peer
    }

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
    pub rows: Vec<PinPreview>,
    pub complete: bool,
    pub needs_refresh: bool,
    pub deferred: bool,
}

struct Snapshot {
    ids: Vec<MessageId>,
    rows: Vec<PinPreview>,
    complete: bool,
}

struct Active {
    key: Key,
    request: u64,
    lease: Option<Arc<()>>,
    phase: Phase,
    snapshot: Option<Snapshot>,
    selected: usize,
    error: Option<Failure>,
    secondary_width: Option<f32>,
    manual: bool,
    deferred: bool,
    deleted: BTreeSet<i32>,
    changed: BTreeSet<i32>,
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
        self.manual |= self.deferred || self.snapshot.as_ref().is_some_and(|s| !s.ids.is_empty());
        self.deferred = false;
        self.snapshot = None;
        self.deleted.clear();
        self.changed.clear();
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
    dismissed: [Option<Key>; 2],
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

    /// One automatic read for a newly visible, authorized pane. A user's
    /// close is respected until that pane's logical key changes.
    pub(crate) fn auto_open(&mut self, key: Key, admitted: bool) -> Vec<Demand> {
        if !key.valid() || !admitted {
            return self.close(key.pane).into_iter().collect();
        }
        let slot = key.pane.index();
        if self.dismissed[slot].is_some_and(|old| !old.same_chat(key)) {
            self.dismissed[slot] = None;
        }
        if self.dismissed[slot].is_some_and(|old| old.same_chat(key)) || self.active(key).is_some()
        {
            return vec![];
        }
        self.begin(key, false)
    }

    /// The toolbar can explicitly reveal an empty/loading/failed automatic
    /// result or open a dismissed panel, without duplicating an active read.
    pub(crate) fn open(&mut self, key: Key, admitted: bool) -> Vec<Demand> {
        if !key.valid() || !admitted {
            return self.close(key.pane).into_iter().collect();
        }
        self.dismissed[key.pane.index()] = None;
        if let Some(active) = self.active_mut(key) {
            active.manual = true;
            return vec![];
        }
        self.begin(key, true)
    }

    pub(crate) fn panel_visible(&self, key: Key) -> bool {
        self.active(key).is_some_and(|a| {
            a.manual || a.deferred || a.snapshot.as_ref().is_some_and(|s| !s.ids.is_empty())
        })
    }

    pub(crate) fn dismiss(&mut self, key: Key) -> Option<Demand> {
        self.dismissed[key.pane.index()] = Some(key);
        self.close(key.pane)
    }

    /// Explicit refresh only: a previously admitted preview is not a new
    /// rights proof. Drop the old lease before the replacement read.
    pub(crate) fn refresh(&mut self, key: Key, admitted: bool) -> Vec<Demand> {
        if !key.valid() || !admitted {
            return self.close(key.pane).into_iter().collect();
        }
        if self.active(key).is_none_or(|a| a.phase == Phase::Loading) {
            return vec![];
        }
        self.begin(key, true)
    }

    fn begin(&mut self, key: Key, manual: bool) -> Vec<Demand> {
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
            selected: 0,
            error: None,
            secondary_width: None,
            manual,
            deferred: false,
            deleted: BTreeSet::new(),
            changed: BTreeSet::new(),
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
            if let Some(key) = current[slot]
                && self.dismissed[slot].is_some_and(|dismissed| !dismissed.same_chat(key))
            {
                self.dismissed[slot] = None;
            }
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

    /// Exact row changes remove cached text, not the other pins. During a
    /// pending response, remember bounded identities so old text cannot win.
    pub(crate) fn changed(&mut self, scope: Scope, peer: PeerId, id: MessageId) -> Vec<Demand> {
        let mut commands = Vec::new();
        for a in self.panes.iter_mut().flatten() {
            if a.key.scope != scope || a.key.peer != peer || id.0 <= 0 {
                continue;
            }
            if a.phase == Phase::Loading || a.snapshot.as_ref().is_some_and(|s| s.ids.contains(&id))
            {
                a.changed.insert(id.0);
                if a.changed.len() > MAX_PENDING_CHANGES {
                    commands.extend(a.stop_lease());
                    a.unknown(Phase::NeedsRefresh, None);
                }
            }
            if let Some(snapshot) = &mut a.snapshot {
                snapshot.rows.retain(|row| row.id != id);
            }
        }
        commands
    }

    /// Account-wide deletion IDs apply only to users/basic groups. Unrelated
    /// deletions cannot cancel an in-flight lookup; known hits are removed
    /// immediately and tombstones fence a racing reply.
    pub(crate) fn deleted(
        &mut self,
        scope: Scope,
        peer: Option<PeerId>,
        ids: &[MessageId],
    ) -> Vec<Demand> {
        let mut commands = Vec::new();
        for a in self.panes.iter_mut().flatten() {
            let matches = peer.map_or(a.key.peer.0 > -1_000_000_000_000, |peer| peer == a.key.peer);
            if a.key.scope != scope || !matches || ids.is_empty() {
                continue;
            }
            if a.phase == Phase::Loading
                || a.snapshot
                    .as_ref()
                    .is_some_and(|s| s.ids.iter().any(|id| ids.contains(id)))
            {
                for id in ids {
                    if id.0 <= 0
                        || (a.phase != Phase::Loading
                            && !a.snapshot.as_ref().is_some_and(|s| s.ids.contains(id)))
                    {
                        continue;
                    }
                    a.deleted.insert(id.0);
                    if a.deleted.len() > MAX_PENDING_CHANGES {
                        commands.extend(a.stop_lease());
                        a.unknown(Phase::NeedsRefresh, None);
                        break;
                    }
                }
            }
            if let Some(snapshot) = &mut a.snapshot {
                let chosen = snapshot.ids.get(a.selected).copied();
                snapshot.ids.retain(|id| !ids.contains(id));
                snapshot.rows.retain(|row| !ids.contains(&row.id));
                a.selected = chosen
                    .and_then(|id| snapshot.ids.iter().position(|old| *old == id))
                    .unwrap_or_else(|| a.selected.min(snapshot.ids.len().saturating_sub(1)));
            }
        }
        commands
    }

    /// An atomic positive snapshot is worker-certified even if incomplete.
    /// No IDs means unknown rights/order, so discard all cached material.
    /// Later same-request events can only remove current pins (never resurrect).
    pub(crate) fn reply(&mut self, current: Option<Key>, mut reply: Reply) -> Option<Demand> {
        let pane = Pane::from_wire(reply.pane)?;
        let a = self.panes[pane.index()].as_mut()?;
        if !a.matches(reply.scope, pane, reply.request, reply.peer) {
            return None;
        }
        if current != Some(a.key) {
            return self.close(pane);
        }
        // The worker alone knows whether a bounded retry for this exact
        // lease is queued. Unknown data is never a preview authorization.
        if reply.deferred {
            if reply.ids.is_some()
                || !reply.rows.is_empty()
                || reply.complete
                || !reply.needs_refresh
            {
                a.unknown(Phase::Failed, Some(Failure::Protocol));
                return a.stop_lease();
            }
            a.snapshot = None;
            a.selected = 0;
            a.error = None;
            a.phase = Phase::Loading;
            a.deferred = true;
            return None;
        }
        let Some(mut ids) = reply.ids.take() else {
            let malformed = reply.complete || !reply.rows.is_empty();
            let phase = if malformed {
                Phase::Failed
            } else if reply.needs_refresh {
                Phase::NeedsRefresh
            } else {
                Phase::Unknown
            };
            a.unknown(phase, malformed.then_some(Failure::Protocol));
            return a.stop_lease();
        };
        let mut unique = BTreeSet::new();
        let mut row_ids = BTreeSet::new();
        if (reply.complete && reply.needs_refresh)
            || ids.len() > MAX_PINS
            || ids.iter().any(|id| id.0 <= 0 || !unique.insert(id.0))
            || reply.rows.len() > ids.len()
            || reply.rows.iter().any(|row| {
                !unique.contains(&row.id.0)
                    || !row_ids.insert(row.id.0)
                    || row.text.len() > MAX_PREVIEW_BYTES
                    || row.text.chars().any(|ch| {
                        ch.is_control()
                            || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                    })
            })
        {
            a.unknown(Phase::Failed, Some(Failure::Protocol));
            return a.stop_lease();
        }
        ids.retain(|id| !a.deleted.contains(&id.0));
        reply
            .rows
            .retain(|row| ids.contains(&row.id) && !a.changed.contains(&row.id.0));
        let chosen = a
            .snapshot
            .as_ref()
            .and_then(|s| s.ids.get(a.selected))
            .copied();
        if a.phase != Phase::Loading {
            let Some(previous) = &a.snapshot else {
                a.unknown(Phase::Failed, Some(Failure::Protocol));
                return a.stop_lease();
            };
            // A typed delta may remove pins, but a replay may not add one
            // that has already gone or reshuffle the existing order.
            let mut remaining = previous.ids.iter();
            if !ids.iter().all(|id| remaining.by_ref().any(|old| old == id)) {
                a.unknown(Phase::Failed, Some(Failure::Protocol));
                return a.stop_lease();
            }
            // A changed row's older preview must never reappear.
            reply.rows.retain(|row| {
                previous
                    .rows
                    .iter()
                    .any(|old| old.id == row.id && old.text == row.text)
            });
        }
        let count = ids.len();
        a.selected = chosen
            .and_then(|id| ids.iter().position(|old| *old == id))
            .unwrap_or_else(|| a.selected.min(count.saturating_sub(1)));
        a.snapshot = Some(Snapshot {
            ids,
            rows: reply.rows,
            complete: reply.complete && !reply.needs_refresh,
        });
        a.deferred = false;
        a.phase = if reply.needs_refresh {
            Phase::NeedsRefresh
        } else {
            Phase::Ready
        };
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

    pub(crate) fn preview(&self, current: Key, id: MessageId) -> Option<&str> {
        let active = self.active(current)?;
        active.lease.as_ref()?;
        active
            .snapshot
            .as_ref()?
            .rows
            .iter()
            .find(|row| row.id == id)
            .map(|row| row.text.as_str())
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
            rows: vec![],
            complete,
            needs_refresh,
            deferred: false,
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
    fn certified_partial_is_visible_but_failure_revokes_all_content() {
        let k = key(Pane::Primary, 1, 7);
        let mut bars = Bars::default();
        let (r, w) = request(&mut bars, k);
        let mut positive = reply(k, r, Some(vec![9]), false, true);
        positive.rows.push(PinPreview {
            id: MessageId(9),
            text: "safe preview".into(),
        });
        assert!(bars.reply(Some(k), positive).is_none());
        assert_eq!(bars.preview(k, MessageId(9)), Some("safe preview"));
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
            .is_some()
        );
        assert_eq!(w.strong_count(), 0);
        let shown = bars.shown(k, true).unwrap();
        assert!(
            shown.phase == Phase::Failed
                && shown.ids.is_none()
                && shown.error == Some(Failure::Timeout)
        );
        assert!(bars.preview(k, MessageId(9)).is_none());
        assert!(bars.navigate(k, true, |_| true).is_none());
        assert!(bars.panel_visible(k));
    }

    #[test]
    fn exact_deferred_retry_keeps_neutral_shell_and_drops_text_until_new_proof() {
        let k = key(Pane::Primary, 1, 7);
        let mut bars = Bars::default();
        let (r, w) = request(&mut bars, k);
        let mut found = reply(k, r, Some(vec![9]), true, false);
        found.rows.push(PinPreview {
            id: MessageId(9),
            text: "old".into(),
        });
        let _ = bars.reply(Some(k), found);
        let mut pending = reply(k, r, None, false, true);
        pending.deferred = true;
        assert!(bars.reply(Some(k), pending).is_none());
        assert_eq!(w.strong_count(), 1);
        assert!(bars.panel_visible(k));
        assert!(bars.shown(k, true).unwrap().ids.is_none());
        assert!(bars.preview(k, MessageId(9)).is_none());
        assert!(bars.navigate(k, true, |_| true).is_none());
        let mut fresh = reply(k, r, Some(vec![10]), true, false);
        fresh.rows.push(PinPreview {
            id: MessageId(10),
            text: "fresh".into(),
        });
        assert!(bars.reply(Some(k), fresh).is_none());
        assert_eq!(bars.preview(k, MessageId(10)), Some("fresh"));
        let mut impossible = reply(k, r, Some(vec![10]), true, true);
        impossible.deferred = true;
        assert!(bars.reply(Some(k), impossible).is_some());
        assert_eq!(w.strong_count(), 0);
        assert!(bars.preview(k, MessageId(10)).is_none());
    }

    #[test]
    fn auto_read_once_and_explicit_close_stays_closed_until_another_chat() {
        let k = key(Pane::Primary, 1, 7);
        let other = key(Pane::Primary, 1, 8);
        let mut bars = Bars::default();
        let demanded = bars.auto_open(k, true);
        let [Demand::Read { request: r, .. }] = demanded.as_slice() else {
            panic!("no auto read")
        };
        assert!(!bars.panel_visible(k));
        assert!(bars.auto_open(k, true).is_empty());
        let mut found = reply(k, *r, Some(vec![9]), true, false);
        found.rows.push(PinPreview {
            id: MessageId(9),
            text: "pin".into(),
        });
        let _ = bars.reply(Some(k), found);
        assert!(bars.panel_visible(k));
        assert!(bars.dismiss(k).is_some());
        assert!(bars.auto_open(k, true).is_empty());
        assert_eq!(bars.auto_open(other, true).len(), 1);
        assert_eq!(bars.auto_open(k, true).len(), 2);
    }

    #[test]
    fn pending_unrelated_delete_accepts_reply_and_exact_delete_keeps_others() {
        let k = key(Pane::Primary, 1, 7);
        let mut bars = Bars::default();
        let (r, w) = request(&mut bars, k);
        assert!(bars.deleted(k.scope, None, &[MessageId(999)]).is_empty());
        assert_eq!(w.strong_count(), 1);
        let mut found = reply(k, r, Some(vec![11, 9, 7]), true, false);
        found.rows = vec![
            PinPreview {
                id: MessageId(11),
                text: "a".into(),
            },
            PinPreview {
                id: MessageId(9),
                text: "b".into(),
            },
        ];
        assert!(bars.reply(Some(k), found).is_none());
        assert!(bars.deleted(k.scope, None, &[MessageId(11)]).is_empty());
        assert_eq!(
            bars.shown(k, true).unwrap().ids,
            Some(&[MessageId(9), MessageId(7)][..])
        );
        assert!(bars.preview(k, MessageId(11)).is_none());
        assert_eq!(bars.preview(k, MessageId(9)), Some("b"));
        assert!(bars.changed(k.scope, k.peer, MessageId(9)).is_empty());
        assert!(bars.preview(k, MessageId(9)).is_none());
        assert_eq!(w.strong_count(), 1);
    }

    #[test]
    fn unrelated_or_duplicate_preview_rows_are_rejected() {
        let k = key(Pane::Primary, 1, 7);
        for id in [MessageId(8), MessageId(9)] {
            let mut bars = Bars::default();
            let (r, w) = request(&mut bars, k);
            let mut found = reply(k, r, Some(vec![9]), true, false);
            found.rows.push(PinPreview {
                id,
                text: "safe".into(),
            });
            if id == MessageId(9) {
                found.rows.push(PinPreview {
                    id,
                    text: "duplicate".into(),
                });
            }
            assert!(bars.reply(Some(k), found).is_some());
            assert_eq!(w.strong_count(), 0);
            assert!(bars.preview(k, id).is_none());
        }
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
