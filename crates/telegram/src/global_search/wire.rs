// SPDX-License-Identifier: GPL-3.0-or-later
//! Typed searchGlobal request and response adapter. No RPC, logging, learning
//! peer access hashes or read commands. The account worker owns the resolver
//! and checks current authorization before calling this adapter.
pub(crate) mod actor;
use super::{Accepted, Hit, Invalidation, MAX_PAGES, PAGE_SIZE, ResultRow, Scope, Search, Ticket};
use crate::{Failure, PeerId};
use grammers_client::tl::{enums as e, functions as f};
use grammers_session::types::PeerRef;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Idle,
    Loading,
    More,
    Complete,
    Partial,
    Failed,
    Retryable,
    Cancelled,
}

/// Main excludes archived dialogs; archive-origin search includes them as
/// MawGram does by omitting folder_id. Changing area creates a new lifetime.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Area {
    Main,
    IncludingArchive,
}

pub(crate) struct WireSearch {
    search: Search,
    status: Status,
    partial: bool,
    raw_seen: std::collections::BTreeSet<Hit>,
    area: Area,
}

impl WireSearch {
    pub(crate) fn new(scope: crate::Scope, query: &str) -> Option<Self> {
        Self::new_in(scope, query, Area::Main)
    }

    pub(crate) fn new_in(scope: crate::Scope, query: &str, area: Area) -> Option<Self> {
        Some(Self {
            search: Search::new(scope_key(scope)?, query)?,
            status: Status::Idle,
            partial: false,
            raw_seen: Default::default(),
            area,
        })
    }

    pub(crate) fn status(&self) -> Status {
        self.status
    }

    pub(crate) fn hits(&self, scope: crate::Scope) -> &[Hit] {
        scope_key(scope).map_or(&[], |scope| self.search.hits(scope))
    }

    /// The authenticated worker resolves the exact continuation peer against
    /// its own session. An unknown or mismatched boundary ends a partial search.
    pub(crate) fn request(
        &mut self,
        scope: crate::Scope,
        resolve: impl FnOnce(PeerId) -> Option<PeerRef>,
    ) -> Result<Option<(Ticket, f::messages::SearchGlobal)>, Failure> {
        self.request_inner(scope, resolve, false)
    }

    /// The UI invokes this only on explicit retry action, never on a timer,
    /// status update, reconnect, or flood hint.
    pub(crate) fn retry(
        &mut self,
        scope: crate::Scope,
        resolve: impl FnOnce(PeerId) -> Option<PeerRef>,
    ) -> Result<Option<(Ticket, f::messages::SearchGlobal)>, Failure> {
        self.request_inner(scope, resolve, true)
    }

    fn request_inner(
        &mut self,
        scope: crate::Scope,
        resolve: impl FnOnce(PeerId) -> Option<PeerRef>,
        retry: bool,
    ) -> Result<Option<(Ticket, f::messages::SearchGlobal)>, Failure> {
        let Some(scope) = scope_key(scope) else {
            return Ok(None);
        };
        let cursor_revoked = self
            .search
            .cursor
            .is_some_and(|c| self.search.revoked_peers.contains(&c.boundary().peer()));
        let folder_id = match self.area {
            Area::Main => Some(0),
            Area::IncludingArchive => None,
        };
        let req = if retry {
            self.search.retry(scope)
        } else {
            self.search.request(scope)
        };
        let Some(req) = req else {
            return Ok(None);
        };
        let ticket = req.ticket;
        let offset = match req.cursor {
            None => Some((0, e::InputPeer::Empty, 0)),
            Some(_) if cursor_revoked => None,
            Some(cursor) => {
                let hit = cursor.boundary();
                resolve(PeerId(hit.peer()))
                    .filter(|peer| peer.id.bot_api_dialog_id() == Some(hit.peer()))
                    .map(|peer| (cursor.rate(), peer.into(), hit.id()))
            }
        };
        let Some((offset_rate, offset_peer, offset_id)) = offset else {
            self.search.fail(ticket);
            self.partial = true;
            self.status = Status::Partial;
            return Ok(None);
        };
        self.status = Status::Loading;
        Ok(Some((
            ticket,
            f::messages::SearchGlobal {
                broadcasts_only: false,
                groups_only: false,
                users_only: false,
                folder_id,
                community: None,
                q: req.query.to_owned(),
                filter: e::MessagesFilter::InputMessagesFilterEmpty,
                min_date: 0,
                max_date: 0,
                offset_rate,
                offset_peer,
                offset_id,
                limit: req.limit as i32,
            },
        )))
    }

