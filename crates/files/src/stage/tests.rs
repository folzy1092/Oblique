use super::*;
use tempfile::{TempDir, tempdir};

const BYTES: &[u8] = b"0123456789";

fn names(folder: &TempDir) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap();
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// A whole file which only lacks its name.
fn whole(folder: &TempDir) -> Stage {
    let mut stage = Stage::create(folder.path(), 10).unwrap();
    stage.append(BYTES).unwrap();
    stage
}

/// Something which the disk cannot confirm and which has no places in it.
fn deaf(path: &Path) -> File {
    #[cfg(unix)]
    {
        let _ = path;
        File::from(std::os::fd::OwnedFd::from(io::pipe().unwrap().1))
    }
    #[cfg(windows)]
    File::open(path).unwrap()
}

#[test]
fn a_file_gets_its_name_only_at_the_end() {
    let folder = tempdir().unwrap();
    let mut stage = Stage::create(folder.path(), 10).unwrap();
    for part in BYTES.chunks(3) {
        stage.append(part).unwrap();
        stage.keep().unwrap();
        let [name] = &names(&folder)[..] else {
            panic!("only the unfinished file is there");
        };
        assert!(name.starts_with(".oblique-") && name.ends_with(".part") && name.len() == 46);
    }
    // The name goes through the rules for strangers here at the latest.
    let saved = stage.publish("../отчёт?.pdf").unwrap();
    assert_eq!(saved.path, folder.path().join("отчёт_.pdf"));
    assert!(saved.certain);
    assert_eq!(fs::read(saved.path).unwrap(), BYTES);
    assert_eq!(names(&folder), ["отчёт_.pdf"]);
}

#[test]
fn a_file_of_somebody_else_never_becomes_the_unfinished_one() {
    let folder = tempdir().unwrap();
    let taken = folder.path().join(format!(".oblique-{:032}.part", 7));
    fs::write(&taken, "mine").unwrap();
    assert!(Stage::fresh(folder.path(), 7, 10).is_err());
    assert_eq!(fs::read(&taken).unwrap(), b"mine");
}

#[test]
fn no_file_is_replaced_and_a_hundredth_name_is_refused() {
    let folder = tempdir().unwrap();
    fs::write(folder.path().join("a.txt"), "mine").unwrap();
    let saved = whole(&folder).publish("a.txt").unwrap();
    assert_eq!(saved.path, folder.path().join("a (2).txt"));
    fs::create_dir(folder.path().join("a (3).txt")).unwrap();
    for number in 4..=98 {
        fs::write(folder.path().join(format!("a ({number}).txt")), "").unwrap();
    }
    let saved = whole(&folder).publish("a.txt").unwrap();
    assert_eq!(saved.path, folder.path().join("a (99).txt"));
    let mut stage = whole(&folder);
    let kept = stage.keep().unwrap();
    assert_eq!(stage.publish("a.txt").err(), Some(Trouble::Names));
    assert_eq!(fs::read(folder.path().join("a.txt")).unwrap(), b"mine");
    assert_eq!(names(&folder).len(), 100);
    // Another name still works.
    let stage = Stage::reopen(folder.path(), &kept, 10).unwrap();
    assert!(stage.publish("b.txt").is_ok());
}

#[test]
fn after_a_crash_only_certain_bytes_count() {
    let folder = tempdir().unwrap();
    let mut stage = Stage::create(folder.path(), 10).unwrap();
    stage.append(b"0123").unwrap();
    let kept = stage.keep().unwrap();
    assert_eq!(kept.done, 4);
    stage.append(b"lost").unwrap();
    drop(stage);
    let mut stage = Stage::reopen(folder.path(), &kept, 10).unwrap();
    let part = folder.path().join(&kept.part);
    assert_eq!(fs::metadata(part).unwrap().len(), 4);
    assert_eq!(stage.keep().unwrap(), kept);
    stage.append(b"456789").unwrap();
    let saved = stage.publish("a").unwrap();
    assert_eq!(fs::read(saved.path).unwrap(), BYTES);
}

