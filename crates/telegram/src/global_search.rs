// SPDX-License-Identifier: GPL-3.0-or-later
//! Global message-search state (layer 233 `messages.searchGlobal`). Pure state:
//! no RPC, read marks, storage, text previews or user metadata. The adapter
//! must validate TL peers, current rights and streamer policy before admitting
//! any row, and recheck at render/navigation. Never log the query or cursor.
//! A raw response's continuation may reference a hidden hit; it is transport
//! metadata, not a result. Only the authenticated worker may resolve it to an
//! InputPeer with its existing access-hash machinery. Missing next_rate ends
//! paging; count/inexact and offset_id_offset are not continuation cursors.
pub(crate) mod wire;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use zeroize::Zeroize;

pub const PAGE_SIZE: usize = 50;
const MAX_PAGES: u8 = 20;
const MAX_EXCLUSIONS: usize = PAGE_SIZE * MAX_PAGES as usize;
const MAX_QUERY_BYTES: usize = 512;
static NEXT_SEARCH: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    account: u64,
    generation: u64,
}
impl Scope {
    pub fn new(account: u64, generation: u64) -> Option<Self> {
        (matches!(account, 1..=100) && generation != 0).then_some(Self {
            account,
            generation,
        })
    }
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Hit {
    peer: i64,
    id: i32,
}
impl Hit {
    pub fn new(peer: i64, id: i32) -> Option<Self> {
        (peer != 0 && peer != i64::MIN && peer != -1_000_000_000_000 && id > 0)
            .then_some(Self { peer, id })
    }
    pub fn peer(self) -> i64 {
        self.peer
    }
    pub fn id(self) -> i32 {
        self.id
    }
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cursor {
    rate: i32,
    boundary: Hit,
}
impl Cursor {
    /// Rate is an opaque signed protocol field; do not make clock assumptions.
    pub fn new(rate: i32, boundary: Hit) -> Self {
        Self { rate, boundary }
    }
    pub fn rate(self) -> i32 {
        self.rate
    }
    pub fn boundary(self) -> Hit {
        self.boundary
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Ticket {
    scope: Scope,
    lifetime: u64,
    page: u8,
    attempt: u8,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Accepted {
    More,
    End,
    Rejected,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Invalidation {
    Ignored,
    Applied,
    Cancelled,
}
#[derive(Clone, Copy)]
pub struct ResultRow {
    hit: Hit,
    admitted: bool,
}
impl ResultRow {
    /// `admitted` is a trusted adapter decision, never a server assertion. The
    /// worker checks current access, the original message and its protection.
    pub fn new(hit: Hit, admitted: bool) -> Self {
        Self { hit, admitted }
    }
}
pub struct Request<'a> {
    pub ticket: Ticket,
    pub query: &'a str,
    pub cursor: Option<Cursor>,
    pub limit: usize,
}
pub struct Search {
    scope: Scope,
    lifetime: u64,
    query: String,
    cursor: Option<Cursor>,
    seen_cursors: BTreeSet<Cursor>,
    hits: Vec<Hit>,
    seen: BTreeSet<Hit>,
    pages: u8,
    pending: Option<Ticket>,
    stopped: bool,
    retry_wait: bool,
    attempt: u8,
    deleted: BTreeSet<Hit>,
    deleted_nonchannel: BTreeSet<i32>,
    revoked_peers: BTreeSet<i64>,
}
impl Search {
    pub fn new(scope: Scope, query: &str) -> Option<Self> {
        if query.len() > MAX_QUERY_BYTES
            || query.trim().is_empty()
            || query.chars().any(char::is_control)
        {
            return None;
        }
        let lifetime = NEXT_SEARCH
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .ok()?;
        Some(Self {
            scope,
            lifetime,
            query: query.trim().to_owned(),
            cursor: None,
            seen_cursors: BTreeSet::new(),
            hits: Vec::new(),
            seen: BTreeSet::new(),
            pages: 0,
            pending: None,
            stopped: false,
            retry_wait: false,
            attempt: 0,
            deleted: BTreeSet::new(),
            deleted_nonchannel: BTreeSet::new(),
            revoked_peers: BTreeSet::new(),
        })
    }
    /// Only explicit caller demand starts a page. An in-flight page cannot be repeated.
    pub fn request(&mut self, scope: Scope) -> Option<Request<'_>> {
        if self.retry_wait {
            return None;
        }
        self.issue(scope)
    }

    /// User explicitly retries a certified failed read. It gets a different
    /// ticket but the identical cursor. One retry per page bounds requests.
    pub fn retry(&mut self, scope: Scope) -> Option<Request<'_>> {
        if scope != self.scope || !self.retry_wait || self.stopped {
            return None;
        }
        self.retry_wait = false;
        self.attempt = 1;
        self.issue(scope)
    }

    fn issue(&mut self, scope: Scope) -> Option<Request<'_>> {
        if scope != self.scope || self.stopped || self.pending.is_some() || self.pages >= MAX_PAGES
        {
            return None;
        }
        let ticket = Ticket {
            scope,
            lifetime: self.lifetime,
            page: self.pages,
            attempt: self.attempt,
        };
        self.pending = Some(ticket);
        Some(Request {
            ticket,
            query: &self.query,
            cursor: self.cursor,
            limit: PAGE_SIZE,
        })
    }
    /// `next_rate` is paired with the last RAW response row, including withheld
    /// rows. The adapter must supply raw positional rows in order and reject
    /// malformed/unresolvable boundaries before calling this method.
    pub fn accept(
        &mut self,
        scope: Scope,
        ticket: Ticket,
        rows: &[ResultRow],
        next_rate: Option<i32>,
    ) -> Accepted {
        if scope != self.scope || self.pending != Some(ticket) || self.stopped {
            return Accepted::Rejected;
        }
        self.pending = None;
        let next = next_rate.and_then(|rate| rows.last().map(|row| Cursor::new(rate, row.hit)));
        // The reference ends the search at a rate which it has seen already.
        let next = next.filter(|c| !self.seen_cursors.contains(c));
        if rows.len() > PAGE_SIZE {
            self.stopped = true;
            return Accepted::Rejected;
        }
        for row in rows {
            if row.admitted && !self.excluded(row.hit) && self.seen.insert(row.hit) {
                self.hits.push(row.hit);
            }
        }
        self.pages += 1;
        self.attempt = 0;
        if let Some(cursor) = next.filter(|_| self.pages < MAX_PAGES) {
            self.seen_cursors.insert(cursor);
            self.cursor = Some(cursor);
            Accepted::More
        } else {
            self.stopped = true;
            Accepted::End
        }
    }
    /// Terminal failure (including protocol, flood, denial, or unknown error).
    pub fn fail(&mut self, ticket: Ticket) -> bool {
        if self.pending != Some(ticket) {
            return false;
        }
        self.pending = None;
        self.stopped = true;
        self.retry_wait = false;
        true
    }

