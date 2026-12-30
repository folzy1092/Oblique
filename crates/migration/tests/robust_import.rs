// SPDX-License-Identifier: GPL-3.0-or-later
//! One damaged value or a file left by the system shell must not cost the user
//! every other setting, the undo history or the first vault. Synthetic data.
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use oblique_migration::{
    Error, MawGramVersion, export_settings_to, preview_mawgram, preview_preset, preview_undo,
    reopen, rollback, with_fresh_vault, with_selection,
};

static GO: AtomicBool = AtomicBool::new(false);

fn root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let path = dir.path().canonicalize().unwrap();
    #[cfg(not(unix))]
    let path = dir.path().to_path_buf();
    (dir, path)
}

fn preset(root: &Path, settings: &str) -> PathBuf {
    let file = root.join("chosen.mawpreset");
    let text = format!(r#"{{"format":"mawgram-preset-v1","settings":{settings}}}"#);
    fs::write(&file, text).unwrap();
    file
}

fn rail(set: &oblique_migration::Preferences) -> Vec<&str> {
    set.rail_items(false).collect()
}

#[test]
fn one_invalid_value_is_counted_and_every_other_choice_survives() {
    let (_dir, root) = root();
    let source = root.join("tdata");
    let dst = root.join("import");
    fs::create_dir(&source).unwrap();
    let main = r##"{"maw_glass":true,"maw_glass_radius":"20","maw_anim_fps":4.5,
        "maw_accent_color":"private-text","md3":null,"cats_size":[1],"maw_avatar_shape":3}"##;
    fs::write(source.join("extera.json"), main).unwrap();
    fs::write(
        source.join("exd_presets.json"),
        r#"{"kept":{"md3":false,"maw_glass":1},"dropped":{"maw_glass":{}}}"#,
    )
    .unwrap();
    let plan = preview_mawgram(&source, MawGramVersion::V0_7_0).unwrap();
    let summary = plan.summary();
    assert_eq!((summary.accepted, summary.skipped), (3, 7));
    assert_eq!(summary.skipped_by_class.unwrap().invalid, 7);
    assert_eq!(summary.presets, 1);
    assert_eq!(plan.profile().bool("maw_glass"), Some(true));
    assert_eq!(plan.profile().integer("maw_avatar_shape"), Some(3));
    // The review names each dropped setting once, never a value or a set.
    // The main set keeps its own valid maw_glass.
    assert_eq!(
        plan.invalid_settings(),
        [
            "cats_size",
            "maw_accent_color",
            "maw_anim_fps",
            "maw_glass_radius",
            "md3"
        ]
    );
    assert_eq!(plan.invalid_saved_settings(), ["maw_glass"]);
    let set = plan.profile().preferences();
    for key in [
        "maw_glass_radius",
        "maw_anim_fps",
        "maw_accent_color",
        "md3",
    ] {
        assert!(!set.contains_explicit(key), "{key}");
    }
    let saved = plan.commit(&dst, &GO).unwrap();
    assert_eq!(reopen(&dst).unwrap().as_ref(), Some(&saved));
    for entry in fs::read_dir(&dst).unwrap() {
        let bytes = fs::read(entry.unwrap().path()).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("private-text"));
    }
    assert_eq!(
        fs::read_to_string(source.join("extera.json")).unwrap(),
        main
    );
}