    /// Admission is a trusted worker decision using current access, peer
    /// metadata, and streamer policy. The worker must recheck it before any
    /// later rendering or navigation. All raw rows remain in position for
    /// cursor construction, even when the admission policy withholds them.
    pub(crate) fn accept(
        &mut self,
        scope: crate::Scope,
        ticket: Ticket,
        response: &e::messages::Messages,
        mut admit: impl FnMut(PeerId, &e::Message) -> bool,
    ) -> Result<bool, Failure> {
        let Some(scope) = scope_key(scope) else {
            return Ok(false);
        };
        if scope != self.search.scope || self.search.pending != Some(ticket) {
            return Ok(false);
        }
        let projected = project(response, &mut |peer, raw| {
            let (_, id) = crate::chats::row_key(raw);
            Hit::new(peer.0, id).is_some_and(|hit| !self.search.excluded(hit)) && admit(peer, raw)
        });
        let Projected {
            rows,
            rate,
            partial,
            count,
        } = match projected {
            Ok(x) => x,
            Err(err) => {
                self.fail(ticket);
                return Err(err);
            }
        };
        // A server cursor that cycles is not an authoritative end. Do not
        // admit any new rows from this page or substitute another boundary.
        // The worker still applies the existing stricter duplicate redactions.
        let cycled = rate
            .and_then(|rate| rows.last().map(|row| super::Cursor::new(rate, row.hit)))
            .is_some_and(|cursor| self.search.seen_cursors.contains(&cursor));
        if cycled {
            self.search.fail(ticket);
            self.partial = true;
            self.status = Status::Partial;
            return Ok(false);
        }
        let mut raw_seen = self.raw_seen.clone();
        let mut duplicate = false;
        for row in &rows {
            duplicate |= !raw_seen.insert(row.hit);
        }
        self.partial |= partial || duplicate;
        match self.search.accept(scope, ticket, &rows, rate) {
            Accepted::Rejected => {
                self.status = Status::Failed;
                Err(Failure::Protocol)
            }
            Accepted::More => {
                self.raw_seen = raw_seen;
                self.status = Status::More;
                Ok(true)
            }
            Accepted::End => {
                let capped = rate.is_some() && self.search.pages == MAX_PAGES;
                let missing = count.is_some_and(|count| count > raw_seen.len());
                self.raw_seen = raw_seen;
                self.status = if self.partial || capped || missing {
                    Status::Partial
                } else {
                    Status::Complete
                };
                Ok(true)
            }
        }
    }

    pub(crate) fn fail(&mut self, ticket: Ticket) -> bool {
        if self.search.fail(ticket) {
            self.status = Status::Failed;
            true
        } else {
            false
        }
    }

    /// Only known read-only failures may enable a manual retry. Unknown
    /// protocol errors, flood waits, and payment hints never do.
    pub(crate) fn failed_read(&mut self, ticket: Ticket, failure: Failure) -> bool {
        if self.search.pending != Some(ticket) {
            return false;
        }
        match failure {
            Failure::Busy | Failure::Timeout | Failure::Slow => {
                self.search.fail_read(ticket);
                self.status = if self.search.can_retry() {
                    Status::Retryable
                } else {
                    Status::Failed
                };
                true
            }
            Failure::Revoked | Failure::ConflictingSession | Failure::Identity | Failure::Stale => {
                self.cancel();
                true
            }
            _ => self.fail(ticket),
        }
    }

    /// Forward Event::Deleted using its exact peer, or None for the ordinary
    /// non-channel ID namespace. Retired entries remain excluded from a late
    /// response; no RPC or implicit request is issued.
    pub(crate) fn deleted(
        &mut self,
        scope: crate::Scope,
        peer: Option<PeerId>,
        ids: &[i32],
    ) -> bool {
        let Some(scope) = scope_key(scope) else {
            return false;
        };
        let previous = self.search.hits(scope).len();
        let update = self.search.deleted(scope, peer.map(|p| p.0), ids);
        self.invalidated(update, self.search.hits(scope).len() < previous)
    }

