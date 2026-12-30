// SPDX-License-Identifier: GPL-3.0-or-later
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use oblique_migration::{
    AuthStatus, Error, MawGramVersion, Preferences, Style, preview_mawgram, preview_preset, reopen,
    rollback,
};
#[cfg(feature = "fixtures")]
use oblique_migration::{preview_fixture, write_fixture};
use serde_json::json;

static GO: AtomicBool = AtomicBool::new(false);

struct Lab {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Lab {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        #[cfg(not(windows))]
        let root = temp.path().canonicalize().unwrap();
        #[cfg(windows)]
        let root = temp.path().to_owned();
        Self { _temp: temp, root }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
    fn legacy(&self, json: &str) -> PathBuf {
        let tdata = self.path("tdata");
        fs::create_dir_all(&tdata).unwrap();
        fs::write(tdata.join("extera.json"), json).unwrap();
        tdata
    }
    fn preset(&self, value: serde_json::Value) -> PathBuf {
        let path = self.path("chosen.mawpreset");
        fs::write(
            &path,
            json!({
                "format": "mawgram-preset-v1", "name": "ignored-title",
                "description": "ignored-description", "author": "ignored-author",
                "accent": "#000000", "settings": value,
            })
            .to_string(),
        )
        .unwrap();
        path
    }
}

fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut result: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (
                e.file_name().to_str().unwrap().to_owned(),
                fs::read(e.path()).unwrap(),
            )
        })
        .collect();
    result.sort();
    result
}

#[test]
fn typed_schema() {
    let lab = Lab::new();
    let mut map = serde_json::Map::new();
    let defaults = Preferences::default();
    for key in Preferences::supported_keys() {
        let value = if let Some(b) = defaults.bool(key) {
            json!(b)
        } else if let Some(n) = defaults.integer(key) {
            json!(n)
        } else if key == "maw_accent_color" {
            json!("#A6979C")
        } else {
            let rail = defaults
                .rail_items(key == "maw_rail_bottom_items")
                .collect::<Vec<_>>();
            json!(rail.join(","))
        };
        map.insert(key.to_string(), value);
    }
    assert_eq!(map.len(), 222);
    let source = lab.legacy(&serde_json::Value::Object(map).to_string());
    let plan = preview_mawgram(&source, MawGramVersion::V0_7_0).unwrap();
    assert_eq!(plan.summary().accepted, 222);
    assert_eq!(plan.summary().adjusted, 0);
    assert_eq!(
        plan.profile().preferences().differences(&defaults).count(),
        0
    );
    assert_eq!(
        plan.profile()
            .preferences()
            .explicit_differences(&defaults)
            .count(),
        222
    );
    let export = plan.profile().export_settings().unwrap();
    let path = lab.path("my.obliquepreset");
    fs::write(&path, &export).unwrap();
    let preview = preview_preset(&path).unwrap();
    assert_eq!(preview.profile().export_settings().unwrap(), export);
    let mut adapted: serde_json::Value = serde_json::from_slice(&export).unwrap();
    adapted["settings"]["maw_glass"] = json!(false);
    fs::write(&path, adapted.to_string()).unwrap();
    assert_eq!(preview_preset(&path).unwrap_err(), Error::Checksum);
}

