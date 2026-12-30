// SPDX-License-Identifier: GPL-3.0-or-later
//! Exercise the real wizard controls. Only the operating system's picker is substituted.
use super::*;
use egui::{Context, Event, Pos2, Rect, Shape, pos2, vec2};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

const SCOPE: &str = "Что останется в прежнем клиенте";
const CURRENT: &str = "Экспортировать текущее оформление";
const JOURNAL: &str = "Экспортировать набор из журнала";
const SAVE: &str = "Сохранить файл…";

struct Window {
    ctx: Context,
    wizard: Wizard,
    active: Settings,
    first: bool,
    dest: PathBuf,
    action: Option<Action>,
}

impl Window {
    fn open(root: &Path, first: bool) -> Self {
        let dest = root.join("import");
        let mut wizard = Wizard::default();
        wizard.select(mig::reopen(&dest).unwrap());
        let mut active = Settings::default();
        assert!(active.apply_change(None, wizard.current.as_ref(), false, None, false));
        let ctx = Context::default();
        // Never poll the native picker on a second pass of the button frame.
        ctx.options_mut(|o| o.max_passes = 1.try_into().unwrap());
        ctx.global_style_mut(|s| s.animation_time = 0.);
        Self {
            ctx,
            wizard,
            active,
            first,
            dest,
            action: None,
        }
    }

    fn draw(&mut self, events: Vec<Event>) -> Vec<(String, Pos2)> {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(420., 480.));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            focused: true,
            events,
            ..Default::default()
        };
        let out = self.ctx.run_ui(input, |ui| {
            let p = self.active.theme.palette(false);
            p.apply(ui);
            egui::ScrollArea::vertical().show(ui, |ui| {
                // Same card width, padding and top offset as App at minimum size.
                egui::Frame::new()
                    .outer_margin(egui::Margin::symmetric(10, 12))
                    .inner_margin(26)
                    .show(ui, |ui| {
                        ui.set_width(348.);
                        self.action = self.wizard.render(
                            ui,
                            p,
                            self.dest.clone(),
                            false,
                            &self.active,
                            self.first,
                        );
                    });
            });
        });
        let visible = out
            .shapes
            .iter()
            .filter_map(|s| {
                let Shape::Text(t) = &s.shape else {
                    return None;
                };
                let bounds = crate::text_layout_bounds(t);
                let clip = s.clip_rect.intersect(screen);
                if !clip.contains(bounds.center()) {
                    return None;
                }
                assert!(
                    bounds.left() >= clip.left() - 1. && bounds.right() <= clip.right() + 1.,
                    "clipped text {:?} in {clip:?}: {bounds:?}",
                    t.galley.text()
                );
                Some((t.galley.text().to_owned(), bounds.center()))
            })
            .collect();
        out.drop_without_applying_deltas();
        visible
    }

    fn text(&mut self) -> String {
        self.draw(vec![]);
        self.draw(vec![])
            .into_iter()
            .map(|(s, _)| s)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn click(&mut self, label: &str) {
        for _ in 0..12 {
            self.draw(vec![]);
            let visible = self.draw(vec![]);
            if let Some((_, pos)) = visible.into_iter().find(|(text, _)| text == label) {
                for pressed in [true, false] {
                    self.draw(vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            pressed,
                            button: egui::PointerButton::Primary,
                            modifiers: Default::default(),
                        },
                    ]);
                }
                return;
            }
            self.scroll_down();
        }
        panic!("missing {label} in {}", self.text());
    }

    fn scroll_down(&mut self) {
        let wheel = |phase| Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., -190.),
            phase,
            source: egui::MouseWheelSource::Trackpad,
            modifiers: Default::default(),
        };
        self.draw(vec![
            Event::PointerMoved(pos2(27., 220.)),
            wheel(egui::TouchPhase::Start),
            wheel(egui::TouchPhase::Move),
        ]);
    }

    fn save_as(&mut self, path: &Path) {
        self.click(SAVE);
        self.pick(Selection::Export(path.to_owned()));
    }

    fn pick(&mut self, selected: Selection) {
        assert!(self.wizard.picker.is_some());
        self.wizard.picker = Some(Picker::new(&self.ctx, std::future::ready(Some(selected))));
        self.draw(vec![]);
        assert!(self.wizard.busy() && self.wizard.export_review.is_none());
        assert!(self.wait().is_none());
    }

    fn wait(&mut self) -> Option<Action> {
        let start = Instant::now();
        while self.wizard.busy() {
            let action = self.wizard.poll();
            if action.is_some() {
                return action;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::yield_now();
        }
        None
    }
}

