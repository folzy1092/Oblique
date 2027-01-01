// SPDX-License-Identifier: GPL-3.0-or-later
//! Disposable encrypted store and synthetic opaque records only. The native
//! profile codec must test the actual one-peer replacement separately.

use super::*;
use crate::{
    AccountGuard, DraftVersion,
    tests::{PASS, fixture},
};
use std::path::Path;
use std::sync::{Arc, Barrier};
use zeroize::Zeroizing;

const SLOT: u64 = 4;
const OWNER: i64 = 504;
const A: i64 = 11;
const B: i64 = 12;
const DRAFTS: Record = Record::Drafts(SLOT);
const OUTBOX: Record = Record::Outbox(SLOT);

fn setup(root: &Path) -> (Arc<Store>, AccountGuard) {
    let store = Arc::new(Store::create(root, PASS, b"fixture preferences").unwrap());
    let lease = store.lease(SLOT).unwrap();
    assert_eq!(lease.publish_session(OWNER, b"fixture session"), Ok(true));
    (store, lease)
}

// Three bytes stand for peer A, peer B and independent view data.
fn prune(slot: u64, peers: &[i64], bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
    assert_eq!(slot, SLOT);
    let [a, b, view] = bytes else {
        return Err(Error::Corrupt);
    };
    Ok(Zeroizing::new(vec![
        if peers.contains(&A) { 0 } else { *a },
        if peers.contains(&B) { 0 } else { *b },
        *view,
    ]))
}

fn read(store: &Store, record: Record) -> Option<Zeroizing<Vec<u8>>> {
    store.read(record).unwrap()
}

fn raw(store: &Store, record: Record) -> Option<Vec<u8>> {
    store.raw(&record.address().unwrap()).unwrap()
}

fn saved(version: &DraftVersion) -> u64 {
    version.0.saved.load(Ordering::Relaxed)
}

#[test]
fn absent_and_present_are_distinct_and_success_survives_reopen() {
    let temp = fixture();
    let root = temp.path().join("profile");
    let (store, lease) = setup(&root);
    let a = DraftVersion::new(SLOT, A);
    store.write(OUTBOX, b"prior intent").unwrap();
    let outbox = raw(&store, OUTBOX);

    assert_eq!(
        store.compare_write_draft_record(SLOT, OWNER, A, &a.at(1), Some(b"ABv"), b"CBv"),
        Ok(false)
    );
    assert!(read(&store, DRAFTS).is_none());
    assert_eq!(saved(&a), 0);
    assert_eq!(
        store.compare_write_draft_record(SLOT, OWNER, A, &a.at(2), None, b"ABv"),
        Ok(true)
    );
    assert_eq!(saved(&a), 2);
    let first = raw(&store, DRAFTS);
    assert_eq!(
        store.compare_write_draft_record(SLOT, OWNER, A, &a.at(3), None, b"CBv"),
        Ok(false)
    );
    assert_eq!(raw(&store, DRAFTS), first);
    assert_eq!(saved(&a), 2);
    assert_eq!(
        store.compare_write_draft_record(SLOT, OWNER, A, &a.at(3), Some(b"ABv"), b"CBv"),
        Ok(true)
    );
    assert_eq!(saved(&a), 3);
    assert_eq!(raw(&store, OUTBOX), outbox);
    assert!(!a.consumed(3), "comparison is not a message submission");

    drop(lease);
    drop(store);
    let reopened = Store::open(&root, PASS, false).unwrap();
    assert_eq!(
        read(&reopened, DRAFTS).as_deref().unwrap().as_slice(),
        b"CBv"
    );
    assert_eq!(raw(&reopened, OUTBOX), outbox);
}

