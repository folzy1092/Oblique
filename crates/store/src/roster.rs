// SPDX-License-Identifier: GPL-3.0-or-later
//! Presence in an unlocked Oblique database. This is never proof of a
//! valid session and must not be used to grant access to conversations.
use crate::{Error, RECORDS, Record, Store};
use redb::ReadableDatabase;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocalStatus {
    /// No owner, session or drafts. A login throttle may still be in force.
    Unbound,
    /// Local conversation data stays bound to this owner after sign out.
    Bound,
    /// The worker still has to check identity, integrity and authorization.
    SessionRecord,
    /// Opening a different identity here would risk exposing previous data.
    MissingOwner,
}

impl Store {
    /// Before adding a slot, even a leftover outbox must prevent reuse.
    /// A slot without a session can still hold drafts or throttling state.
    pub fn vacant(&self, slot: u64) -> Result<bool, Error> {
        let txn = self.db.begin_read().map_err(|_| Error::Unavailable)?;
        let table = txn.open_table(RECORDS).map_err(|_| Error::Corrupt)?;
        for record in [
            Record::Owner(slot),
            Record::Session(slot),
            Record::Drafts(slot),
            Record::Outbox(slot),
        ] {
            if table
                .get_owned(&record.address()?[..])
                .map_err(|_| Error::Corrupt)?
                .is_some()
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Return a consistent snapshot in the caller's display order. No payload
    /// is decoded, decrypted, copied into a Vec or passed to the renderer.
    pub fn local_status(&self, slots: &[u64]) -> Result<Vec<(u64, LocalStatus)>, Error> {
        if slots.is_empty() || slots.len() > 100 {
            return Err(Error::Invalid);
        }
        let txn = self.db.begin_read().map_err(|_| Error::Unavailable)?;
        let table = txn.open_table(RECORDS).map_err(|_| Error::Corrupt)?;
        let exists = |record: Record| -> Result<bool, Error> {
            table
                .get_owned(&record.address()?[..])
                .map(|entry| entry.is_some())
                .map_err(|_| Error::Corrupt)
        };
        let mut seen = [false; 100];
        let mut result = Vec::with_capacity(slots.len());
        for &slot in slots {
            if !(1..=100).contains(&slot) || std::mem::replace(&mut seen[(slot - 1) as usize], true)
            {
                return Err(Error::Invalid);
            }
            let owner = exists(Record::Owner(slot))?;
            let session = exists(Record::Session(slot))?;
            let status = match (owner, session) {
                (true, true) => LocalStatus::SessionRecord,
                (true, false) => LocalStatus::Bound,
                (false, false) if !exists(Record::Drafts(slot))? => LocalStatus::Unbound,
                (false, _) => LocalStatus::MissingOwner,
            };
            result.push((slot, status));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use LocalStatus::*;

    #[test]
    fn snapshots_never_open_session_payloads_or_change_slot_order() {
        let tmp = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let base = tmp.path().canonicalize().unwrap();
        #[cfg(not(unix))]
        let base = tmp.path().to_path_buf();
        let root = base.join("synthetic");
        let pass = b"test-only-roster-phrase";
        let slots = [7, 3, 6, 5, 4, 2, 1];
        let store = Store::create(&root, pass, b"fixture").unwrap();
        for n in [1, 2, 3, 6] {
            store
                .write(Record::Owner(n), &(n as i64).to_le_bytes())
                .unwrap();
        }
        for n in [1, 3, 5, 6] {
            store
                .write(Record::Session(n), b"opaque-test-data")
                .unwrap();
        }
        store.write(Record::Drafts(4), b"fixture").unwrap();
        store.write(Record::Outbox(7), b"throttle").unwrap();
        // An invalid encrypted record must remain merely a presence indicator.
        // Reading the value here would either fail or give false assurance.
        let damaged = Record::Session(6);
        store
            .put(&damaged.address().unwrap(), Some(b"bad"))
            .unwrap();
        assert_eq!(store.read(damaged), Err(Error::Corrupt));
        let expected = [
            (7, Unbound),
            (3, SessionRecord),
            (6, SessionRecord),
            (5, MissingOwner),
            (4, MissingOwner),
            (2, Bound),
            (1, SessionRecord),
        ];
        assert_eq!(store.local_status(&slots).unwrap(), expected);
        for invalid in [&[][..], &[0], &[101], &[7, 7], &[1; 101]] {
            assert_eq!(store.local_status(invalid), Err(Error::Invalid));
        }
        drop(store);
        let reopened = Store::open(&root, pass, false).unwrap();
        assert_eq!(reopened.local_status(&slots).unwrap(), expected);
        assert_eq!(reopened.read(damaged), Err(Error::Corrupt));
        assert_eq!(reopened.local_status(&[100]).unwrap(), [(100, Unbound)]);
        assert!(reopened.vacant(100).unwrap());
        assert_eq!(reopened.vacant(101), Err(Error::Invalid));
        for slot in slots {
            assert!(!reopened.vacant(slot).unwrap());
        }
    }
}
