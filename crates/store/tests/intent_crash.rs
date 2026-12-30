// SPDX-License-Identifier: GPL-3.0-or-later
//! Kill the worker process on either side of the durable draft handoff.
//! All payloads are synthetic. Only the store and its test codec run here.
use oblique_store::{DraftVersion, Error, LocalStatus, Record, Store};
use redb::{ReadableDatabase, ReadableTable, TableDefinition};
use std::{collections::BTreeMap, env, path::Path, process, sync::Arc};
use zeroize::Zeroizing;

const PHRASE: &[u8] = b"synthetic-intent-fixture";
const PREFERENCES: &[u8] = include_bytes!("../../../qa/seven-oblique.json");
const ORDER: [u64; 7] = [1, 4, 2, 7, 6, 5, 3];
const CHILD: &str = "OBLIQUE_STORE_INTENT_CRASH";
const DURING_PRUNE: i32 = 41;
const AFTER_COMMIT: i32 = 42;

fn owner(slot: u64) -> i64 {
    500 + slot as i64
}

// Use the same peers in every slot. Keep both pane anchors even when the
// first peer's composer text and cursor have been retired.
fn drafts(slot: u64, sent: bool) -> Vec<u8> {
    let (draft, cursor) = if sent {
        (String::new(), String::new())
    } else {
        (
            format!(r#""91":"draft-{slot}","#),
            format!(r#""91":{slot},"#),
        )
    };
    format!(
        r#"{{"version":1,"slot":{slot},"drafts":{{{draft}"92":"keep-{slot}"}},"view":{{"primary":{{"peer":91,"anchor":[44,3.5]}},"secondary":{{"peer":92,"anchor":[45,2.0]}},"cursors":{{{cursor}"92":2}}}}}}"#
    )
    .into_bytes()
}

fn outbox(slot: u64, sent: bool) -> Vec<u8> {
    let pending = if sent {
        format!(r#",{{"peer":91,"random_id":777,"text":"draft-{slot}","reply_to":44}}"#)
    } else {
        String::new()
    };
    let owner = owner(slot);
    format!(
        r#"{{"version":1,"account":{slot},"owner":{owner},"retry_until":0,"pending":[{{"peer":92,"random_id":{slot},"text":"earlier-{slot}","reply_to":null}}{pending}]}}"#
    )
    .into_bytes()
}

fn prune(slot: u64, peers: &[i64], original: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
    assert_eq!(slot, 4);
    assert_eq!(peers, [91]);
    assert_eq!(original, drafts(4, false));
    if env::var(CHILD).as_deref() == Ok("prune") {
        // The new outbox row has been inserted into the open transaction.
        process::exit(DURING_PRUNE);
    }
    Ok(Zeroizing::new(drafts(4, true)))
}

fn seed(root: &Path) {
    let store = Arc::new(Store::create(root, PHRASE, PREFERENCES).unwrap());
    for slot in ORDER {
        let lease = store.lease(slot).unwrap();
        assert!(
            lease
                .publish_session(owner(slot), &slot.to_be_bytes())
                .unwrap()
        );
        store
            .write(Record::Outbox(slot), &outbox(slot, false))
            .unwrap();
        let marks = [91, 92].map(|peer| DraftVersion::new(slot, peer).at(1));
        store
            .write_drafts(slot, &drafts(slot, false), &marks, prune)
            .unwrap();
    }
}

fn publish_and_exit() -> ! {
    let root = env::current_dir().unwrap().join("synthetic");
    let store = Arc::new(Store::open(&root, PHRASE, false).unwrap());
    let lease = store.lease(4).unwrap();
    assert_eq!(lease.verify_owner(Some(owner(4))), Ok(true));
    let mark = DraftVersion::new(4, 91).at(2);
    lease
        .publish_intent(owner(4), 91, 2, &outbox(4, true), &mark, prune)
        .unwrap();
    // No Pending event, acknowledgement, subsequent save, or database drop.
    process::exit(AFTER_COMMIT);
}

fn check_reopened(root: &Path, committed: bool) {
    let store = Arc::new(Store::open(root, PHRASE, false).unwrap());
    let read = |record| store.read(record).unwrap().unwrap();
    assert_eq!(read(Record::Preferences).as_slice(), PREFERENCES);
    assert_eq!(
        store.local_status(&ORDER).unwrap(),
        ORDER.map(|slot| (slot, LocalStatus::SessionRecord))
    );
    for slot in ORDER {
        let lease = store.lease(slot).unwrap();
        assert_eq!(lease.verify_owner(Some(owner(slot))), Ok(true));
        assert_eq!(
            read(Record::Owner(slot)).as_slice(),
            owner(slot).to_le_bytes()
        );
        assert_eq!(read(Record::Session(slot)).as_slice(), slot.to_be_bytes());
        let sent = committed && slot == 4;
        assert_eq!(read(Record::Outbox(slot)).as_slice(), outbox(slot, sent));
        assert_eq!(read(Record::Drafts(slot)).as_slice(), drafts(slot, sent));
    }
    assert_eq!(store.lease(4).unwrap().bind_owner(999), Ok(false));
    assert_eq!(store.lease(8).unwrap().bind_owner(owner(4)), Ok(false));
    assert!(store.vacant(8).unwrap());
}

// Compare ciphertext rows too. Re-encrypting an untouched slot would pass
// the plaintext checks, while comparing whole redb files includes metadata.
fn rows(root: &Path) -> BTreeMap<Vec<u8>, Vec<u8>> {
    let db = redb::Database::builder()
        .open_read_only(root.join("profile.redb"))
        .unwrap();
    let txn = db.begin_read().unwrap();
    let records: TableDefinition<&[u8], &[u8]> = TableDefinition::new("oblique.records.v1");
    let table = txn.open_table(records).unwrap();
    table
        .iter()
        .unwrap()
        .map(|entry| {
            let (key, value) = entry.unwrap();
            (key.value().to_vec(), value.value().to_vec())
        })
        .collect()
}

#[test]
fn abrupt_exit_preserves_atomic_draft_handoff_across_seven_slots() {
    if env::var_os(CHILD).is_some() {
        publish_and_exit();
    }
    let temp = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let base = temp.path().canonicalize().unwrap();
    #[cfg(not(unix))]
    let base = temp.path().to_path_buf();
    let root = base.join("synthetic");
    seed(&root);
    let before = rows(&root);
    for (point, code) in [("prune", DURING_PRUNE), ("commit", AFTER_COMMIT)] {
        let status = process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "abrupt_exit_preserves_atomic_draft_handoff_across_seven_slots",
            ])
            .env(CHILD, point)
            .current_dir(&base)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(code));
        let committed = code == AFTER_COMMIT;
        for _ in 0..2 {
            check_reopened(&root, committed);
            let after = rows(&root);
            assert!(before.keys().eq(after.keys()));
            assert_eq!(
                before
                    .iter()
                    .filter(|(key, value)| after.get(*key) != Some(*value))
                    .count(),
                if committed { 2 } else { 0 }
            );
        }
    }
}
