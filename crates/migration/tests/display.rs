// SPDX-License-Identifier: GPL-3.0-or-later
//! MIG-06 / MIG-09. Every source, export and journal lives in a fresh temporary directory.
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use oblique_migration::{
    AuthStatus, Display, Error, Preferences, Profile, Scheme, export_settings_to, preview_preset,
    preview_undo, reopen, rollback_if,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

static GO: AtomicBool = AtomicBool::new(false);
const DISPLAY: Display = Display {
    scheme: Scheme::Dark,
    compact: true,
    profile: false,
    hide_archive: true,
    player_index: Some(3),
    small_radius: Some(7),
};
const SETTINGS: &str = r##"{"maw_accent_color":"#00A7F1","maw_glass_radius":8,"maw_rail_items":"chats,saved,archive,night","time_with_seconds":true}"##;
const EXTRA: &str = r#"{"scheme":"dark","compact":true,"profile":false,"hide_archive":true,"player_index":3,"small_radius":7}"#;

// Independent fixture. SHA-256 covers "oblique-display-v3", NUL, EXTRA, NUL and SETTINGS.
fn v3() -> String {
    let digest = "b75aea49300c16ca0e17517b77f7ebfc4e1a0ada4e1aefa92cbd62b6b1d76282";
    format!(
        r#"{{"format":"oblique-display-v3","settings":{SETTINGS},"display":{EXTRA},"sha256":"{digest}"}}"#
    )
}

fn temporary_root() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let root = temp.path().canonicalize().unwrap();
    #[cfg(not(unix))]
    let root = temp.path().to_owned();
    (temp, root)
}

fn preferences() -> Preferences {
    let mut prefs = Preferences::default();
    prefs.set_switch("time_with_seconds", true).unwrap();
    prefs
        .set_rail(false, &["chats", "saved", "archive", "night"])
        .unwrap();
    prefs.set_number("maw_glass_radius", 8).unwrap();
    prefs.set_accent([0, 167, 241]).unwrap();
    prefs
}

fn snapshot(display: Display) -> Profile {
    Profile::display_snapshot(preferences(), display).unwrap()
}

fn initial(root: &Path, destination: &Path) -> Profile {
    let path = root.join("original.obliquepreset");
    fs::write(&path, v3()).unwrap();
    preview_preset(&path)
        .unwrap()
        .review_against(None)
        .unwrap()
        .commit(destination, &GO)
        .unwrap()
}

#[test]
fn display_export_matches_independent_bytes_and_preserves_optional_boundaries() {
    let (_temp, root) = temporary_root();
    let path = root.join("export.obliquepreset");
    let original = snapshot(DISPLAY);
    export_settings_to(&original, &path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), v3().as_bytes());
    let preview = preview_preset(&path).unwrap();
    assert_eq!(preview.profile(), &original);
    assert!(preview.profile().uses_native_defaults());
    assert!(preview.replaces_from_export() && preview.sparse_overrides().is_none());
    assert_eq!(preview.summary().accepted, 4);
    assert_eq!(preview.summary().auth, AuthStatus::Unsupported);
    assert!(preview.profile().slots().is_empty());
    for (scheme, player_index, small_radius) in [
        (Scheme::System, Some(0), Some(3)),
        (Scheme::Light, None, None),
    ] {
        let profile = snapshot(Display {
            scheme,
            player_index,
            small_radius,
            ..DISPLAY
        });
        let bytes = profile.export_settings().unwrap();
        let data: Value = serde_json::from_slice(&bytes).unwrap();
        let display = &data["display"];
        assert_eq!(
            display.get("player_index").is_some(),
            player_index.is_some()
        );
        assert_eq!(
            display.get("small_radius").is_some(),
            small_radius.is_some()
        );
        fs::write(&path, &bytes).unwrap();
        assert_eq!(preview_preset(&path).unwrap().profile(), &profile);
    }
}