#[test]
fn reviewing_scope_needs_no_picker_or_account_and_preserves_the_exit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let mut w = Window::open(&root, true);
    let first = w.text();
    assert!(
        first.contains("Оставить всё как есть") && first.contains("Перенести только настройки")
    );
    w.click(SCOPE);
    let login = w.text();
    assert!(login.contains("Число аккаунтов и размер локальных данных неизвестны"));
    assert!(login.contains("пустых мест") && login.contains("новый сеанс Telegram"));
    assert!(!login.contains("выбрано место") && !login.contains("Выбрать папку"));
    w.click("Чаты и файлы");
    assert!(w.text().contains("локальные черновики"));
    w.click("Защита и плагины");
    assert!(w.text().contains("данные кошелька"));
    w.click(SCOPE);
    w.click("Оставить всё как есть");
    assert!(matches!(w.action, Some(Action::Return { proceed: false })));
    assert!(w.wizard.picker.is_none() && !w.wizard.busy());
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}

#[test]
fn reopened_journal_and_edited_appearance_preview_and_save_distinct_snapshots() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let input = root.join("example.mawpreset");
    let original = br##"{"format":"mawgram-preset-v1","settings":{"md3":false,"maw_accent_color":"#112233","maw_glass_blur":17,"maw_video_bg_path":"ignored-example"}}"##;
    fs::write(&input, original).unwrap();
    let stored = mig::preview_preset(&input)
        .unwrap()
        .review_against(None)
        .unwrap()
        .commit(&root.join("import"), &AtomicBool::new(false))
        .unwrap();
    let mut w = Window::open(&root, false);
    w.active.slots = vec![5, 1, 7, 2, 3, 4, 6];
    w.active.active = 7;
    w.active.compact = true;
    w.active.profile = false;
    w.active.theme.select_mode(Mode::Base);
    w.active.theme.night = Some(true);
    w.active.theme.accent = [1, 2, 3];
    w.active.theme.radius = 5;
    w.active.theme.remove_message_tail = true;
    w.active.proxy = Some("192.0.2.11:1234".parse().unwrap());
    w.click(SCOPE);
    assert!(w.text().contains("выбрано место №7. Всего мест — 7."));
    w.click(SCOPE);
    w.click(JOURNAL);
    let review = w.text();
    assert!(review.contains("Ручные изменения") && review.contains("Параметров — 3"));
    assert!(!review.contains("ignored-example"));
    w.click("Сейчас → новый профиль из файла");
    let diff = w.text();
    assert!(diff.contains("Акцент  #010203 → #112233"));
    assert!(diff.contains("Стиль  baseMD3 → Telegram"));
    assert!(diff.contains("Тема  Тёмная → Система"));
    assert!(diff.contains("Убрать хвост сообщения  вкл. → выкл."));
    assert!(diff.contains("Компактный список  вкл. → выкл."));
    assert!(diff.contains("Сведения о чате справа  выкл. → вкл."));
    w.click("Сейчас → новый профиль из файла");
    let journal = root.join("journal.obliquepreset");
    w.save_as(&journal);
    assert!(
        w.text()
            .contains("Сохранён основной набор из журнала переноса.")
    );
    assert_eq!(
        fs::read(&journal).unwrap(),
        stored.export_settings().unwrap()
    );
    let current = root.join("current.obliquepreset");
    w.click(CURRENT);
    let review = w.text();
    assert!(review.contains("Формат v3") && review.contains("Старые версии"));
    assert!(!review.contains("будут отличаться"));
    w.click("Все параметры файла");
    let fields = w.text();
    assert!(fields.contains("Тема  Тёмная") && fields.contains("Скругление  5 вместо 8"));
    w.click("Все параметры файла");
    let expected = w
        .wizard
        .export_review
        .as_ref()
        .unwrap()
        .profile()
        .export_settings()
        .unwrap();
    w.save_as(&current);
    assert!(
        w.text()
            .contains("Текущее оформление и параметры чатов сохранены в файл.")
    );
    assert_eq!(fs::read(&current).unwrap(), expected);
    let exported = mig::preview_preset(&current).unwrap();
    assert_eq!(exported.profile().integer("maw_glass_blur"), Some(17));
    assert_eq!(exported.profile().bool("remove_message_tail"), Some(true));
    assert_eq!(exported.profile().accent(), [1, 2, 3]);
    assert!(exported.profile().presets().is_empty() && exported.profile().slots().is_empty());
    let mut loaded = Settings::default();
    loaded.restore_import(Some(exported.profile()));
    assert!(!loaded.appearance_differs(&w.active));
    assert_eq!(mig::reopen(&w.dest).unwrap().as_ref(), Some(&stored));
    assert_eq!(fs::read(input).unwrap(), original);
}

