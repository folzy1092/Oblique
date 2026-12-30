// SPDX-License-Identifier: GPL-3.0-or-later
//! The undo dialog must describe exactly what the undo will do. Synthetic data.
use super::*;

const CHANGES: &str = "Что изменится после отката";

fn imported(root: &Path, settings: &str) -> Window {
    let input = root.join("chosen.mawpreset");
    let text = format!(r#"{{"format":"mawgram-preset-v1","settings":{settings}}}"#);
    fs::write(&input, text).unwrap();
    let plan = mig::preview_preset(&input)
        .unwrap()
        .review_against(None)
        .unwrap();
    let saved = plan
        .commit(&root.join("import"), &AtomicBool::new(false))
        .unwrap();
    let mut w = Window::open(root, false);
    w.active = Settings::default();
    assert!(
        w.active
            .apply_change(None, Some(&saved), false, plan.sparse_overrides(), true)
    );
    w
}

fn page(w: &mut Window) -> String {
    let mut text = w.text();
    for _ in 0..8 {
        w.scroll_down();
        text.push('\n');
        text.push_str(&w.text());
    }
    text
}

#[test]
fn a_theme_chosen_after_the_import_is_announced_and_survives_the_undo() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let mut w = imported(&root, r##"{"maw_accent_color":"#865311"}"##);
    w.active.theme.night = Some(true);
    w.click("Откатить перенос");
    assert!(w.wait().is_none());
    w.click(CHANGES);
    let text = page(&mut w);
    assert!(text.contains("Выбранная вами тема останется — Тёмная"));
    assert!(text.contains("Акцент"), "{text}");
    assert!(!text.contains("Обои, тема"));
    let result = w.active.undo_result().unwrap();
    assert_eq!(result.theme.night, Some(true));
}

#[test]
fn an_unchanged_theme_is_not_mentioned() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let mut w = imported(&root, r##"{"maw_accent_color":"#865311"}"##);
    w.click("Откатить перенос");
    assert!(w.wait().is_none());
    assert!(!page(&mut w).contains("Выбранная вами тема"));
}

#[test]
fn a_changed_double_click_is_never_an_empty_list() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let mut w = imported(&root, r#"{"double_click_outgoing":5}"#);
    let result = w.active.undo_result().unwrap();
    assert!(result.theme != w.active.theme);
    // Render the list alone. The dialog also shows this line above it.
    let ctx = Context::default();
    let out = ctx.run_ui(Default::default(), |ui| {
        changes(ui, &w.active, &result);
    });
    let texts = |shapes: &[egui::epaint::ClippedShape]| {
        shapes
            .iter()
            .filter(|s| matches!(s.shape, Shape::Text(_)))
            .count()
    };
    assert!(texts(&out.shapes) > 0);
    out.drop_without_applying_deltas();
    w.click("Откатить перенос");
    assert!(w.wait().is_none());
    w.click(CHANGES);
}

#[test]
fn an_interrupted_undo_also_lists_its_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let mut w = imported(&root, r##"{"maw_accent_color":"#865311"}"##);
    w.active.theme.night = Some(false);
    let saved = w.wizard.current.clone().unwrap();
    mig::rollback_if(&w.dest, &saved, &AtomicBool::new(false)).unwrap();
    w.wizard
        .refresh(mig::reopen_for_vault(&w.dest, w.active.applied_selection()));
    w.click(CHANGES);
    let text = page(&mut w);
    assert!(text.contains("Выбранная вами тема останется — Светлая"));
    assert!(text.contains("Акцент"), "{text}");
}

#[test]
fn the_preview_names_dropped_settings_without_their_values() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let source = root.join("tdata");
    fs::create_dir(&source).unwrap();
    let main = r#"{"maw_glass":true,"exd_paste_guard":"private-text"}"#;
    fs::write(source.join("extera.json"), main).unwrap();
    let sets = r#"{"evening":{"maw_glass":1}}"#;
    fs::write(source.join("exd_presets.json"), sets).unwrap();
    let mut w = Window::open(&root, false);
    w.click("Открыть файл пресета");
    w.pick(Selection::Folder(source));
    w.click("Отброшенные параметры");
    let text = page(&mut w);
    let place = |part: &str| {
        text.find(part)
            .unwrap_or_else(|| panic!("{part} in {text}"))
    };
    assert!(place("В основном наборе") < place("exd_paste_guard"));
    assert!(place("exd_paste_guard") < place("В сохранённых наборах"));
    assert!(text[place("В сохранённых наборах")..].contains("maw_glass"));
    assert!(!text.contains("private-text") && !text.contains("evening"));
}
