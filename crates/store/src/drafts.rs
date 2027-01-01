// SPDX-License-Identifier: GPL-3.0-or-later
//! A draft snapshot and a newly staged outbox intent have different writers.
//! The slot lock orders both commits and publication of their in-memory
//! revisions. On restart the two encrypted records already agree.

use crate::{AccountGuard, Error, MAX_RECORD, RECORDS, Record, Store};
use redb::ReadableTable;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use zeroize::Zeroizing;

mod cloud_replace;

/// The native draft codec removes just these peers and their cursors. This
/// runs on a writer thread with the slot locked and must not reenter storage.
pub type PruneDrafts = fn(u64, &[i64], &[u8]) -> Result<Zeroizing<Vec<u8>>, Error>;

struct Revisions {
    slot: u64,
    peer: i64,
    saved: AtomicU64,
    consumed: AtomicU64,
}

/// Share one instance per peer within a single account generation. Revisions
/// contain no composer text and never need to be written to the profile.
#[derive(Clone)]
pub struct DraftVersion(Arc<Revisions>);

/// A revision captured when a save or send is queued, before either worker
/// can run. A later edit must carry a higher revision even for identical text.
#[derive(Clone)]
pub struct DraftMark {
    version: DraftVersion,
    request: u64,
}

impl DraftVersion {
    pub fn new(slot: u64, peer: i64) -> Self {
        Self(Arc::new(Revisions {
            slot,
            peer,
            saved: AtomicU64::new(0),
            consumed: AtomicU64::new(0),
        }))
    }

    pub fn at(&self, request: u64) -> DraftMark {
        DraftMark {
            version: self.clone(),
            request,
        }
    }

    pub fn consumed(&self, request: u64) -> bool {
        request != 0 && self.0.consumed.load(Ordering::Acquire) >= request
    }

    pub fn in_use(&self) -> bool {
        Arc::strong_count(&self.0) > 1
    }
}

impl Store {
    /// Write one FIFO snapshot, with one mark per nonempty draft. Earlier
    /// snapshots can still be in the queue after the worker stages a send.
    pub fn write_drafts(
        &self,
        slot: u64,
        bytes: &[u8],
        marks: &[DraftMark],
        prune: PruneDrafts,
    ) -> Result<(), Error> {
        let record = Record::Drafts(slot);
        record.address()?;
        if marks.len() > 4096 || bytes.is_empty() || bytes.len() > MAX_RECORD {
            return Err(Error::Invalid);
        }
        let _guard = self.draft_locks[(slot - 1) as usize]
            .lock()
            .map_err(|_| Error::Unavailable)?;
        let mut seen = HashSet::with_capacity(marks.len());
        let mut stale = Vec::new();
        for mark in marks {
            let revisions = &mark.version.0;
            if revisions.slot != slot
                || revisions.peer == 0
                || mark.request == 0
                || !seen.insert(revisions.peer)
                || mark.request < revisions.saved.load(Ordering::Relaxed)
            {
                return Err(Error::Invalid);
            }
            if mark.version.consumed(mark.request) {
                stale.push(revisions.peer);
            }
        }
        if stale.is_empty() {
            self.write(record, bytes)?;
        } else {
            let updated = prune(slot, &stale, bytes)?;
            if updated.is_empty() {
                return Err(Error::Invalid);
            }
            self.write(record, &updated)?;
        }
        for mark in marks {
            mark.version.0.saved.store(mark.request, Ordering::Relaxed);
        }
        Ok(())
    }
}

impl AccountGuard {
    /// Stage a fresh intent and retire its draft in one durable transaction.
    /// Retries, acknowledgements and local aborts must only update the outbox.
    pub fn publish_intent(
        &self,
        owner: i64,
        peer: i64,
        request: u64,
        outbox: &[u8],
        mark: &DraftMark,
        prune: PruneDrafts,
    ) -> Result<(), Error> {
        let slot = self.index as u64 + 1;
        let revisions = &mark.version.0;
        if revisions.slot != slot
            || revisions.peer != peer
            || mark.request != request
            || peer == 0
            || request == 0
            || outbox.is_empty()
        {
            return Err(Error::Invalid);
        }
        let store = &self.store;
        let address = Record::Outbox(slot).address()?;
        let sealed = store.encrypt(&address, outbox)?;
        let _guard = store.draft_locks[self.index]
            .lock()
            .map_err(|_| Error::Unavailable)?;
        if mark.version.consumed(request) {
            return Err(Error::Invalid);
        }
        let txn = store.db.begin_write().map_err(|_| Error::Unavailable)?;
        {
            let mut table = txn.open_table(RECORDS).map_err(|_| Error::Unavailable)?;
            store.require_session_owner(&table, slot, owner)?;
            table
                .insert(address.as_slice(), sealed.as_slice())
                .map_err(|_| Error::Unavailable)?;
            if revisions.saved.load(Ordering::Relaxed) <= request {
                let key = Record::Drafts(slot).address()?;
                let current = table
                    .get(key.as_slice())
                    .map_err(|_| Error::Unavailable)?
                    .map(|value| store.decrypt(&key, value.value()))
                    .transpose()?;
                if let Some(current) = current {
                    let updated = prune(slot, &[peer], &current)?;
                    if updated.is_empty() {
                        return Err(Error::Invalid);
                    }
                    if updated != current {
                        let sealed = store.encrypt(&key, &updated)?;
                        table
                            .insert(key.as_slice(), sealed.as_slice())
                            .map_err(|_| Error::Unavailable)?;
                    }
                }
            }
        }
        txn.commit().map_err(|_| Error::Unavailable)?;
        // The UI can lose its worker before receiving Pending. Make the
        // durable decision observable before releasing the writer lock.
        revisions.consumed.store(request, Ordering::Release);
        Ok(())
    }
}