#[test]
fn typed_edits_fail_without_normalizing_or_mutating_the_previous_set() {
    let mut prefs = preferences();
    let expected = serde_json::to_string(&prefs).unwrap();
    for result in [
        prefs.set_switch("unknown", true),
        prefs.set_switch("maw_glass_radius", false),
        prefs.set_number("time_with_seconds", 1),
        prefs.set_number("maw_glass_radius", 7),
        prefs.set_number("double_click_outgoing", 6),
        prefs.set_rail(false, &["chats", "chats"]),
        prefs.set_rail(false, &["chats", "ghost"]),
        prefs.set_rail(false, &["chats,settings"]),
        prefs.set_rail(true, &[""]),
    ] {
        assert_eq!(result, Err(Error::InvalidSetting));
    }
    assert_eq!(serde_json::to_string(&prefs).unwrap(), expected);
    let mut missing = Preferences::default();
    missing.set_number("maw_glass_radius", 8).unwrap();
    assert_eq!(
        Profile::display_snapshot(missing, DISPLAY),
        Err(Error::InvalidSetting)
    );
    // "saved" is retained for interchange but is not one of the three rendered actions.
    assert_eq!(
        Profile::display_snapshot(
            prefs.clone(),
            Display {
                player_index: Some(4),
                ..DISPLAY
            }
        ),
        Err(Error::InvalidSetting)
    );
    prefs.set_number("maw_glass_radius", 9).unwrap();
    assert_eq!(
        Profile::display_snapshot(prefs, DISPLAY),
        Err(Error::InvalidSetting)
    );
}