#[test]
fn no_journal_export_can_be_cancelled_before_or_during_the_picker_and_never_overwrites() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let mut w = Window::open(&root, false);
    w.click(CURRENT);
    w.click("Отменить экспорт");
    assert!(w.wizard.export_review.is_none() && w.wizard.picker.is_none());
    w.click(CURRENT);
    w.click(SAVE);
    assert!(w.wizard.picker.is_some());
    w.wizard.picker = Some(Picker::new(&w.ctx, std::future::pending()));
    w.click("Отменить выбор");
    assert!(w.wizard.export_review.is_none() && w.wizard.picker.is_none());
    w.click(CURRENT);
    w.click(SAVE);
    assert!(w.wizard.leave());
    assert!(w.wizard.export_review.is_none() && w.wizard.picker.is_none());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);

    let out = root.join("existing.obliquepreset");
    fs::write(&out, b"unchanged").unwrap();
    w.click(CURRENT);
    w.save_as(&out);
    assert!(w.text().contains("Выберите новое имя"));
    assert_eq!(fs::read(out).unwrap(), b"unchanged");
    assert!(!w.dest.exists());
}

#[test]
fn first_run_v3_review_cancel_commit_reopen_and_export_use_the_same_file_values() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let mut source = Settings {
        profile: false,
        compact: true,
        paste_guard: false,
        ..Default::default()
    };
    source.theme.night = Some(true);
    source.theme.radius = 4;
    let input = root.join("theme.obliquepreset");
    mig::export_settings_to(&source.appearance_profile(None).unwrap(), &input).unwrap();
    let original = fs::read(&input).unwrap();
    let mut w = Window::open(&root, true);
    w.click("Перенести только настройки");
    for cancel in [true, false] {
        w.click("Открыть файл пресета");
        w.pick(Selection::Preset(input.clone()));
        let preview = w.text();
        assert!(preview.contains("Файлы настроек"));
        assert!(preview.contains(&format!("{} Б", original.len())));
        assert!(preview.contains("Журнал / свободно"));
        assert!(w.wizard.plan.is_some() && !w.dest.exists());
        if cancel {
            w.click("Отменить");
            assert!(w.wizard.plan.is_none() && !w.dest.exists());
            assert!(!w.active.appearance_differs(&Settings::default()));
        }
    }
    w.click("Перенести настройки");
    assert!(matches!(
        w.wait(),
        Some(Action::Changed { undo: false, .. })
    ));
    drop(w);
    let mut reopened = Window::open(&root, true);
    assert!(!reopened.active.appearance_differs(&source));
    reopened.click("Интерфейс Oblique в журнале");
    reopened.scroll_down();
    assert!(reopened.text().contains("Скругление  4 вместо 8"));
    reopened.click("Интерфейс Oblique в журнале");
    reopened.click("Экспортировать настройки");
    let review = reopened.text();
    assert!(review.contains("Формат v3") && review.contains("отключены предупреждения"));
    let copy = root.join("copy.obliquepreset");
    reopened.save_as(&copy);
    assert_eq!(fs::read(input).unwrap(), original);
    assert_eq!(fs::read(copy).unwrap(), original);
}

