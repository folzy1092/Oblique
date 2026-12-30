// SPDX-License-Identifier: GPL-3.0-or-later
//! A preference rollback and a sign-out have different lifetimes. Restoring
//! old preferences must neither restore a session nor release its owner.
use oblique_store::{LocalStatus, Record, Store};
use redb::{ReadableDatabase, ReadableTable, TableDefinition};
use std::{collections::BTreeMap, path::Path, sync::Arc};

const PHRASE: &[u8] = b"synthetic-rollback-fixture";
const BASELINE: &[u8] = include_bytes!("../../../qa/seven-oblique.json");
const ORDER: [u64; 7] = [1, 4, 2, 7, 6, 5, 3];

// Compare the stored rows independently of Store::read. Database pages and
// allocation metadata may change even when the encrypted records do not.
fn rows(root: &Path) -> BTreeMap<Vec<u8>, Vec<u8>> {
    let db = redb::Database::builder()
        .set_check_integrity_on_open(true)
        .open_read_only(root.join("profile.redb"))
        .unwrap();
    let read = db.begin_read().unwrap();
    let definition: TableDefinition<&[u8], &[u8]> = TableDefinition::new("oblique.records.v1");
    let table = read.open_table(definition).unwrap();
    table
        .iter()
        .unwrap()
        .map(|entry| {
            let (address, value) = entry.unwrap();
            (address.value().to_vec(), value.value().to_vec())
        })
        .collect()
}

#[test]
fn rollback_after_sign_out_keeps_the_owner_across_cold_opens() {
    let temp = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let base = temp.path().canonicalize().unwrap();
    #[cfg(not(unix))]
    let base = temp.path().to_path_buf();
    // Also exercise creating multiple new components before publication.
    let root = base.join("synthetic").join("nested").join("profile");
    let reopen = || Arc::new(Store::open(&root, PHRASE, false).unwrap());
    let store = Arc::new(Store::create(&root, PHRASE, BASELINE).unwrap());
    for slot in ORDER {
        let lease = store.lease(slot).unwrap();
        assert!(
            lease
                .publish_session(500 + slot as i64, &[slot as u8])
                .unwrap()
        );
        store
            .write(Record::Drafts(slot), &slot.to_le_bytes())
            .unwrap();
        store
            .write(Record::Outbox(slot), &slot.to_be_bytes())
            .unwrap();
    }
    let changed = std::str::from_utf8(BASELINE)
        .unwrap()
        .replace("\"quick\": false", "\"quick\": true");
    assert!(changed.as_bytes() != BASELINE);
    store
        .write(Record::Preferences, changed.as_bytes())
        .unwrap();
    store.remove(Record::Session(4)).unwrap();
    store.remove(Record::Outbox(4)).unwrap();
    drop(store);
    let signed_out = rows(&root);

    let store = reopen();
    assert_eq!(
        store.read(Record::Preferences).unwrap().unwrap().as_slice(),
        changed.as_bytes()
    );
    store.write(Record::Preferences, BASELINE).unwrap();
    drop(store);
    let rolled_back = rows(&root);
    assert!(signed_out.keys().eq(rolled_back.keys()));
    assert_eq!(
        signed_out
            .iter()
            .filter(|(k, v)| rolled_back.get(*k) != Some(*v))
            .count(),
        1
    );

    let store = reopen();
    assert_eq!(
        store.read(Record::Preferences).unwrap().unwrap().as_slice(),
        BASELINE
    );
    let lease = store.lease(4).unwrap();
    assert_eq!(lease.verify_owner(None), Ok(true));
    assert_eq!(store.local_status(&[4]).unwrap(), [(4, LocalStatus::Bound)]);
    assert!(!store.vacant(4).unwrap());
    assert_eq!(lease.publish_session(999, b"wrong owner"), Ok(false));
    assert_eq!(
        store
            .lease(100)
            .unwrap()
            .publish_session(504, b"wrong slot"),
        Ok(false)
    );
    assert!(store.vacant(100).unwrap());
    assert!(store.read(Record::Session(4)).unwrap().is_none());
    assert_eq!(lease.publish_session(504, b"replacement"), Ok(true));
    drop((lease, store));

    // The sole change is the new session. Every previous row, including the
    // signed-out owner's binding and draft, must be byte-for-byte unchanged.
    let restored = rows(&root);
    assert_eq!(restored.len(), rolled_back.len() + 1);
    assert!(rolled_back.iter().all(|(k, v)| restored.get(k) == Some(v)));
    let store = reopen();
    assert_eq!(
        store.local_status(&ORDER).unwrap(),
        ORDER.map(|s| (s, LocalStatus::SessionRecord))
    );
    assert!(store.vacant(100).unwrap());
    for slot in ORDER {
        let lease = store.lease(slot).unwrap();
        assert_eq!(lease.verify_owner(Some(500 + slot as i64)), Ok(true));
        let session = store.read(Record::Session(slot)).unwrap().unwrap();
        if slot == 4 {
            assert_eq!(session.as_slice(), b"replacement");
        } else {
            assert_eq!(session.as_slice(), [slot as u8]);
        }
        assert_eq!(
            store
                .read(Record::Drafts(slot))
                .unwrap()
                .unwrap()
                .as_slice(),
            slot.to_le_bytes()
        );
        assert_eq!(
            store.read(Record::Outbox(slot)).unwrap().is_some(),
            slot != 4
        );
    }
}