#[test]
fn malformed_ambiguous_or_corrupted_display_never_reaches_review() {
    let (_temp, root) = temporary_root();
    let file = root.join("bad.obliquepreset");
    let reject = |bytes: String, error| {
        fs::write(&file, &bytes).unwrap();
        assert_eq!(preview_preset(&file).unwrap_err(), error);
        assert_eq!(fs::read_to_string(&file).unwrap(), bytes);
    };
    for (field, value) in [
        ("scheme", json!("future")),
        ("scheme", json!({"dark":null})),
        ("profile", json!(0)),
        ("player_index", json!(4)),
        ("player_index", json!(256)),
        ("small_radius", json!(2)),
        ("small_radius", json!(8)),
        ("path", json!("synthetic")),
    ] {
        let mut invalid: Value = serde_json::from_str(&v3()).unwrap();
        invalid["display"][field] = value;
        reject(invalid.to_string(), Error::InvalidSetting);
    }
    for (from, to) in [
        (r#""dark""#, r#""light""#),
        ("#00A7F1", "#00A7F2"),
        (r#""settings":{"#, r#""settings":{"unreviewed":true,"#),
        (r#""settings":{"#, r#""extra":{},"settings":{"#),
    ] {
        reject(v3().replace(from, to), Error::Checksum);
    }
    for field in [
        r#""compact":true,"#,
        r#""maw_glass_radius":8,"#,
        r#""maw_rail_items":"chats,saved,archive,night","#,
    ] {
        reject(v3().replace(field, ""), Error::InvalidSetting);
    }
    reject(
        v3().replace(
            r#""profile":false"#,
            r#""profile":false,"\u0070rofile":true"#,
        ),
        Error::Malformed,
    );
    reject(
        v3().replace("oblique-display-v3", "oblique-display-v4"),
        Error::UnsupportedSchema,
    );
    reject(
        v3().replace(r#""maw_glass_radius":8"#, r#""maw_glass_radius":9"#),
        Error::InvalidSetting,
    );
    let omitted = snapshot(Display {
        player_index: None,
        small_radius: None,
        ..DISPLAY
    });
    let bytes = String::from_utf8(omitted.export_settings().unwrap()).unwrap();
    for key in ["player_index", "small_radius"] {
        reject(
            bytes.replace(r#""display":{"#, &format!(r#""display":{{"{key}":null,"#)),
            Error::InvalidSetting,
        );
    }
    let padded = |len| {
        v3().replace(
            EXTRA,
            &EXTRA.replacen('{', &format!("{{{}", " ".repeat(len - EXTRA.len())), 1),
        )
    };
    fs::write(&file, padded(1024)).unwrap();
    assert_eq!(
        preview_preset(&file).unwrap().profile().display(),
        Some(DISPLAY)
    );
    reject(padded(1025), Error::TooLarge);
    reject(
        v3().replace(&format!(r#""display":{EXTRA},"#), ""),
        Error::Malformed,
    );
}

#[test]
fn old_formats_replace_display_even_when_every_setting_is_identical() {
    let (_temp, root) = temporary_root();
    let dest = root.join("journal");
    let original = initial(&root, &dest);
    let file = root.join("previous.obliquepreset");
    for (format, native, digest) in [
        (
            "oblique-preferences-v1",
            false,
            "1eedf320b7442c6c4fdb0d1aa74e3540a6c4b0894889b5760ca5eaabebf6db2a",
        ),
        (
            "oblique-native-preferences-v2",
            true,
            "f36fec99d01f150fe7ad0c58db19e164e7806c94ddf958aebc0b265bfd6dddc5",
        ),
    ] {
        let old = format!(r#"{{"format":"{format}","settings":{SETTINGS},"sha256":"{digest}"}}"#);
        fs::write(&file, &old).unwrap();
        let applied = preview_preset(&file)
            .unwrap()
            .review_against(Some(&original))
            .unwrap()
            .commit(&dest, &GO)
            .unwrap();
        assert_eq!(applied.display(), None);
        assert_eq!(applied.uses_native_defaults(), native);
        assert_eq!(
            reopen(&dest).unwrap().unwrap().export_settings().unwrap(),
            old.as_bytes()
        );
        assert_eq!(
            rollback_if(&dest, &applied, &GO).unwrap().as_ref(),
            Some(&original)
        );
        let with_display = old.replace(
            r#""settings":"#,
            &format!(r#""display":{EXTRA},"settings":"#),
        );
        fs::write(&file, with_display).unwrap();
        assert_eq!(preview_preset(&file).unwrap_err(), Error::Checksum);
    }
}

#[test]
fn explicit_legacy_fallbacks_clear_only_the_corresponding_display_override() {
    let (_temp, root) = temporary_root();
    let dest = root.join("journal");
    let original = initial(&root, &dest);
    let patch = root.join("overlay.mawpreset");
    for (settings, expected) in [
        (
            json!({"maw_glass_radius":8}),
            Display {
                small_radius: None,
                ..DISPLAY
            },
        ),
        (
            json!({"maw_rail_items":"chats,saved,archive,night"}),
            Display {
                player_index: None,
                ..DISPLAY
            },
        ),
        (
            json!({"hide_archive":false,"maw_rail_compact":false,"maw_rail_bottom_items":"search"}),
            DISPLAY,
        ),
    ] {
        fs::write(
            &patch,
            json!({"format":"mawgram-preset-v1", "settings":settings}).to_string(),
        )
        .unwrap();
        let plan = preview_preset(&patch)
            .unwrap()
            .review_against(Some(&original))
            .unwrap();
        assert_eq!(plan.profile().display(), Some(expected));
        assert_eq!(
            serde_json::to_value(plan.sparse_overrides().unwrap()).unwrap(),
            settings
        );
        let applied = plan.commit(&dest, &GO).unwrap();
        assert_eq!(reopen(&dest).unwrap().unwrap().display(), Some(expected));
        let export = root.join("merged.obliquepreset");
        fs::write(&export, applied.export_settings().unwrap()).unwrap();
        assert_eq!(
            preview_preset(&export).unwrap().profile().display(),
            Some(expected)
        );
        assert_eq!(
            rollback_if(&dest, &applied, &GO).unwrap().as_ref(),
            Some(&original)
        );
    }
}

#[test]
fn a_saved_preset_survives_replacement_without_being_exported_or_applied() {
    let (_temp, root) = temporary_root();
    let path = root.join("replace.obliquepreset");
    fs::write(&path, v3()).unwrap();
    // Seed the previous anonymous collection directly. No legacy directory is needed.
    let mut prior = serde_json::to_value(snapshot(DISPLAY)).unwrap();
    prior["summary"]["presets"] = json!(1);
    prior["summary"]["retained"] = json!(3);
    prior["presets"] = json!([{
        "maw_avatar_shape": 2, "maw_glass_radius": 8, "maw_rail_items": "search"
    }]);
    let previous: Profile = serde_json::from_value(prior).unwrap();
    let replacement = preview_preset(&path)
        .unwrap()
        .review_against(Some(&previous))
        .unwrap();
    let current = replacement.profile();
    assert!(current.presets() == previous.presets());
    assert_eq!(current.summary().retained, 3);
    assert_eq!(current.export_settings().unwrap(), v3().as_bytes());
    let load = current.preview_saved_preset(0, false).unwrap();
    assert_eq!(load.summary().loaded_preset(), Some(0));
    assert!(load.sparse_overrides() == Some(&previous.presets()[0]));
    let merged = load.profile();
    assert_eq!(
        merged.display(),
        Some(Display {
            player_index: None,
            small_radius: None,
            ..DISPLAY
        })
    );
    assert_eq!(merged.integer("maw_avatar_shape"), Some(2));
    assert_eq!(merged.accent(), current.accent());
    assert_eq!(current.display(), Some(DISPLAY));
}

#[test]
fn a_display_only_edit_invalidates_stale_reviews_and_survives_cancel_then_undo() {
    let (_temp, root) = temporary_root();
    let dest = root.join("journal");
    let original = initial(&root, &dest);
    let plan = |name: &str, radius| {
        let path = root.join(name);
        let changed = snapshot(Display {
            small_radius: Some(radius),
            ..DISPLAY
        });
        export_settings_to(&changed, &path).unwrap();
        preview_preset(&path)
            .unwrap()
            .review_against(Some(&original))
            .unwrap()
            .inspect_storage(&dest)
            .unwrap()
    };
    let stale = plan("stale.obliquepreset", 5);
    let current = plan("current.obliquepreset", 6);
    let source = root.join("current.obliquepreset");
    let reviewed = fs::read(&source).unwrap();
    fs::write(&source, v3()).unwrap();
    assert_eq!(current.commit(&dest, &GO), Err(Error::SourceChanged));
    fs::write(&source, &reviewed).unwrap();
    let cancel = AtomicBool::new(false);
    let cancel_before_publish = || {
        cancel.store(true, Ordering::Release);
        Ok(())
    };
    let entries = || fs::read_dir(&dest).unwrap().count();
    let before = entries();
    assert_eq!(
        current.commit_when(&dest, &cancel, cancel_before_publish),
        Err(Error::Cancelled)
    );
    assert_eq!(entries(), before);
    assert_eq!(reopen(&dest).unwrap().as_ref(), Some(&original));
    let applied = current.commit(&dest, &GO).unwrap();
    assert!(applied.preferences() == original.preferences());
    assert_ne!(
        applied.selection_digest().unwrap(),
        original.selection_digest().unwrap()
    );
    assert_eq!(stale.commit(&dest, &GO), Err(Error::ProfileConflict));
    let undo = preview_undo(&dest, &applied).unwrap();
    assert_eq!(undo.previous(), Some(&original));
    cancel.store(false, Ordering::Release);
    let published = entries();
    assert_eq!(
        undo.commit_when(&dest, &cancel, cancel_before_publish),
        Err(Error::Cancelled)
    );
    assert_eq!(entries(), published);
    assert_eq!(reopen(&dest).unwrap().as_ref(), Some(&applied));
    assert_eq!(rollback_if(&dest, &applied, &GO).unwrap(), Some(original));
    assert_eq!(
        reopen(&dest).unwrap().unwrap().export_settings().unwrap(),
        v3().as_bytes()
    );
    assert_eq!(fs::read(source).unwrap(), reviewed);
}

#[test]
fn journal_rejects_inconsistent_display_even_with_a_matching_record_checksum() {
    let (_temp, root) = temporary_root();
    let dest = root.join("journal");
    let original = initial(&root, &dest);
    let path = dest.join("record-00000001.json");
    let record = fs::read_to_string(&path).unwrap();
    let changed = record.replace(r#""small_radius":7"#, r#""small_radius":8"#);
    assert_ne!(record, changed);
    let marker = |data: &str| dest.join(format!("commit-00000001-{:x}", Sha256::digest(data)));
    fs::write(path, &changed).unwrap();
    fs::rename(marker(&record), marker(&changed)).unwrap();
    assert_eq!(reopen(&dest), Err(Error::CorruptJournal));
    assert_eq!(
        preview_undo(&dest, &original).unwrap_err(),
        Error::CorruptJournal
    );
}
