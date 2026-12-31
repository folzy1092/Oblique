// SPDX-License-Identifier: GPL-3.0-or-later
//! Desktop global-search lifecycle. No raw Telegram response, cursor, original
//! message or access hash crosses this boundary. The actor owns WireSearch,
//! admitted metadata projection, RPC, and the same scope/lifetime checks.
use oblique_telegram::{Failure, MessageId, PeerId, Scope};
use std::collections::BTreeSet;
use std::sync::{
    Arc, Weak,
    atomic::{AtomicU64, Ordering},
};
use zeroize::Zeroize;

const MAX_QUERY: usize = 512;
const MAX_PREVIEW: usize = 1024;
const MAX_RESULTS: usize = 50 * 20;
static NEXT_LIFETIME: AtomicU64 = AtomicU64::new(1);
static NEXT_EDITOR: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Area {
    Main,
    IncludingArchive,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ViewScope {
    pub scope: Scope,
    pub area: Area,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Key {
    pub view: ViewScope,
    pub lifetime: u64,
}

/// Commands are explicit UI intents, not promises of successful RPC. The
/// worker must retain exact Key and request number and recheck all rights.
/// Never log Start.query or rows.
pub(crate) enum Demand {
    Start {
        key: Key,
        request: u32,
        query: String,
        ticket: Weak<()>,
    },
    Next {
        key: Key,
        request: u32,
        ticket: Weak<()>,
    },
    Retry {
        key: Key,
        request: u32,
        ticket: Weak<()>,
    },
    Cancel {
        key: Key,
        request: u32,
        ticket: Weak<()>,
    },
    /// A separate selection intent; worker must authorize again before the
    /// passive read-only context opens. No read mark or auto navigation.
    Navigate {
        key: Key,
        peer: PeerId,
        message: MessageId,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Phase {
    #[default]
    Idle,
    Loading,
    More,
    Complete,
    Partial,
    Failed,
    Retryable,
    Cancelled,
}

/// Only sanitized admitted preview metadata. Title always comes from the
/// currently available dialog in the desktop model, never a cached payload.
pub(crate) struct Row {
    pub peer: PeerId,
    pub message: MessageId,
    pub date: i32,
    pub preview: String,
}

impl Row {
    fn id(&self) -> (i64, i32) {
        (self.peer.0, self.message.0)
    }

    fn valid(&self) -> bool {
        valid_peer(self.peer)
            && self.message.0 > 0
            && self.date > 0
            && !self.preview.trim().is_empty()
            && self.preview.len() <= MAX_PREVIEW
            && !self.preview.chars().any(unsafe_char)
    }
}

/// Whole, ordered, admitted-result snapshot after one explicit request.
/// Status and request are authoritative; no server count or hidden cursor
/// can be displayed. The actor increments revision strictly per lifetime.
pub(crate) struct WorkerPage<'a> {
    pub scope: Scope,
    pub lifetime: u64,
    pub request: u64,
    pub phase: Phase,
    pub hits: &'a [(PeerId, MessageId)],
}

pub(crate) struct Page {
    pub key: Key,
    pub request: u32,
    pub revision: u64,
    pub phase: Phase,
    pub rows: Vec<Row>,
}

fn valid_peer(peer: PeerId) -> bool {
    peer.0 != 0 && peer.0 != i64::MIN && peer.0 != -1_000_000_000_000
}

pub(super) fn unsafe_char(ch: char) -> bool {
    ch.is_control() || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub(crate) fn valid_query(query: &str) -> bool {
    !query.trim().is_empty() && query.len() <= MAX_QUERY && !query.chars().any(unsafe_char)
}

#[derive(Default)]
pub(crate) struct Search {
    view: Option<ViewScope>,
    editor: Option<u64>,
    retired_editors: Vec<(ViewScope, u64)>,
    key: Option<Key>,
    lease: Option<Arc<()>>,
    query: String,
    phase: Phase,
    error: Option<Failure>,
    rows: Vec<Row>,
    pending: Option<u32>,
    retrying: bool,
    request: u32,
    last_completed: u32,
    revision: u64,
    focus: bool,
    partial: bool,
    deleted: BTreeSet<(i64, i32)>,
    deleted_nonchannel: BTreeSet<i32>,
    revoked: BTreeSet<i64>,
    blocked: BTreeSet<(i64, i32)>,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.query.zeroize();
    }
}

fn valid_view(view: ViewScope) -> bool {
    (1..=100).contains(&view.scope.account.0) && view.scope.generation != 0
}

impl Search {
    pub(crate) fn is_open(&self) -> bool {
        self.view.is_some()
    }

    pub(crate) fn open(&mut self, view: ViewScope, allowed: bool) -> bool {
        if !allowed || !valid_view(view) || self.is_open() {
            return false;
        }
        let Ok(editor) =
            NEXT_EDITOR.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        else {
            return false;
        };
        self.view = Some(view);
        self.editor = Some(editor);
        self.focus = true;
        true
    }

    pub(crate) fn editor(&self) -> Option<(ViewScope, u64)> {
        self.view.zip(self.editor)
    }

    pub(crate) fn take_retired_editors(&mut self) -> Vec<(ViewScope, u64)> {
        std::mem::take(&mut self.retired_editors)
    }

    fn retire_editor(&mut self) {
        if let Some(editor) = self.editor() {
            self.retired_editors.push(editor);
        }
        self.editor = None;
    }

    pub(crate) fn take_focus(&mut self) -> bool {
        std::mem::take(&mut self.focus)
    }

    pub(crate) fn query(&self) -> &str {
        &self.query
    }

    pub(crate) fn query_mut(&mut self) -> &mut String {
        &mut self.query
    }

    pub(crate) fn phase(&self) -> Phase {
        self.phase
    }

    pub(crate) fn error(&self) -> Option<Failure> {
        self.error
    }

    pub(crate) fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub(crate) fn bound_key(&self) -> Option<Key> {
        self.key
    }

    /// Must be called on scope, route, lock, streamer, archive or auth change
    /// even if the global-search list is not drawn. Clears both query/results.
    pub(crate) fn reconcile(&mut self, view: ViewScope, allowed: bool) -> Option<Demand> {
        if self.view.is_some_and(|old| !allowed || old != view) {
            self.close()
        } else {
            None
        }
    }

    fn forget(&mut self) -> Option<Demand> {
        let cancelled = self
            .key
            .take()
            .zip(self.lease.take())
            .and_then(|(key, lease)| {
                let request = self.request.checked_add(1)?;
                Some(Demand::Cancel {
                    key,
                    request,
                    ticket: Arc::downgrade(&lease),
                })
            });
        self.rows.clear();
        self.phase = Phase::Idle;
        self.error = None;
        self.pending = None;
        self.retrying = false;
        self.request = 0;
        self.last_completed = 0;
        self.revision = 0;
        self.partial = false;
        self.deleted.clear();
        self.deleted_nonchannel.clear();
        self.revoked.clear();
        self.blocked.clear();
        cancelled
    }

    /// Editing never starts a request and never leaves old results visible
    /// beneath the changed query. Caller sends any cancellation immediately.
    pub(crate) fn edited(&mut self) -> Option<Demand> {
        self.forget()
    }

    pub(crate) fn clear(&mut self) -> Option<Demand> {
        self.retire_editor();
        self.query.zeroize();
        self.editor = self.view.and_then(|_| {
            NEXT_EDITOR
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .ok()
        });
        self.focus = self.editor.is_some();
        if self.editor.is_none() {
            self.view = None;
        }
        self.forget()
    }

    pub(crate) fn close(&mut self) -> Option<Demand> {
        self.retire_editor();
        self.view = None;
        self.focus = false;
        self.query.zeroize();
        self.forget()
    }

    pub(crate) fn start(&mut self, view: ViewScope, allowed: bool) -> Vec<Demand> {
        if !allowed
            || self.view != Some(view)
            || !valid_query(&self.query)
            || self.pending.is_some()
        {
            return vec![];
        }
        let Ok(lifetime) =
            NEXT_LIFETIME.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        else {
            return vec![];
        };
        let mut commands = Vec::with_capacity(2);
        commands.extend(self.forget());
        let key = Key { view, lifetime };
        self.key = Some(key);
        let lease = Arc::new(());
        let ticket = Arc::downgrade(&lease);
        self.lease = Some(lease);
        self.request = 1;
        self.pending = Some(self.request);
        self.phase = Phase::Loading;
        commands.push(Demand::Start {
            key,
            request: self.request,
            query: self.query.trim().to_owned(),
            ticket,
        });
        commands
    }

    fn subsequent(&mut self, view: ViewScope, allowed: bool, retry: bool) -> Option<Demand> {
        let key = self.key?;
        let expected = if retry { Phase::Retryable } else { Phase::More };
        if !allowed || key.view != view || self.phase != expected || self.pending.is_some() {
            return None;
        }
        let request = self.request.checked_add(1).filter(|n| *n <= 40)?;
        self.request = request;
        self.retrying = retry;
        self.pending = Some(request);
        self.phase = Phase::Loading;
        self.error = None;
        let ticket = Arc::downgrade(self.lease.as_ref()?);
        Some(if retry {
            Demand::Retry {
                key,
                request,
                ticket,
            }
        } else {
            Demand::Next {
                key,
                request,
                ticket,
            }
        })
    }

    pub(crate) fn next(&mut self, view: ViewScope, allowed: bool) -> Option<Demand> {
        self.subsequent(view, allowed, false)
    }

    pub(crate) fn retry(&mut self, view: ViewScope, allowed: bool) -> Option<Demand> {
        self.subsequent(view, allowed, true)
    }

    fn excluded(&self, row: &Row) -> bool {
        self.revoked.contains(&row.peer.0)
            || self.deleted.contains(&row.id())
            || self.blocked.contains(&row.id())
            || row.peer.0 > -1_000_000_000_000 && self.deleted_nonchannel.contains(&row.message.0)
    }

    fn exclusion_size(&self) -> usize {
        self.revoked.len() + self.deleted.len() + self.deleted_nonchannel.len() + self.blocked.len()
    }

    fn prune_excluded(&mut self) {
        let revoked = &self.revoked;
        let deleted = &self.deleted;
        let blocked = &self.blocked;
        let nonchannel = &self.deleted_nonchannel;
        let before = self.rows.len();
        self.rows.retain(|row| {
            !revoked.contains(&row.peer.0)
                && !deleted.contains(&row.id())
                && !blocked.contains(&row.id())
                && !(row.peer.0 > -1_000_000_000_000 && nonchannel.contains(&row.message.0))
        });
        if self.rows.len() < before {
            self.mark_partial();
        }
    }

    fn mark_partial(&mut self) {
        self.partial = true;
        if self.phase == Phase::Complete {
            self.phase = Phase::Partial;
        }
    }

    /// Exact worker reply only. Admission is checked again by the current
    /// desktop model before storing previews. A malformed page fails closed
    /// without disturbing previous admitted rows or starting another request.
    pub(crate) fn accept(
        &mut self,
        view: ViewScope,
        allowed: bool,
        page: Page,
        mut admit: impl FnMut(&Row) -> bool,
    ) -> bool {
        if !allowed
            || self.view != Some(view)
            || self.key != Some(page.key)
            || page.key.view != view
            || self.pending != Some(page.request)
            || page.revision <= self.revision
        {
            return false;
        }
        self.pending = None;
        self.error = None;
        self.revision = page.revision;
        self.last_completed = page.request;
        if page.phase == Phase::Cancelled {
            let _ = self.forget();
            self.phase = Phase::Cancelled;
            return true;
        }
        let mut ids = BTreeSet::new();
        if matches!(page.phase, Phase::Idle | Phase::Loading)
            || page.rows.len() > MAX_RESULTS
            || page
                .rows
                .iter()
                .any(|row| !row.valid() || !ids.insert(row.id()))
        {
            let _ = self.forget();
            self.phase = Phase::Failed;
            return false;
        }
        let mut rows = Vec::with_capacity(page.rows.len());
        for row in page.rows {
            if self.excluded(&row) {
                self.partial = true;
            } else if admit(&row) {
                rows.push(row);
            } else {
                self.blocked.insert(row.id());
                self.partial = true;
            }
        }
        if self.exclusion_size() > MAX_RESULTS {
            let _ = self.forget();
            self.phase = Phase::Failed;
            return false;
        }
        self.rows = rows;
        self.phase = if self.retrying && page.phase == Phase::Retryable {
            Phase::Failed
        } else if self.partial && page.phase == Phase::Complete {
            Phase::Partial
        } else {
            page.phase
        };
        true
    }

    /// Worker emits IDs only. Project already-loaded safe metadata in the
    /// desktop model. Omitted current rows make the result explicitly partial.
    /// Later same-request snapshots are revocations only, never additions.
    pub(crate) fn worker_snapshot(
        &mut self,
        view: ViewScope,
        allowed: bool,
        page: WorkerPage<'_>,
        mut project: impl FnMut(PeerId, MessageId) -> Option<Row>,
    ) -> bool {
        let WorkerPage {
            scope,
            lifetime,
            request,
            phase,
            hits,
        } = page;
        let Some(key) = self.key else { return false };
        let Ok(request) = u32::try_from(request) else {
            return false;
        };
        if !allowed
            || self.lease.is_none()
            || key.view != view
            || scope != view.scope
            || lifetime != key.lifetime
            || request == 0
            || (self.pending != Some(request) && self.last_completed != request)
        {
            return false;
        }
        let mut ids = BTreeSet::new();
        if hits.len() > MAX_RESULTS
            || hits
                .iter()
                .any(|(peer, id)| !valid_peer(*peer) || id.0 <= 0 || !ids.insert((peer.0, id.0)))
        {
            let _ = self.forget();
            self.phase = Phase::Failed;
            return false;
        }
        if phase == Phase::Cancelled {
            let _ = self.forget();
            self.phase = Phase::Cancelled;
            return true;
        }
        if self.pending == Some(request) {
            let mut rows = Vec::new();
            for &(peer, id) in hits {
                if let Some(row) = project(peer, id).filter(|r| r.peer == peer && r.message == id) {
                    rows.push(row);
                } else {
                    self.partial = true;
                }
            }
            let Some(revision) = self.revision.checked_add(1) else {
                return false;
            };
            self.accept(
                view,
                allowed,
                Page {
                    key,
                    request,
                    revision,
                    phase: if phase == Phase::Retryable {
                        Phase::Failed
                    } else {
                        phase
                    },
                    rows,
                },
                |_| true,
            )
        } else {
            // Ordered worker invalidation while idle or another page is in
            // flight. Intersect the earlier visible rows only.
            let before = self.rows.len();
            let blocked = &mut self.blocked;
            self.rows.retain(|row| {
                if ids.contains(&row.id())
                    && project(row.peer, row.message)
                        .is_some_and(|r| r.date == row.date && r.preview == row.preview)
                {
                    true
                } else {
                    blocked.insert(row.id());
                    false
                }
            });
            if self.rows.len() < before || phase == Phase::Partial {
                self.mark_partial();
            }
            if self.exclusion_size() > MAX_RESULTS {
                let _ = self.close();
            }
            true
        }
    }

    /// The actor's explicit retryable bit, not the failure's prose, controls
    /// the manual retry affordance. A second retry failure is terminal.
    pub(crate) fn worker_failed(
        &mut self,
        scope: Scope,
        lifetime: u64,
        request: u64,
        error: Failure,
        retryable: bool,
    ) -> bool {
        let Ok(request) = u32::try_from(request) else {
            return false;
        };
        let Some(key) = self.key else { return false };
        if key.view.scope != scope
            || key.lifetime != lifetime
            || self.request != request
            || (self.pending != Some(request) && self.last_completed != request)
        {
            return false;
        }
        self.pending = None;
        self.last_completed = request;
        self.error = Some(error);
        self.phase = if retryable && !self.retrying {
            Phase::Retryable
        } else {
            Phase::Failed
        };
        true
    }

    /// Local same-scope deletion invalidation. Do not retain tombstones after
    /// cancel and never revive a deleted message from a late admitted page.
    pub(crate) fn deleted(
        &mut self,
        scope: Scope,
        peer: Option<PeerId>,
        ids: &[MessageId],
    ) -> Option<Demand> {
        if self.key.is_none_or(|key| key.view.scope != scope) {
            return None;
        }
        if ids.len() > MAX_RESULTS
            || ids.iter().any(|id| id.0 <= 0)
            || peer.is_some_and(|p| !valid_peer(p))
        {
            return self.close();
        }
        for id in ids {
            if let Some(peer) = peer {
                self.deleted.insert((peer.0, id.0));
            } else {
                self.deleted_nonchannel.insert(id.0);
            }
        }
        if self.exclusion_size() > MAX_RESULTS {
            return self.close();
        }
        self.prune_excluded();
        None
    }

    pub(crate) fn revoke_peer(&mut self, scope: Scope, peer: PeerId) -> Option<Demand> {
        if self.key.is_none_or(|key| key.view.scope != scope) || !valid_peer(peer) {
            return None;
        }
        self.revoked.insert(peer.0);
        if self.exclusion_size() > MAX_RESULTS {
            return self.close();
        }
        self.prune_excluded();
        None
    }

    /// Recheck current policy immediately before display; withheld metadata
    /// is discarded, not merely overpainted. Its ID cannot return in a later
    /// snapshot of the same lifetime. No implicit pagination.
    pub(crate) fn revalidate(&mut self, mut admit: impl FnMut(&Row) -> bool) -> Option<Demand> {
        let before = self.rows.len();
        let blocked = &mut self.blocked;
        self.rows.retain(|row| {
            if admit(row) {
                true
            } else {
                blocked.insert(row.id());
                false
            }
        });
        if self.exclusion_size() > MAX_RESULTS {
            return self.close();
        }
        if self.rows.len() < before {
            self.mark_partial();
        }
        None
    }

    /// Selection never trusts an earlier paint or a peer without current
    /// admission. It is an intent, not an already authorized context fetch.
    pub(crate) fn navigate(
        &self,
        view: ViewScope,
        allowed: bool,
        peer: PeerId,
        message: MessageId,
        admit: impl FnOnce(&Row) -> bool,
    ) -> Option<Demand> {
        let key = self.key?;
        if !allowed || key.view != view {
            return None;
        }
        let row = self
            .rows
            .iter()
            .find(|r| r.peer == peer && r.message == message)?;
        (!self.excluded(row) && admit(row)).then_some(Demand::Navigate { key, peer, message })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::AccountId;
    fn view(generation: u64, area: Area) -> ViewScope {
        ViewScope {
            scope: Scope {
                account: AccountId(1),
                generation,
            },
            area,
        }
    }
    fn row(peer: i64, id: i32) -> Row {
        Row {
            peer: PeerId(peer),
            message: MessageId(id),
            date: 1,
            preview: "synthetic result".into(),
        }
    }
    fn begin(v: ViewScope) -> (Search, Key) {
        let mut s = Search::default();
        assert!(s.open(v, true));
        s.query_mut().push_str("needle");
        let demands = s.start(v, true);
        let [
            Demand::Start {
                key, request: 1, ..
            },
        ] = demands.as_slice()
        else {
            panic!("no start")
        };
        (s, *key)
    }
    fn page(key: Key, request: u32, phase: Phase, rows: Vec<Row>) -> Page {
        Page {
            key,
            request,
            revision: u64::from(request),
            phase,
            rows,
        }
    }
    #[test]
    fn exact_scope_manual_next_and_retry() {
        let v = view(1, Area::Main);
        let (mut s, key) = begin(v);
        assert!(s.next(v, true).is_none());
        assert!(!s.accept(
            view(2, Area::Main),
            true,
            page(key, 1, Phase::More, vec![row(2, 1)]),
            |_| true
        ));
        assert!(
            s.accept(v, true, page(key, 1, Phase::More, vec![row(2, 1)]), |_| {
                true
            })
        );
        assert!(matches!(
            s.next(v, true),
            Some(Demand::Next { request: 2, .. })
        ));
        assert!(s.next(v, true).is_none());
        assert!(s.accept(
            v,
            true,
            page(key, 2, Phase::Retryable, vec![row(2, 1)]),
            |_| true
        ));
        assert!(matches!(
            s.retry(v, true),
            Some(Demand::Retry { request: 3, .. })
        ));
        assert!(s.retry(v, true).is_none());
        assert!(s.accept(
            v,
            true,
            page(key, 3, Phase::Complete, vec![row(2, 1), row(2, 2)]),
            |_| true
        ));
        assert!(s.phase() == Phase::Complete && s.rows().len() == 2);
    }
    #[test]
    fn edits_and_archive_scope_cancel_without_old_results() {
        let v = view(1, Area::Main);
        let (mut s, key) = begin(v);
        assert!(matches!(s.edited(), Some(Demand::Cancel { key: k, .. }) if k == key));
        assert!(!s.accept(
            v,
            true,
            page(key, 1, Phase::Complete, vec![row(2, 1)]),
            |_| true
        ));
        s.query_mut().push_str(" other");
        let _ = s.start(v, true);
        assert!(s.reconcile(view(1, Area::IncludingArchive), true).is_some());
        assert!(!s.is_open() && s.query().is_empty() && s.rows().is_empty());
    }
    #[test]
    fn hidden_rows_and_late_deletions_are_not_revived() {
        let v = view(1, Area::Main);
        let (mut s, key) = begin(v);
        let _ = s.deleted(v.scope, None, &[MessageId(9)]);
        assert!(s.accept(
            v,
            true,
            page(key, 1, Phase::More, vec![row(2, 9), row(3, 10), row(4, 11)]),
            |r| r.peer != PeerId(3)
        ));
        assert_eq!(s.rows().len(), 1);
        assert!(s.revoke_peer(v.scope, PeerId(4)).is_none());
        assert!(s.rows().is_empty());
        let _ = s.next(v, true);
        assert!(s.accept(
            v,
            true,
            page(
                key,
                2,
                Phase::Complete,
                vec![
                    row(2, 9),
                    row(3, 10),
                    row(4, 11),
                    row(-1_000_000_000_001, 9)
                ]
            ),
            |_| true
        ));
        assert_eq!(s.rows().len(), 1);
        assert!(s.phase() == Phase::Partial);
        let current = &s.rows()[0];
        assert!(
            s.navigate(v, true, current.peer, current.message, |_| false)
                .is_none()
        );
        assert!(matches!(
            s.navigate(v, true, current.peer, current.message, |_| true),
            Some(Demand::Navigate { .. })
        ));
    }
    #[test]
    fn malformed_worker_invalidation_clears_previous_result_and_drops_lease() {
        let v = view(1, Area::Main);
        let mut s = Search::default();
        assert!(s.open(v, true));
        s.query_mut().push_str("needle");
        let demands = s.start(v, true);
        let [
            Demand::Start {
                key,
                request,
                ticket,
                ..
            },
        ] = demands.as_slice()
        else {
            panic!("no start")
        };
        let request = u64::from(*request);
        let pair = (PeerId(2), MessageId(1));
        assert!(s.worker_snapshot(
            v,
            true,
            WorkerPage {
                scope: v.scope,
                lifetime: key.lifetime,
                request,
                phase: Phase::Complete,
                hits: &[pair]
            },
            |p, m| Some(row(p.0, m.0))
        ));
        assert_eq!(s.rows().len(), 1);
        assert_eq!(ticket.strong_count(), 1);
        assert!(!s.worker_snapshot(
            v,
            true,
            WorkerPage {
                scope: v.scope,
                lifetime: key.lifetime,
                request,
                phase: Phase::Partial,
                hits: &[pair, pair]
            },
            |p, m| Some(row(p.0, m.0))
        ));
        assert!(s.rows().is_empty() && s.phase() == Phase::Failed);
        assert_eq!(ticket.strong_count(), 0);
    }

    #[test]
    fn malformed_or_oversized_snapshot_does_not_publish() {
        let v = view(1, Area::Main);
        let (mut s, key) = begin(v);
        assert!(!s.accept(
            v,
            true,
            page(key, 1, Phase::Complete, vec![row(2, 1), row(2, 1)]),
            |_| true
        ));
        assert!(s.rows().is_empty() && s.phase() == Phase::Failed);
        assert!(!valid_query(&"a".repeat(513)));
        assert!(!valid_query("bad\nquery"));
    }
}
