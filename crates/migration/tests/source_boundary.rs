// SPDX-License-Identifier: GPL-3.0-or-later
//! All inputs here are generated in disposable test directories.
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
};

use oblique_migration::{AuthStatus, Error, MawGramVersion, preview_mawgram, reopen, rollback_if};

const VERSION: MawGramVersion = MawGramVersion::V0_7_0;
static RUN: AtomicBool = AtomicBool::new(false);

fn temporary_root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let root = dir.path().to_owned();
    #[cfg(not(windows))]
    let root = dir.path().canonicalize().unwrap();
    (dir, root)
}

type Tree = BTreeMap<PathBuf, Option<Vec<u8>>>;

fn snapshot(dir: &Path) -> Tree {
    let mut tree = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            tree.insert(path.clone(), None);
            tree.extend(snapshot(&path));
        } else {
            assert!(kind.is_file());
            tree.insert(path.clone(), Some(fs::read(&path).unwrap()));
        }
    }
    tree
}

// Byte comparisons alone would miss a read of an unrelated file or a write
// followed by restoration. Observe the generated tree during the import.
#[cfg(target_os = "linux")]
fn observe_reads<T>(source: &Path, tree: &Tree, operation: impl FnOnce() -> T) -> T {
    use rustix::fs::inotify::{self, ReadFlags as R, WatchFlags as W};
    use std::mem::MaybeUninit;

    let monitor = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    let root = inotify::add_watch(&monitor, source, W::ALL_EVENTS - W::CLOSE_NOWRITE).unwrap();
    for (path, bytes) in tree {
        if bytes.is_none() {
            inotify::add_watch(&monitor, path, W::ALL_EVENTS).unwrap();
        }
    }
    let result = operation();
    let mut buffer = [MaybeUninit::uninit(); 1024];
    let mut events = inotify::Reader::new(monitor, &mut buffer);
    let mut read = [false; 2];
    loop {
        let event = match events.next() {
            Err(rustix::io::Errno::AGAIN) => break,
            other => other.unwrap(),
        };
        assert_eq!(event.wd(), root, "unexpected nested access: {event:?}");
        if event.events() == R::OPEN | R::ISDIR && event.file_name().is_none() {
            continue;
        }
        assert!(matches!(event.events(), R::OPEN | R::ACCESS), "{event:?}");
        let index = match event.file_name().map(|name| name.to_bytes()) {
            Some(b"extera.json") => 0,
            Some(b"exd_presets.json") => 1,
            _ => panic!("unexpected source access: {event:?}"),
        };
        read[index] |= event.events() == R::ACCESS;
    }
    assert_eq!(read, [true, true]);
    result
}

#[test]
fn mixed_directory_undo_after_restart() {
    const CHILD: &str = "OBLIQUE_TEST_REVIEWED_COLLECTION";
    if let Ok(json) = std::env::var(CHILD) {
        let expected = serde_json::from_str(&json).unwrap();
        let dst = Path::new("destination");
        assert!(!Path::new("tdata").exists());
        assert_eq!(reopen(dst).unwrap().as_ref(), Some(&expected));
        let restored = rollback_if(dst, &expected, &RUN).unwrap().unwrap();
        assert_eq!(restored.summary().loaded_preset(), None);
        assert_eq!(reopen(dst).unwrap(), Some(restored));
        return;
    }
    let (_dir, root) = temporary_root();
    let source = root.join("tdata");
    let dst = root.join("destination");
    let nested = source.join("garden 42").join("cobalt");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("extera.json"), b"{").unwrap();
    fs::write(source.join("violet.bin"), [0x00, 0xfe, 0x80, 0xff]).unwrap();
    let main = br#"{"md3":true,"maw_glass":false,"unknown":["quartz"]}"#;
    let sets = br#"{"amber":{"maw_glass_radius":17},"jade":{"plugins_enabled":true},"sky":{"maw_glass":true}}"#;
    fs::write(source.join("extera.json"), main).unwrap();
    fs::write(source.join("exd_presets.json"), sets).unwrap();
    let before = snapshot(&source);
    let exercise = || {
        let plan = preview_mawgram(&source, VERSION)
            .unwrap()
            .review_against(None)
            .unwrap()
            .inspect_storage(&dst)
            .unwrap();
        assert!(plan.storage_estimate().unwrap().required > 0);
        let report = plan.summary();
        assert_eq!(report.source_bytes, (main.len() + sets.len()) as u64);
        assert_eq!((report.accepted, report.skipped, report.presets), (4, 2, 2));
        assert_eq!(report.auth, AuthStatus::Unsupported);
        assert!(plan.profile().slots().is_empty() && plan.profile().active().is_none());
        assert!(!dst.exists());
        let cancel = AtomicBool::new(false);
        let cancelled = plan.commit_when(&dst, &cancel, || {
            cancel.store(true, Ordering::Release);
            Ok(())
        });
        assert_eq!(cancelled, Err(Error::Cancelled));
        assert_eq!(reopen(&dst).unwrap(), None);
        assert!(
            snapshot(&dst)
                .values()
                .all(|v| v.as_ref().is_some_and(Vec::is_empty))
        );
        let imported = plan.commit(&dst, &RUN).unwrap();
        assert_eq!(imported.bool("maw_glass"), Some(false));
        let current = imported
            .preview_saved_preset(1, false)
            .unwrap()
            .inspect_storage(&dst)
            .unwrap()
            .commit(&dst, &RUN)
            .unwrap();
        assert_eq!(current.bool("maw_glass"), Some(true));
        assert_eq!(plan.commit(&dst, &RUN), Err(Error::ProfileConflict));
        (imported, current)
    };
    #[cfg(target_os = "linux")]
    let (original, current) = observe_reads(&source, &before, exercise);
    #[cfg(not(target_os = "linux"))]
    let (original, current) = exercise();
    assert_eq!(snapshot(&source), before);
    let moved = root.join("offline");
    fs::rename(&source, &moved).unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "mixed_directory_undo_after_restart"])
        .current_dir(&root)
        .env(CHILD, serde_json::to_string(&current).unwrap())
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(reopen(&dst).unwrap(), Some(original));
    fs::rename(&moved, &source).unwrap();
    assert_eq!(snapshot(&source), before);
}