#[test]
fn repeated_files_keep_edits_without_promising_an_apply_but_allow_a_missed_publication() {
    let files = tempfile::tempdir().unwrap();
    let dir = crate::lab_dir(&files).unwrap();
    let v1 = dir.join("one.obliquepreset");
    let v2 = dir.join("two.obliquepreset");
    let v3 = dir.join("three.obliquepreset");
    let sparse = dir.join("sample.mawpreset");
    // A previously released V1 file, shared with the migration reader tests.
    fs::write(&v1, br#"{"format":"oblique-preferences-v1","settings":{"maw_glass_radius":12},"sha256":"ca023a075594a45c18dd0cffcc58399bc4b2f2b9161f2182410c85027ab02bd8"}"#).unwrap();
    fs::write(
        &sparse,
        br#"{"format":"mawgram-preset-v1","settings":{"md3":false}}"#,
    )
    .unwrap();
    mig::export_settings_to(mig::preview_preset(&sparse).unwrap().profile(), &v2).unwrap();
    let source = Settings {
        compact: true,
        profile: false,
        paste_guard: false,
        ..Default::default()
    };
    mig::export_settings_to(&source.appearance_profile(None).unwrap(), &v3).unwrap();
    for file in [&v1, &v2, &v3, &sparse] {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&tmp).unwrap();
        let profile = mig::preview_preset(file)
            .unwrap()
            .review_against(None)
            .unwrap()
            .commit(&root.join("import"), &AtomicBool::new(false))
            .unwrap();
        let mut w = Window::open(&root, false);
        w.active.compact = false;
        w.active.profile = true;
        w.active.paste_guard = true;
        w.active.theme.accent = [9, 8, 7];
        let edits = appearance(&w.active);
        assert!(!w.wizard.mismatch(&w.active));
        w.click("Открыть файл пресета");
        w.pick(Selection::Preset(file.clone()));
        let page = w.text();
        assert!(page.contains("уже сохранён в журнале") && page.contains("Текущее оформление"));
        assert!(page.contains("«Откатить перенос»"));
        assert!(!page.contains("Перенести настройки") && !page.contains("заменит основной набор"));
        w.click("Вернуться без изменений");
        assert!(w.wizard.plan.is_none() && !w.wizard.busy());
        assert!(!w.active.appearance_differs(&edits));
        assert_eq!(mig::reopen(&w.dest).unwrap().as_ref(), Some(&profile));

        // An interrupted profile write has the same journal but no receipt.
        w.active.import_undo.clear();
        assert!(w.wizard.mismatch(&w.active));
        w.click("Открыть файл пресета");
        w.pick(Selection::Preset(file.clone()));
        w.click("Перенести настройки");
        let Some(Action::Changed {
            previous,
            undo,
            patch,
        }) = w.wait()
        else {
            panic!("missing retry");
        };
        assert!(w.active.apply_change(
            previous.as_deref(),
            w.wizard.current.as_ref(),
            undo,
            patch.as_ref(),
            true
        ));
        assert!(!w.wizard.mismatch(&w.active));
        if file == &v3 {
            assert!(!w.active.appearance_differs(&source));
        }
    }
}

#[cfg(feature = "lab")]
#[test]
fn fixture_report_follows_the_selected_slot_after_switching() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let source = root.join("synthetic");
    mig::write_fixture(&source, &[0, 3, 1, 6, 5, 4, 2], 6).unwrap();
    let plan = mig::preview_fixture(&source).unwrap();
    let mut wizard = Wizard::default();
    wizard.select(Some(plan.profile().clone()));
    let active = Settings {
        slots: vec![1, 4, 2, 7, 6, 5, 3],
        active: 4,
        ..Default::default()
    };
    let output = Context::default().run_ui(Default::default(), |ui| {
        wizard.render(
            ui,
            active.theme.palette(false),
            root.join("import"),
            true,
            &active,
            false,
        );
    });
    assert!(
        output
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, Shape::Text(t)
        if t.galley.text() == "Стенд • 7 мест, выбрано №4"))
    );
    output.drop_without_applying_deltas();
}

mod recovery;
mod undo;

#[test]
fn preset_polygon_preview_retains_the_exported_shape_and_only_warns_on_explicit_polygons() {
    for shape in [6, 7, 8] {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&tmp).unwrap();
        let input = root.join("avatar.mawpreset");
        let data = format!(
            r#"{{"format":"mawgram-preset-v1","settings":{{"maw_avatar_shape":{shape}}}}}"#
        );
        fs::write(&input, &data).unwrap();
        let mut w = Window::open(&root, true);
        w.click("Перенести только настройки");
        w.click("Открыть файл пресета");
        w.pick(Selection::Preset(input.clone()));
        let mut text = w.text();
        for _ in 0..6 {
            w.scroll_down();
            text.push_str(&w.text());
        }
        assert_eq!(text.contains("Форма аватара в пресете"), shape > 6);
        if shape > 6 {
            assert!(text.contains(&format!("Oblique · {}", crate::avatar::LABELS[shape])));
            assert!(text.contains("MawGram 0.7.0 · Солнце"));
        }
        assert!(!w.dest.exists());
        w.click("Перенести настройки");
        assert!(matches!(
            w.wait(),
            Some(Action::Changed { undo: false, .. })
        ));
        drop(w);
        let mut reopened = Window::open(&root, true);
        assert_eq!(usize::from(reopened.active.theme.shape), shape);
        assert_eq!(fs::read_to_string(&input).unwrap(), data);
        // Other presets must not warn about a polygon inherited from the journal.
        let other = root.join("other.mawpreset");
        fs::write(
            &other,
            br#"{"format":"mawgram-preset-v1","settings":{"maw_glass_radius":12}}"#,
        )
        .unwrap();
        reopened.click("Открыть файл пресета");
        reopened.pick(Selection::Preset(other));
        assert_eq!(
            reopened
                .wizard
                .plan
                .as_ref()
                .unwrap()
                .profile()
                .integer("maw_avatar_shape"),
            Some(shape as i32)
        );
        for _ in 0..6 {
            assert!(!reopened.text().contains("Форма аватара в пресете"));
            reopened.scroll_down();
        }
        reopened.click("Отменить");
        assert_eq!(usize::from(reopened.active.theme.shape), shape);
    }
}

