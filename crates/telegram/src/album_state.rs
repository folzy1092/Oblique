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
    Album { key: AlbumKey, ids: Vec<i32> },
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
        })
    }

    /// Synchronously invalidate this generation. Never re-enable it; replace
    /// the entire state with a fresh scope and ask for fresh metadata instead.
    pub fn hide(&mut self) {
        self.hidden = true;
        self.entries.clear();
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
    pub fn page(&mut self, scope: Scope, revision: u64, page: &[Input]) -> Result<(), Error> {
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
        self.entries = next;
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

    /// Stable ascending server message IDs, with contiguous groups only.
    /// Unknown authors, restricted and non-photo rows are barriers. Expired
    /// and revoked rows are omitted but still break a run. Oversized groups
    /// fall back to singles (never truncated albums).
    pub fn rows(&self, scope: Scope, server_now: i64) -> Result<Vec<Row>, Error> {
        self.check(scope)?;
        let mut rows = Vec::new();
        let mut run: Option<(AlbumKey, Vec<i32>)> = None;
        let flush = |run: &mut Option<(AlbumKey, Vec<i32>)>, rows: &mut Vec<Row>| {
            if let Some((key, ids)) = run.take() {
                if (2..=MAX_ALBUM).contains(&ids.len()) {
                    rows.push(Row::Album { key, ids });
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
                    if run.as_ref().is_some_and(|(active, _)| *active != key) {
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
            ids: ids.to_vec(),
        }
    }

    #[test]
    fn late_pages_add_missing_members_without_reordering_or_overwriting() {
        let mut state = AlbumState::new(S, false).unwrap();
        state.page(S, 2, &[photo(4), photo(3)]).unwrap();
        let mut old = photo(4);
        old.sender = Some(Sender::User(77));
        state.page(S, 1, &[photo(2), old]).unwrap();
        assert_eq!(state.rows(S, 10).unwrap(), vec![album(&[2, 3, 4])]);
        state.page(S, 2, &[photo(4)]).unwrap();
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
            .page(S, 1, &[photo(1), photo(2), b, c, photo(5)])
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
            .page(S, 1, &[photo(1), photo(2), restricted, expires, photo(5)])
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
        state.page(S, 2, &[photo(2)]).unwrap();
        assert_eq!(
            state.rows(S, 10).unwrap(),
            vec![Row::Single(1), Row::Single(3), Row::Single(5)]
        );
        state.hide();
        assert_eq!(state.page(S, 3, &[photo(1)]), Err(Error::Hidden));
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
            assert_eq!(state.page(other, 1, &[photo(1)]), Err(Error::Stale));
        }
        state.page(S, 1, &[photo(1)]).unwrap();
        let mut conflict = photo(1);
        conflict.grouped_id = Some(999);
        assert_eq!(
            state.page(S, 1, &[photo(2), conflict]),
            Err(Error::Conflict)
        );
        assert_eq!(state.rows(S, 0).unwrap(), vec![Row::Single(1)]);
    }

    #[test]
    fn oversized_album_and_page_are_not_silently_truncated() {
        let mut state = AlbumState::new(S, false).unwrap();
        let page: Vec<_> = (1..=11).map(photo).collect();
        state.page(S, 1, &page).unwrap();
        assert_eq!(
            state.rows(S, 0).unwrap(),
            (1..=11).map(Row::Single).collect::<Vec<_>>()
        );
        let oversized: Vec<_> = (1..=129).map(photo).collect();
        assert_eq!(state.page(S, 2, &oversized), Err(Error::InvalidPage));
        assert_eq!(state.rows(S, 0).unwrap().len(), 11);
    }

    #[test]
    fn capacity_and_duplicate_validation_preserve_prior_state() {
        let mut state = AlbumState::new(S, false).unwrap();
        state
            .page(S, 1, &(1..=128).map(photo).collect::<Vec<_>>())
            .unwrap();
        state
            .page(S, 1, &(129..=256).map(photo).collect::<Vec<_>>())
            .unwrap();
        assert_eq!(
            state.page(S, 2, &[photo(1), photo(1)]),
            Err(Error::InvalidPage)
        );
        assert_eq!(state.page(S, 2, &[photo(257)]), Err(Error::Capacity));
        assert_eq!(state.rows(S, 0).unwrap().len(), 256);
        assert_eq!(state.revoke(S, 999), Err(Error::Capacity));
        assert_eq!(state.rows(S, 0), Err(Error::Hidden));
    }
}
