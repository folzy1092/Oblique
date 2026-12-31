// SPDX-License-Identifier: GPL-3.0-or-later
//! Isolated metadata-only projection for ordinary photo albums (NET-06).
//! This module does not load, reveal, export, or store pictures or captions.
//! Adapter contract: use authoritative TL Message.grouped_id and typed
//! Message.from_id, never Byline.group (a visual grouping hash). Do not guess
//! an author when from_id is absent. Message.extra.kind/picture/protected/
//! expires and Picture.spoiler must be checked before passing a photo.
//! The existing single-message renderer remains responsible for rights and
//! expiry; call revoke for every deletion/rights-loss event. Page revisions
//! are assigned at request issuance, not response arrival. A new account,
//! peer, timeline reset, or streamer toggle requires a new generation.
//! Only a complete, unfiltered authoritative history page can prove adjacency.
//! Numeric message-ID gaps alone neither prove nor disprove continuity.

use std::collections::{BTreeMap, BTreeSet};

pub const MAX_ROWS: usize = 256;
pub const MAX_PAGE: usize = 128;
pub const MAX_ALBUM: usize = 10;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Scope {
    pub account: u64,
    pub generation: u64,
    pub peer: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Sender {
    User(i64),
    Chat(i64),
    Channel(i64),
}

impl Sender {
    fn valid(self) -> bool {
        match self {
            Self::User(id) | Self::Chat(id) | Self::Channel(id) => id > 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct AlbumKey {
    scope: Scope,
    sender: Sender,
    grouped_id: i64,
}

/// Only an ordinary photo with known shape, not protected, withheld, spoiler,
/// or scheduled, may be eligible. Time-limited content never joins an album.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Input {
    pub id: i32,
    pub grouped_id: Option<i64>,
    pub sender: Option<Sender>,
    pub ordinary_photo_allowed: bool,
    pub expires: Option<i64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Row {
    /// An existing standalone timeline row, not permission to load its media.
    Single(i32),
    /// Message IDs only. The caller must revalidate each before rendering.
    /// Use (key, first_id) as row identity: a key may recur after a gap.
    Album {
        key: AlbumKey,
        first_id: i32,
        ids: Vec<i32>,
    },
}

/// Explicit evidence supplied by the history adapter, not inferred from IDs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Continuity {
    /// Search/filtered/incomplete page, or coverage is otherwise unknown.
    Unknown,
    /// All intervening timeline rows are present in this page, including
    /// non-photos, and belong to this exact account/peer/generation.
    CompletePage,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidScope,
    Stale,
    Hidden,
    InvalidPage,
    Capacity,
    Conflict,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Entry {
    revision: u64,
    key: Option<AlbumKey>,
    expires: Option<i64>,
    revoked: bool,
}

pub struct AlbumState {
    scope: Scope,
    hidden: bool,
    entries: BTreeMap<i32, Entry>,
    /// Certified adjacent pairs and the revision that proved each pair.
    /// At most MAX_ROWS - 1 current pairs.
    adjacent: BTreeMap<(i32, i32), u64>,
    /// An ambiguous peerless row cannot be assigned a barrier ID; no page at
    /// or before this revision may create fresh continuity certificates.
    continuity_fence: u64,
}

impl AlbumState {
    pub fn new(scope: Scope, streamer: bool) -> Result<Self, Error> {
        if scope.account == 0 || scope.generation == 0 || scope.peer == 0 {
            return Err(Error::InvalidScope);
        }
        Ok(Self {
            scope,
            hidden: streamer,
            entries: BTreeMap::new(),
            adjacent: BTreeMap::new(),
            continuity_fence: 0,
        })
    }

    /// Synchronously invalidate this generation. Never re-enable it; replace
    /// the entire state with a fresh scope and ask for fresh metadata instead.
    pub fn hide(&mut self) {
        self.hidden = true;
        self.entries.clear();
        self.adjacent.clear();
    }

    fn check(&self, scope: Scope) -> Result<(), Error> {
        if scope != self.scope {
            return Err(Error::Stale);
        }
        if self.hidden {
            return Err(Error::Hidden);
        }
        Ok(())
    }

    /// A bounded page update is atomic. No silent eviction: the caller must
    /// rotate the window/generation if capacity is reached.
    pub fn page(
        &mut self,
        scope: Scope,
        revision: u64,
        continuity: Continuity,
        page: &[Input],
    ) -> Result<(), Error> {
        self.check(scope)?;
        if revision == 0 || page.len() > MAX_PAGE {
            return Err(Error::InvalidPage);
        }
        let mut next = self.entries.clone();
        let mut seen = BTreeSet::new();
        for row in page {
            if row.id <= 0 || !seen.insert(row.id) {
                return Err(Error::InvalidPage);
            }
            let key = match (row.grouped_id, row.sender) {
                (Some(grouped_id), Some(sender))
                    if row.ordinary_photo_allowed
                        && row.expires.is_none()
                        && sender.valid()
                        && grouped_id != 0 =>
                {
                    Some(AlbumKey {
                        scope,
                        sender,
                        grouped_id,
                    })
                }
                _ => None,
            };
            let entry = Entry {
                revision,
                key,
                expires: row.expires,
                revoked: false,
            };
            if let Some(old) = next.get(&row.id) {
                if old.revoked || old.revision > revision {
                    continue;
                }
                if old.revision == revision && *old != entry {
                    return Err(Error::Conflict);
                }
            }
            if !next.contains_key(&row.id) && next.len() == MAX_ROWS {
                return Err(Error::Capacity);
            }
            next.insert(row.id, entry);
        }
        // Keep only certificates for pairs that remain neighbours in the
        // current ordered projection. An interposed row invalidates the old
        // pair permanently, until a fresh complete page proves new adjacency.
        let current: Vec<_> = next.keys().copied().collect();
        let neighbours: BTreeSet<_> = current.windows(2).map(|p| (p[0], p[1])).collect();
        let mut adjacent: BTreeMap<_, _> = self
            .adjacent
            .iter()
            .filter_map(|(&edge, &rev)| neighbours.contains(&edge).then_some((edge, rev)))
            .collect();
        if continuity == Continuity::CompletePage && revision > self.continuity_fence {
            let ids: Vec<_> = seen.into_iter().collect();
            for pair in ids.windows(2) {
                let edge = (pair[0], pair[1]);
                // A stale page may fill missing rows, but never establish a
                // new bridge touching a newer or revoked endpoint.
                if neighbours.contains(&edge)
                    && [edge.0, edge.1].iter().all(|id| {
                        next.get(id)
                            .is_some_and(|e| !e.revoked && e.revision <= revision)
                    })
                {
                    adjacent
                        .entry(edge)
                        .and_modify(|previous| *previous = (*previous).max(revision))
                        .or_insert(revision);
                }
            }
        }
        self.entries = next;
        self.adjacent = adjacent;
        Ok(())
    }

    /// Fail closed on ambiguous coverage in this exact generation. Do not
    /// guess the peer or invent a row ID. Older/delayed pages cannot recreate
    /// certificates removed here; newer authoritative proof is preserved.
    pub fn invalidate_continuity(&mut self, scope: Scope, revision: u64) -> Result<(), Error> {
        self.check(scope)?;
        if revision == 0 {
            return Err(Error::InvalidPage);
        }
        self.continuity_fence = self.continuity_fence.max(revision);
        self.adjacent
            .retain(|_, proved| *proved > self.continuity_fence);
        Ok(())
    }

    /// A tombstone prevents late pages reviving a removed or restricted row.
    /// On capacity failure, fail closed by disabling the entire projection.
    pub fn revoke(&mut self, scope: Scope, id: i32) -> Result<(), Error> {
        self.check(scope)?;
        if id <= 0 {
            return Err(Error::InvalidPage);
        }
        if !self.entries.contains_key(&id) && self.entries.len() == MAX_ROWS {
            self.hide();
            return Err(Error::Capacity);
        }
        self.entries.insert(
            id,
            Entry {
                revision: u64::MAX,
                key: None,
                expires: None,
                revoked: true,
            },
        );
        Ok(())
    }

    /// Stable ascending server message IDs, with certified contiguous groups.
    /// Unproven gaps, unknown authors, restricted and non-photo rows are barriers. Expired
    /// and revoked rows are omitted but still break a run. Oversized groups
    /// fall back to singles (never truncated albums).
    pub fn rows(&self, scope: Scope, server_now: i64) -> Result<Vec<Row>, Error> {
        self.check(scope)?;
        let mut rows = Vec::new();
        let mut run: Option<(AlbumKey, Vec<i32>)> = None;
        let flush = |run: &mut Option<(AlbumKey, Vec<i32>)>, rows: &mut Vec<Row>| {
            if let Some((key, ids)) = run.take() {
                if (2..=MAX_ALBUM).contains(&ids.len()) {
                    rows.push(Row::Album {
                        key,
                        first_id: ids[0],
                        ids,
                    });
                } else {
                    rows.extend(ids.into_iter().map(Row::Single));
                }
            }
        };
        // If a key has too many members even across barriers, do not group any.
        let mut counts = BTreeMap::new();
        for entry in self.entries.values() {
            if let Some(key) = entry.key {
                *counts.entry(key).or_insert(0usize) += 1;
            }
        }
        for (&id, entry) in &self.entries {
            if entry.revoked || entry.expires.is_some_and(|at| at <= server_now) {
                flush(&mut run, &mut rows);
                continue;
            }
            match entry.key.filter(|k| counts[k] <= MAX_ALBUM) {
                Some(key) => {
                    if run.as_ref().is_some_and(|(active, ids)| {
                        *active != key
                            || ids
                                .last()
                                .is_none_or(|last| !self.adjacent.contains_key(&(*last, id)))
                    }) {
                        flush(&mut run, &mut rows);
                    }
                    run.get_or_insert_with(|| (key, Vec::new())).1.push(id);
                }
                None => {
                    flush(&mut run, &mut rows);
                    rows.push(Row::Single(id));
                }
            }
        }
        flush(&mut run, &mut rows);
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const S: Scope = Scope {
        account: 1,
        generation: 1,
        peer: -99,
    };
    fn photo(id: i32) -> Input {
        Input {
            id,
            grouped_id: Some(777),
            sender: Some(Sender::User(3)),
            ordinary_photo_allowed: true,
            expires: None,
        }
    }
    fn album(ids: &[i32]) -> Row {
        Row::Album {
            key: AlbumKey {
                scope: S,
                sender: Sender::User(3),
                grouped_id: 777,
            },
            first_id: ids[0],
            ids: ids.to_vec(),
        }
    }

    #[test]
    fn late_pages_add_missing_members_without_reordering_or_overwriting() {
        let mut state = AlbumState::new(S, false).unwrap();
        state
            .page(S, 2, Continuity::CompletePage, &[photo(4), photo(3)])
            .unwrap();
        let mut old = photo(4);
        old.sender = Some(Sender::User(77));
        state
            .page(S, 1, Continuity::CompletePage, &[photo(2), old])
            .unwrap();
        assert_eq!(
            state.rows(S, 10).unwrap(),
            vec![Row::Single(2), album(&[3, 4])]
        );
        state
            .page(S, 2, Continuity::CompletePage, &[photo(4)])
            .unwrap();
        assert_eq!(
            state.rows(S, 10).unwrap(),
            vec![Row::Single(2), album(&[3, 4])]
        );
        state
            .page(S, 3, Continuity::CompletePage, &[photo(2), photo(3)])
            .unwrap();
        assert_eq!(state.rows(S, 10).unwrap(), vec![album(&[2, 3, 4])]);
    }

    #[test]
    fn sender_namespace_and_unknown_sender_keep_rows_separate() {
        let mut state = AlbumState::new(S, false).unwrap();
        let mut b = photo(3);
        b.sender = Some(Sender::Channel(3));
        let mut c = photo(4);
        c.sender = None;
        state
            .page(
                S,
                1,
                Continuity::CompletePage,
                &[photo(1), photo(2), b, c, photo(5)],
            )
            .unwrap();
        assert_eq!(
            state.rows(S, 0).unwrap(),
            vec![
                album(&[1, 2]),
                Row::Single(3),
                Row::Single(4),
                Row::Single(5)
            ]
        );
    }

    #[test]
    fn rights_expiry_revocation_and_streamer_fail_closed() {
        let mut state = AlbumState::new(S, false).unwrap();
        let mut restricted = photo(3);
        restricted.ordinary_photo_allowed = false;
        let mut expires = photo(4);
        expires.expires = Some(10);
        state
            .page(
                S,
                1,
                Continuity::CompletePage,
                &[photo(1), photo(2), restricted, expires, photo(5)],
            )
            .unwrap();
        assert_eq!(
            state.rows(S, 9).unwrap(),
            vec![
                album(&[1, 2]),
                Row::Single(3),
                Row::Single(4),
                Row::Single(5)
            ]
        );
        state.revoke(S, 2).unwrap();
        state
            .page(S, 2, Continuity::CompletePage, &[photo(2)])
            .unwrap();
        assert_eq!(
            state.rows(S, 10).unwrap(),
            vec![Row::Single(1), Row::Single(3), Row::Single(5)]
        );
        state.hide();
        assert_eq!(
            state.page(S, 3, Continuity::CompletePage, &[photo(1)]),
            Err(Error::Hidden)
        );
        assert_eq!(state.rows(S, 10), Err(Error::Hidden));
    }

    #[test]
    fn mismatched_scope_and_same_revision_conflict_are_atomic() {
        let mut state = AlbumState::new(S, false).unwrap();
        for other in [
            Scope { account: 2, ..S },
            Scope { generation: 2, ..S },
            Scope { peer: 7, ..S },
        ] {
            assert_eq!(
                state.page(other, 1, Continuity::CompletePage, &[photo(1)]),
                Err(Error::Stale)
            );
        }
        state
            .page(S, 1, Continuity::CompletePage, &[photo(1)])
            .unwrap();
        let mut conflict = photo(1);
        conflict.grouped_id = Some(999);
        assert_eq!(
            state.page(S, 1, Continuity::CompletePage, &[photo(2), conflict]),
            Err(Error::Conflict)
        );
        assert_eq!(state.rows(S, 0).unwrap(), vec![Row::Single(1)]);
    }

    #[test]
    fn oversized_album_and_page_are_not_silently_truncated() {
        let mut state = AlbumState::new(S, false).unwrap();
        let page: Vec<_> = (1..=11).map(photo).collect();
        state.page(S, 1, Continuity::CompletePage, &page).unwrap();
        assert_eq!(
            state.rows(S, 0).unwrap(),
            (1..=11).map(Row::Single).collect::<Vec<_>>()
        );
        let oversized: Vec<_> = (1..=129).map(photo).collect();
        assert_eq!(
            state.page(S, 2, Continuity::CompletePage, &oversized),
            Err(Error::InvalidPage)
        );
        assert_eq!(state.rows(S, 0).unwrap().len(), 11);
    }

    #[test]
    fn disjoint_windows_need_explicit_fresh_bridge_and_distinct_row_ids() {
        let mut state = AlbumState::new(S, false).unwrap();
        // Non-consecutive Telegram IDs may still be adjacent in a complete page.
        state
            .page(S, 2, Continuity::CompletePage, &[photo(1), photo(9)])
            .unwrap();
        state
            .page(S, 3, Continuity::CompletePage, &[photo(100), photo(103)])
            .unwrap();
        let separate = vec![album(&[1, 9]), album(&[100, 103])];
        assert_eq!(state.rows(S, 0).unwrap(), separate);
        // Unknown/filtered coverage cannot certify the interval.
        state
            .page(S, 4, Continuity::Unknown, &[photo(9), photo(100)])
            .unwrap();
        assert_eq!(state.rows(S, 0).unwrap(), separate);
        // A stale bridge and a different generation must not join the groups.
        state
            .page(S, 1, Continuity::CompletePage, &[photo(9), photo(100)])
            .unwrap();
        assert_eq!(
            state.page(
                Scope { generation: 2, ..S },
                5,
                Continuity::CompletePage,
                &[photo(9), photo(100)]
            ),
            Err(Error::Stale)
        );
        assert_eq!(state.rows(S, 0).unwrap(), separate);
        state
            .page(S, 5, Continuity::CompletePage, &[photo(9), photo(100)])
            .unwrap();
        assert_eq!(state.rows(S, 0).unwrap(), vec![album(&[1, 9, 100, 103])]);
    }

    #[test]
    fn unknown_page_and_interposed_row_cannot_join_across_unproven_gaps() {
        let mut state = AlbumState::new(S, false).unwrap();
        state
            .page(S, 1, Continuity::Unknown, &[photo(1), photo(9)])
            .unwrap();
        assert_eq!(
            state.rows(S, 0).unwrap(),
            vec![Row::Single(1), Row::Single(9)]
        );
        state
            .page(S, 2, Continuity::CompletePage, &[photo(1), photo(9)])
            .unwrap();
        assert_eq!(state.rows(S, 0).unwrap(), vec![album(&[1, 9])]);
        state.page(S, 3, Continuity::Unknown, &[photo(5)]).unwrap();
        assert_eq!(
            state.rows(S, 0).unwrap(),
            vec![Row::Single(1), Row::Single(5), Row::Single(9)]
        );
        state
            .page(
                S,
                4,
                Continuity::CompletePage,
                &[photo(1), photo(5), photo(9)],
            )
            .unwrap();
        assert_eq!(state.rows(S, 0).unwrap(), vec![album(&[1, 5, 9])]);
    }

    #[test]
    fn ambiguity_revokes_older_proofs_without_destroying_newer_proof() {
        let mut state = AlbumState::new(S, false).unwrap();
        state
            .page(S, 1, Continuity::CompletePage, &[photo(1), photo(9)])
            .unwrap();
        state
            .page(S, 4, Continuity::CompletePage, &[photo(100), photo(103)])
            .unwrap();
        assert_eq!(
            state.invalidate_continuity(Scope { generation: 2, ..S }, 2),
            Err(Error::Stale)
        );
        assert_eq!(
            state.rows(S, 0).unwrap(),
            vec![album(&[1, 9]), album(&[100, 103])]
        );
        state.invalidate_continuity(S, 2).unwrap();
        let separate = vec![Row::Single(1), Row::Single(9), album(&[100, 103])];
        assert_eq!(state.rows(S, 0).unwrap(), separate);
        state
            .page(S, 1, Continuity::CompletePage, &[photo(1), photo(9)])
            .unwrap();
        state
            .page(S, 2, Continuity::CompletePage, &[photo(1), photo(9)])
            .unwrap();
        assert_eq!(state.rows(S, 0).unwrap(), separate);
        state
            .page(S, 3, Continuity::CompletePage, &[photo(1), photo(9)])
            .unwrap();
        assert_eq!(
            state.rows(S, 0).unwrap(),
            vec![album(&[1, 9]), album(&[100, 103])]
        );
        state.invalidate_continuity(S, 1).unwrap();
        assert_eq!(
            state.rows(S, 0).unwrap(),
            vec![album(&[1, 9]), album(&[100, 103])]
        );
    }

    #[test]
    fn capacity_and_duplicate_validation_preserve_prior_state() {
        let mut state = AlbumState::new(S, false).unwrap();
        state
            .page(
                S,
                1,
                Continuity::CompletePage,
                &(1..=128).map(photo).collect::<Vec<_>>(),
            )
            .unwrap();
        state
            .page(
                S,
                1,
                Continuity::CompletePage,
                &(129..=256).map(photo).collect::<Vec<_>>(),
            )
            .unwrap();
        assert_eq!(
            state.page(S, 2, Continuity::CompletePage, &[photo(1), photo(1)]),
            Err(Error::InvalidPage)
        );
        assert_eq!(
            state.page(S, 2, Continuity::CompletePage, &[photo(257)]),
            Err(Error::Capacity)
        );
        assert_eq!(state.rows(S, 0).unwrap().len(), 256);
        assert_eq!(state.revoke(S, 999), Err(Error::Capacity));
        assert_eq!(state.rows(S, 0), Err(Error::Hidden));
    }
}
