// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use std::sync::{Arc, Barrier};

fn seed(store: &Arc<Store>) {
    for slot in 1..=7 {
        let lease = store.lease(slot).unwrap();
        let owner = 400 + slot as i64;
        assert_eq!(lease.verify_owner(None), Ok(true));
        assert_eq!(lease.publish_session(owner, b"mock"), Ok(true));
        assert_eq!(lease.verify_owner(Some(owner)), Ok(true));
    }
}

#[test]
fn seven_bindings_are_canonical_and_survive_restart_and_logout() {
    let temp = fixture();
    let root = temp.path().join("profile");
    let initial = Arc::new(Store::create(&root, PASS, b"synthetic").unwrap());
    // The existing v1 binary format remains readable without a rewrite.
    initial
        .write(Record::Owner(7), &407_i64.to_le_bytes())
        .unwrap();
    seed(&initial);
    let original = initial.raw(&Record::Owner(7).address().unwrap()).unwrap();
    drop(initial);
    let store = Arc::new(Store::open(&root, PASS, false).unwrap());
    for slot in 1..=7 {
        let lease = store.lease(slot).unwrap();
        let owner = 400 + slot as i64;
        assert_eq!(lease.verify_owner(Some(owner)), Ok(true));
        assert_eq!(lease.verify_owner(Some(999)), Ok(false));
        assert_eq!(lease.verify_owner(None), Err(Error::Corrupt));
        assert_eq!(lease.bind_owner(999), Ok(false));
        assert_eq!(lease.bind_owner(owner), Ok(true));
        assert_eq!(store.remove(Record::Owner(slot)), Err(Error::Invalid));
        assert_eq!(
            store.write(Record::Owner(slot), &999_i64.to_le_bytes()),
            Err(Error::Unavailable)
        );
    }
    assert_eq!(
        store.raw(&Record::Owner(7).address().unwrap()).unwrap(),
        original
    );
    store.write(Record::Drafts(7), b"mock drafts").unwrap();
    store.remove(Record::Session(7)).unwrap();
    let lease = store.lease(7).unwrap();
    assert_eq!(lease.verify_owner(None), Ok(true));
    assert_eq!(lease.verify_owner(Some(407)), Err(Error::Corrupt));
    assert_eq!(lease.bind_owner(999), Ok(false));
    assert_eq!(lease.bind_owner(407), Ok(true));
    let empty = store.lease(100).unwrap();
    assert_eq!(empty.bind_owner(407), Ok(false));
    assert_eq!(empty.bind_owner(401), Ok(false));
    assert!(store.read(Record::Owner(100)).unwrap().is_none());
    drop(empty);
    assert_eq!(
        store.write(Record::Owner(100), &401_i64.to_le_bytes()),
        Err(Error::Invalid)
    );
    assert_eq!(
        store.write(Record::Owner(2), &999_i64.to_le_bytes()),
        Err(Error::Invalid)
    );
}

#[test]
fn damaged_slot_cannot_be_rebound_and_six_valid_owners_remain_usable() {
    let temp = fixture();
    let store = Arc::new(Store::open(&temp.path().join("profile"), PASS, true).unwrap());
    seed(&store);
    let broken = store.lease(4).unwrap();
    let fresh = store.lease(8).unwrap();
    let key = Record::Owner(4).address().unwrap();
    let sealed = |data: &[u8]| Some(store.encrypt(&key, data).unwrap());
    let mut tampered = store.raw(&key).unwrap().unwrap();
    tampered[NONCE_BYTES] ^= 1;
    for damage in [
        None,
        Some(tampered),
        sealed(b""),
        sealed(&[1; 7]),
        sealed(&[1; 9]),
        sealed(&0_i64.to_le_bytes()),
        sealed(&(-1_i64).to_le_bytes()),
        sealed(&(1_i64 << 40).to_le_bytes()),
        store.raw(&Record::Owner(2).address().unwrap()).unwrap(),
    ] {
        store.put(&key, damage.as_deref()).unwrap();
        assert_eq!(broken.verify_owner(Some(404)), Err(Error::Corrupt));
        assert_eq!(broken.bind_owner(404), Err(Error::Corrupt));
        assert_eq!(broken.publish_session(404, b"bad"), Err(Error::Corrupt));
        assert_eq!(fresh.verify_owner(None), Err(Error::Corrupt));
        assert_eq!(fresh.bind_owner(408), Err(Error::Corrupt));
        for slot in [1, 2, 3, 5, 6, 7] {
            let lease = store.lease(slot).unwrap();
            let owner = 400 + slot as i64;
            assert_eq!(lease.verify_owner(Some(owner)), Ok(true));
            assert_eq!(lease.bind_owner(owner), Ok(true));
        }
        assert_eq!(store.raw(&key).unwrap(), damage);
        assert!(store.read(Record::Owner(8)).unwrap().is_none());
    }
    // An old profile may contain the same owner in two slots. Refuse
    // both and do not choose the first one or merge their local state.
    store
        .put(&key, sealed(&407_i64.to_le_bytes()).as_deref())
        .unwrap();
    let other = store.lease(7).unwrap();
    for duplicate in [&broken, &other] {
        assert_eq!(duplicate.verify_owner(Some(407)), Ok(false));
        assert_eq!(duplicate.bind_owner(407), Ok(false));
    }
    assert_eq!(fresh.verify_owner(None), Ok(false));
    assert_eq!(fresh.bind_owner(408), Ok(false));
    assert_eq!(store.lease(1).unwrap().verify_owner(Some(401)), Ok(true));
}

