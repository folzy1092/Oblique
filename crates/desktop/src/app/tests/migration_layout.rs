// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use oblique_migration as mig;
use std::{fs, sync::atomic::AtomicBool};

mod loaded_slots;

#[test]
fn pre_vault_sparse_undo_keeps_later_layout_edits_and_seven_slot_order_on_recovery() {
    let temp = tempfile::tempdir().unwrap();
    let base = crate::lab_dir(&temp).unwrap();
    let root = base.join("profile");
    let dest = root.join("import");
    let display = base.join("display.obliquepreset");
    let preset = base.join("accent.mawpreset");
    let native = Settings {
        compact: true,
        profile: false,
        ..Default::default()
    };
    let raw = br##"{"format":"mawgram-preset-v1","settings":{"maw_accent_color":"#0F2767"}}"##;
    let origin = native.appearance_profile(None).unwrap();
    mig::export_settings_to(&origin, &display).unwrap();
    fs::write(&preset, raw).unwrap();
    let open = || {
        let mut lab = Lab::new(root.clone(), false);
        lab.app.startup.lab = false;
        lab.viewport.y = 2200.;
        lab
    };

    let mut first = open();
    first.click("Открыть мастер переноса");
    first.click("Перенести только настройки");
    for file in [&display, &preset] {
        first.app.wizard.stage_test_preset(file);
        first.click("Перенести настройки");
    }
    let selected = mig::reopen(&dest).unwrap().unwrap();
    assert_eq!(selected.display(), origin.display());
    assert_eq!(selected.accent(), [15, 39, 103]);
    drop(first);

    // A cold start rebuilds the undo checkpoints from the journal.
    let mut cold = open();
    cold.click("Открыть отчёт о переносе");
    cold.click("Продолжить");
    cold.click("Семь");
    cold.click("№7");
    cold.click("Изменить порядок");
    cold.click("№1");
    cold.click("№7");
    cold.click("Сохранить порядок");
    let phrase = "disposable test material";
    cold.app.entry.push_str(phrase);
    cold.app.repeat.push_str(phrase);
    cold.click("Создать локальный профиль");
    wait_for_slot(&mut cold);
    assert_eq!(cold.app.settings.import_undo.len(), 2);
    assert!(cold.app.settings.compact && !cold.app.settings.profile);
    cold.click("Настройки");
    cold.click("Компактный список");
    cold.click("Сведения о чате справа");
    cold.click("Перенос настроек");
    cold.click("Откатить перенос");
    cold.click("Оставить как есть");
    assert_eq!(mig::reopen(&dest).unwrap().as_ref(), Some(&selected));
    assert!(!cold.app.settings.compact && cold.app.settings.profile);
    assert!(cold.app.save());
    cold.app.local.take().unwrap().finish();
    drop(cold);

    // Simulate interruption after publishing the rollback, before saving it
    // to the new profile. Only the accent belonged to the sparse preset.
    assert_eq!(
        mig::rollback_if(&dest, &selected, &AtomicBool::new(false))
            .unwrap()
            .as_ref(),
        Some(&origin)
    );
    let mut resumed = open();
    resumed.app.entry.push_str(phrase);
    resumed.click("Разблокировать");
    wait_for_slot(&mut resumed);
    assert!(!resumed.app.settings.compact && resumed.app.settings.profile);
    assert_eq!(resumed.app.settings.theme.accent, [15, 39, 103]);
    resumed.click("Проверить перенос");
    resumed.click("Завершить прерванный откат");
    let stored = saved_slot(&resumed);
    assert_eq!(stored.slots, [7, 2, 3, 4, 5, 6, 1]);
    assert_eq!(stored.active, 7);
    assert_eq!(stored.theme.accent, native.theme.accent);
    assert_eq!((stored.compact, stored.profile), (false, true));
    assert_eq!(stored.import_undo.len(), 1);
    assert!(!resumed.app.wizard.mismatch(&stored));
    assert!(resumed.app.client.is_none() && resumed.app.model.commands.is_empty());
    resumed.app.local.take().unwrap().finish();
    assert_eq!(fs::read(&preset).unwrap(), raw);
    assert_eq!(
        fs::read(&display).unwrap(),
        origin.export_settings().unwrap()
    );
}

#[test]
fn pre_vault_explicit_layout_and_full_key_presets_keep_their_undo_semantics() {
    fn undo_layout(selected: &mig::Profile, prior: Option<&mig::Profile>) -> (bool, bool) {
        let mut state = Settings::default();
        state.restore_import(Some(selected));
        let mut history = std::iter::once(selected).chain(prior).cloned().map(Ok);
        state.prepare_first_undo(&mut history).unwrap();
        state.compact = true;
        state.profile = false;
        assert!(state.apply_change(Some(selected), prior, true, None, true));
        (state.compact, state.profile)
    }

    let base = Settings::default().appearance_profile(None).unwrap();
    assert_eq!(undo_layout(&base, None), (false, true));
    for (compact, profile) in [(false, true), (true, true), (false, false), (true, false)] {
        let mut next = Settings {
            compact,
            profile,
            ..Default::default()
        };
        next.theme.accent = [15, 39, 103];
        let current = next.appearance_profile(None).unwrap();
        assert_eq!(undo_layout(&current, Some(&base)), (false, true));
    }

    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&base.export_settings().unwrap()).unwrap();
    let fields = &json["settings"];
    let source = root.join("tdata");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("extera.json"), "{}").unwrap();
    fs::write(
        source.join("exd_presets.json"),
        serde_json::json!({"one":fields}).to_string(),
    )
    .unwrap();
    let sets = mig::preview_mawgram(&source, mig::MawGramVersion::V0_7_0)
        .unwrap()
        .review_against(Some(&base))
        .unwrap();
    let loaded = sets.profile().preview_saved_preset(0, false).unwrap();
    assert_eq!(
        loaded.summary().accepted,
        loaded.profile().preferences().explicit_keys().count()
    );
    assert_eq!(
        undo_layout(loaded.profile(), Some(sets.profile())),
        (true, false)
    );

    // Even if every key, layout value and input length are identical, an
    // overlay did not choose the two layout controls. A v3 file did.
    let legacy = root.join("all.mawpreset");
    let native = root.join("all.obliquepreset");
    let review = |file: &std::path::Path| {
        mig::preview_preset(file)
            .unwrap()
            .review_against(Some(&base))
            .unwrap()
    };
    let mut input = serde_json::to_vec(&serde_json::json!({
        "format":"mawgram-preset-v1","settings":fields
    }))
    .unwrap();
    fs::write(&legacy, &input).unwrap();
    let export = review(&legacy).profile().export_settings().unwrap();
    input.resize(export.len(), b' ');
    fs::write(&legacy, input).unwrap();
    fs::write(&native, export).unwrap();
    let file = review(&legacy);
    let full = review(&native);
    assert_eq!(file.summary().source_bytes, full.summary().source_bytes);
    assert_eq!(file.summary().accepted, full.summary().accepted);
    assert_eq!(
        file.profile().export_settings().unwrap(),
        full.profile().export_settings().unwrap()
    );
    assert_ne!(
        file.profile().selection_digest().unwrap(),
        full.profile().selection_digest().unwrap()
    );
    assert!(file.profile().inherits_display());
    assert!(!full.profile().inherits_display());
    assert_eq!(undo_layout(file.profile(), Some(&base)), (true, false));
    assert_eq!(undo_layout(full.profile(), Some(&base)), (false, true));
}
