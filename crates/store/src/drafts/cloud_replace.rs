// SPDX-License-Identifier: GPL-3.0-or-later
//! Conditional, durable replacement of a cloud-draft comparison. The native
//! codec alone knows the draft and cursor format; storage handles the exact
//! record comparison, owner binding and draft/outbox writer ordering.

use super::{DraftMark, Error, MAX_RECORD, Ordering, RECORDS, ReadableTable, Record, Store};

impl Store {
    /// Compare the exact decrypted draft record, with absence distinct from
    /// any present record, and replace it in the same transaction. `Ok(false)`
    /// means the record changed; neither disk nor revision is changed.
    ///
    /// The caller must own the live account/editor scope, have obtained a
    /// fresh authoritative cloud comparison and explicit choice, and verify
    /// that only the admitted ordinary draft and its cursor differ in the
    /// native codec. Do not retain or log the supplied clear records.
    ///
    /// Pause/drain the local snapshot writer before comparing; a queued
    /// snapshot made when the selected draft was empty may have no mark for
    /// that peer. Reserve a newer request than *every* prior snapshot and
    /// submission using the same peer's DraftVersion. This operation is not
    /// a grant of network access, a send, a prune, or an outbox retry.
    pub fn compare_write_draft_record(
        &self,
        slot: u64,
        owner: i64,
        peer: i64,
        mark: &DraftMark,
        expected: Option<&[u8]>,
        replacement: &[u8],
    ) -> Result<bool, Error> {
        let address = Record::Drafts(slot).address()?;
        let revisions = &mark.version.0;
        if !(1..=0xff_ffff_ffff).contains(&peer)
            || peer == owner
            || revisions.slot != slot
            || revisions.peer != peer
            || mark.request == 0
            || expected.is_some_and(|bytes| bytes.is_empty() || bytes.len() > MAX_RECORD)
            || replacement.is_empty()
            || replacement.len() > MAX_RECORD
        {
            return Err(Error::Invalid);
        }

        // Match write_drafts and AccountGuard::publish_intent: slot lock
        // before the redb writer, keeping publication of the mark ordered
        // with both autosave and the durable send/prune transaction.
        let _guard = self.draft_locks[(slot - 1) as usize]
            .lock()
            .map_err(|_| Error::Unavailable)?;
        if mark.request <= revisions.saved.load(Ordering::Relaxed)
            || mark.version.consumed(mark.request)
        {
            return Err(Error::Invalid);
        }
        let txn = self.db.begin_write().map_err(|_| Error::Unavailable)?;
        {
            let mut table = txn.open_table(RECORDS).map_err(|_| Error::Unavailable)?;
            self.require_session_owner(&table, slot, owner)?;
            let current = table
                .get(address.as_slice())
                .map_err(|_| Error::Unavailable)?
                .map(|value| self.decrypt(&address, value.value()))
                .transpose()?;
            if current.as_deref().map(Vec::as_slice) != expected {
                // In particular, never replace a record changed by a
                // concurrent send, even if its other peer was pruned.
                return Ok(false);
            }
            let sealed = self.encrypt(&address, replacement)?;
            table
                .insert(address.as_slice(), sealed.as_slice())
                .map_err(|_| Error::Unavailable)?;
        }
        txn.commit().map_err(|_| Error::Unavailable)?;
        // A later old submission must see the newer revision even when its
        // text has been retyped byte for byte. Never report success earlier.
        revisions.saved.store(mark.request, Ordering::Relaxed);
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