#[test]
fn a_preset_with_a_bad_value_never_resets_the_current_choice() {
    let (_dir, root) = root();
    let dst = root.join("import");
    let first = preview_preset(&preset(&root, r#"{"exd_paste_guard":false,"md3":true}"#))
        .unwrap()
        .review_against(None)
        .unwrap()
        .commit(&dst, &GO)
        .unwrap();
    let plan = preview_preset(&preset(
        &root,
        r#"{"exd_paste_guard":"yes","maw_glass_radius":21}"#,
    ))
    .unwrap();
    assert_eq!(plan.sparse_overrides().unwrap().explicit_keys().count(), 1);
    let plan = plan.review_against(Some(&first)).unwrap();
    assert_eq!(plan.profile().bool("exd_paste_guard"), Some(false));
    assert_eq!(plan.profile().integer("maw_glass_radius"), Some(21));
    plan.commit(&dst, &GO).unwrap();
    assert_eq!(rollback(&dst).unwrap(), Some(first));
    // With nothing usable left there is no import to review.
    let only = preview_preset(&preset(&root, r#"{"exd_paste_guard":"yes"}"#));
    assert_eq!(only.unwrap_err(), Error::InvalidSetting);
    let none = preview_preset(&preset(&root, r#"{"unknown":1}"#));
    assert_eq!(none.unwrap_err(), Error::NoSettings);
}

#[test]
fn unknown_rail_ids_are_ignored_like_the_reference_consumer() {
    let (_dir, root) = root();
    let plan = preview_preset(&preset(
        &root,
        r#"{"maw_glass":true,"maw_rail_items":"chats,feed_2,settings,chats,ai"}"#,
    ))
    .unwrap();
    assert_eq!(rail(plan.profile().preferences()), ["chats", "settings"]);
    assert_eq!((plan.summary().accepted, plan.summary().adjusted), (2, 1));
    let plan = preview_preset(&preset(
        &root,
        r#"{"maw_glass":true,"maw_rail_items":"chats,../unsafe"}"#,
    ))
    .unwrap();
    assert!(
        !plan
            .profile()
            .preferences()
            .contains_explicit("maw_rail_items")
    );
    assert_eq!(plan.summary().skipped_by_class.unwrap().invalid, 1);
}

#[test]
fn whole_numbers_and_letter_case_follow_the_reference_reader() {
    let (_dir, root) = root();
    let read = |key: &str, value: &str| {
        let body = format!(r#"{{"md3":true,"{key}":{value}}}"#);
        preview_preset(&preset(&root, &body)).unwrap()
    };
    for (value, expected) in [("20.0", 20), ("2e1", 20), ("20", 20)] {
        let plan = read("maw_glass_radius", value);
        assert_eq!(plan.profile().integer("maw_glass_radius"), Some(expected));
        assert!(plan.invalid_settings().is_empty());
    }
    let disabled = read("double_click_incoming", "5.0");
    assert_eq!(disabled.profile().integer("double_click_incoming"), Some(5));
    for value in ["20.5", "4294967296", "1e300", "\"20\"", "true"] {
        let plan = read("maw_glass_radius", value);
        assert_eq!(plan.invalid_settings(), ["maw_glass_radius"], "{value}");
    }
    let plan = read("maw_rail_items", r#""Chats, SETTINGS""#);
    assert_eq!(rail(plan.profile().preferences()), ["chats", "settings"]);
    assert_eq!(plan.summary().adjusted, 1);
}

#[test]
fn a_checksummed_export_stays_exact() {
    let (_dir, root) = root();
    let plan = preview_preset(&preset(&root, r#"{"maw_glass":true,"md3":true}"#)).unwrap();
    let file = root.join("saved.obliquepreset");
    export_settings_to(plan.profile(), &file).unwrap();
    let text = fs::read_to_string(&file).unwrap();
    for bad in [
        r#""md3":1"#,
        r#""md3":1.0"#,
        r#""md3":"true""#,
        r#""md3":null"#,
    ] {
        let changed = text.replace(r#""md3":true"#, bad);
        assert_ne!(changed, text);
        fs::write(&file, changed).unwrap();
        assert_eq!(preview_preset(&file).unwrap_err(), Error::InvalidSetting);
    }
}

#[test]
fn folder_view_files_never_block_import_undo_or_a_new_vault() {
    const FILES: [&str; 3] = [".DS_Store", "desktop.ini", "Thumbs.db"];
    let (_dir, root) = root();
    let dst = root.join("import");
    with_fresh_vault(&dst, || ()).unwrap();
    // The folder can be opened in Finder before its journal exists.
    fs::remove_file(dst.join("oblique-migration-v1.lock")).unwrap();
    for name in FILES {
        fs::write(dst.join(name), b"view settings").unwrap();
    }
    assert_eq!(reopen(&dst).unwrap(), None);
    let first = preview_preset(&preset(&root, r#"{"maw_glass":true}"#))
        .unwrap()
        .review_against(None)
        .unwrap()
        .inspect_storage(&dst)
        .unwrap()
        .commit(&dst, &GO)
        .unwrap();
    assert_eq!(reopen(&dst).unwrap().as_ref(), Some(&first));
    with_selection(&dst, Some(&first), || ()).unwrap();
    preview_undo(&dst, &first)
        .unwrap()
        .commit_when(&dst, &GO, || Ok(()))
        .unwrap();
    assert_eq!(reopen(&dst).unwrap(), None);
    for name in FILES {
        assert_eq!(fs::read(dst.join(name)).unwrap(), b"view settings");
    }
    // Anything else still marks a folder that belongs to another program.
    fs::write(dst.join("notes.txt"), b"keep").unwrap();
    assert_eq!(reopen(&dst).unwrap_err(), Error::ProfileConflict);
    fs::remove_file(dst.join("notes.txt")).unwrap();
    fs::remove_file(dst.join(".DS_Store")).unwrap();
    fs::create_dir(dst.join(".DS_Store")).unwrap();
    assert_eq!(reopen(&dst).unwrap_err(), Error::ProfileConflict);
}
