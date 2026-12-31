// SPDX-License-Identifier: GPL-3.0-or-later
//! Profile staging tests. Only disposable directories and synthetic records.
use super::*;
use crate::{
    Record, Store, directory,
    tests::{PASS, fixture, spawn_fixture},
};
use std::{fs, path::Path};

const TOKEN: [u8; 16] = [7; 16];
const DATA: &[u8] = b"synthetic partial database";

fn pending(root: &Path) -> (Part, Part) {
    let dir = directory(root, true).unwrap();
    let mut stage = Part::open(&dir, &stage_name(TOKEN), true).unwrap();
    let marker = register(&dir, TOKEN, &stage).unwrap();
    stage.file.write_all(DATA).unwrap();
    (stage, marker)
}

#[test]
fn crash_before_publication_is_cleaned_on_next_open() {
    const CHILD: &str = "OBLIQUE_STAGING_CRASH_TEST";
    if let Some(expected) = std::env::var_os(CHILD) {
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(cwd.file_name().unwrap(), expected);
        let dir = directory(&cwd.join("new"), true).unwrap();
        let _: Result<(), _> = create(&dir, |file| {
            let _store = Store::initialize(&dir, file, PASS, true, Some(b"fixture")).unwrap();
            std::process::exit(41);
        });
        unreachable!();
    }

    // This parent is the only unit test that spawns a process. The child
    // branch above uses its own process-local state and never reacquires this
    // fence. Wait until all other unit fixtures have released their files.
    let tmp = spawn_fixture();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "staging::tests::crash_before_publication_is_cleaned_on_next_open",
        ])
        .env(CHILD, tmp.path().file_name().unwrap())
        .current_dir(tmp.path())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(41));
    let root = tmp.path().join("new");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    assert!(root.join(MARKER).exists());
    assert!(!root.join(PROFILE_NAME).exists());
    assert!(Store::open(&root, PASS, false).is_err());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    let store = Store::create(&root, PASS, b"retry").unwrap();
    assert_eq!(
        &**store.read(Record::Preferences).unwrap().unwrap(),
        b"retry"
    );
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
}

#[cfg(windows)]
#[test]
fn retry_marker_keeps_full_identity_after_fixed_name_tunneling() {
    use std::{
        fs::FileTimes,
        os::windows::fs::FileTimesExt,
        time::{Duration, UNIX_EPOCH},
    };

    let tmp = fixture();
    let root = tmp.path().join("new");
    let dir = directory(&root, true).unwrap();

    // Seed the fixed destination with a clearly different birth time, then
    // remove it via its verified original handle. The immediate publication
    // below exercises delete(name)/rename(source,name) on NTFS.
    let old = Part::open(&dir, MARKER, true).unwrap();
    let created = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    old.file
        .set_times(FileTimes::new().set_created(created))
        .unwrap();
    old.file.sync_all().unwrap();
    let old_id = oblique_windows_shell::private_stage_id(&old.file).unwrap();
    assert_eq!(old_id[..24], old.id[..24]);
    oblique_windows_shell::discard_private_stage(old.file, old_id).unwrap();
    assert!(!root.join(MARKER).exists());

    let (stage, marker) = pending(&root);
    let id = marker.id;
    assert_eq!(
        oblique_windows_shell::private_stage_id(&marker.file).unwrap(),
        id
    );
    drop((stage, marker));
    let reopened = Part::open(&dir, MARKER, false).unwrap();
    assert_eq!(reopened.id, id);
    drop(reopened);
    recover_locked(&dir).unwrap();
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
}

#[test]
fn marker_or_stage_in_use_prevents_cleanup() {
    let tmp = fixture();
    let root = tmp.path().join("new");
    let (stage, marker) = pending(&root);
    let name = root.join(stage_name(TOKEN));
    let dir = directory(&root, false).unwrap();
    recover(&dir);
    assert!(name.exists() && root.join(MARKER).exists());
    let refused = create::<()>(&dir, |_| panic!("second creator entered"));
    assert_eq!(refused, Err(Error::Unavailable));
    assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    stage.file.try_lock().unwrap();
    drop(marker);
    recover(&dir);
    assert!(name.exists() && root.join(MARKER).exists());
    drop(stage);
    assert_eq!(fs::read(&name).unwrap(), DATA);
    recover(&dir);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
}

