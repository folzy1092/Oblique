// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

#[test]
fn neither_export_can_place_a_foreign_file_inside_the_journal() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let input = root.join("input.mawpreset");
    fs::write(
        &input,
        br#"{"format":"mawgram-preset-v1","settings":{"md3":false}}"#,
    )
    .unwrap();
    let dest = root.join("import");
    let original = mig::preview_preset(&input)
        .unwrap()
        .review_against(None)
        .unwrap()
        .commit(&dest, &AtomicBool::new(false))
        .unwrap();
    let entries = fs::read_dir(&dest).unwrap().count();
    let mut w = Window::open(&root, false);
    for label in [CURRENT, JOURNAL] {
        let file = dest.join("output.obliquepreset");
        w.click(label);
        w.save_as(&file);
        assert!(w.text().contains("вне журнала восстановления"));
        assert!(w.wizard.picker.is_none() && w.wizard.export_review.is_none());
        assert_eq!(mig::reopen(&dest).unwrap().as_ref(), Some(&original));
        assert!(!file.exists());
        assert_eq!(fs::read_dir(&dest).unwrap().count(), entries);
        assert!(
            mig::preview_undo(&dest, &original)
                .unwrap()
                .previous()
                .is_none()
        );
    }
    // The same name must still work next to the journal.
    let file = root.join("output.obliquepreset");
    w.click(CURRENT);
    w.save_as(&file);
    assert_eq!(
        mig::preview_preset(&file).unwrap().profile(),
        &w.active.appearance_profile(Some(&original)).unwrap()
    );
}

#[test]
fn pre_vault_v2_undo_preserves_later_layout_edits_but_v3_restores_its_predecessor() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let input = root.join("input.mawpreset");
    fs::write(
        &input,
        br#"{"format":"mawgram-preset-v1","settings":{"md3":false}}"#,
    )
    .unwrap();
    let v2 = root.join("old.obliquepreset");
    mig::export_settings_to(mig::preview_preset(&input).unwrap().profile(), &v2).unwrap();
    let v3 = root.join("new.obliquepreset");
    let source = Settings {
        compact: true,
        profile: false,
        ..Default::default()
    };
    mig::export_settings_to(&source.appearance_profile(None).unwrap(), &v3).unwrap();
    let dest = root.join("import");
    let cancel = AtomicBool::new(false);
    let commit = |file: &Path, previous: Option<&Profile>| {
        mig::preview_preset(file)
            .unwrap()
            .review_against(previous)
            .unwrap()
            .commit(&dest, &cancel)
            .unwrap()
    };
    let old = commit(&v2, None);
    let current = commit(&v3, Some(&old));
    let latest = commit(&v2, Some(&current));
    assert!(old.uses_native_defaults() && old.display().is_none());
    assert!(current.display().is_some());

    // A cold first run knows only the most recent profile until the vault worker
    // restores the actual history under the journal lock.
    let mut initial = Settings::default();
    initial.restore_import(Some(&latest));
    mig::with_selection_history(&dest, Some(&latest), |history| {
        initial.prepare_first_undo(history)
    })
    .unwrap();
    let mut active: Settings =
        serde_json::from_slice(&serde_json::to_vec(&initial).unwrap()).unwrap();
    assert_eq!((active.compact, active.profile), (false, true));
    let restored = mig::rollback_if(&dest, &latest, &cancel).unwrap();
    assert_eq!(restored.as_ref(), Some(&current));
    assert!(active.apply_change(Some(&latest), restored.as_ref(), true, None, true));
    assert_eq!((active.compact, active.profile), (true, false));
    let prior = mig::rollback_if(&dest, &current, &cancel).unwrap();
    assert_eq!(prior.as_ref(), Some(&old));
    assert!(active.apply_change(Some(&current), prior.as_ref(), true, None, true));
    assert_eq!((active.compact, active.profile), (false, true));
    assert_eq!(active.theme.mode, Mode::Classic);

    // The v2 step never carried either layout choice.
    active.compact = true;
    active.profile = false;
    let empty = mig::rollback_if(&dest, &old, &cancel).unwrap();
    assert!(empty.is_none());
    assert!(active.apply_change(Some(&old), None, true, None, true));
    assert_eq!((active.compact, active.profile), (true, false));
    assert!(active.theme == Settings::default().theme);
    assert!(active.import_undo.is_empty());
}

