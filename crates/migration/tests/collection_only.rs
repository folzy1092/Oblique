// SPDX-License-Identifier: GPL-3.0-or-later
//! A collection-only import must preserve the reviewed main settings, even
//! when the new extera.json is nonempty but contains only excluded fields.
use std::{fs, sync::atomic::AtomicBool};

use oblique_migration::{
    AuthStatus, MawGramVersion, Skipped, preview_mawgram, preview_undo, reopen,
    with_selection_history,
};
use serde_json::{Map, Value, json};

// Use the checked-in inventory instead of asking the importer which settings
// to test. Exercise non-default values so a fallback cannot mask a lost key.
fn settings() -> (Value, Value) {
    let mut mapped = Map::new();
    let mut skipped = Map::new();
    let mut lines = include_str!("../../../MIGRATION_MATRIX.tsv").lines();
    let columns: Vec<_> = lines.next().unwrap().split('\t').collect();
    let column = |name| columns.iter().position(|&s| s == name).unwrap();
    for row in lines.filter(|row| row.starts_with("CFG.")) {
        let fields: Vec<_> = row.split('\t').collect();
        let key = fields[column("legacy_key")];
        match fields[column("treatment")] {
            "map" => {
                let default = fields[column("old_default")];
                let value = match fields[column("new_type")] {
                    "Bool" => json!(!default.parse::<bool>().unwrap()),
                    "Integer" => {
                        let (lo, hi) = fields[column("new_domain")].split_once("..").unwrap();
                        let value = if default == lo { hi } else { lo };
                        json!(value.parse::<i32>().unwrap())
                    }
                    "Color" => json!("#1267AB"),
                    "Rail" => json!("archive,search"),
                    other => panic!("unreviewed setting type {other}"),
                };
                mapped.insert(key.to_owned(), value);
            }
            "skip" | "exclude" => {
                skipped.insert(key.to_owned(), json!({"canary": [key]}));
            }
            other => panic!("unreviewed treatment {other}"),
        }
    }
    assert_eq!((mapped.len(), skipped.len()), (222, 143));
    (Value::Object(mapped), Value::Object(skipped))
}

#[test]
fn portable_native_keeps_all_mapped_overrides_and_exports_no_skipped_data() {
    use oblique_migration::{export_settings_to, preview_preset};
    let dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let root = dir.path().to_owned();
    #[cfg(not(windows))]
    let root = dir.path().canonicalize().unwrap();
    let source = root.join("selected.mawpreset");
    let target = root.join("portable.obliquepreset");
    let (mapped, mut mixed) = settings();
    mixed
        .as_object_mut()
        .unwrap()
        .extend(mapped.as_object().unwrap().clone());
    let input = json!({"format":"mawgram-preset-v1", "name":"metadata-canary", "settings":mixed});
    let original = input.to_string();
    fs::write(&source, &original).unwrap();
    let first = preview_preset(&source).unwrap();
    assert_eq!(
        (first.summary().accepted, first.summary().skipped),
        (222, 143)
    );
    export_settings_to(first.profile(), &target).unwrap();
    let bytes = fs::read(&target).unwrap();
    let object: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(object.as_object().unwrap().len(), 3);
    assert_eq!(object["settings"], mapped);
    assert!(!String::from_utf8_lossy(&bytes).contains("canary"));
    let plan = preview_preset(&target)
        .unwrap()
        .review_against(None)
        .unwrap();
    assert!(plan.replaces_from_export() && plan.sparse_overrides().is_none());
    assert_eq!((plan.summary().accepted, plan.summary().skipped), (222, 0));
    let dst = root.join("import");
    plan.commit(&dst, &AtomicBool::new(false)).unwrap();
    let after = reopen(&dst).unwrap().unwrap();
    assert!(after.uses_native_defaults());
    assert_eq!(after.export_settings().unwrap(), bytes);
    assert_eq!(fs::read_to_string(source).unwrap(), original);
}

// A byte comparison cannot detect reads through a symlink or transient writes.
#[cfg(target_os = "linux")]
fn watch_decoys(paths: &[&std::path::Path]) -> impl FnOnce() + use<> {
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
    use std::mem::MaybeUninit;

    let monitor = inotify::init(CreateFlags::NONBLOCK).unwrap();
    for &path in paths {
        inotify::add_watch(
            &monitor,
            path,
            WatchFlags::ALL_EVENTS | WatchFlags::DONT_FOLLOW,
        )
        .unwrap();
    }
    move || {
        let mut buffer = [MaybeUninit::uninit(); 1024];
        let mut events = inotify::Reader::new(monitor, &mut buffer);
        assert_eq!(events.next().unwrap_err(), rustix::io::Errno::AGAIN);
    }
}

