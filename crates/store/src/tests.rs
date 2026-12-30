// SPDX-License-Identifier: GPL-3.0-or-later
//! Profile staging tests. Only disposable directories and synthetic records.
use super::*;
use crate::{
    Record, Store, directory,
    tests::{PASS, fixture},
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

    let tmp = fixture();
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