#[test]
fn a_file_which_is_no_longer_the_same_is_left_alone() {
    let folder = tempdir().unwrap();
    let kept = whole(&folder).keep().unwrap();
    let part = folder.path().join(&kept.part);
    let aside = folder.path().join("aside");
    let changed = |kept: &Kept| {
        let stage = Stage::reopen(folder.path(), kept, 10);
        assert_eq!(stage.err(), Some(Trouble::Changed));
    };
    let mut other = kept.clone();
    other.done = 11;
    changed(&other);
    other.done = 10;
    let short = Stage::reopen(folder.path(), &kept, 9);
    assert_eq!(short.err(), Some(Trouble::Changed));
    // The same file, by names which a record should not have.
    let inside = folder.path().file_name().unwrap().to_str().unwrap();
    for way in [".", &format!("../{inside}")] {
        other.part = format!("{way}/{}", kept.part);
        changed(&other);
    }
    let long = format!(".oblique-{}.part", "z".repeat(32));
    for name in ["aside", ".oblique-1.part", &long] {
        fs::rename(&part, folder.path().join(name)).unwrap();
        other.part = name.to_owned();
        changed(&other);
        fs::rename(folder.path().join(name), &part).unwrap();
    }

    fs::hard_link(&part, &aside).unwrap();
    changed(&kept);
    assert_eq!(kept.discard(folder.path()), Err(Trouble::Changed));
    fs::remove_file(&part).unwrap();
    changed(&kept);

    // An equal one in its place, then a link to the right one.
    fs::write(&part, BYTES).unwrap();
    changed(&kept);
    assert_eq!(kept.discard(folder.path()), Err(Trouble::Changed));
    assert_eq!(fs::read(&part).unwrap(), BYTES);
    fs::remove_file(&part).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&aside, &part).unwrap();
    // Windows lets only some people make a link.
    #[cfg(windows)]
    let _ = std::os::windows::fs::symlink_file(&aside, &part);
    changed(&kept);
    assert_eq!(fs::read(&aside).unwrap(), BYTES);
    let _ = fs::remove_file(&part);

    // Back in its place, but shorter.
    fs::rename(&aside, &part).unwrap();
    fs::write(&part, "short").unwrap();
    changed(&kept);
    kept.discard(folder.path()).unwrap();
    assert!(names(&folder).is_empty());
}

#[test]
fn a_disk_can_come_back_with_another_number() {
    let folder = tempdir().unwrap();
    let mut kept = whole(&folder).keep().unwrap();
    assert!(cfg!(windows) || kept.file.0 == 0);
    kept.file.0 ^= 1;
    // On Windows the number belongs to the volume and stays.
    let expected = cfg!(windows).then_some(Trouble::Changed);
    let stage = Stage::reopen(folder.path(), &kept, 10);
    assert_eq!(stage.err(), expected);
    assert_eq!(kept.discard(folder.path()).err(), expected);
}

#[test]
fn a_file_can_get_its_number_with_its_first_byte() {
    let folder = tempdir().unwrap();
    let mut stage = whole(&folder);
    stage.now.file.1 ^= 1;
    let kept = stage.keep().unwrap();
    drop(stage);
    assert!(Stage::reopen(folder.path(), &kept, 10).is_ok());
}

#[test]
fn two_writers_never_share_a_file() {
    let folder = tempdir().unwrap();
    let mut stage = whole(&folder);
    let kept = stage.keep().unwrap();
    let second = Stage::reopen(folder.path(), &kept, 10);
    assert_eq!(second.err(), Some(Trouble::Busy));
    assert_eq!(kept.discard(folder.path()), Err(Trouble::Busy));
    // A scanner may read it all the time.
    let scanner = File::open(folder.path().join(&kept.part)).unwrap();
    let saved = stage.publish("a").unwrap();
    drop(scanner);
    assert_eq!(fs::read(saved.path).unwrap(), BYTES);
}

#[test]
fn a_file_is_published_only_with_its_whole_length() {
    let folder = tempdir().unwrap();
    let mut stage = Stage::create(folder.path(), 10).unwrap();
    stage.append(&BYTES[1..]).unwrap();
    assert_eq!(stage.publish("a").err(), Some(Trouble::Changed));
    let mut stage = whole(&folder);
    stage.append(b"more").unwrap();
    assert_eq!(stage.trouble(&ErrorKind::TimedOut.into()), Trouble::Io);
    assert_eq!(stage.publish("a").err(), Some(Trouble::Changed));
    let stage = whole(&folder);
    stage.file.set_len(9).unwrap();
    assert_eq!(stage.publish("a").err(), Some(Trouble::Changed));
    // As long as it should be, but the end comes from a failed write.
    let mut stage = whole(&folder);
    stage.now.done = 9;
    assert_eq!(stage.publish("a").err(), Some(Trouble::Changed));
    assert!(names(&folder).iter().all(|name| name.ends_with(".part")));
}

#[test]
fn a_failed_write_does_not_count() {
    let folder = tempdir().unwrap();
    let mut stage = Stage::create(folder.path(), 10).unwrap();
    stage.append(b"0123").unwrap();
    let path = folder.path().join(&stage.now.part);
    let file = std::mem::replace(&mut stage.file, deaf(&path));
    assert!(stage.append(b"4567").is_err());
    stage.file = file;
    // A half of it can be there all the same.
    stage.file.write_all(b"xx").unwrap();
    assert_eq!(stage.keep().unwrap().done, 4);
    stage.append(b"456789").unwrap();
    let saved = stage.publish("a").unwrap();
    assert_eq!(fs::read(saved.path).unwrap(), BYTES);
}