#[test]
fn collection_only_review_retains_every_main_override_and_undo_restores_old_sets() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let root = dir.path().to_owned();
    #[cfg(not(windows))]
    let root = dir.path().canonicalize().unwrap();
    let dst = root.join("destination");
    let source = root.join("tdata");
    fs::create_dir(&source).unwrap();
    let main = source.join("extera.json");
    let sets = source.join("exd_presets.json");
    let manifest = source.join("update-manifest");
    let private = root.join("private-canary");
    let decoy = br#"{"canary":"unselected","slots":[9,4,2],"active":4}"#;
    fs::write(&manifest, decoy).unwrap();
    fs::write(&private, decoy).unwrap();
    #[cfg(unix)]
    let backup = source.join("extera.json.corrupt");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&private, &backup).unwrap();
    #[cfg(target_os = "linux")]
    let assert_unopened = watch_decoys(&[&manifest, &private, &backup]);

    let (mapped, skipped) = settings();
    let run = AtomicBool::new(false);
    let preview = || preview_mawgram(&source, MawGramVersion::V0_7_0).unwrap();
    fs::write(&main, mapped.to_string()).unwrap();
    fs::write(&sets, br#"{"old-canary":{"md3":true}}"#).unwrap();
    let first = preview()
        .review_against(None)
        .unwrap()
        .commit(&dst, &run)
        .unwrap();
    assert_eq!(serde_json::to_value(first.preferences()).unwrap(), mapped);
    assert_eq!(
        serde_json::to_value(first.presets()).unwrap(),
        json!([{"md3":true}])
    );
    assert_eq!(
        first.preferences().differences(&Default::default()).count(),
        222
    );
    assert!(!first.uses_native_defaults());

    let config = skipped.to_string();
    let collection = br#"{"new-canary":{"maw_glass_radius":32,"exd_paste_guard":true}}"#;
    fs::write(&main, &config).unwrap();
    fs::write(&sets, collection).unwrap();
    let plan = preview().review_against(Some(&first)).unwrap();
    assert_eq!(reopen(&dst).unwrap().as_ref(), Some(&first));
    assert_eq!(plan.sparse_overrides().unwrap().explicit_keys().count(), 0);
    assert!(!plan.profile().uses_native_defaults());
    let export = plan.profile().export_settings().unwrap();
    assert_eq!(export, first.export_settings().unwrap());
    assert_eq!(
        serde_json::from_slice::<Value>(&export).unwrap()["settings"],
        mapped
    );
    assert_eq!(
        serde_json::to_value(plan.profile().presets()).unwrap(),
        json!([{"maw_glass_radius":28,"exd_paste_guard":true}])
    );
    let report = plan.summary();
    assert_eq!(
        report.source_bytes,
        (config.len() + collection.len()) as u64
    );
    assert_eq!(
        (report.accepted, report.retained, report.adjusted),
        (2, 222, 1)
    );
    assert_eq!((report.presets, report.skipped), (1, 143));
    assert_eq!(
        report.skipped_by_class,
        Some(Skipped {
            plugins: 17,
            connections: 39,
            local: 9,
            restricted: 26,
            other: 52,
            invalid: 0,
        })
    );
    assert_eq!(report.auth, AuthStatus::Unsupported);
    assert_eq!((report.accounts, report.active), (0, None));
    assert!(plan.profile().slots().is_empty());
    let assert_redacted = |text: &str| {
        assert!(!text.contains("canary"));
        for key in skipped.as_object().unwrap().keys() {
            assert!(!text.contains(&format!("\"{key}\"")), "leaked {key}");
        }
    };
    assert_redacted(&format!("{plan:?}"));
    assert_redacted(std::str::from_utf8(&export).unwrap());

    let selected = plan.commit(&dst, &run).unwrap();
    assert_eq!(&selected, plan.profile());
    assert_eq!(reopen(&dst).unwrap().as_ref(), Some(&selected));
    with_selection_history(&dst, Some(&selected), |history| {
        assert_eq!(history.next().unwrap()?.summary(), report);
        assert_eq!(history.next().unwrap()?, first);
        assert!(history.next().is_none());
        Ok(())
    })
    .unwrap();
    let undo = preview_undo(&dst, &selected).unwrap();
    assert_eq!(undo.previous(), Some(&first));
    assert_eq!(
        undo.commit_when(&dst, &run, || Ok(())).unwrap().as_ref(),
        Some(&first)
    );
    assert_eq!(reopen(&dst).unwrap(), Some(first));
    for entry in fs::read_dir(&dst).unwrap() {
        let entry = entry.unwrap();
        assert!(!entry.file_name().to_string_lossy().contains("canary"));
        assert_redacted(&fs::read_to_string(entry.path()).unwrap());
    }
    #[cfg(target_os = "linux")]
    assert_unopened();
    assert_eq!(fs::read(&manifest).unwrap(), decoy);
    assert_eq!(fs::read(&private).unwrap(), decoy);
    #[cfg(unix)]
    assert_eq!(fs::read_link(backup).unwrap(), private);
    assert_eq!(fs::read_to_string(main).unwrap(), config);
    assert_eq!(fs::read(sets).unwrap(), collection);
}
