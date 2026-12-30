use oblique_store::{Error, Record, Store};
use std::{fs, path::PathBuf, process::Command, sync::Arc};

const TEST: &[u8] = b"test-only-phrase";

// Resolve macOS /var before supplying a synthetic root to the no-link API.
// Windows canonicalize adds a verbatim prefix that a picker never supplies.
fn temporary_root(tmp: &tempfile::TempDir) -> PathBuf {
    #[cfg(windows)]
    let root = tmp.path().to_owned();
    #[cfg(not(windows))]
    let root = tmp.path().canonicalize().unwrap();
    root
}

#[test]
fn open_missing_directory_is_side_effect_free() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = temporary_root(&tmp).join("missing");
    assert!(Store::open(&missing, TEST, false).is_err());
    assert!(
        !missing.exists(),
        "opening missing profile created directory"
    );
}

#[test]
fn invalid_roots_are_rejected_before_creating_any_ancestor() {
    let tmp = tempfile::tempdir().unwrap();
    let prefix = temporary_root(&tmp).join("new");
    for tail in ["../unrelated", "folder/TdAtA/profile"] {
        assert_eq!(
            oblique_store::private_directory(&prefix.join(tail)),
            Err(Error::Unavailable)
        );
        assert!(!prefix.exists());
    }
}

#[test]
fn a_shared_profile_file_is_never_opened() {
    let tmp = tempfile::tempdir().unwrap();
    let root = temporary_root(&tmp).join("profile");
    drop(Store::create(&root, TEST, b"drafts").unwrap());
    let db = root.join("profile.redb");
    fs::hard_link(&db, root.join("other-name")).unwrap();
    let before = fs::read(&db).unwrap();
    assert!(matches!(
        Store::open(&root, TEST, false),
        Err(Error::Unavailable)
    ));
    assert!(before == fs::read(&db).unwrap());
}

#[test]
fn a_malformed_file_is_not_a_busy_or_missing_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let root = temporary_root(&tmp).join("profile");
    oblique_store::private_directory(&root).unwrap();
    let db = root.join("profile.redb");
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    drop(options.create_new(true).write(true).open(&db).unwrap());
    for data in [b"".as_slice(), b"unrecognized database"] {
        fs::write(&db, data).unwrap();
        assert!(matches!(
            Store::open(&root, TEST, false),
            Err(Error::Corrupt)
        ));
        assert!(data == fs::read(&db).unwrap());
        assert!(Store::create(&root, TEST, b"settings").is_err());
    }
}

#[test]
#[cfg(unix)]
fn reject_linked_parent_before_writing() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let root = temporary_root(&tmp);
    let unrelated = root.join("elsewhere");
    fs::create_dir(&unrelated).unwrap();
    symlink(&unrelated, root.join("linked")).unwrap();
    let created = Store::open(&root.join("linked").join("profile"), TEST, true);
    assert!(
        created.is_err() && !unrelated.join("profile").exists(),
        "linked parent accepted"
    );
}

#[test]
fn bad_passphrase_cannot_change_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = temporary_root(&tmp).join("new-user");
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
    let root = temporary_root(&tmp).join("new-user");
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

#[test]
fn crash_reopen_authenticates_before_repair_and_recovers_durable_slots() {
    const CHILD: &str = "OBLIQUE_STORE_CRASH_FIXTURE";
    const CHILD_EXIT: i32 = 41;
    if std::env::var_os(CHILD).is_some() {
        let root = std::env::current_dir().unwrap().join("crash");
        let store = Arc::new(Store::create(&root, TEST, b"active=7").unwrap());
        for slot in 1..=7 {
            let lease = store.lease(slot).unwrap();
            assert!(
                lease
                    .publish_session(700 + slot as i64, &slot.to_be_bytes())
                    .unwrap()
            );
            store
                .write(Record::Drafts(slot), &slot.to_le_bytes())
                .unwrap();
        }
        store
            .write(Record::Outbox(7), b"synthetic pending")
            .unwrap();
        // Exit after a durable commit, skipping the normal Database::drop.
        std::process::exit(CHILD_EXIT);
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = temporary_root(&tmp).join("crash");
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "crash_reopen_authenticates_before_repair_and_recovers_durable_slots",
        ])
        .env(CHILD, "1")
        .current_dir(temporary_root(&tmp))
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(CHILD_EXIT));
    let db = root.join("profile.redb");
    let before = fs::read(&db).unwrap();
    assert!(matches!(
        Store::open(&root, b"incorrect-test", false),
        Err(Error::Locked)
    ));
    assert!(before == fs::read(&db).unwrap());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    for _ in 0..2 {
        let store =
            Arc::new(Store::open(&root, TEST, false).expect("durable store must survive a crash"));
        assert_eq!(
            &**store.read(Record::Preferences).unwrap().unwrap(),
            b"active=7"
        );
        for slot in 1..=7 {
            let lease = store.lease(slot).unwrap();
            assert_eq!(lease.verify_owner(Some(700 + slot as i64)), Ok(true));
            assert_eq!(
                &**store.read(Record::Session(slot)).unwrap().unwrap(),
                &slot.to_be_bytes()
            );
            assert_eq!(
                &**store.read(Record::Drafts(slot)).unwrap().unwrap(),
                &slot.to_le_bytes()
            );
            assert_eq!(
                store.read(Record::Outbox(slot)).unwrap().is_some(),
                slot == 7
            );
        }
        assert!(matches!(
            Store::open(&root, TEST, false),
            Err(Error::Unavailable)
        ));
    }
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
}

#[test]
fn creation_publishes_only_one_name_after_initial_settings_succeed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = temporary_root(&tmp).join("profile");
    let oversized = vec![0; 8 * 1024 * 1024 + 1];
    assert!(Store::create(&root, TEST, &oversized).is_err());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);

    let store = Store::create(&root, TEST, b"active=7").unwrap();
    let names: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["profile.redb"]);
    assert_eq!(
        &**store.read(Record::Preferences).unwrap().unwrap(),
        b"active=7"
    );
    drop(store);
    let reopened = Store::open(&root, TEST, false).unwrap();
    assert_eq!(
        &**reopened.read(Record::Preferences).unwrap().unwrap(),
        b"active=7"
    );
}

#[cfg(windows)]
#[test]
fn windows_handle_publication_preserves_a_late_destination_and_keeps_the_open_file() {
    use oblique_windows_shell::publish_stage;
    use std::{ffi::OsStr, io::Write, os::windows::fs::OpenOptionsExt};
    let tmp = tempfile::tempdir().unwrap();
    let root = temporary_root(&tmp);
    let stage = root.join("new.part");
    let target = root.join("original.redb");
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .access_mode(0xc001_0000) // GENERIC_READ | GENERIC_WRITE | DELETE
        .share_mode(0)
        .create_new(true)
        .open(&stage)
        .unwrap();
    let duplicate = file.try_clone().unwrap();
    file.write_all(b"new").unwrap();
    file.sync_all().unwrap();

    fs::write(&target, b"existing").unwrap();
    let result = publish_stage(&duplicate, target.file_name().unwrap());
    assert_eq!(
        result.unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&target).unwrap(), b"existing");
    let name = OsStr::new("Настройки.obliquepreset");
    publish_stage(&duplicate, name).unwrap();
    assert!(!stage.exists());
    file.write_all(b"-data").unwrap();
    drop(duplicate);
    drop(file);
    assert_eq!(fs::read(root.join(name)).unwrap(), b"new-data");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
}