#[test]
fn identical_v3_file_keeps_manual_edits_but_allows_retry_after_a_missed_vault_write() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let file = root.join("same.obliquepreset");
    let source = Settings {
        compact: true,
        profile: false,
        paste_guard: false,
        ..Default::default()
    };
    let profile = source.appearance_profile(None).unwrap();
    mig::export_settings_to(&profile, &file).unwrap();
    let dest = root.join("import");
    let current = mig::preview_preset(&file)
        .unwrap()
        .review_against(None)
        .unwrap()
        .commit(&dest, &AtomicBool::new(false))
        .unwrap();
    let mut w = Window::open(&root, false);
    w.active.compact = false;
    w.active.profile = true;
    w.active.paste_guard = true;
    assert!(!w.wizard.mismatch(&w.active));
    let edited = serde_json::to_vec(&w.active).unwrap();
    w.click("Открыть файл пресета");
    w.pick(Selection::Preset(file.clone()));
    let message = w.text();
    assert!(message.contains("уже сохранён в журнале"), "{message}");
    assert!(!message.contains("Перенести настройки"));
    w.click("Вернуться без изменений");
    assert!(w.wizard.plan.is_none() && !w.wizard.busy());
    assert_eq!(serde_json::to_vec(&w.active).unwrap(), edited);
    assert_eq!(mig::reopen(&dest).unwrap().as_ref(), Some(&current));

    // Identical on disk, but the vault never applied it. Retry must show the
    // warning, apply the reviewed values and preserve the actual baseline.
    w.active = Settings::default();
    assert!(w.wizard.mismatch(&w.active));
    w.click("Открыть файл пресета");
    w.pick(Selection::Preset(file));
    let output = Context::default().run_ui(Default::default(), |ui| {
        w.wizard.render(
            ui,
            w.active.theme.palette(false),
            dest.clone(),
            false,
            &w.active,
            false,
        );
    });
    assert!(output.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text().contains("После переноса предупреждения"))));
    output.drop_without_applying_deltas();
    w.click("Перенести настройки");
    let Action::Changed {
        previous,
        undo,
        patch,
    } = w.wait().unwrap()
    else {
        panic!("expected retry")
    };
    assert!(!undo && patch.is_none());
    assert!(previous.is_none());
    assert!(w.active.apply_change(
        previous.as_deref(),
        w.wizard.current.as_ref(),
        undo,
        patch.as_ref(),
        true
    ));
    assert!(!w.active.appearance_differs(&source));
    assert!(!w.wizard.mismatch(&w.active));
    assert_eq!(w.active.import_undo.len(), 1);
    // At minimum width the review must disclose actual layout losses
    // before confirmation. Dismissing it leaves both choices intact.
    w.click("Откатить перенос");
    assert!(w.wait().is_none());
    let mut preview = w.text();
    for _ in 0..5 {
        if preview.contains("Подтвердить откат") {
            break;
        }
        w.scroll_down();
        preview.push_str(&w.text());
    }
    assert!(
        preview.contains("Компактный список после отката — выкл."),
        "{preview}"
    );
    assert!(
        preview.contains("Сведения о чате справа после отката — вкл."),
        "{preview}"
    );
    w.click("Оставить как есть");
    assert!(w.active.compact && !w.active.profile);
    assert!(
        mig::rollback_if(&dest, &current, &AtomicBool::new(false))
            .unwrap()
            .is_none()
    );
    assert!(
        w.active
            .apply_change(Some(&current), None, true, None, true)
    );
    assert!(!w.active.appearance_differs(&Settings::default()));
}

#[test]
fn fresh_start_can_undo_a_retry_even_when_earlier_imports_were_never_applied() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let input = root.join("input.mawpreset");
    fs::write(
        &input,
        br#"{"format":"mawgram-preset-v1","settings":{"md3":false}}"#,
    )
    .unwrap();
    let dest = root.join("import");
    let cancel = AtomicBool::new(false);
    let old = mig::preview_preset(&input)
        .unwrap()
        .review_against(None)
        .unwrap()
        .commit(&dest, &cancel)
        .unwrap();
    let file = root.join("new.obliquepreset");
    let choice = Settings {
        compact: true,
        profile: false,
        paste_guard: false,
        ..Default::default()
    };
    mig::export_settings_to(&choice.appearance_profile(None).unwrap(), &file).unwrap();
    let published = mig::preview_preset(&file)
        .unwrap()
        .review_against(Some(&old))
        .unwrap()
        .commit(&dest, &cancel)
        .unwrap();

    let mut w = Window::open(&root, false);
    w.active = mig::with_fresh_vault(&dest, Settings::default).unwrap();
    w.active.slots = vec![5, 1, 7, 2, 3, 6, 4];
    w.active.active = 7;
    w.active.theme.night = Some(true);
    let baseline = serde_json::to_vec(&w.active).unwrap();
    assert!(w.wizard.mismatch(&w.active));
    w.click("Открыть файл пресета");
    w.pick(Selection::Preset(file));
    w.click("Перенести настройки");
    let Action::Changed {
        previous,
        undo,
        patch,
    } = w.wait().unwrap()
    else {
        panic!()
    };
    assert_eq!(previous.as_deref(), Some(&old));
    assert!(!undo && patch.is_none());
    assert!(w.active.apply_change(
        previous.as_deref(),
        w.wizard.current.as_ref(),
        undo,
        patch.as_ref(),
        true
    ));
    assert!(!w.active.appearance_differs(&choice));
    let encrypted_state = serde_json::to_vec(&w.active).unwrap();
    let target = mig::rollback_if(&dest, &published, &cancel).unwrap();
    assert_eq!(target.as_ref(), Some(&old));

    // A normal undo and a restart between the journal rollback and the vault
    // write must both restore the native baseline including paste warnings.
    assert!(
        w.active
            .apply_change(Some(&published), target.as_ref(), true, None, true)
    );
    assert_eq!(serde_json::to_vec(&w.active).unwrap(), baseline);
    let mut restored: Settings = serde_json::from_slice(&encrypted_state).unwrap();
    let (selected, proof) = mig::reopen_for_vault(&dest, restored.applied_selection()).unwrap();
    let applied = restored.applied_selection().unwrap();
    proof
        .unwrap()
        .finish(&dest, applied, &cancel, || {
            assert!(restored.finish_undo(selected.as_ref().map(|s| s.selection_digest().unwrap())));
            Ok(())
        })
        .unwrap();
    assert_eq!(serde_json::to_vec(&restored).unwrap(), baseline);
    // Earlier history was never selected. Its removal changes the report only.
    assert!(mig::rollback_if(&dest, &old, &cancel).unwrap().is_none());
    assert!(!restored.apply_change(Some(&old), None, true, None, true));
    assert!(restored.paste_guard && restored.applied_selection().is_none());
    assert_eq!(serde_json::to_vec(&restored).unwrap(), baseline);
}
