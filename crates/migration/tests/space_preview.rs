// SPDX-License-Identifier: GPL-3.0-or-later
use oblique_migration::{Error, StorageEstimate, preview_preset, reopen};
use std::{fs, sync::atomic::AtomicBool};

#[test]
fn read_only_estimate_checks_revision_and_does_not_escape_or_create_a_journal() {
    let temp = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let root = temp.path().canonicalize().unwrap();
    #[cfg(not(unix))]
    let root = temp.path().to_owned();
    let file = root.join("test.mawpreset");
    let data = br#"{"format":"mawgram-preset-v1","settings":{"md3":true}}"#;
    fs::write(&file, data).unwrap();
    let dest = root.join("import");
    let fresh = || preview_preset(&file).unwrap().review_against(None).unwrap();
    assert_eq!(
        preview_preset(&file)
            .unwrap()
            .inspect_storage(&dest)
            .unwrap_err(),
        Error::ProfileConflict
    );
    for blocked in [
        root.join("tdata").join("import"),
        root.join("import").join("..").join("other"),
    ] {
        assert_eq!(
            fresh().inspect_storage(&blocked).unwrap_err(),
            Error::UnsafePath
        );
    }
    let plan = fresh().inspect_storage(&dest).unwrap();
    let estimate = plan.storage_estimate().unwrap();
    assert!(estimate.required >= 64 * 1024 && estimate.sufficient());
    assert!(!format!("{plan:?}").contains("available"));
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    assert!(!dest.exists());
    let cancel = AtomicBool::new(true);
    assert_eq!(plan.commit(&dest, &cancel), Err(Error::Cancelled));
    assert!(!dest.exists());
    let other = root.join("different");
    assert_eq!(
        plan.commit(&other, &AtomicBool::new(false)),
        Err(Error::ProfileConflict)
    );
    assert!(!other.exists());
    let published = plan.commit(&dest, &AtomicBool::new(false)).unwrap();
    let entries = fs::read_dir(&dest).unwrap().count();
    assert_eq!(
        fresh().inspect_storage(&dest).unwrap_err(),
        Error::ProfileConflict
    );
    let retry = preview_preset(&file)
        .unwrap()
        .review_against(Some(&published))
        .unwrap()
        .inspect_storage(&dest)
        .unwrap();
    assert_eq!(retry.profile(), &published);
    assert_eq!(retry.storage_estimate().unwrap().required, 0);
    assert_eq!(fs::read_dir(&dest).unwrap().count(), entries);
    assert_eq!(reopen(&dest).unwrap(), Some(published));
    assert_eq!(fs::read(file).unwrap(), data);
}

#[test]
fn capacity_check_accepts_exact_fit_without_overflow() {
    for (available, required, sufficient) in [
        (0, 0, true),
        (99, 100, false),
        (100, 100, true),
        (u64::MAX - 1, u64::MAX, false),
    ] {
        assert_eq!(
            StorageEstimate {
                available,
                required
            }
            .sufficient(),
            sufficient
        );
    }
}
