// SPDX-License-Identifier: GPL-3.0-or-later
//! Durable slot bindings. No secondary plaintext index or account roster is
//! needed. At most 100 small, authenticated owner records are examined.

use crate::{AccountGuard, Error, NONCE_BYTES, RECORDS, Record, Store};
use redb::{ReadableDatabase, ReadableTable};
use std::sync::atomic::Ordering;
use zeroize::Zeroizing;

// Match the user ID domain of grammers-session 0.12 PeerId::user. The
// self-user placeholder, chat IDs and channel IDs cannot own a slot.
fn valid(owner: i64) -> bool {
    (1..=0xff_ffff_ffff).contains(&owner)
}

fn decode(bytes: &[u8]) -> Option<i64> {
    let value = i64::from_le_bytes(bytes.try_into().ok()?);
    valid(value).then_some(value)
}

type Bytes = &'static [u8];

fn present(table: &impl ReadableTable<Bytes, Bytes>, record: Record) -> Result<bool, Error> {
    Ok(table
        .get(record.address()?.as_slice())
        .map_err(|_| Error::Unavailable)?
        .is_some())
}

impl Store {
    fn owner_at(
        &self,
        table: &impl ReadableTable<Bytes, Bytes>,
        slot: u64,
    ) -> Result<Option<i64>, Error> {
        let address = Record::Owner(slot).address()?;
        let Some(record) = table
            .get(address.as_slice())
            .map_err(|_| Error::Unavailable)?
        else {
            return Ok(None);
        };
        if record.value().len() != NONCE_BYTES + 16 + size_of::<i64>() {
            return Err(Error::Corrupt);
        }
        let clear = self.decrypt(&address, record.value())?;
        decode(&clear).map(Some).ok_or(Error::Corrupt)
    }

    // An ownerless slot must have neither a session nor drafts. A pending
    // login throttle may have written an outbox before the first sign-in.
    // Bound slots require no session or draft lookups during a roster scan.
    fn checked_owner(
        &self,
        table: &impl ReadableTable<Bytes, Bytes>,
        slot: u64,
    ) -> Result<Option<i64>, Error> {
        let current = self.owner_at(table, slot)?;
        if current.is_none()
            && (present(table, Record::Session(slot))? || present(table, Record::Drafts(slot))?)
        {
            return Err(Error::Corrupt);
        }
        Ok(current)
    }

    // Sending requires the same bound, signed-in identity checked at
    // connect. Check again in the transaction that publishes the intent.
    pub(super) fn require_session_owner(
        &self,
        table: &impl ReadableTable<Bytes, Bytes>,
        slot: u64,
        owner: i64,
    ) -> Result<(), Error> {
        if self.checked_owner(table, slot)? != Some(owner)
            || !present(table, Record::Session(slot))?
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }

    // One damaged slot must not lock unrelated, already-bound users out.
    // Only ignore a malformed *other* binding when no new claim is possible.
    // A storage read error still fails closed, as does a known duplicate.
    fn unique_owner(
        &self,
        table: &impl ReadableTable<Bytes, Bytes>,
        slot: u64,
        owner: i64,
    ) -> Result<bool, Error> {
        for other in 1..=100 {
            if other != slot {
                match self.owner_at(table, other) {
                    Ok(Some(found)) if found == owner => return Ok(false),
                    Ok(_) | Err(Error::Corrupt) => {}
                    Err(err) => return Err(err),
                }
            }
        }
        Ok(true)
    }

    // A new claim requires a fully known roster, including signed-out owners.
    // This check runs twice: before starting a login and under the writer
    // transaction that actually reserves the newly verified owner.
    fn can_claim(
        &self,
        table: &impl ReadableTable<Bytes, Bytes>,
        slot: u64,
        candidate: Option<i64>,
    ) -> Result<bool, Error> {
        let mut known = Zeroizing::new(Vec::with_capacity(100));
        for other in 1..=100 {
            if other != slot
                && let Some(owner) = self.checked_owner(table, other)?
            {
                if candidate == Some(owner) || known.contains(&owner) {
                    return Ok(false);
                }
                known.push(owner);
            }
        }
        Ok(true)
    }