#[test]
fn rejected_inputs_and_corrupt_records_never_advance_the_mark_or_write() {
    let temp = fixture();
    let (store, _lease) = setup(&temp.path().join("profile"));
    let a = DraftVersion::new(SLOT, A);
    let b = DraftVersion::new(SLOT, B);
    store
        .write_drafts(SLOT, b"ABv", &[a.at(3), b.at(3)], prune)
        .unwrap();
    store.write(OUTBOX, b"prior intent").unwrap();
    let before = (raw(&store, DRAFTS), raw(&store, OUTBOX));
    for (slot, owner, peer, mark) in [
        (SLOT, OWNER + 1, A, a.at(5)),
        (SLOT, OWNER, -A, a.at(5)),
        (SLOT, OWNER, B, a.at(5)),
        (SLOT, OWNER, OWNER, DraftVersion::new(SLOT, OWNER).at(5)),
        (SLOT, OWNER, A, b.at(5)),
        (SLOT, OWNER, A, a.at(0)),
        (SLOT, OWNER, A, a.at(2)),
        (SLOT, OWNER, A, a.at(3)),
        (SLOT, OWNER, A, DraftVersion::new(SLOT + 1, A).at(5)),
        (100, OWNER, A, DraftVersion::new(100, A).at(1)),
        (0, OWNER, A, DraftVersion::new(0, A).at(5)),
    ] {
        assert_eq!(
            store.compare_write_draft_record(slot, owner, peer, &mark, Some(b"ABv"), b"CBv"),
            Err(Error::Invalid)
        );
    }
    let large = vec![0; MAX_RECORD + 1];
    for (expected, replacement) in [
        (Some(&b""[..]), &b"CBv"[..]),
        (Some(&large[..]), &b"CBv"[..]),
        (Some(&b"ABv"[..]), &b""[..]),
        (Some(&b"ABv"[..]), &large[..]),
    ] {
        assert_eq!(
            store.compare_write_draft_record(SLOT, OWNER, A, &a.at(5), expected, replacement),
            Err(Error::Invalid)
        );
    }
    assert_eq!(saved(&a), 3);
    assert_eq!((raw(&store, DRAFTS), raw(&store, OUTBOX)), before);
    let address = DRAFTS.address().unwrap();
    store
        .put(&address, Some(b"corrupt fixture ciphertext"))
        .unwrap();
    let corrupt = raw(&store, DRAFTS);
    assert_eq!(
        store.compare_write_draft_record(SLOT, OWNER, A, &a.at(5), Some(b"ABv"), b"CBv"),
        Err(Error::Corrupt)
    );
    assert_eq!(raw(&store, DRAFTS), corrupt);
    assert_eq!(raw(&store, OUTBOX), before.1);
    assert_eq!(saved(&a), 3);
}

#[test]
fn an_empty_present_record_is_not_an_absent_record() {
    let temp = fixture();
    let (store, _lease) = setup(&temp.path().join("profile"));
    let a = DraftVersion::new(SLOT, A);
    // Generic Store::write can hold arbitrary opaque bytes. A native draft
    // codec would reject this empty record; never silently treat it as None.
    store.write(DRAFTS, b"").unwrap();
    let before = raw(&store, DRAFTS);
    assert_eq!(
        store.compare_write_draft_record(SLOT, OWNER, A, &a.at(1), None, b"ABv"),
        Ok(false)
    );
    assert_eq!(
        store.compare_write_draft_record(SLOT, OWNER, A, &a.at(2), Some(b""), b"ABv"),
        Err(Error::Invalid)
    );
    assert_eq!(saved(&a), 0);
    assert_eq!(raw(&store, DRAFTS), before);
}

#[test]
fn stale_or_removed_session_owner_cannot_replace_the_draft() {
    let temp = fixture();
    let (store, lease) = setup(&temp.path().join("profile"));
    let a = DraftVersion::new(SLOT, A);
    store.write_drafts(SLOT, b"ABv", &[a.at(1)], prune).unwrap();
    store.write(OUTBOX, b"prior intent").unwrap();
    store.remove(Record::Session(SLOT)).unwrap();
    let before = (raw(&store, DRAFTS), raw(&store, OUTBOX));

    assert_eq!(
        store.compare_write_draft_record(SLOT, OWNER, A, &a.at(2), Some(b"ABv"), b"CBv"),
        Err(Error::Invalid)
    );
    assert_eq!(saved(&a), 1);
    assert_eq!((raw(&store, DRAFTS), raw(&store, OUTBOX)), before);
    // Reinstating the exact synthetic bound session permits a fresh operation.
    assert_eq!(lease.publish_session(OWNER, b"fixture session"), Ok(true));
    assert_eq!(
        store.compare_write_draft_record(SLOT, OWNER, A, &a.at(3), Some(b"ABv"), b"CBv"),
        Ok(true)
    );
    assert_eq!(saved(&a), 3);
}

#[test]
fn consumed_but_never_saved_revision_is_also_rejected() {
    let temp = fixture();
    let (store, lease) = setup(&temp.path().join("profile"));
    let a = DraftVersion::new(SLOT, A);
    lease
        .publish_intent(OWNER, A, 5, b"queued A", &a.at(5), prune)
        .unwrap();
    assert_eq!(saved(&a), 0);
    assert!(a.consumed(5));
    let before = raw(&store, OUTBOX);
    for request in [4, 5] {
        assert_eq!(
            store.compare_write_draft_record(SLOT, OWNER, A, &a.at(request), None, b"ABv"),
            Err(Error::Invalid)
        );
    }
    assert!(read(&store, DRAFTS).is_none());
    assert_eq!(saved(&a), 0);
    assert_eq!(raw(&store, OUTBOX), before);
    assert_eq!(
        store.compare_write_draft_record(SLOT, OWNER, A, &a.at(6), None, b"CBv"),
        Ok(true)
    );
    assert_eq!(saved(&a), 6);
    assert_eq!(raw(&store, OUTBOX), before);
}