#[test]
fn unclaimed_drafts_are_protected_and_pre_login_rate_limits_remain_usable() {
    let temp = fixture();
    let store = Arc::new(Store::open(&temp.path().join("profile"), PASS, true).unwrap());
    for invalid in [0_i64, -1, 1 << 40, i64::MAX] {
        assert_eq!(
            store.write(Record::Owner(1), &invalid.to_le_bytes()),
            Err(Error::Invalid)
        );
    }
    assert_eq!(store.write(Record::Owner(1), &[0; 9]), Err(Error::Invalid));
    let lease = store.lease(1).unwrap();
    assert_eq!(lease.bind_owner(0), Err(Error::Invalid));
    store.write(Record::Drafts(1), b"mock drafts").unwrap();
    assert_eq!(lease.verify_owner(None), Err(Error::Corrupt));
    assert_eq!(lease.bind_owner(501), Err(Error::Corrupt));
    assert_eq!(lease.publish_session(501, b"bad"), Err(Error::Corrupt));
    assert!(store.read(Record::Owner(1)).unwrap().is_none());
    assert!(store.read(Record::Session(1)).unwrap().is_none());
    store.remove(Record::Drafts(1)).unwrap();
    store.write(Record::Outbox(1), b"mock rate limit").unwrap();
    assert_eq!(lease.verify_owner(None), Ok(true));
    assert_eq!(lease.bind_owner((1_i64 << 40) - 1), Ok(true));
}

#[test]
fn failed_publication_leaves_both_records_unchanged_and_same_owner_can_replace() {
    let temp = fixture();
    let root = temp.path().join("profile");
    let store = Arc::new(Store::create(&root, PASS, b"fixture").unwrap());
    let slot = store.lease(3).unwrap();
    let other = store.lease(6).unwrap();
    let oversized = vec![0; MAX_RECORD + 1];
    assert_eq!(slot.publish_session(503, &[]), Err(Error::Invalid));
    assert_eq!(slot.publish_session(503, &oversized), Err(Error::Invalid));
    assert!(store.vacant(3).unwrap());
    assert_eq!(slot.publish_session(503, b"first"), Ok(true));
    let raw = |record: Record| store.raw(&record.address().unwrap()).unwrap().unwrap();
    let owner = raw(Record::Owner(3));
    let session = raw(Record::Session(3));
    assert_eq!(slot.publish_session(506, b"wrong"), Ok(false));
    assert_eq!(slot.publish_session(503, &oversized), Err(Error::Invalid));
    assert_eq!(other.publish_session(503, b"duplicate"), Ok(false));
    assert!(store.vacant(6).unwrap());
    assert_eq!(raw(Record::Owner(3)), owner);
    assert_eq!(raw(Record::Session(3)), session);

    assert_eq!(slot.publish_session(503, b"second"), Ok(true));
    assert_eq!(raw(Record::Owner(3)), owner);
    assert_ne!(raw(Record::Session(3)), session);
    drop((slot, other, store));
    let store = Arc::new(Store::open(&root, PASS, false).unwrap());
    assert_eq!(store.lease(3).unwrap().verify_owner(Some(503)), Ok(true));
    assert_eq!(
        &**store.read(Record::Session(3)).unwrap().unwrap(),
        b"second"
    );
    assert!(store.vacant(6).unwrap());
}

#[test]
fn simultaneous_claims_for_one_owner_have_exactly_one_winner() {
    let temp = fixture();
    let store = Arc::new(Store::open(&temp.path().join("profile"), PASS, true).unwrap());
    let start = Arc::new(Barrier::new(7));
    let workers: Vec<_> = (1..=7)
        .map(|slot| {
            let lease = store.lease(slot).unwrap();
            let start = start.clone();
            std::thread::spawn(move || {
                let verified = lease.verify_owner(None);
                start.wait();
                assert_eq!(verified, Ok(true));
                lease.publish_session(501, &slot.to_le_bytes()).unwrap()
            })
        })
        .collect();
    let wins = workers
        .into_iter()
        .map(|w| w.join().unwrap())
        .filter(|&won| won)
        .count();
    assert_eq!(wins, 1);
    let mut written = 0;
    for slot in 1..=7 {
        if store.read(Record::Owner(slot)).unwrap().is_some() {
            assert_eq!(store.lease(slot).unwrap().verify_owner(Some(501)), Ok(true));
            assert_eq!(
                &**store.read(Record::Session(slot)).unwrap().unwrap(),
                &slot.to_le_bytes()
            );
            written += 1;
        } else {
            assert!(store.vacant(slot).unwrap());
        }
    }
    assert_eq!(written, 1);
}