#[test]
fn invalid_optional_collection_cannot_publish_the_valid_main_file_alone() {
    let (_dir, root) = temporary_root();
    let source = root.join("tdata");
    let dst = root.join("destination");
    fs::create_dir(&source).unwrap();
    let main = source.join("extera.json");
    fs::write(&main, br#"{"md3":false}"#).unwrap();
    let first = preview_mawgram(&source, VERSION)
        .unwrap()
        .commit(&dst, &RUN)
        .unwrap();
    let committed = snapshot(&dst);
    fs::write(&main, br#"{"md3":true}"#).unwrap();
    let collection = source.join("exd_presets.json");
    let complete = br#"{"one":{"md3":false},"two":{"maw_glass":true}}"#;
    let cases = (0..complete.len()).map(|n| &complete[..n]).chain([
        &br#"{"one":{"md3":true},"\u006fne":{"md3":false}}"#[..],
        &br#"{"one":{"md3":true},"two":{"md3":false,"m\u00643":true}}"#[..],
        &br#"{"one":{"md3":true},"two":[]}"#[..],
    ]);
    for broken in cases {
        fs::write(&collection, broken).unwrap();
        let before = snapshot(&source);
        assert_eq!(
            preview_mawgram(&source, VERSION).unwrap_err(),
            Error::Malformed
        );
        assert_eq!(snapshot(&source), before);
    }
    assert_eq!(snapshot(&dst), committed);
    assert_eq!(reopen(&dst).unwrap(), Some(first));
}

#[cfg(feature = "fixtures")]
#[test]
fn seven_synthetic_views_follow_slot_ids_across_reorder_and_undo() {
    use oblique_migration::{preview_fixture, rollback_when, write_fixture};

    let (_dir, root) = temporary_root();
    let a = root.join("spring");
    let b = root.join("summer");
    let dst = root.join("destination");
    let slots = [3, 0, 17, 99, 8, 4, 31];
    let mut reordered = slots;
    reordered.rotate_left(2);
    write_fixture(&a, &slots, 3).unwrap();
    write_fixture(&b, &reordered, 99).unwrap();
    let before = (snapshot(&a), snapshot(&b));
    let first = preview_fixture(&a)
        .unwrap()
        .review_against(None)
        .unwrap()
        .commit(&dst, &RUN)
        .unwrap();
    let next = preview_fixture(&b)
        .unwrap()
        .review_against(Some(&first))
        .unwrap()
        .inspect_storage(&dst)
        .unwrap()
        .commit(&dst, &RUN)
        .unwrap();
    let restored = reopen(&dst).unwrap().unwrap();
    assert_eq!(restored, next);
    assert_eq!(restored.summary().auth, AuthStatus::SyntheticOnly);
    assert_eq!(restored.slots(), reordered);
    assert_eq!(restored.active(), Some(99));
    for id in slots {
        let view = restored.fixture_view(id).unwrap();
        assert_eq!(Some(view), first.fixture_view(id));
        assert_eq!(view.dialog, u16::from(id) * 100 + 1);
        assert_eq!(view.position_ms, u32::from(id) * 1_000);
        assert_eq!(view.muted, id.is_multiple_of(3));
    }
    let committed = snapshot(&dst);
    let cancel = AtomicBool::new(false);
    let result = rollback_when(&dst, &restored, &cancel, || {
        cancel.store(true, Ordering::Release);
        Ok(())
    });
    assert_eq!(result, Err(Error::Cancelled));
    assert_eq!(snapshot(&dst), committed);
    assert_eq!(
        rollback_if(&dst, &restored, &RUN).unwrap(),
        Some(first.clone())
    );
    assert_eq!(reopen(&dst).unwrap(), Some(first));
    assert_eq!((snapshot(&a), snapshot(&b)), before);
}

#[cfg(feature = "fixtures")]
#[test]
fn storage_preview_rejects_changed_slots_and_preserves_auth_after_undo_to_empty() {
    use oblique_migration::{preview_fixture, preview_preset, write_fixture};

    let (_dir, root) = temporary_root();
    let source = root.join("fixture");
    let dst = root.join("destination");
    write_fixture(&source, &[2, 7], 2).unwrap();
    let initial = preview_fixture(&source).unwrap();
    let published = initial.commit(&dst, &RUN).unwrap();
    let smaller = initial
        .select_slots(&[2], 2)
        .unwrap()
        .review_against(Some(&published))
        .unwrap();
    let before = snapshot(&dst);
    assert_eq!(
        smaller.inspect_storage(&dst).unwrap_err(),
        Error::ProfileConflict
    );
    assert_eq!(snapshot(&dst), before);

    assert_eq!(rollback_if(&dst, &published, &RUN).unwrap(), None);
    let preset = root.join("test.mawpreset");
    fs::write(
        &preset,
        br#"{"format":"mawgram-preset-v1","settings":{"md3":true}}"#,
    )
    .unwrap();
    let settings = preview_preset(&preset)
        .unwrap()
        .review_against(None)
        .unwrap();
    let before = snapshot(&dst);
    assert_eq!(
        settings.inspect_storage(&dst).unwrap_err(),
        Error::ProfileConflict
    );
    assert_eq!(snapshot(&dst), before);
}

#[test]
fn collection_added_during_setup_check_invalidates_review() {
    let (_dir, root) = temporary_root();
    let source = root.join("tdata");
    let dst = root.join("destination");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("extera.json"), br#"{"md3":true}"#).unwrap();
    let plan = preview_mawgram(&source, VERSION)
        .unwrap()
        .review_against(None)
        .unwrap();
    assert_eq!(plan.summary().presets, 0);

    // The missing optional file has no handle to lock on any platform.
    let result = plan.commit_when(&dst, &RUN, || {
        fs::write(
            source.join("exd_presets.json"),
            br#"{"one":{"maw_glass":true}}"#,
        )?;
        Ok(())
    });
    assert_eq!(result, Err(Error::SourceChanged));
    assert_eq!(reopen(&dst).unwrap(), None);
    let fresh = preview_mawgram(&source, VERSION).unwrap();
    assert_eq!(fresh.summary().presets, 1);
}

#[cfg(unix)]
#[test]
fn collection_replaced_during_setup_check_invalidates_review() {
    let (_dir, root) = temporary_root();
    let source = root.join("tdata");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("extera.json"), br#"{"md3":true}"#).unwrap();
    let collection = source.join("exd_presets.json");
    fs::write(&collection, br#"{"one":{"maw_glass_radius":11}}"#).unwrap();
    let replacement = root.join("replacement");
    fs::write(&replacement, br#"{"one":{"maw_glass_radius":22}}"#).unwrap();
    let dst = root.join("destination");
    let plan = preview_mawgram(&source, VERSION)
        .unwrap()
        .review_against(None)
        .unwrap();

    // Unix shared locks on open handles do not prevent an atomic replacement.
    let result = plan.commit_when(&dst, &RUN, || {
        fs::rename(&replacement, &collection)?;
        Ok(())
    });
    assert_eq!(result, Err(Error::SourceChanged));
    assert_eq!(reopen(&dst).unwrap(), None);
    assert_eq!(plan.commit(&dst, &RUN), Err(Error::SourceChanged));
    let fresh = preview_mawgram(&source, VERSION)
        .unwrap()
        .review_against(None)
        .unwrap()
        .commit(&dst, &RUN)
        .unwrap();
    assert_eq!(fresh.presets()[0].integer("maw_glass_radius"), Some(22));
    assert_eq!(rollback_if(&dst, &fresh, &RUN).unwrap(), None);
}
