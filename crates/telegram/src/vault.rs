// SPDX-License-Identifier: GPL-3.0-or-later
//! Only the leased native account worker translates session and outbox
//! record classes. The renderer has no implementation of the Vault trait.
use crate::{self as tg, AccountId, Vault, VaultError};
use oblique_store::{Error, Record, Store};
use std::sync::Arc;
use zeroize::Zeroizing;

pub(crate) struct Lease {
    guard: oblique_store::AccountGuard,
    store: Arc<Store>,
    slot: AccountId,
}

impl Lease {
    pub(crate) fn new(store: Arc<Store>, slot: AccountId) -> Result<Self, VaultError> {
        let guard = store.lease(slot.0).map_err(vault_error)?;
        Ok(Self { guard, store, slot })
    }

    fn record(&self, account: AccountId, record: tg::Record) -> Result<Record, VaultError> {
        if account != self.slot {
            return Err(VaultError::Locked);
        }
        Ok(match record {
            tg::Record::Session => Record::Session(account.0),
            tg::Record::Outbox => Record::Outbox(account.0),
            tg::Record::Owner => Record::Owner(account.0),
        })
    }
}

fn vault_error(e: Error) -> VaultError {
    match e {
        Error::Locked => VaultError::Locked,
        Error::Corrupt | Error::Invalid => VaultError::Corrupt,
        _ => VaultError::Unavailable,
    }
}
impl Vault for Lease {
    fn verify_owner(
        &self,
        account: AccountId,
        session_owner: Option<i64>,
    ) -> Result<bool, VaultError> {
        self.record(account, tg::Record::Owner)?;
        self.guard.verify_owner(session_owner).map_err(vault_error)
    }
    fn publish_session(
        &self,
        account: AccountId,
        owner: i64,
        session: &[u8],
    ) -> Result<bool, VaultError> {
        self.record(account, tg::Record::Session)?;
        self.guard
            .publish_session(owner, session)
            .map_err(vault_error)
    }
    fn publish_intent(
        &self,
        account: AccountId,
        owner: i64,
        peer: tg::PeerId,
        request: u64,
        outbox: &[u8],
        (mark, prune): &(oblique_store::DraftMark, oblique_store::PruneDrafts),
    ) -> Result<(), VaultError> {
        self.record(account, tg::Record::Outbox)?;
        self.guard
            .publish_intent(owner, peer.0, request, outbox, mark, *prune)
            .map_err(vault_error)
    }
    fn load(
        &self,
        account: AccountId,
        record: tg::Record,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        let key = self.record(account, record)?;
        if record == tg::Record::Owner
            && self.store.local_status(&[account.0]).map_err(vault_error)?[0].1
                == oblique_store::LocalStatus::MissingOwner
        {
            return Err(VaultError::Corrupt);
        }
        self.store.read(key).map_err(vault_error)
    }
    fn commit(
        &self,
        account: AccountId,
        record: tg::Record,
        data: &[u8],
    ) -> Result<(), VaultError> {
        self.store
            .write(self.record(account, record)?, data)
            .map_err(vault_error)
    }
    fn erase(&self, account: AccountId, record: tg::Record) -> Result<(), VaultError> {
        self.store
            .remove(self.record(account, record)?)
            .map_err(vault_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lease_rejects_cross_slot_access_and_orphaned_drafts() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let root = dir.path().canonicalize().unwrap().join("profile");
        #[cfg(not(unix))]
        let root = dir.path().join("profile");
        let store = Arc::new(Store::create(&root, b"fixture-local-phrase", b"test").unwrap());
        let lease = Lease::new(store.clone(), AccountId(2)).unwrap();
        assert_eq!(
            lease.verify_owner(AccountId(1), None),
            Err(VaultError::Locked)
        );
        assert_eq!(
            lease.publish_session(AccountId(1), 1, b"fixture"),
            Err(VaultError::Locked)
        );
        assert_eq!(
            lease.publish_intent(
                AccountId(1),
                5,
                tg::PeerId(6),
                41,
                b"fixture",
                &(oblique_store::DraftVersion::new(2, 6).at(41), |_, _, _| {
                    panic!("unexpected cross-slot access")
                }),
            ),
            Err(VaultError::Locked)
        );
        assert_eq!(
            lease.erase(AccountId(1), tg::Record::Session),
            Err(VaultError::Locked)
        );
        assert!(
            lease
                .load(AccountId(2), tg::Record::Owner)
                .unwrap()
                .is_none()
        );
        for data in [Record::Drafts(2), Record::Session(2)] {
            store.write(data, b"synthetic").unwrap();
            assert!(matches!(
                lease.load(AccountId(2), tg::Record::Owner),
                Err(VaultError::Corrupt)
            ));
            store.remove(data).unwrap();
        }
        assert!(store.lease(2).is_err());
        drop(lease);
        assert!(store.lease(2).is_ok());
    }
}
