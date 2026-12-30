// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use std::sync::{Arc, Barrier};

const SLOT: u64 = 4;
const OWNER: i64 = 504;
const A: i64 = 11;
const B: i64 = -12;
const DRAFTS: Record = Record::Drafts(SLOT);
const OUTBOX: Record = Record::Outbox(SLOT);

fn setup(root: &Path) -> (Arc<Store>, AccountGuard) {
    let store = Arc::new(Store::create(root, PASS, b"fixture").unwrap());
    let lease = store.lease(SLOT).unwrap();
    assert_eq!(lease.publish_session(OWNER, b"session"), Ok(true));
    (store, lease)
}

// Synthetic rows represent a draft and its cursor. Only the desktop knows
// their real encoding. A third byte preserves independent view state.
fn prune(slot: u64, peers: &[i64], bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
    assert_eq!(slot, SLOT);
    assert!(!peers.is_empty());
    let [a, b, view] = bytes else {
        return Err(Error::Corrupt);
    };
    Ok(Zeroizing::new(vec![
        if peers.contains(&A) { 0 } else { *a },
        if peers.contains(&B) { 0 } else { *b },
        *view,
    ]))
}

fn unexpected(_: u64, _: &[i64], _: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
    panic!("no stale draft to prune")
}

#[test]
fn delayed_snapshot_cannot_resurrect_either_send_after_acknowledgement() {
    let temp = fixture();
    let (store, lease) = setup(&temp.path().join("profile"));
    let a = DraftVersion::new(SLOT, A);
    let b = DraftVersion::new(SLOT, B);
    assert!(!a.in_use() && !a.consumed(0));
    let queued = [a.at(1), b.at(1)];
    assert!(a.in_use());
    for (peer, version, request) in [(A, &a, 1), (B, &b, 2)] {
        let mark = version.at(request);
        lease
            .publish_intent(OWNER, peer, request, b"pending", &mark, unexpected)
            .unwrap();
        assert!(version.consumed(request));
        assert!(!version.consumed(request + 1));
        assert!(store.read(DRAFTS).unwrap().is_none());
        store.remove(OUTBOX).unwrap();
        assert_eq!(
            lease.publish_intent(OWNER, peer, request, b"duplicate", &mark, unexpected),
            Err(Error::Invalid)
        );
    }
    store
        .write_drafts(SLOT, b"ABv", &queued, |slot, peers, bytes| {
            assert_eq!(peers, [A, B]);
            prune(slot, peers, bytes)
        })
        .unwrap();
    drop(queued);
    assert!(!a.in_use());
    assert_eq!(&**store.read(DRAFTS).unwrap().unwrap(), b"\0\0v");
    assert!(store.read(OUTBOX).unwrap().is_none());
    store
        .write_drafts(SLOT, b"A\0w", &[a.at(3)], unexpected)
        .unwrap();
    assert_eq!(&**store.read(DRAFTS).unwrap().unwrap(), b"A\0w");
}

#[test]
fn retyped_identical_text_saved_before_stage_is_preserved_independently() {
    let temp = fixture();
    let (store, lease) = setup(&temp.path().join("profile"));
    let a = DraftVersion::new(SLOT, A);
    let b = DraftVersion::new(SLOT, B);
    store
        .write_drafts(SLOT, b"ABv", &[a.at(1), b.at(1)], unexpected)
        .unwrap();
    // Request 1 submitted A, request 2 submitted B. Only A was replaced.
    store
        .write_drafts(SLOT, b"ABv", &[a.at(3), b.at(2)], unexpected)
        .unwrap();
    lease
        .publish_intent(OWNER, A, 1, b"first", &a.at(1), unexpected)
        .unwrap();
    assert!(a.consumed(1));
    assert_eq!(&**store.read(DRAFTS).unwrap().unwrap(), b"ABv");
    lease
        .publish_intent(OWNER, B, 2, b"both", &b.at(2), prune)
        .unwrap();
    assert_eq!(
        store.write_drafts(SLOT, b"ABx", &[a.at(1), b.at(2)], unexpected),
        Err(Error::Invalid)
    );
    assert_eq!(&**store.read(DRAFTS).unwrap().unwrap(), b"A\0v");
    lease
        .publish_intent(OWNER, A, 3, b"third", &a.at(3), prune)
        .unwrap();
    assert_eq!(&**store.read(DRAFTS).unwrap().unwrap(), b"\0\0v");
}