#[test]
fn private_stage_and_marker_keep_their_ids_across_write_and_reopen() {
    let tmp = fixture();
    let root = tmp.path().join("new");
    let (stage, marker) = pending(&root);
    let ids = (stage.id, marker.id);
    stage.file.sync_all().unwrap();
    drop((stage, marker));
    let dir = directory(&root, false).unwrap();
    let stage = Part::open(&dir, &stage_name(TOKEN), false).unwrap();
    let marker = Part::open(&dir, MARKER, false).unwrap();
    assert!(ids == (stage.id, marker.id));
}

#[test]
fn held_directory_must_still_be_private_before_publication_discard_and_recovery() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    let tmp = fixture();
    let root = tmp.path().join("new");
    let (stage, marker) = pending(&root);
    let name = stage_name(TOKEN);
    let unrelated = root.join("unknown.part");
    fs::write(&unrelated, b"untouched").unwrap();
    let trusted = directory(&root, false).unwrap();
    let marker_bytes = [MAGIC, &TOKEN, &marker.id[..], &stage.id[..]].concat();

    #[cfg(unix)]
    let original = fs::metadata(&root).unwrap().permissions();
    // Keep owner write and search access: only the privacy check should
    // prevent publishing or deleting files through the already-open handle.
    #[cfg(unix)]
    fs::set_permissions(&root, fs::Permissions::from_mode(0o750)).unwrap();
    #[cfg(unix)]
    let dir = &trusted;
    #[cfg(windows)]
    let dir = &{
        use std::os::windows::fs::OpenOptionsExt;
        // Read attributes without READ_CONTROL. The DACL cannot be verified
        // through this handle. No changes to the test directory's ACL.
        let file = fs::OpenOptions::new()
            .access_mode(0x80) // FILE_READ_ATTRIBUTES
            .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS
            .open(&root)
            .unwrap();
        let handle = Dir::from_std_file(file);
        assert!(handle.dir_metadata().unwrap().is_dir());
        assert!(oblique_windows_shell::require_private(&handle).is_err());
        handle
    };
    let denied = |result: io::Result<()>| {
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    };
    denied(stage.publish(dir, &name, PROFILE_NAME));
    denied(stage.discard(dir, &name));
    denied(marker.discard(dir, MARKER));
    denied(recover_locked(dir));
    recover(dir);
    assert_eq!(
        create::<()>(dir, |_| panic!("insecure directory accepted")),
        Err(Error::Unavailable)
    );
    assert!(!root.join(PROFILE_NAME).exists());
    assert_eq!(fs::read(root.join(&name)).unwrap(), DATA);
    assert_eq!(fs::read(root.join(MARKER)).unwrap(), marker_bytes);
    assert_eq!(fs::read(&unrelated).unwrap(), b"untouched");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 3);

    #[cfg(unix)]
    fs::set_permissions(&root, original).unwrap();
    recover_locked(&trusted).unwrap();
    assert!(!root.join(&name).exists() && !root.join(MARKER).exists());
    assert_eq!(fs::read(&unrelated).unwrap(), b"untouched");
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn duplicate_open_description_prevents_recovery_until_last_close() {
    let tmp = fixture();
    let root = tmp.path().join("new");
    let (stage, marker) = pending(&root);
    // A forked child would retain this same open file description until
    // exec or exit. A duplicate lets us reproduce the contention safely
    // and deterministically without introducing another subprocess race.
    let inherited = marker.file.try_clone().unwrap();
    drop((stage, marker));
    let dir = directory(&root, false).unwrap();
    assert_eq!(
        recover_locked(&dir).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(fs::read(root.join(stage_name(TOKEN))).unwrap(), DATA);
    assert!(root.join(MARKER).exists());
    drop(inherited);
    recover_locked(&dir).unwrap();
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn shared_whole_file_lock_also_prevents_stage_cleanup() {
    let tmp = fixture();
    let root = tmp.path().join("new");
    let (stage, marker) = pending(&root);
    stage.file.try_lock_shared().unwrap();
    drop(marker);
    let dir = directory(&root, false).unwrap();
    recover(&dir);
    assert_eq!(fs::read(root.join(stage_name(TOKEN))).unwrap(), DATA);
    assert!(root.join(MARKER).exists());
    drop(stage);
    recover_locked(&dir).unwrap();
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}

#[test]
fn no_marker_means_no_cleanup_even_for_matching_names() {
    let tmp = fixture();
    let root = tmp.path().join("new");
    let dir = directory(&root, true).unwrap();
    let names = [
        format!("new-{:032x}.part", 17),
        format!("recover-{:032x}.part", 17),
        stage_name(TOKEN),
        PROFILE_NAME.to_owned(),
    ];
    for name in &names {
        fs::write(root.join(name), DATA).unwrap();
    }
    recover(&dir);
    fs::write(root.join(MARKER), [0; 96]).unwrap();
    recover(&dir);
    assert_eq!(fs::read(root.join(MARKER)).unwrap(), [0; 96]);
    for name in names {
        assert_eq!(fs::read(root.join(name)).unwrap(), DATA);
    }
}

#[cfg(unix)]
#[test]
fn redb_range_lock_also_prevents_recovery() {
    use redb::{StorageBackend, backends::FileBackend};
    use std::ops::Bound::Unbounded;

    let tmp = fixture();
    let root = tmp.path().join("new");
    let (stage, marker) = pending(&root);
    let backend = FileBackend::new(stage.file);
    assert!(backend.try_lock_range(Unbounded, Unbounded).unwrap());
    drop(marker);
    let dir = directory(&root, false).unwrap();
    recover(&dir);
    assert_eq!(fs::read(root.join(stage_name(TOKEN))).unwrap(), DATA);
    assert!(root.join(MARKER).exists());
    backend.close().unwrap();
    drop(backend);
    recover(&dir);
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}

#[test]
fn marker_cannot_authorize_a_replacement_or_hard_link() {
    for replace_marker in [false, true] {
        let tmp = fixture();
        let root = tmp.path().join("new");
        drop(pending(&root));
        let dir = directory(&root, false).unwrap();
        let stage = root.join(stage_name(TOKEN));
        let marker = root.join(MARKER);
        let target = if replace_marker { &marker } else { &stage };
        let other = root.join("kept");
        fs::hard_link(target, &other).unwrap();
        recover(&dir);
        assert!(marker.exists() && stage.exists());
        fs::remove_file(target).unwrap();
        fs::copy(&other, target).unwrap();
        recover(&dir);
        assert_eq!(fs::read(target).unwrap(), fs::read(&other).unwrap());
        assert_eq!(fs::read(&stage).unwrap(), DATA);
        assert!(marker.exists());
    }
}

#[cfg(unix)]
#[test]
fn neither_marker_nor_stage_symlink_is_followed() {
    use std::os::unix::fs::symlink;
    for link_marker in [false, true] {
        let tmp = fixture();
        let root = tmp.path().join("new");
        drop(pending(&root));
        let stage = root.join(stage_name(TOKEN));
        let marker = root.join(MARKER);
        let target = if link_marker { &marker } else { &stage };
        let other = root.join("kept");
        fs::rename(target, &other).unwrap();
        symlink(&other, target).unwrap();
        recover(&directory(&root, false).unwrap());
        assert!(target.is_symlink() && marker.exists());
        assert_eq!(fs::read(stage).unwrap(), DATA);
    }
}

#[test]
fn publication_survives_a_leftover_marker() {
    let tmp = fixture();
    let root = tmp.path().join("new");
    drop(pending(&root));
    fs::rename(root.join(stage_name(TOKEN)), root.join(PROFILE_NAME)).unwrap();
    recover(&directory(&root, false).unwrap());
    assert_eq!(fs::read(root.join(PROFILE_NAME)).unwrap(), DATA);
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[cfg(windows)]
#[test]
fn handle_discard_rejects_another_identity_and_empty_only_api_rejects_data() {
    let tmp = fixture();
    let root = tmp.path().join("new");
    let (stage, marker) = pending(&root);
    assert!(oblique_windows_shell::discard_empty_stage(stage.file.try_clone().unwrap()).is_err());
    assert!(oblique_windows_shell::discard_private_stage(stage.file, marker.id).is_err());
    assert_eq!(fs::read(root.join(stage_name(TOKEN))).unwrap(), DATA);
}