#[test]
fn selected_new_revision_is_not_pruned_by_an_older_submission() {
    let temp = fixture();
    let (store, lease) = setup(&temp.path().join("profile"));
    let a = DraftVersion::new(SLOT, A);
    let b = DraftVersion::new(SLOT, B);
    // Even identical A text in a new revision must not be retired by the
    // old intent. Here the new native snapshot changes only a cursor byte.
    store
        .write_drafts(SLOT, b"ABv", &[a.at(1), b.at(1)], prune)
        .unwrap();
    assert_eq!(
        store.compare_write_draft_record(SLOT, OWNER, A, &a.at(2), Some(b"ABv"), b"ABw"),
        Ok(true)
    );
    lease
        .publish_intent(OWNER, A, 1, b"old intent", &a.at(1), prune)
        .unwrap();
    assert_eq!(read(&store, DRAFTS).as_deref().unwrap().as_slice(), b"ABw");
    assert_eq!(saved(&a), 2);
    assert!(a.consumed(1));
    let before = raw(&store, DRAFTS);
    // A genuinely older delayed full snapshot which still marks A is refused.
    assert_eq!(
        store.write_drafts(SLOT, b"ABv", &[a.at(1), b.at(1)], prune),
        Err(Error::Invalid)
    );
    assert_eq!(raw(&store, DRAFTS), before);
    // A new staged intent, with the selected revision, can prune it normally.
    lease
        .publish_intent(OWNER, A, 2, b"new intent", &a.at(2), prune)
        .unwrap();
    assert_eq!(read(&store, DRAFTS).as_deref().unwrap().as_slice(), b"\0Bw");
    assert_eq!(
        store.compare_write_draft_record(SLOT, OWNER, A, &a.at(2), Some(b"\0Bw"), b"CBw"),
        Err(Error::Invalid)
    );
    assert_eq!(saved(&a), 2);
    assert_eq!(
        read(&store, OUTBOX).as_deref().unwrap().as_slice(),
        b"new intent"
    );
}

#[test]
fn other_peer_prune_before_and_after_compare_stays_preserved() {
    let temp = fixture();
    let (store, lease) = setup(&temp.path().join("profile"));
    let a = DraftVersion::new(SLOT, A);
    let b = DraftVersion::new(SLOT, B);
    for compare_first in [true, false] {
        let request = if compare_first { 1 } else { 4 };
        store
            .write_drafts(SLOT, b"ABv", &[a.at(request), b.at(request)], prune)
            .unwrap();
        let prune_b = || {
            lease
                .publish_intent(OWNER, B, request, b"queued B", &b.at(request), prune)
                .unwrap()
        };
        if !compare_first {
            prune_b();
        }
        let result = store.compare_write_draft_record(
            SLOT,
            OWNER,
            A,
            &a.at(request + 1),
            Some(b"ABv"),
            b"CBv",
        );
        if compare_first {
            prune_b();
        }
        assert_eq!(result, Ok(compare_first));
        let wanted = if compare_first { b"C\0v" } else { b"A\0v" };
        assert_eq!(read(&store, DRAFTS).as_deref().unwrap().as_slice(), wanted);
        assert!(b.consumed(request));
        assert_eq!(saved(&a), request + u64::from(compare_first));
        assert_eq!(
            read(&store, OUTBOX).as_deref().unwrap().as_slice(),
            b"queued B"
        );
    }
}

#[test]
fn racing_prune_and_compare_are_ordered_by_the_same_slot_lock() {
    let temp = fixture();
    let (store, lease) = setup(&temp.path().join("profile"));
    let a = DraftVersion::new(SLOT, A);
    let b = DraftVersion::new(SLOT, B);
    for request in (1..=24).step_by(3) {
        store
            .write_drafts(SLOT, b"ABv", &[a.at(request), b.at(request)], prune)
            .unwrap();
        let start = Barrier::new(2);
        let accepted = std::thread::scope(|scope| {
            let compare = scope.spawn(|| {
                start.wait();
                store.compare_write_draft_record(
                    SLOT,
                    OWNER,
                    A,
                    &a.at(request + 1),
                    Some(b"ABv"),
                    b"CBv",
                )
            });
            start.wait();
            lease
                .publish_intent(OWNER, B, request, b"queued B", &b.at(request), prune)
                .unwrap();
            compare.join().unwrap().unwrap()
        });
        let wanted = if accepted { b"C\0v" } else { b"A\0v" };
        assert_eq!(read(&store, DRAFTS).as_deref().unwrap().as_slice(), wanted);
        assert!(b.consumed(request));
        assert_eq!(saved(&a), request + u64::from(accepted));
        assert_eq!(
            read(&store, OUTBOX).as_deref().unwrap().as_slice(),
            b"queued B"
        );
    }
}