#[test]
fn a_disk_which_has_failed_to_confirm_is_not_believed_again() {
    let folder = tempdir().unwrap();
    let mut stage = whole(&folder);
    let path = folder.path().join(&stage.now.part);
    let file = std::mem::replace(&mut stage.file, deaf(&path));
    let trouble = stage.keep().unwrap_err();
    stage.file = file;
    assert_eq!(stage.keep(), Err(trouble));
    assert_eq!(stage.publish("a").err(), Some(trouble));
    assert!(!folder.path().join("a").exists());
}

#[test]
fn a_full_disk_is_told_before_the_first_byte() {
    let folder = tempdir().unwrap();
    let size = u64::MAX / 2;
    let full = |stage: Result<Stage, Trouble>, expected| match stage.err() {
        Some(Trouble::Full { need, free }) => assert!(need == expected && 0 < free && free < need),
        other => panic!("{other:?}"),
    };
    full(Stage::create(folder.path(), size), size + (16 << 20));
    assert!(names(&folder).is_empty());
    let kept = whole(&folder).keep().unwrap();
    full(
        Stage::reopen(folder.path(), &kept, size),
        size - 10 + (16 << 20),
    );
    // The unfinished file stays, and it can be deleted without room.
    kept.discard(folder.path()).unwrap();
    assert!(names(&folder).is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn a_disk_which_fills_up_is_told_with_numbers() {
    let folder = tempdir().unwrap();
    let mut stage = Stage::create(folder.path(), 10).unwrap();
    stage.append(b"0123").unwrap();
    stage.file = File::options().write(true).open("/dev/full").unwrap();
    let Err(Trouble::Full { need, .. }) = stage.append(b"4567") else {
        panic!("the disk is full");
    };
    assert_eq!(need, 6 + (16 << 20));
}

#[test]
fn a_missing_folder_and_a_forbidden_one_are_told_apart() {
    let folder = tempdir().unwrap();
    let kept = whole(&folder).keep().unwrap();
    let gone = folder.path().join("gone");
    let file = folder.path().join(&kept.part);
    for folder in [&gone, &file] {
        let new = Stage::create(folder, 10);
        assert_eq!(new.err(), Some(Trouble::NoFolder));
        let old = Stage::reopen(folder, &kept, 10);
        assert_eq!(old.err(), Some(Trouble::NoFolder));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let closed = folder.path().join("closed");
        fs::create_dir(&closed).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o500)).unwrap();
        // The administrator may write everywhere.
        if File::create(closed.join("a")).is_err() {
            let stage = Stage::create(&closed, 10);
            assert_eq!(stage.err(), Some(Trouble::Denied));
        }
    }
}

#[test]
fn each_error_tells_the_person_what_to_do() {
    let folder = tempdir().unwrap();
    let told = |error: io::Error| trouble(&error, folder.path(), 5);
    for (kind, expected) in [
        (ErrorKind::PermissionDenied, Trouble::Denied),
        (ErrorKind::ReadOnlyFilesystem, Trouble::Denied),
        (ErrorKind::NotFound, Trouble::Changed),
        (ErrorKind::InvalidData, Trouble::Changed),
        (ErrorKind::TimedOut, Trouble::Io),
    ] {
        assert_eq!(told(kind.into()), expected);
    }
    for kind in [
        ErrorKind::StorageFull,
        ErrorKind::QuotaExceeded,
        ErrorKind::FileTooLarge,
    ] {
        let Trouble::Full { need, free } = told(kind.into()) else {
            panic!("{kind}");
        };
        assert!(need == 5 + (16 << 20) && free > 0);
    }
    assert_eq!(told(io::Error::from_raw_os_error(HELD[1])), Trouble::Busy);
    let gone = trouble(&ErrorKind::TimedOut.into(), &folder.path().join("gone"), 5);
    assert_eq!(gone, Trouble::NoFolder);
}

#[test]
fn a_file_held_by_a_scanner_is_tried_five_times_more() {
    let tries = std::cell::Cell::new(0);
    let work = |free: u32, code: i32| {
        tries.set(0);
        patiently(|| {
            tries.set(tries.get() + 1);
            if tries.get() < free {
                return Err(io::Error::from_raw_os_error(code));
            }
            Ok(())
        })
    };
    let start = std::time::Instant::now();
    assert!(work(6, HELD[0]).is_ok());
    assert!(start.elapsed() >= Duration::from_secs(1));
    assert!(work(7, HELD[1]).is_err() && tries.get() == 6);
    // Any other trouble does not go away.
    assert!(work(2, 1).is_err() && tries.get() == 1);
}

#[test]
fn nothing_is_left_of_a_file_which_nobody_wants() {
    let folder = tempdir().unwrap();
    whole(&folder).discard().unwrap();
    assert!(names(&folder).is_empty());
}