    pub(crate) fn revoke_peer(&mut self, scope: crate::Scope, peer: PeerId) -> bool {
        let Some(scope) = scope_key(scope) else {
            return false;
        };
        let previous = self.search.hits(scope).len();
        let update = self.search.revoke_peer(scope, peer.0);
        self.invalidated(update, self.search.hits(scope).len() < previous)
    }

    fn invalidated(&mut self, update: Invalidation, removed: bool) -> bool {
        match update {
            Invalidation::Ignored => false,
            Invalidation::Applied => {
                if removed {
                    self.partial = true;
                    if self.status == Status::Complete {
                        self.status = Status::Partial;
                    }
                }
                true
            }
            Invalidation::Cancelled => {
                self.cancel();
                true
            }
        }
    }

    pub(crate) fn cancel(&mut self) {
        self.search.cancel();
        self.raw_seen.clear();
        self.status = Status::Cancelled;
    }
}

fn scope_key(scope: crate::Scope) -> Option<Scope> {
    Scope::new(scope.account.0, scope.generation)
}

struct Projected {
    rows: Vec<ResultRow>,
    rate: Option<i32>,
    partial: bool,
    count: Option<usize>,
}

fn project(
    response: &e::messages::Messages,
    admit: &mut impl FnMut(PeerId, &e::Message) -> bool,
) -> Result<Projected, Failure> {
    let (messages, rate, mut partial, count) = match response {
        e::messages::Messages::Messages(page) => (&page.messages, None, false, None),
        e::messages::Messages::Slice(page) if page.count >= 0 => (
            &page.messages,
            page.next_rate.filter(|_| page.search_flood.is_none()),
            page.inexact || page.search_flood.is_some(),
            Some(page.count as usize),
        ),
        _ => return Err(Failure::Protocol),
    };
    if messages.len() > PAGE_SIZE {
        return Err(Failure::Protocol);
    }
    // There is no raw positional boundary on an empty page. End partial,
    // rather than fabricating a continuation or treating this as transport.
    partial |= rate.is_some() && messages.is_empty();
    let rate = rate.filter(|_| !messages.is_empty());
    // Validate every identity before consulting the admission callback.
    let keys = messages
        .iter()
        .map(|raw| {
            let (peer, id) = crate::chats::row_key(raw);
            let peer = crate::chats::peer_id(peer.ok_or(Failure::Protocol)?)?;
            let hit = Hit::new(peer.0, id).ok_or(Failure::Protocol)?;
            Ok((peer, hit))
        })
        .collect::<Result<Vec<_>, Failure>>()?;
    let rows = messages
        .iter()
        .zip(keys)
        .map(|(raw, (peer, hit))| {
            // Keep unknown, service, restricted, protected and timed payloads
            // out of the visible global results. Their raw identity still
            // participates in continuation, when it is valid.
            let admitted = matches!(raw, e::Message::Message(m)
            if !m.noforwards && m.ttl_period.is_none() && m.restriction_reason.is_none())
                && admit(peer, raw);
            partial |= !admitted;
            ResultRow::new(hit, admitted)
        })
        .collect();
    Ok(Projected {
        rows,
        rate,
        partial,
        count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use grammers_client::tl::{Deserializable, Serializable, types as t};

    fn scope(generation: u64) -> crate::Scope {
        crate::Scope {
            account: crate::AccountId(1),
            generation,
        }
    }
    fn empty(peer: Option<i64>, id: i32) -> e::Message {
        t::MessageEmpty {
            id,
            peer_id: peer.map(|user_id| t::PeerUser { user_id }.into()),
        }
        .into()
    }
    fn slice(messages: Vec<e::Message>, rate: Option<i32>, count: i32) -> e::messages::Messages {
        t::messages::MessagesSlice {
            inexact: false,
            count,
            next_rate: rate,
            offset_id_offset: Some(999),
            search_flood: None,
            messages,
            topics: vec![],
            chats: vec![],
            users: vec![],
        }
        .into()
    }
    #[test]
    fn first_request_uses_exact_tl_offsets() {
        let mut s = WireSearch::new(scope(1), "  query  ").unwrap();
        let (_, req) = s
            .request(scope(1), |_| panic!("no resolver needed"))
            .unwrap()
            .unwrap();
        assert_eq!((req.offset_rate, req.offset_id, req.limit), (0, 0, 50));
        assert!(matches!(req.offset_peer, e::InputPeer::Empty));
        assert_eq!(req.q, "query");
        assert_eq!(req.folder_id, Some(0));
        let mut archive = WireSearch::new_in(scope(1), "query", Area::IncludingArchive).unwrap();
        let (_, req) = archive.request(scope(1), |_| None).unwrap().unwrap();
        assert_eq!(req.folder_id, None);
    }
    #[test]
    fn hidden_raw_boundary_is_resolved_and_failure_is_terminal() {
        let mut s = WireSearch::new(scope(1), "query").unwrap();
        let (ticket, _) = s.request(scope(1), |_| None).unwrap().unwrap();
        assert!(
            s.accept(
                scope(1),
                ticket,
                &slice(vec![empty(Some(7), 12)], Some(-42), 4),
                |_, _| panic!("empty cannot be admitted")
            )
            .unwrap()
        );
        assert!(s.status() == Status::More && s.hits(scope(1)).is_empty());
        assert!(
            s.request(scope(1), |peer| {
                assert!(peer == PeerId(7));
                None
            })
            .unwrap()
            .is_none()
        );
        assert!(s.status() == Status::Partial);
        assert!(s.request(scope(1), |_| None).unwrap().is_none());
    }
    #[test]
    fn stale_scope_and_malformed_boundary_never_admit() {
        let mut s = WireSearch::new(scope(1), "query").unwrap();
        let (ticket, _) = s.request(scope(1), |_| None).unwrap().unwrap();
        let bad = slice(vec![empty(Some(7), 12), empty(None, 11)], Some(1), 2);
        assert!(!s.accept(scope(2), ticket, &bad, |_, _| panic!()).unwrap());
        assert!(s.accept(scope(1), ticket, &bad, |_, _| panic!()).is_err());
        assert!(s.status() == Status::Failed && s.hits(scope(1)).is_empty());
    }
    #[test]
    fn empty_complete_and_partial_count_are_distinct() {
        for (count, expected) in [(0, Status::Complete), (3, Status::Partial)] {
            let mut s = WireSearch::new(scope(1), "query").unwrap();
            let (ticket, _) = s.request(scope(1), |_| None).unwrap().unwrap();
            s.accept(
                scope(1),
                ticket,
                &slice(vec![], None, count),
                |_, _| panic!(),
            )
            .unwrap();
            assert!(s.status() == expected);
            s.cancel();
            assert!(s.status() == Status::Cancelled);
        }
    }
    #[test]
    fn exact_hidden_cursor_retains_rate_peer_and_id() {
        let mut s = WireSearch::new(scope(1), "query").unwrap();
        let (ticket, _) = s.request(scope(1), |_| None).unwrap().unwrap();
        s.accept(
            scope(1),
            ticket,
            &slice(vec![empty(Some(7), 12)], Some(-42), 4),
            |_, _| false,
        )
        .unwrap();
        let (_, req) = s
            .request(scope(1), |peer| {
                assert!(peer == PeerId(7));
                Some(PeerRef {
                    id: grammers_session::types::PeerId::user(7).unwrap(),
                    auth: grammers_session::types::PeerAuth::from_hash(17),
                })
            })
            .unwrap()
            .unwrap();
        assert_eq!((req.offset_rate, req.offset_id), (-42, 12));
        assert!(
            matches!(req.offset_peer, e::InputPeer::User(u) if u.user_id == 7 && u.access_hash == 17)
        );
    }

    #[test]
    fn read_failure_requires_explicit_retry_and_fences_old_ticket() {
        let mut s = WireSearch::new(scope(1), "query").unwrap();
        let (first, req) = s.request(scope(1), |_| None).unwrap().unwrap();
        assert!(s.failed_read(first, Failure::Timeout));
        assert!(s.status() == Status::Retryable);
        assert!(s.request(scope(1), |_| panic!()).unwrap().is_none());
        assert!(s.retry(scope(2), |_| panic!()).unwrap().is_none());
        let (retry, again) = s.retry(scope(1), |_| None).unwrap().unwrap();
        assert!(retry != first);
        assert_eq!(
            (req.q, req.offset_rate, req.offset_id, req.folder_id),
            (again.q, again.offset_rate, again.offset_id, again.folder_id)
        );
        assert!(
            !s.accept(scope(1), first, &slice(vec![], None, 0), |_, _| panic!())
                .unwrap()
        );
        assert!(s.failed_read(retry, Failure::Slow));
        assert!(s.status() == Status::Failed);
        assert!(s.retry(scope(1), |_| panic!()).unwrap().is_none());
    }

    #[test]
    fn flood_denial_and_auth_revocation_cannot_retry() {
        for failure in [Failure::FloodWait(10), Failure::Denied, Failure::Revoked] {
            let mut s = WireSearch::new(scope(1), "query").unwrap();
            let (ticket, _) = s.request(scope(1), |_| None).unwrap().unwrap();
            assert!(s.failed_read(ticket, failure));
            assert!(s.retry(scope(1), |_| panic!()).unwrap().is_none());
        }
    }

    #[test]
    fn revoked_boundary_is_never_resolved_and_wrong_scope_does_not_remove() {
        let mut s = WireSearch::new(scope(1), "query").unwrap();
        let (ticket, _) = s.request(scope(1), |_| None).unwrap().unwrap();
        s.accept(
            scope(1),
            ticket,
            &slice(vec![empty(Some(7), 12)], Some(2), 3),
            |_, _| false,
        )
        .unwrap();
        assert!(!s.revoke_peer(scope(2), PeerId(7)));
        assert!(s.revoke_peer(scope(1), PeerId(7)));
        assert!(
            s.request(scope(1), |_| panic!("revoked cursor must not resolve"))
                .unwrap()
                .is_none()
        );
        assert!(s.status() == Status::Partial);
    }

    fn ordinary(peer: e::Peer, id: i32) -> e::Message {
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&id.to_le_bytes());
        bare.extend_from_slice(&peer.to_bytes());
        bare.extend_from_slice(&123i32.to_le_bytes());
        bare.extend_from_slice(&"fixture".to_owned().to_bytes());
        t::Message::from_bytes(&bare).unwrap().into()
    }
    #[test]
    fn exact_tl_delete_and_revoked_peer_block_late_admission() {
        let user = t::PeerUser { user_id: 7 }.into();
        let channel = t::PeerChannel { channel_id: 7 }.into();
        let mut s = WireSearch::new(scope(1), "query").unwrap();
        let (ticket, _) = s.request(scope(1), |_| None).unwrap().unwrap();
        s.accept(
            scope(1),
            ticket,
            &slice(vec![ordinary(user, 12), ordinary(channel, 12)], None, 2),
            |_, _| true,
        )
        .unwrap();
        assert_eq!(s.hits(scope(1)).len(), 2);
        assert!(s.deleted(scope(1), None, &[12]));
        assert!(s.hits(scope(1)) == [Hit::new(-1_000_000_000_007, 12).unwrap()]);
        assert!(s.status() == Status::Partial);
        let mut pending = WireSearch::new(scope(1), "query").unwrap();
        let (ticket, _) = pending.request(scope(1), |_| None).unwrap().unwrap();
        assert!(pending.revoke_peer(scope(1), PeerId(7)));
        let user = t::PeerUser { user_id: 7 }.into();
        let channel = t::PeerChannel { channel_id: 7 }.into();
        pending
            .accept(
                scope(1),
                ticket,
                &slice(vec![ordinary(user, 12), ordinary(channel, 12)], None, 2),
                |peer, _| {
                    assert!(peer == PeerId(-1_000_000_000_007));
                    true
                },
            )
            .unwrap();
        assert!(pending.hits(scope(1)) == [Hit::new(-1_000_000_000_007, 12).unwrap()]);
    }

    #[test]
    fn flood_hint_ends_paging_without_attempting_payment_or_retry() {
        let mut s = WireSearch::new(scope(1), "query").unwrap();
        let (ticket, _) = s.request(scope(1), |_| None).unwrap().unwrap();
        let e::messages::Messages::Slice(mut page) = slice(vec![empty(Some(7), 12)], Some(2), 3)
        else {
            panic!()
        };
        page.search_flood = Some(
            t::SearchPostsFlood {
                query_is_free: false,
                total_daily: 1,
                remains: 0,
                wait_till: Some(50),
                stars_amount: 1,
            }
            .into(),
        );
        let reply = e::messages::Messages::Slice(page);
        s.accept(scope(1), ticket, &reply, |_, _| false).unwrap();
        assert!(s.status() == Status::Partial);
        assert!(
            s.request(scope(1), |_| panic!("no retry on flood"))
                .unwrap()
                .is_none()
        );
    }
}