    /// Only the adapter's certified read failure can enable explicit retry.
    /// No automatic request; a failed retry is terminal for this lifetime.
    pub fn fail_read(&mut self, ticket: Ticket) -> bool {
        if self.pending != Some(ticket) {
            return false;
        }
        self.pending = None;
        if self.attempt == 0 {
            self.retry_wait = true;
        } else {
            self.stopped = true;
        }
        true
    }
    pub fn can_retry(&self) -> bool {
        self.retry_wait && !self.stopped
    }

    fn excluded(&self, hit: Hit) -> bool {
        self.revoked_peers.contains(&hit.peer)
            || self.deleted.contains(&hit)
            || (hit.peer > -1_000_000_000_000 && self.deleted_nonchannel.contains(&hit.id))
    }

    fn apply_exclusions(&mut self) -> Invalidation {
        if self.deleted.len() + self.deleted_nonchannel.len() + self.revoked_peers.len()
            > MAX_EXCLUSIONS
        {
            self.cancel();
            return Invalidation::Cancelled;
        }
        let deleted = &self.deleted;
        let global = &self.deleted_nonchannel;
        let revoked = &self.revoked_peers;
        self.hits.retain(|hit| {
            !revoked.contains(&hit.peer)
                && !deleted.contains(hit)
                && !(hit.peer > -1_000_000_000_000 && global.contains(&hit.id))
        });
        Invalidation::Applied
    }

    /// Account-wide deletion events with no peer cover users/basic groups,
    /// never channels (where message IDs are channel-local). Tombstones keep
    /// late pages and future duplicate hits from reviving removed results.
    pub fn deleted(&mut self, scope: Scope, peer: Option<i64>, ids: &[i32]) -> Invalidation {
        if scope != self.scope
            || self.query.is_empty()
            || peer.is_some_and(|p| Hit::new(p, 1).is_none())
        {
            return Invalidation::Ignored;
        }
        if ids.len() > MAX_EXCLUSIONS {
            self.cancel();
            return Invalidation::Cancelled;
        }
        if ids.iter().any(|id| *id <= 0) {
            return Invalidation::Ignored;
        }
        for &id in ids {
            match peer {
                Some(peer) => {
                    self.deleted.insert(Hit { peer, id });
                }
                None => {
                    self.deleted_nonchannel.insert(id);
                }
            }
        }
        self.apply_exclusions()
    }