#[test]
fn portable_files_keep_their_default_layer_without_becoming_an_overlay() {
    let lab = Lab::new();
    let v1 = br#"{"format":"oblique-preferences-v1","settings":{"maw_glass_radius":12},"sha256":"ca023a075594a45c18dd0cffcc58399bc4b2f2b9161f2182410c85027ab02bd8"}"#;
    let v2 = br#"{"format":"oblique-native-preferences-v2","settings":{"maw_glass_radius":12},"sha256":"a5ee57c9b592f8ebb0dad14dc2679fbc0267b4b2729aced42eafd2e44ab41bc1"}"#;
    let full = lab.legacy(r#"{"maw_glass_radius":12}"#);
    let complete = preview_mawgram(&full, MawGramVersion::V0_7_0).unwrap();
    let fragment = lab.preset(json!({"maw_glass_radius":12}));
    let sparse = preview_preset(&fragment).unwrap();
    assert!(!sparse.replaces_from_export() && !complete.replaces_from_export());
    assert_eq!(complete.profile().export_settings().unwrap(), v1);
    assert_eq!(sparse.profile().export_settings().unwrap(), v2);
    let prior = lab.legacy(r##"{"maw_glass":true,"maw_accent_color":"#334455"}"##);
    fs::write(prior.join("exd_presets.json"), br#"{"one":{"md3":false}}"#).unwrap();
    let dst = lab.path("destination");
    let before = preview_mawgram(&prior, MawGramVersion::V0_7_0)
        .unwrap()
        .commit(&dst, &GO)
        .unwrap();
    let path = lab.path("export.obliquepreset");
    for (native, bytes) in [(false, &v1[..]), (true, &v2[..])] {
        fs::write(&path, bytes).unwrap();
        let plan = preview_preset(&path)
            .unwrap()
            .review_against(Some(&before))
            .unwrap()
            .inspect_storage(&dst)
            .unwrap();
        assert!(plan.sparse_overrides().is_none());
        assert!(plan.replaces_from_export());
        assert!(plan.profile().has_main_settings());
        assert_eq!(plan.profile().uses_native_defaults(), native);
        assert_eq!(
            plan.profile()
                .preferences()
                .explicit_keys()
                .collect::<Vec<_>>(),
            ["maw_glass_radius"]
        );
        assert!(plan.profile().presets() == before.presets());
        assert_eq!(
            plan.commit(&dst, &AtomicBool::new(true)),
            Err(Error::Cancelled)
        );
        assert_eq!(reopen(&dst).unwrap().as_ref(), Some(&before));
        let applied = plan.commit(&dst, &GO).unwrap();
        let restored = reopen(&dst).unwrap().unwrap();
        assert_eq!(restored, applied);
        assert_eq!(restored.export_settings().unwrap(), bytes);
        assert_eq!(rollback(&dst).unwrap().as_ref(), Some(&before));
        let mut tampered: serde_json::Value = serde_json::from_slice(bytes).unwrap();
        tampered["format"] = json!(if native {
            "oblique-preferences-v1"
        } else {
            "oblique-native-preferences-v2"
        });
        fs::write(&path, tampered.to_string()).unwrap();
        assert_eq!(preview_preset(&path).unwrap_err(), Error::Checksum);
    }
    fs::write(&fragment, v2).unwrap();
    assert_eq!(
        preview_preset(&fragment).unwrap_err(),
        Error::UnsupportedSchema
    );
    let mut modified: serde_json::Value = serde_json::from_slice(v2).unwrap();
    modified["settings"]["maw_glass_radius"] = json!(13);
    fs::write(&path, modified.to_string()).unwrap();
    assert_eq!(preview_preset(&path).unwrap_err(), Error::Checksum);
    assert_eq!(reopen(&dst).unwrap(), Some(before));
}

#[test]
fn actual_export_envelope_and_four_styles() {
    let lab = Lab::new();
    for (glass, md3, base, expected) in [
        (true, true, false, Style::GlassMd3e),
        (false, true, false, Style::Md3e),
        (false, true, true, Style::BaseMd3),
        (false, false, false, Style::Telegram),
    ] {
        let source = lab.preset(json!({
            "maw_glass": glass, "md3": md3, "maw_base_md3": base,
            "maw_glass_blur": 80, "maw_anim_fps": 180, "maw_avatar_shape": 8,
            "maw_accent_color": "#7daEA3", "maw_rail_items": "chats,ghost,saved,saved,ai,settings",
            "ghost_read": true, "ayu_keep_deleted": true, "local_premium": true,
        }));
        let plan = preview_preset(&source).unwrap();
        let profile = plan.profile();
        assert_eq!(profile.style(), expected);
        assert_eq!(profile.accent(), [125, 174, 163]);
        assert_eq!(profile.integer("maw_glass_blur"), Some(48));
        assert_eq!(profile.integer("maw_avatar_shape"), Some(8));
        assert_eq!(profile.integer("maw_anim_fps"), Some(180));
        assert_eq!(profile.bool("ghost_read"), None);
        assert_eq!(
            profile.preferences().rail_items(false).collect::<Vec<_>>(),
            ["chats", "saved", "settings"]
        );
        assert_eq!(plan.summary().accepted, 8);
        assert_eq!(plan.summary().skipped, 3);
        assert_eq!(plan.summary().adjusted, 2);
        assert_eq!(plan.summary().auth, AuthStatus::Unsupported);
        assert!(profile.slots().is_empty() && profile.active().is_none());
        assert!(plan.summary().required_bytes > 0);
        let dst = lab.path("oblique");
        assert_eq!(plan.commit(&dst, &GO).unwrap(), *profile);
        assert_eq!(reopen(&dst).unwrap().unwrap().style(), expected);
    }
}

#[test]
fn dry_run_redacts_and_ignores_unselected_files() {
    let lab = Lab::new();
    let source = lab.legacy(
        r##"{
      "md3":true, "maw_glass":false, "maw_accent_color":"#85A3BD",
      "ai_chat_key":"never-persist", "plugins_enabled":true,
      "ws_proxy_secret":{"anything":"never-persist"},
      "maw_video_bg_path":"never-persist","ayu_ghost":true,
      "never-persist":{"x":[true]}
    }"##,
    );
    fs::write(
        source.join("exd_presets.json"),
        r#"{"never-persist":{"maw_anim_fps":120,"plugins_dev_server":true}}"#,
    )
    .unwrap();
    fs::write(source.join("unrelated.bin"), [0xFF, 0x00]).unwrap();
    let before = files(&source);
    let dst = lab.path("oblique");
    let plan = preview_mawgram(&source, MawGramVersion::V0_7_0).unwrap();
    assert_eq!(plan.summary().accepted, 4);
    assert_eq!(plan.summary().skipped, 7);
    assert_eq!(
        plan.summary().skipped_by_class,
        Some(oblique_migration::Skipped {
            plugins: 2,
            connections: 2,
            local: 1,
            restricted: 1,
            other: 1,
            invalid: 0,
        })
    );
    assert_eq!(plan.summary().presets, 1);
    assert_eq!(
        plan.profile().presets()[0].integer("maw_anim_fps"),
        Some(120)
    );
    assert_eq!(files(&source), before);
    assert_eq!(reopen(&dst).unwrap(), None);
    assert!(!dst.exists());
    assert_eq!(
        plan.commit(&dst, &AtomicBool::new(true)),
        Err(Error::Cancelled)
    );
    assert!(!dst.exists());
    let profile = plan.commit(&dst, &GO).unwrap();
    assert_eq!(reopen(&dst).unwrap().unwrap().summary(), plan.summary());
    let outputs = format!(
        "{plan:?}{profile:?}{}",
        String::from_utf8(profile.export_settings().unwrap()).unwrap()
    );
    for marker in [
        "never-persist",
        "ai_chat_key",
        "ws_proxy_secret",
        "plugins_enabled",
        "ayu_ghost",
        "unrelated",
    ] {
        assert!(!outputs.contains(marker));
        assert!(
            files(&dst)
                .iter()
                .all(|(name, bytes)| !name.contains(marker)
                    && !String::from_utf8_lossy(bytes).contains(marker))
        );
    }
    assert_eq!(files(&source), before);
}

#[test]
fn transaction_rejects_source_changes_and_keeps_last_good_version() {
    let lab = Lab::new();
    let source = lab.legacy(r#"{"maw_glass":true}"#);
    let dst = lab.path("oblique");
    let plan = preview_mawgram(&source, MawGramVersion::V0_7_0).unwrap();
    let previous = plan.commit(&dst, &GO).unwrap();
    let original = files(&dst);
    // A previously absent optional file invalidates the review just like a
    // same-size edit to the primary settings file.
    fs::write(source.join("exd_presets.json"), "{}").unwrap();
    assert_eq!(plan.commit(&dst, &GO), Err(Error::SourceChanged));
    let stale = preview_mawgram(&source, MawGramVersion::V0_7_0).unwrap();
    lab.legacy(r#"{"maw_glass":false}"#);
    assert_eq!(stale.commit(&dst, &GO), Err(Error::SourceChanged));
    let replacement = preview_mawgram(&source, MawGramVersion::V0_7_0).unwrap();
    assert_eq!(
        replacement.commit(&dst, &AtomicBool::new(true)),
        Err(Error::Cancelled)
    );
    assert_eq!(files(&dst), original);
    let next = replacement.commit(&dst, &GO).unwrap();
    assert_ne!(next.style(), previous.style());
    assert_eq!(reopen(&dst).unwrap(), Some(next));
    assert_eq!(rollback(&dst).unwrap(), Some(previous.clone()));
    assert_eq!(reopen(&dst).unwrap(), Some(previous));
    assert_eq!(rollback(&dst).unwrap(), None);
    assert_eq!(rollback(&dst).unwrap(), None);
    assert_eq!(reopen(&dst).unwrap(), None);
}

#[test]
fn locked_stale_and_unsupported_sources() {
    let lab = Lab::new();
    let file = lab.preset(json!({"md3":true}));
    let preview = preview_preset(&file).unwrap();
    let lock = File::open(&file).unwrap();
    lock.try_lock().unwrap();
    assert_eq!(preview_preset(&file).unwrap_err(), Error::Busy);
    drop(lock);
    let old = fs::read(&file).unwrap();
    fs::rename(&file, lab.path("earlier")).unwrap();
    fs::write(&file, old).unwrap();
    assert_eq!(
        preview.commit(&lab.path("oblique"), &GO),
        Err(Error::SourceChanged)
    );
    assert_eq!(
        "0.7.1".parse::<MawGramVersion>(),
        Err(Error::UnsupportedSchema)
    );
    assert_eq!(
        preview_mawgram(&lab.root, MawGramVersion::V0_7_0).unwrap_err(),
        Error::UnsupportedSource
    );
    let unsupported = lab.legacy(r#"{"version":2,"md3":true}"#);
    assert_eq!(
        preview_mawgram(&unsupported, MawGramVersion::V0_7_0).unwrap_err(),
        Error::UnsupportedSchema
    );
}

#[test]
fn untrusted_input_is_bounded_and_rejected_without_echo() {
    let lab = Lab::new();
    for raw in [
        r#"{"md3":true,"m\u00643":false}"#,
        r#"{"md3":true,"md3":false}"#,
        r#"{"md3":true"#,
        r#"{"maw_anim_fps":4.5}"#,
        r#"{"maw_anim_fps":999999999999999999999999}"#,
        r#"{"maw_glass":"never-persist"}"#,
        r#"{"maw_accent_color":"never-persist"}"#,
        r#"{"maw_rail_items":"chats,never-persist"}"#,
        r#"{"maw_rail_items":"chats,../unsafe"}"#,
        r#"{"unrecognized":"never-persist"}"#,
        r#"{"authorization":true}"#,
        r#"[]"#,
        r#"null"#,
    ] {
        let dir = lab.legacy(raw);
        let error = preview_mawgram(&dir, MawGramVersion::V0_7_0).unwrap_err();
        assert!(!format!("{error:?} {error}").contains("never-persist"));
    }
    let deep = lab.legacy(&format!(
        r#"{{"md3":true,"unknown":{}0{}}}"#,
        "[".repeat(65),
        "]".repeat(65)
    ));
    assert_eq!(
        preview_mawgram(&deep, MawGramVersion::V0_7_0).unwrap_err(),
        Error::TooLarge
    );
    let path = lab.path("bad.mawpreset");
    fs::write(&path, vec![b' '; 128 * 1024 + 1]).unwrap();
    assert_eq!(preview_preset(&path).unwrap_err(), Error::TooLarge);
    fs::write(
        &path,
        r#"{"format":"mawgram-preset-v2","settings":{"md3":true}}"#,
    )
    .unwrap();
    assert_eq!(preview_preset(&path).unwrap_err(), Error::UnsupportedSchema);
    fs::write(
        &path,
        r#"{"format":"mawgram-preset-v1","settings":{"md3":true,"md3":false}}"#,
    )
    .unwrap();
    assert_eq!(preview_preset(&path).unwrap_err(), Error::Malformed);
}

#[test]
fn preset_metadata_obeys_the_reference_writer_without_being_imported() {
    let lab = Lab::new();
    let path = lab.path("selected.mawpreset");
    let mut preset = json!({
        "format": "mawgram-preset-v1",
        "settings": {"md3": true},
        "name": "🧪".repeat(32),
        "author": "a".repeat(48),
        "description": "b".repeat(220),
        "accent": "#a6979c"
    });
    fs::write(&path, preset.to_string()).unwrap();
    let reviewed = preview_preset(&path).unwrap();
    assert_eq!(reviewed.summary().accepted, 1);
    let clean = String::from_utf8(reviewed.profile().export_settings().unwrap()).unwrap();
    assert!(!clean.contains('🧪') && !clean.contains("#a6979c"));
    for (field, value) in [
        ("name", json!("🧪".repeat(33))),
        ("author", json!("a".repeat(49))),
        ("description", json!("b".repeat(221))),
        ("description", json!({"data":"never-persist"})),
        ("author", json!(false)),
        ("name", json!([])),
        ("accent", json!(null)),
        ("accent", json!("never-persist")),
    ] {
        let valid = preset[field].take();
        preset[field] = value;
        fs::write(&path, preset.to_string()).unwrap();
        assert_eq!(
            preview_preset(&path).unwrap_err(),
            Error::Malformed,
            "{field}"
        );
        preset[field] = valid;
    }
    assert_eq!(files(&lab.root).len(), 1);
}

#[test]
fn refuses_overlap_aliases_and_private_destinations_from_other_programs() {
    let lab = Lab::new();
    let dir = lab.legacy(r#"{"md3":false}"#);
    let plan = preview_mawgram(&dir, MawGramVersion::V0_7_0).unwrap();
    assert_eq!(plan.commit(&dir.join("new"), &GO), Err(Error::UnsafePath));
    assert_eq!(plan.commit(&dir, &GO), Err(Error::UnsafePath));
    assert_eq!(
        plan.commit(&lab.path("safe/../unsafe"), &GO),
        Err(Error::UnsafePath)
    );
    for name in [
        "../escape.mawpreset",
        "COM1.mawpreset",
        "com0.mawpreset",
        "LPT0.mawpreset",
        "field:stream.mawpreset",
        "name.mawpreset.",
        "name.mawpreset ",
        #[cfg(unix)]
        "\\host\\folder.mawpreset",
    ] {
        assert_eq!(
            preview_preset(&lab.path(name)).unwrap_err(),
            Error::UnsafePath
        );
    }
    let elsewhere = lab.path("another-private-directory");
    fs::create_dir(&elsewhere).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(elsewhere.join("other-data"), "preserve").unwrap();
    let before = files(&elsewhere);
    assert_eq!(plan.commit(&elsewhere, &GO), Err(Error::ProfileConflict));
    assert_eq!(files(&elsewhere), before);
}

#[cfg(unix)]
#[test]
fn no_links_parent_escape_or_overbroad_permissions() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let lab = Lab::new();
    let source = lab.preset(json!({"maw_glass":false}));
    let plan = preview_preset(&source).unwrap();
    symlink(&source, lab.path("link.mawpreset")).unwrap();
    assert_eq!(
        preview_preset(&lab.path("link.mawpreset")).unwrap_err(),
        Error::UnsafePath
    );
    symlink(&lab.root, lab.path("alias")).unwrap();
    assert_eq!(
        preview_preset(&lab.path("alias/chosen.mawpreset")).unwrap_err(),
        Error::UnsafePath
    );
    assert_eq!(
        plan.commit(&lab.path("alias/new"), &GO),
        Err(Error::UnsafePath)
    );
    let dst = lab.path("oblique");
    fs::create_dir(&dst).unwrap();
    fs::set_permissions(&dst, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(plan.commit(&dst, &GO), Err(Error::Permission));
    fs::set_permissions(&dst, fs::Permissions::from_mode(0o700)).unwrap();
    plan.commit(&dst, &GO).unwrap();
    for item in fs::read_dir(&dst).unwrap() {
        assert_eq!(
            item.unwrap().metadata().unwrap().permissions().mode() & 0o077,
            0
        );
    }
    fs::hard_link(&source, lab.path("duplicate.mawpreset")).unwrap();
    assert_eq!(preview_preset(&source).unwrap_err(), Error::UnsafePath);
    let tdata = lab.legacy(r#"{"md3":false}"#);
    symlink(&source, tdata.join("exd_presets.json")).unwrap();
    assert_eq!(
        preview_mawgram(&tdata, MawGramVersion::V0_7_0).unwrap_err(),
        Error::UnsafePath
    );
}

#[test]
fn journal_integrity_and_incomplete_writer() {
    let lab = Lab::new();
    let source = lab.preset(json!({"maw_glass":true}));
    let plan = preview_preset(&source).unwrap();
    let dst = lab.path("oblique");
    let profile = plan.commit(&dst, &GO).unwrap();
    fs::write(dst.join("record-00000002.json"), b"{").unwrap();
    assert_eq!(reopen(&dst).unwrap(), Some(profile));
    let lock = File::open(dst.join("oblique-migration-v1.lock")).unwrap();
    lock.try_lock().unwrap();
    assert_eq!(reopen(&dst), Err(Error::Busy));
    drop(lock);
    fs::write(dst.join("record-00000001.json"), b"{}").unwrap();
    assert_eq!(reopen(&dst), Err(Error::CorruptJournal));
    assert_eq!(rollback(&dst), Err(Error::CorruptJournal));
    assert_eq!(plan.commit(&dst, &GO), Err(Error::CorruptJournal));
}

#[cfg(feature = "fixtures")]
#[test]
fn seven_accounts_commit_reopen_and_rollback() {
    let lab = Lab::new();
    let source = lab.path("synthetic");
    let slots = [8, 0, 3, 4, 10, 7, 1];
    write_fixture(&source, &slots, 10).unwrap();
    let before = files(&source);
    let plan = preview_fixture(&source).unwrap();
    assert_eq!(plan.summary().auth, AuthStatus::SyntheticOnly);
    assert_eq!(plan.summary().accounts, 7);
    assert_eq!(plan.summary().active, Some(10));
    assert_eq!(plan.profile().style(), Style::Md3e);
    assert_eq!(plan.profile().integer("maw_anim_fps"), Some(180));
    assert_eq!(plan.profile().slots(), &slots);
    let dst = lab.path("fixture-import");
    assert_eq!(
        plan.commit(&dst, &AtomicBool::new(true)),
        Err(Error::Cancelled)
    );
    let profile = plan.commit(&dst, &GO).unwrap();
    let committed = files(&dst);
    assert_eq!(plan.commit(&dst, &GO).unwrap(), profile);
    assert_eq!(files(&dst), committed);
    drop(plan);
    let restored = reopen(&dst).unwrap().unwrap();
    assert_eq!(restored, profile);
    for slot in slots {
        let view = restored.fixture_view(slot).unwrap();
        assert_eq!(view.draft, format!("Synthetic draft {slot}"));
        assert_eq!(view.slot, slot);
        assert_eq!(view.cursor, 5);
        assert_eq!(view.anchor, u32::from(slot) * 1000 + 10);
        assert_eq!(view.offline, slot == 3);
        assert_eq!(view.pending, slot % 2 == 0);
    }
    let portable = String::from_utf8(restored.export_settings().unwrap()).unwrap();
    for forbidden in ["slot", "active", "draft", "pending", "offline", "accounts"] {
        assert!(!portable.contains(forbidden));
    }
    let plan = preview_fixture(&source).unwrap();
    let some = plan.select_slots(&[1, 4], 1).unwrap();
    assert_eq!(some.profile().slots(), &[4, 1]);
    assert_eq!(some.commit(&dst, &GO), Err(Error::ProfileConflict));
    assert_eq!(
        plan.select_slots(&[1, 4], 8).unwrap_err(),
        Error::InvalidRoster
    );
    let real = preview_preset(&lab.preset(json!({"md3":true}))).unwrap();
    assert_eq!(real.commit(&dst, &GO), Err(Error::ProfileConflict));
    assert_eq!(rollback(&dst).unwrap(), None);
    assert_eq!(reopen(&dst).unwrap(), None);
    assert_eq!(real.commit(&dst, &GO), Err(Error::ProfileConflict));
    assert_eq!(files(&source), before);
}

#[cfg(feature = "fixtures")]
#[test]
fn roster_limits_invalid_views_and_source_lockout() {
    let lab = Lab::new();
    for count in [1, 2, 7, 100] {
        let dir = lab.path(&format!("fixture-{count}"));
        let slots: Vec<_> = (0..count).rev().collect();
        write_fixture(&dir, &slots, 0).unwrap();
        let plan = preview_fixture(&dir).unwrap();
        let dst = lab.path(&format!("import-{count}"));
        plan.commit(&dst, &GO).unwrap();
        assert_eq!(reopen(&dst).unwrap().unwrap().slots(), &slots);
        assert_eq!(
            plan.commit(&dir.join("import"), &GO),
            Err(Error::UnsafePath)
        );
        let file = dir.join("oblique-synthetic-v1.json");
        let mut bad: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        bad["roster"]["views"][0]["cursor"] = json!(240);
        fs::write(&file, bad.to_string()).unwrap();
        assert_eq!(preview_fixture(&dir).unwrap_err(), Error::InvalidRoster);
        assert_eq!(plan.commit(&dst, &GO), Err(Error::SourceChanged));
        assert_eq!(reopen(&dst).unwrap().unwrap().slots(), &slots);
    }
    for slots in [
        vec![],
        vec![0, 0],
        vec![100],
        vec![1, 2],
        (0..101).collect(),
    ] {
        assert_eq!(
            write_fixture(&lab.path("bad"), &slots, 0),
            Err(Error::InvalidRoster)
        );
    }
    assert_eq!(
        write_fixture(&lab.path("tdata"), &[0], 0),
        Err(Error::UnsafePath)
    );
}

#[test]
fn truncated_and_mutated_export_never_panics_or_writes() {
    let lab = Lab::new();
    let source = lab.preset(json!({"maw_glass":true,"maw_accent_color":"#7DAEA3"}));
    let bytes = fs::read(&source).unwrap();
    for n in 0..bytes.len() {
        fs::write(&source, &bytes[..n]).unwrap();
        assert!(preview_preset(&source).is_err());
        let mut mutation = bytes.clone();
        mutation[n] = 0xFF;
        fs::write(&source, &mutation).unwrap();
        assert!(preview_preset(&source).is_err());
    }
    assert_eq!(files(&lab.root).len(), 1);
}

#[test]
fn guarded_settings_export_is_atomic_and_never_replaces_a_file() {
    use oblique_migration::export_settings_to;
    let lab = Lab::new();
    let source = lab.preset(json!({"maw_glass":false,"ghost_typing":true,"unknown":"private"}));
    let plan = preview_preset(&source).unwrap();
    let profile = plan.profile();
    let target = lab.path("Oblique.obliquepreset");
    export_settings_to(profile, &target).unwrap();
    let before = files(&lab.root);
    assert_eq!(
        export_settings_to(profile, &target),
        Err(Error::ExportExists)
    );
    assert_eq!(
        export_settings_to(profile, &source),
        Err(Error::UnsupportedSource)
    );
    assert_eq!(
        export_settings_to(profile, &lab.path("tdata/never.obliquepreset")),
        Err(Error::UnsafePath)
    );
    assert_eq!(
        export_settings_to(profile, &lab.path("safe/../other.obliquepreset")),
        Err(Error::UnsafePath)
    );
    assert_eq!(files(&lab.root), before);
    let exported = fs::read_to_string(&target).unwrap();
    assert!(
        !exported.contains("ghost")
            && !exported.contains("private")
            && !exported.contains("ignored")
    );
    let imported = preview_preset(&target).unwrap();
    assert_eq!(imported.profile().style(), profile.style());
    assert_eq!(imported.summary().skipped, 0);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&lab.root, lab.path("redirect")).unwrap();
        assert_eq!(
            export_settings_to(profile, &lab.path("redirect/blocked.obliquepreset")),
            Err(Error::UnsafePath)
        );
        assert!(!lab.path("blocked.obliquepreset").exists());
    }
}

#[test]
fn reviewed_preset_keeps_omitted_settings_and_saved_sets_across_restarts() {
    let lab = Lab::new();
    let source =
        lab.legacy(r#"{"maw_glass":false,"maw_glass_radius":9,"time_with_seconds":false}"#);
    fs::write(
        source.join("exd_presets.json"),
        r#"{"anonymous":{"maw_anim_fps":120}}"#,
    )
    .unwrap();
    let dst = lab.path("oblique");
    let initial = preview_mawgram(&source, MawGramVersion::V0_7_0)
        .unwrap()
        .review_against(None)
        .unwrap()
        .commit(&dst, &GO)
        .unwrap();
    let preset = lab.preset(json!({"maw_glass_radius":18}));
    let plan = preview_preset(&preset)
        .unwrap()
        .review_against(Some(&initial))
        .unwrap();
    assert_eq!(plan.summary().accepted, 1);
    assert_eq!(plan.summary().retained, 3);
    assert!(!initial.uses_native_defaults());
    assert!(!plan.profile().uses_native_defaults());
    assert_eq!(plan.summary().presets, 1);
    assert_eq!(plan.profile().integer("maw_glass_radius"), Some(18));
    assert!(
        plan.profile()
            .preferences()
            .contains_explicit("maw_glass_radius")
    );
    assert_eq!(plan.profile().bool("time_with_seconds"), Some(false));
    assert_eq!(plan.profile().style(), Style::Md3e);
    assert_eq!(
        plan.profile().presets()[0].integer("maw_anim_fps"),
        Some(120)
    );
    let applied = plan.commit(&dst, &GO).unwrap();
    let committed = files(&dst);
    assert_eq!(plan.commit(&dst, &GO).unwrap(), applied);
    let again = preview_preset(&preset)
        .unwrap()
        .review_against(Some(&applied))
        .unwrap();
    assert_eq!(again.commit(&dst, &GO).unwrap(), applied);
    assert_eq!(reopen(&dst).unwrap(), Some(applied.clone()));
    assert_eq!(files(&dst), committed);
    assert_eq!(
        oblique_migration::rollback_if(&dst, &applied, &GO).unwrap(),
        Some(initial)
    );
}

#[test]
fn saved_preset_is_a_local_sparse_review_with_cancel_retry_and_undo() {
    let lab = Lab::new();
    let source = lab
        .legacy(r##"{"maw_glass":false,"time_with_seconds":false,"maw_accent_color":"#333333"}"##);
    fs::write(
        source.join("exd_presets.json"),
        r##"{
            "ignored-private-name":{"ai_chat_key":"never-persist"},
            "one-private-name":{"maw_glass_radius":17},
            "two-private-name":{"maw_accent_color":"#1177bb","exd_paste_guard":false,
                "maw_avatar_shape":2,"ws_proxy_secret":"never-persist"}
        }"##,
    )
    .unwrap();
    let dst = lab.path("oblique");
    let initial = preview_mawgram(&source, MawGramVersion::V0_7_0)
        .unwrap()
        .review_against(None)
        .unwrap()
        .commit(&dst, &GO)
        .unwrap();
    assert_eq!(initial.summary().presets, 2);
    assert_eq!(initial.summary().skipped, 2);
    assert_eq!(initial.summary().loaded_preset(), None);
    let original = files(&dst);
    let original_source = files(&source);
    let moved = lab.path("offline-source");
    fs::rename(&source, &moved).unwrap();
    assert_eq!(
        initial.preview_saved_preset(2, false).unwrap_err(),
        Error::NoSettings
    );
    let plan = initial.preview_saved_preset(1, false).unwrap();
    assert_eq!(plan.summary().loaded_preset(), Some(1));
    assert_eq!((plan.summary().accepted, plan.summary().retained), (3, 6));
    assert_eq!((plan.summary().skipped, plan.summary().adjusted), (0, 0));
    assert_eq!(
        plan.summary().source_bytes as usize,
        serde_json::to_vec(&initial.presets()[1]).unwrap().len()
    );
    assert!(plan.sparse_overrides() == Some(&initial.presets()[1]));
    assert_eq!(plan.profile().style(), Style::Md3e);
    assert!(!plan.profile().uses_native_defaults());
    assert_eq!(plan.profile().accent(), [17, 119, 187]);
    assert_eq!(plan.profile().bool("time_with_seconds"), Some(false));
    assert_eq!(plan.profile().bool("exd_paste_guard"), Some(false));
    assert!(plan.profile().presets() == initial.presets());
    assert_eq!(
        plan.commit(&dst, &AtomicBool::new(true)),
        Err(Error::Cancelled)
    );
    assert_eq!(
        plan.commit_when(&dst, &GO, || Err(Error::ProfileConflict)),
        Err(Error::ProfileConflict)
    );
    assert_eq!(files(&dst), original);
    let applied = plan.commit(&dst, &GO).unwrap();
    let committed = files(&dst);
    assert_eq!(reopen(&dst).unwrap(), Some(applied.clone()));
    assert_eq!(plan.commit(&dst, &GO).unwrap(), applied);
    assert_eq!(
        applied
            .preview_saved_preset(1, false)
            .unwrap()
            .commit(&dst, &GO)
            .unwrap(),
        applied
    );
    assert_eq!(files(&dst), committed);
    let exported = String::from_utf8(applied.export_settings().unwrap()).unwrap();
    assert!(!exported.contains("loaded") && !exported.contains("maw_glass_radius"));
    for marker in [
        "private-name",
        "never-persist",
        "ws_proxy_secret",
        "ai_chat_key",
    ] {
        assert!(!format!("{plan:?}{applied:?}{exported}").contains(marker));
        assert!(
            committed
                .iter()
                .all(|(_, data)| !String::from_utf8_lossy(data).contains(marker))
        );
    }
    let reapplied = applied
        .preview_saved_preset(1, true)
        .unwrap()
        .commit(&dst, &GO)
        .unwrap();
    assert_ne!(
        reapplied.selection_digest().unwrap(),
        applied.selection_digest().unwrap()
    );
    assert_eq!(rollback(&dst).unwrap(), Some(applied));
    assert_eq!(rollback(&dst).unwrap(), Some(initial));
    assert_eq!(files(&moved), original_source);
    assert!(!source.exists());
}

#[test]
fn saved_only_selection_keeps_native_defaults_and_rejects_a_replaced_collection() {
    let lab = Lab::new();
    let source = lab.legacy("{}");
    let collection = source.join("exd_presets.json");
    fs::write(&collection, r#"{"a":{"exd_paste_guard":false}}"#).unwrap();
    let dst = lab.path("oblique");
    let initial = preview_mawgram(&source, MawGramVersion::V0_7_0)
        .unwrap()
        .commit(&dst, &GO)
        .unwrap();
    let plan = initial.preview_saved_preset(0, false).unwrap();
    assert!(plan.profile().uses_native_defaults());
    assert_eq!(
        initial
            .preview_saved_preset(0, false)
            .unwrap()
            .review_against(None)
            .unwrap_err(),
        Error::ProfileConflict
    );
    fs::write(&collection, r#"{"b":{"exd_paste_guard":true}}"#).unwrap();
    let changed = preview_mawgram(&source, MawGramVersion::V0_7_0)
        .unwrap()
        .commit(&dst, &GO)
        .unwrap();
    let original = files(&dst);
    assert_eq!(plan.commit(&dst, &GO), Err(Error::ProfileConflict));
    assert_eq!(files(&dst), original);
    assert_eq!(reopen(&dst).unwrap(), Some(changed));
}

#[test]
fn reviewed_destination_rejects_stale_import_or_rollback_and_honors_cancel() {
    use oblique_migration::rollback_if;
    let lab = Lab::new();
    let dst = lab.path("oblique");
    let incoming = lab.preset(json!({"maw_glass_radius":19}));
    let first = preview_preset(&incoming)
        .unwrap()
        .review_against(None)
        .unwrap();
    let source = lab.legacy(r#"{"maw_glass":false}"#);
    let initial = preview_mawgram(&source, MawGramVersion::V0_7_0)
        .unwrap()
        .commit(&dst, &GO)
        .unwrap();
    assert_eq!(first.commit(&dst, &GO), Err(Error::ProfileConflict));
    let stale = preview_preset(&incoming)
        .unwrap()
        .review_against(Some(&initial))
        .unwrap();
    let changed = lab.legacy(r#"{"maw_glass":true}"#);
    let current = preview_mawgram(&changed, MawGramVersion::V0_7_0)
        .unwrap()
        .commit(&dst, &GO)
        .unwrap();
    let before = files(&dst);
    assert_eq!(stale.commit(&dst, &GO), Err(Error::ProfileConflict));
    assert_eq!(
        rollback_if(&dst, &initial, &GO),
        Err(Error::ProfileConflict)
    );
    assert_eq!(
        rollback_if(&dst, &current, &AtomicBool::new(true)),
        Err(Error::Cancelled)
    );
    assert_eq!(files(&dst), before);
    assert_eq!(
        rollback_if(&dst, &current, &GO).unwrap(),
        Some(initial.clone())
    );
    assert_eq!(
        rollback_if(&dst, &current, &GO),
        Err(Error::ProfileConflict)
    );
    assert_eq!(reopen(&dst).unwrap(), Some(initial));
}

#[test]
fn journal_hard_links_never_authorize_a_read_or_rollback() {
    let lab = Lab::new();
    let source = lab.preset(json!({"md3":true}));
    let plan = preview_preset(&source).unwrap();
    for (index, prefix) in ["record-", "commit-", "oblique-migration-v1.lock"]
        .iter()
        .enumerate()
    {
        let dst = lab.path(&format!("dest-{index}"));
        plan.commit(&dst, &GO).unwrap();
        let entry = files(&dst)
            .into_iter()
            .find(|(k, _)| k.starts_with(prefix))
            .unwrap();
        fs::hard_link(dst.join(entry.0), lab.path(&format!("linked-{index}"))).unwrap();
        let before = files(&dst);
        assert!(reopen(&dst).is_err());
        assert!(rollback(&dst).is_err());
        assert!(plan.commit(&dst, &GO).is_err());
        assert_eq!(files(&dst), before);
    }
}

#[test]
fn overlay_chain_retains_explicit_keys_without_adding_legacy_defaults_to_a_new_vault() {
    let lab = Lab::new();
    let dst = lab.path("reviewed");
    let first = preview_preset(&lab.preset(json!({"maw_glass_radius":12})))
        .unwrap()
        .review_against(None)
        .unwrap()
        .commit(&dst, &GO)
        .unwrap();
    assert!(first.uses_native_defaults());
    let second = preview_preset(&lab.preset(json!({"maw_accent_color":"#A9B012"})))
        .unwrap()
        .review_against(Some(&first))
        .unwrap()
        .commit(&dst, &GO)
        .unwrap();
    let reopened = reopen(&dst).unwrap().unwrap();
    assert_eq!(reopened, second);
    assert!(reopened.uses_native_defaults());
    assert!(reopened.preferences().contains_explicit("maw_glass_radius"));
    assert!(!reopened.preferences().contains_explicit("maw_glass"));
    let source = lab.legacy(r#"{"maw_avatar_shape":2}"#);
    let full = preview_mawgram(&source, MawGramVersion::V0_7_0)
        .unwrap()
        .review_against(Some(&second))
        .unwrap()
        .commit(&dst, &GO)
        .unwrap();
    assert!(!full.uses_native_defaults());
    let back = oblique_migration::rollback_if(&dst, &full, &GO)
        .unwrap()
        .unwrap();
    assert_eq!(back, second);
    assert!(reopen(&dst).unwrap().unwrap().uses_native_defaults());
}

#[test]
fn creating_a_vault_holds_the_reviewed_selection_against_undo_or_replacement() {
    use oblique_migration::{rollback_if, rollback_when, with_selection};
    let lab = Lab::new();
    let dest = lab.path("reviewed");
    let source = lab.preset(json!({"exd_paste_guard":false}));
    let initial = preview_preset(&source)
        .unwrap()
        .review_against(None)
        .unwrap()
        .commit(&dest, &GO)
        .unwrap();
    let second = preview_preset(&lab.preset(json!({"maw_avatar_shape":3})))
        .unwrap()
        .review_against(Some(&initial))
        .unwrap();
    with_selection(&dest, Some(&initial), || {
        assert_eq!(rollback_if(&dest, &initial, &GO), Err(Error::Busy));
        assert_eq!(second.commit(&dest, &GO), Err(Error::Busy));
    })
    .unwrap();
    assert_eq!(
        second.commit_when(&dest, &GO, || Err(Error::ProfileConflict)),
        Err(Error::ProfileConflict)
    );
    assert_eq!(
        rollback_when(&dest, &initial, &GO, || Err(Error::ProfileConflict)),
        Err(Error::ProfileConflict)
    );
    assert_eq!(reopen(&dest).unwrap().as_ref(), Some(&initial));
    assert_eq!(rollback_if(&dest, &initial, &GO).unwrap(), None);
    assert_eq!(
        with_selection(&dest, Some(&initial), || panic!("stale selection accepted")),
        Err::<(), _>(Error::ProfileConflict)
    );
    with_selection(&dest, None, || ()).unwrap();
}

#[test]
fn fresh_vault_ignores_corrupt_selection_without_bypassing_the_lock() {
    use oblique_migration::{with_fresh_vault, with_selection};
    let lab = Lab::new();
    let dest = lab.path("damaged");
    let source = lab.preset(json!({"maw_glass":true}));
    let initial = preview_preset(&source).unwrap().commit(&dest, &GO).unwrap();
    let record = dest.join("record-00000001.json");
    std::fs::write(&record, b"truncated").unwrap();
    assert_eq!(reopen(&dest), Err(Error::CorruptJournal));
    assert_eq!(
        with_selection(&dest, Some(&initial), || ()),
        Err(Error::CorruptJournal)
    );
    with_fresh_vault(&dest, || {
        assert_eq!(reopen(&dest), Err(Error::Busy));
        assert_eq!(with_fresh_vault(&dest, || ()), Err(Error::Busy));
    })
    .unwrap();
    assert_eq!(std::fs::read(&record).unwrap(), b"truncated");
    assert_eq!(reopen(&dest), Err(Error::CorruptJournal));
}

#[test]
fn bundled_offline_first_run_preset_is_reversible() {
    let lab = Lab::new();
    let source = lab.path("first-run.mawpreset");
    let sample = include_bytes!("../../../qa/first-run.mawpreset");
    fs::write(&source, sample).unwrap();
    let dest = lab.path("selection");
    let plan = preview_preset(&source)
        .unwrap()
        .review_against(None)
        .unwrap();
    assert_eq!(plan.summary().accepted, 4);
    assert_eq!((plan.summary().skipped, plan.summary().adjusted), (0, 0));
    assert_eq!(plan.profile().style(), Style::BaseMd3);
    assert_eq!(plan.summary().auth, AuthStatus::Unsupported);
    assert_eq!(
        plan.commit(&dest, &AtomicBool::new(true)),
        Err(Error::Cancelled)
    );
    assert!(reopen(&dest).unwrap().is_none());
    let selected = plan.commit(&dest, &GO).unwrap();
    assert_eq!(reopen(&dest).unwrap().as_ref(), Some(&selected));
    assert_eq!(
        oblique_migration::rollback_if(&dest, &selected, &GO).unwrap(),
        None
    );
    assert!(reopen(&dest).unwrap().is_none());
    assert_eq!(fs::read(source).unwrap(), sample);
}