#[test]
fn failed_validation_or_pruning_rolls_back_both_records_and_counters() {
    let temp = fixture();
    let (store, lease) = setup(&temp.path().join("profile"));
    let a = DraftVersion::new(SLOT, A);
    let mark = a.at(1);
    store.write(OUTBOX, b"prior").unwrap();
    store.write(DRAFTS, b"ABv").unwrap();
    let raw = |record: Record| store.raw(&record.address().unwrap()).unwrap().unwrap();
    let before = (raw(DRAFTS), raw(OUTBOX));
    let large = vec![0; MAX_RECORD + 1];
    for marks in [
        vec![a.at(0)],
        vec![a.at(9), a.at(10)],
        vec![DraftVersion::new(8, A).at(1)],
        vec![DraftVersion::new(SLOT, 0).at(1)],
        vec![a.at(9); 4097],
    ] {
        assert_eq!(
            store.write_drafts(SLOT, b"ABx", &marks, unexpected),
            Err(Error::Invalid)
        );
    }
    assert_eq!(
        store.write_drafts(SLOT, &large, &[a.at(9)], unexpected),
        Err(Error::Invalid)
    );
    for (owner, peer, request, stamp) in [
        (OWNER + 1, A, 1, mark.clone()),
        (OWNER, B, 1, mark.clone()),
        (OWNER, A, 2, mark.clone()),
        (OWNER, A, 0, a.at(0)),
        (OWNER, A, 1, DraftVersion::new(8, A).at(1)),
    ] {
        assert_eq!(
            lease.publish_intent(owner, peer, request, b"new", &stamp, unexpected),
            Err(Error::Invalid)
        );
    }
    assert_eq!(
        lease.publish_intent(OWNER, A, 1, &large, &mark, unexpected),
        Err(Error::Invalid)
    );
    assert_eq!(
        lease.publish_intent(OWNER, A, 1, b"new", &mark, |_, _, _| Err(Error::Corrupt)),
        Err(Error::Corrupt)
    );
    assert_eq!(
        lease.publish_intent(OWNER, A, 1, b"new", &mark, |_, _, _| Ok(Zeroizing::new(
            vec![0; MAX_RECORD + 1]
        ))),
        Err(Error::Invalid)
    );
    store.remove(Record::Session(SLOT)).unwrap();
    assert_eq!(
        lease.publish_intent(OWNER, A, 1, b"new", &mark, unexpected),
        Err(Error::Invalid)
    );
    assert!(!a.consumed(1));
    assert_eq!((raw(DRAFTS), raw(OUTBOX)), before);
    assert_eq!(lease.publish_session(OWNER, b"session"), Ok(true));
    lease
        .publish_intent(OWNER, A, 1, b"new", &mark, prune)
        .unwrap();
    assert_eq!(&**store.read(DRAFTS).unwrap().unwrap(), b"\0Bv");

    // A is stale, B has a replacement in this queued snapshot. If pruning
    // fails, B's revision must still describe the original bytes on disk.
    let b = DraftVersion::new(SLOT, B);
    assert_eq!(
        store.write_drafts(SLOT, b"malformed", &[mark, b.at(3)], prune),
        Err(Error::Corrupt)
    );
    lease
        .publish_intent(OWNER, B, 2, b"both", &b.at(2), prune)
        .unwrap();
    assert_eq!(&**store.read(DRAFTS).unwrap().unwrap(), b"\0\0v");
}

#[test]
fn racing_autosave_and_stage_agree_for_original_and_replacement() {
    let temp = fixture();
    let (store, lease) = setup(&temp.path().join("profile"));
    let a = DraftVersion::new(SLOT, A);
    for request in 1..=12 {
        let revision = request + request % 2;
        let start = Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                store
                    .write_drafts(SLOT, b"A\0v", &[a.at(revision)], prune)
                    .unwrap();
            });
            start.wait();
            lease
                .publish_intent(OWNER, A, request, b"new", &a.at(request), prune)
                .unwrap();
        });
        assert!(a.consumed(request));
        let expected = if revision > request {
            b"A\0v"
        } else {
            b"\0\0v"
        };
        assert_eq!(&**store.read(DRAFTS).unwrap().unwrap(), expected);
    }
}