    /// Exact peer access loss. A full account/screen/streamer revoke calls
    /// cancel instead. The cursor is transport-only; the worker's resolver
    /// must still deny a revoked continuation peer.
    pub fn revoke_peer(&mut self, scope: Scope, peer: i64) -> Invalidation {
        if scope != self.scope || self.query.is_empty() || Hit::new(peer, 1).is_none() {
            return Invalidation::Ignored;
        }
        self.revoked_peers.insert(peer);
        self.apply_exclusions()
    }

    /// Lock, lost rights, changed query or scope: revoke this instance. Never
    /// retain old hit IDs for rendering or automatically issue another page.
    pub fn cancel(&mut self) {
        self.pending = None;
        self.stopped = true;
        self.retry_wait = false;
        self.query.zeroize();
        self.cursor = None;
        self.hits.clear();
        self.seen.clear();
        self.seen_cursors.clear();
        self.deleted.clear();
        self.deleted_nonchannel.clear();
        self.revoked_peers.clear();
    }
    /// No result is returned for another scope. Caller revalidates each hit.
    pub fn hits(&self, scope: Scope) -> &[Hit] {
        if scope == self.scope { &self.hits } else { &[] }
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.query.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scope(n: u64) -> Scope {
        Scope::new(1, n).unwrap()
    }
    fn row(peer: i64, id: i32, admitted: bool) -> ResultRow {
        ResultRow::new(Hit::new(peer, id).unwrap(), admitted)
    }
    #[test]
    fn hidden_boundary_is_not_visible_and_duplicates_are_scoped() {
        let s = scope(1);
        let mut g = Search::new(s, "word").unwrap();
        let t = g.request(s).unwrap().ticket;
        assert!(g.request(s).is_none());
        assert!(
            g.accept(
                s,
                t,
                &[row(1, 1, true), row(2, 1, true), row(3, 2, false)],
                Some(-1)
            ) == Accepted::More
        );
        assert!(g.hits(s) == [Hit::new(1, 1).unwrap(), Hit::new(2, 1).unwrap()]);
        let req = g.request(s).unwrap();
        assert!(req.cursor == Some(Cursor::new(-1, Hit::new(3, 2).unwrap())));
        let t = req.ticket;
        assert!(g.accept(s, t, &[row(1, 1, true), row(2, 2, true)], None) == Accepted::End);
        assert_eq!(g.hits(s).len(), 3);
        assert!(g.request(s).is_none());
    }
    #[test]
    fn repeat_cursor_is_rejected_without_partial_publish() {
        let s = scope(1);
        let mut g = Search::new(s, "x").unwrap();
        let t = g.request(s).unwrap().ticket;
        assert!(g.accept(s, t, &[row(1, 1, true)], Some(1)) == Accepted::More);
        let t = g.request(s).unwrap().ticket;
        assert!(g.accept(s, t, &[row(2, 2, true), row(1, 1, true)], Some(1)) == Accepted::Rejected);
        assert_eq!(g.hits(s).len(), 1);
        assert!(g.request(s).is_none());
    }
    #[test]
    fn old_lifetime_other_scope_and_cancel_are_rejected() {
        let s = scope(1);
        let mut old = Search::new(s, "x").unwrap();
        let t = old.request(s).unwrap().ticket;
        let mut g = Search::new(s, "x").unwrap();
        let fresh = g.request(s).unwrap().ticket;
        assert!(g.accept(s, t, &[row(1, 1, true)], None) == Accepted::Rejected);
        assert!(g.accept(scope(2), fresh, &[row(1, 1, true)], None) == Accepted::Rejected);
        assert!(g.accept(s, fresh, &[row(1, 1, true)], None) == Accepted::End);
        assert!(g.hits(scope(2)).is_empty());
        g.cancel();
        assert!(g.hits(s).is_empty());
        assert!(g.request(s).is_none());
        assert!(g.accept(s, fresh, &[], None) == Accepted::Rejected);
    }
    #[test]
    fn bounds_and_failure_close_without_retry() {
        let s = scope(1);
        assert!(Search::new(s, "  ").is_none());
        assert!(Search::new(s, "a\nb").is_none());
        assert!(Search::new(s, &"x".repeat(513)).is_none());
        assert!(Scope::new(101, 1).is_none());
        assert!(Hit::new(0, 1).is_none());
        assert!(Hit::new(1, 0).is_none());
        let mut g = Search::new(s, "x").unwrap();
        let t = g.request(s).unwrap().ticket;
        assert!(g.accept(s, t, &vec![row(1, 1, true); PAGE_SIZE + 1], None) == Accepted::Rejected);
        assert!(g.hits(s).is_empty());
        let mut g = Search::new(s, "x").unwrap();
        let t = g.request(s).unwrap().ticket;
        assert!(g.accept(s, t, &[], Some(2)) == Accepted::Rejected);
        let mut g = Search::new(s, "x").unwrap();
        let t = g.request(s).unwrap().ticket;
        assert!(g.fail(t));
        assert!(!g.fail(t));
        assert!(g.request(s).is_none());
    }
    #[test]
    fn failure_retry_is_explicit_cursor_preserving_unique_and_bounded() {
        let s = scope(1);
        let mut g = Search::new(s, "  needle  ").unwrap();
        let first = g.request(s).unwrap();
        assert_eq!(first.query, "needle");
        let t = first.ticket;
        assert!(g.accept(s, t, &[row(1, 1, true)], Some(-4)) == Accepted::More);
        let failed = g.request(s).unwrap();
        let cursor = failed.cursor;
        let t = failed.ticket;
        assert!(g.fail_read(t));
        assert!(g.can_retry() && g.request(s).is_none() && g.retry(scope(2)).is_none());
        let again = g.retry(s).unwrap();
        assert!(again.ticket != t && again.cursor == cursor);
        let retry = again.ticket;
        assert!(g.accept(s, t, &[row(1, 2, true)], None) == Accepted::Rejected);
        assert!(g.fail_read(retry));
        assert!(!g.can_retry() && g.retry(s).is_none() && g.request(s).is_none());
        assert_eq!(g.hits(s).len(), 1);
    }

    #[test]
    fn deletion_and_peer_revocation_filter_late_and_future_pages_by_namespace() {
        let s = scope(1);
        let mut g = Search::new(s, "x").unwrap();
        let c = -1_000_000_000_007;
        let t = g.request(s).unwrap().ticket;
        assert!(
            g.accept(
                s,
                t,
                &[row(1, 7, true), row(-3, 7, true), row(c, 7, true)],
                Some(1)
            ) == Accepted::More
        );
        let late = g.request(s).unwrap().ticket;
        assert!(g.deleted(scope(2), None, &[7]) == Invalidation::Ignored);
        assert_eq!(g.hits(s).len(), 3);
        assert!(g.deleted(s, None, &[7]) == Invalidation::Applied);
        assert!(g.revoke_peer(s, -3) == Invalidation::Applied);
        assert!(
            g.accept(
                s,
                late,
                &[row(1, 7, true), row(-3, 8, true), row(c, 8, true)],
                Some(2)
            ) == Accepted::More
        );
        assert!(g.hits(s) == [Hit::new(c, 7).unwrap(), Hit::new(c, 8).unwrap()]);
        assert!(g.deleted(s, Some(c), &[7]) == Invalidation::Applied);
        assert!(g.hits(s) == [Hit::new(c, 8).unwrap()]);
        let t = g.request(s).unwrap().ticket;
        assert!(
            g.accept(
                s,
                t,
                &[row(c, 7, true), row(2, 7, true), row(2, 8, true)],
                None
            ) == Accepted::End
        );
        assert!(g.hits(s) == [Hit::new(c, 8).unwrap(), Hit::new(2, 8).unwrap()]);
    }

    #[test]
    fn exclusion_budget_fails_closed_and_old_ticket_cannot_restore() {
        let s = scope(1);
        let mut g = Search::new(s, "x").unwrap();
        let t = g.request(s).unwrap().ticket;
        assert!(
            g.deleted(
                s,
                None,
                &(1..=(MAX_EXCLUSIONS as i32 + 1)).collect::<Vec<_>>()
            ) == Invalidation::Cancelled
        );
        assert!(g.hits(s).is_empty() && g.request(s).is_none());
        assert!(g.accept(s, t, &[row(1, 1, true)], None) == Accepted::Rejected);
    }

    #[test]
    fn pages_bounded_even_if_every_hit_is_hidden() {
        let s = scope(1);
        let mut g = Search::new(s, "x").unwrap();
        for i in 1..=MAX_PAGES {
            let t = g.request(s).unwrap().ticket;
            let result = g.accept(s, t, &[row(1, i32::from(i), false)], Some(i32::from(i)));
            assert!(
                result
                    == if i == MAX_PAGES {
                        Accepted::End
                    } else {
                        Accepted::More
                    }
            );
        }
        assert!(g.hits(s).is_empty());
        assert!(g.request(s).is_none());
    }
}