    fn bind_unique(&self, slot: u64, owner: i64, session: Option<&[u8]>) -> Result<bool, Error> {
        if !valid(owner) {
            return Err(Error::Invalid);
        }
        // Seal the potentially large snapshot before taking the profile writer
        // lock. No plaintext or partially installed binding reaches the table.
        let session = if let Some(bytes) = session {
            if bytes.is_empty() {
                return Err(Error::Invalid);
            }
            let address = Record::Session(slot).address()?;
            Some((address, self.encrypt(&address, bytes)?))
        } else {
            None
        };
        // A read followed by a separate write would let two different
        // leased slots claim the same user. Redb serializes this whole check
        // and insertion against every other profile writer.
        let txn = self.db.begin_write().map_err(|_| Error::Unavailable)?;
        {
            let mut table = txn.open_table(RECORDS).map_err(|_| Error::Unavailable)?;
            if let Some(saved) = self.checked_owner(&table, slot)? {
                if saved != owner || !self.unique_owner(&table, slot, owner)? {
                    return Ok(false);
                }
                if session.is_none() {
                    return Ok(true);
                }
            } else {
                if !self.can_claim(&table, slot, Some(owner))? {
                    return Ok(false);
                }
                let address = Record::Owner(slot).address()?;
                let clear = Zeroizing::new(owner.to_le_bytes());
                let sealed = self.encrypt(&address, clear.as_slice())?;
                table
                    .insert(address.as_slice(), sealed.as_slice())
                    .map_err(|_| Error::Unavailable)?;
            }
            if let Some((address, sealed)) = session {
                table
                    .insert(address.as_slice(), sealed.as_slice())
                    .map_err(|_| Error::Unavailable)?;
            }
        }
        txn.commit().map_err(|_| Error::Unavailable)?;
        Ok(true)
    }

    // The generic record API cannot change, duplicate or race a binding.
    pub(super) fn write_owner(&self, slot: u64, data: &[u8]) -> Result<(), Error> {
        let owner = decode(data).ok_or(Error::Invalid)?;
        let lease = &self.leases[(slot - 1) as usize]; // address() checked the slot.
        if lease.swap(true, Ordering::Acquire) {
            return Err(Error::Unavailable);
        }
        let result = self.bind_unique(slot, owner, None);
        lease.store(false, Ordering::Release);
        if result? { Ok(()) } else { Err(Error::Invalid) }
    }
}

impl AccountGuard {
    /// Read-only check before any transport exists. Supply the owner decoded
    /// from the authenticated session, or None for an empty/signed-out slot.
    /// False indicates a duplicate or a different owner. Missing or damaged
    /// bindings on populated slots fail with an error and are never repaired.
    pub fn verify_owner(&self, session_owner: Option<i64>) -> Result<bool, Error> {
        let slot = self.index as u64 + 1;
        let txn = self.store.db.begin_read().map_err(|_| Error::Unavailable)?;
        let table = txn.open_table(RECORDS).map_err(|_| Error::Corrupt)?;
        let saved = self.store.checked_owner(&table, slot)?;
        let has_session = saved.is_some() && present(&table, Record::Session(slot))?;
        if has_session != session_owner.is_some() {
            return Err(Error::Corrupt);
        }
        if session_owner.is_some() && saved != session_owner {
            return Ok(false);
        }
        match saved {
            Some(owner) => self.store.unique_owner(&table, slot, owner),
            None => self.store.can_claim(&table, slot, None),
        }
    }

    /// Atomically reserve an owner after Telegram has confirmed this identity.
    /// Returning false leaves every slot unchanged.
    pub fn bind_owner(&self, owner: i64) -> Result<bool, Error> {
        self.store.bind_unique(self.index as u64 + 1, owner, None)
    }

    /// Publish the worker's validated session and its verified owner in a
    /// single transaction. A conflict leaves the existing session untouched.
    pub fn publish_session(&self, owner: i64, session: &[u8]) -> Result<bool, Error> {
        self.store
            .bind_unique(self.index as u64 + 1, owner, Some(session))
    }
}
