use oblique_store::{Record, Store};
use std::fs;

const TEST: &[u8] = b"test-only-phrase";
#[test]
fn open_missing_directory_is_side_effect_free() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("missing");
    assert!(Store::open(&missing, TEST, false).is_err());
    assert!(
        !missing.exists(),
        "opening missing profile created directory"
    );
}

#[test]
#[cfg(unix)]
fn reject_linked_parent_before_writing() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let unrelated = tmp.path().join("elsewhere");
    fs::create_dir(&unrelated).unwrap();
    symlink(&unrelated, tmp.path().join("linked")).unwrap();
    let created = Store::open(&tmp.path().join("linked").join("profile"), TEST, true);
    assert!(
        created.is_err() && !unrelated.join("profile").exists(),
        "linked parent accepted"
    );
}

#[test]
fn bad_passphrase_cannot_change_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("new-user");
    let db = root.join("profile.redb");
    drop(Store::open(&root, TEST, true).unwrap());
    let before = fs::read(&db).unwrap();
    assert!(Store::open(&root, b"incorrect-test", false).is_err());
    assert!(
        before == fs::read(&db).unwrap(),
        "failed unlock changed profile file"
    );
}

#[test]
fn hundred_slots_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("new-user");
    let store = Store::open(&root, TEST, true).unwrap();
    for i in 1_u64..=100 {
        store.write(Record::Drafts(i), &i.to_le_bytes()).unwrap();
    }
    drop(store);
    let store = Store::open(&root, TEST, false).unwrap();
    for i in 1_u64..=100 {
        assert_eq!(
            &**store.read(Record::Drafts(i)).unwrap().unwrap(),
            &i.to_le_bytes()
        );
    }
}