#[test]
fn saved_polygons_use_the_full_config_range_without_a_portable_file_warning() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let source = root.join("tdata");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("extera.json"), b"{}").unwrap();
    fs::write(
        source.join("exd_presets.json"),
        br#"{"one":{"maw_avatar_shape":8}}"#,
    )
    .unwrap();
    let plan = mig::preview_mawgram(&source, MawGramVersion::V0_7_0)
        .unwrap()
        .review_against(None)
        .unwrap();
    plan.commit(&root.join("import"), &AtomicBool::new(false))
        .unwrap();
    let mut w = Window::open(&root, true);
    let saved = w
        .wizard
        .current
        .as_ref()
        .unwrap()
        .preview_saved_preset(0, false)
        .unwrap();
    assert_eq!(
        saved
            .sparse_overrides()
            .unwrap()
            .integer("maw_avatar_shape"),
        Some(8)
    );
    w.wizard.plan = Some(saved);
    let mut text = w.text();
    for _ in 0..6 {
        w.scroll_down();
        text.push_str(&w.text());
    }
    assert!(text.contains("Шестиугольник"));
    assert!(!text.contains("MawGram 0.7.0 · Солнце"));
}

#[test]
fn loading_a_saved_set_separates_retained_main_fields_from_collection_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let source = root.join("tdata");
    fs::create_dir(&source).unwrap();
    fs::write(
        source.join("extera.json"),
        br#"{"md3":false,"maw_glass_radius":18,"maw_anim_fps":120}"#,
    )
    .unwrap();
    fs::write(
        source.join("exd_presets.json"),
        br#"{"a":{"maw_glass_radius":12},"b":{"maw_glass_radius":12,"md3":true}}"#,
    )
    .unwrap();
    let original = mig::preview_mawgram(&source, MawGramVersion::V0_7_0)
        .unwrap()
        .review_against(None)
        .unwrap()
        .commit(&root.join("import"), &AtomicBool::new(false))
        .unwrap();
    let slot = original
        .presets()
        .iter()
        .position(|p| p.explicit_keys().count() == 1)
        .unwrap();
    let mut w = Window::open(&root, true);
    let expect = |w: &mut Window| {
        let mut text = w.text();
        for _ in 0..8 {
            w.scroll_down();
            text.push_str(&w.text());
        }
        assert!(text.contains("Из основного набора сохранено — 2"));
        assert!(text.contains("В сохранённых наборах — 3"));
        assert!(!text.contains("Сохранено из предыдущего набора"));
    };
    for cancel in [true, false] {
        w.click(&format!("Посмотреть набор №{}", slot + 1));
        assert!(w.wait().is_none());
        let summary = w.wizard.plan.as_ref().unwrap().summary();
        assert_eq!((summary.accepted, summary.retained), (1, 5));
        expect(&mut w);
        if cancel {
            w.click("Отменить");
            assert_eq!(mig::reopen(&w.dest).unwrap().as_ref(), Some(&original));
            w = Window::open(&root, true);
        }
    }
    w.click("Применить набор");
    assert!(matches!(
        w.wait(),
        Some(Action::Changed { undo: false, .. })
    ));
    drop(w);
    let mut cold = Window::open(&root, true);
    assert_eq!(cold.active.theme.radius, 12);
    expect(&mut cold);
    let file = root.join("sparse.mawpreset");
    fs::write(
        &file,
        br#"{"format":"mawgram-preset-v1","settings":{"maw_glass_radius":14}}"#,
    )
    .unwrap();
    let mut fresh = Window::open(&root, true);
    fresh.click("Открыть файл пресета");
    fresh.pick(Selection::Preset(file));
    assert!(fresh.text().contains("Сохранено из прежнего профиля — 5"));
}
