use super::*;
use tg::{Event as Telegram, MessageId, PeerId};

fn lab(temp: &tempfile::TempDir, viewport: Vec2) -> Lab {
    let mut lab = Lab::new(crate::lab_dir(temp).unwrap().join("contacts"), true);
    lab.viewport = viewport;
    lab.app.model.notice = None;
    lab
}

/// Open the page with this many contacts, whose chats are mostly loaded.
fn fill(lab: &mut Lab, count: i64) {
    fill_from(lab, 1, count);
}

fn fill_from(lab: &mut Lab, first: i64, count: i64) {
    lab.app.go(Page::Contacts);
    // Taken before App::submit answers it with the five fixture contacts.
    lab.app.model.open_contacts();
    let Some(Command::Contacts { request }) = lab.app.model.commands.pop() else {
        panic!("no contact request")
    };
    let contacts = (1..=count)
        .map(|i| tg::Contact {
            peer: PeerId(first + i - 1),
            name: format!("Имя {i:03}"),
        })
        .collect();
    let scope = lab.app.model.scope;
    lab.app
        .model
        .ingest(scope, Telegram::Contacts { request, contacts });
    lab.draw(vec![]);
    lab.draw(vec![]);
}

/// Texts which are really visible, not cut off by a scrolling area.
fn visible(out: &egui::FullOutput) -> Vec<String> {
    let inside =
        |clip: Rect, text: Rect| clip.top() <= text.top() && text.bottom() <= clip.bottom();
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) if inside(s.clip_rect, crate::text_layout_bounds(t)) => {
                Some(t.galley.text().to_owned())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn the_rail_button_leads_to_a_contact_and_its_chat() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp, vec2(1340., 950.));
    lab.ctx.enable_accesskit();
    lab.draw(vec![]);
    let out = lab.draw(vec![]);
    let nodes = out.platform_output.accesskit_update.unwrap().nodes;
    let (_, button) = nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Контакты"))
        .unwrap();
    let at = button.bounds().unwrap();
    let pos = Pos2::new(
        (at.x0 + at.x1) as f32 / 2. / lab.ctx.pixels_per_point(),
        (at.y0 + at.y1) as f32 / 2. / lab.ctx.pixels_per_point(),
    );
    let press = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Default::default(),
    };
    lab.draw(vec![Event::PointerMoved(pos), press(true)]);
    lab.draw(vec![press(false)]);
    assert!(lab.app.page == Page::Contacts);
    lab.click("Елена");
    assert!(lab.app.page == Page::Chats);
    assert_eq!(lab.app.model.primary, Some(PeerId(2)));
}

#[test]
fn title_and_buttons_stay_visible_in_every_window() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp, vec2(900., 700.));
    fill(&mut lab, 200);
    for size in [
        vec2(420., 480.),
        vec2(900., 700.),
        vec2(1600., 1000.),
        vec2(2560., 1440.),
    ] {
        lab.viewport = size;
        lab.draw(vec![]);
        lab.draw(vec![]);
        let texts = visible(&lab.draw(vec![]));
        for label in ["Контакты", "Назад", "Обновить", "Имя 001"] {
            assert!(texts.iter().any(|t| t == label), "{label} at {size:?}");
        }
    }
}

#[test]
fn tab_reaches_contacts_below_the_visible_part() {
    // The second list has no loaded chats, so none of its rows can be opened.
    for first in [1, 100_000] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = lab(&temp, vec2(900., 700.));
        fill_from(&mut lab, first, 200);
        for _ in 0..40 {
            lab.draw(vec![Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }]);
            lab.draw(vec![]);
        }
        let texts = visible(&lab.draw(vec![]));
        assert!(
            texts
                .iter()
                .any(|t| t.as_str() > "Имя 030" && t.starts_with("Имя")),
            "from {first}"
        );
    }
}

#[test]
fn settings_saved_before_the_page_still_export_after_a_mawgram_import() {
    use oblique_migration::{MawGramVersion, preview_mawgram};
    let temp = tempfile::tempdir().unwrap();
    let folder = crate::lab_dir(&temp).unwrap().join("tdata");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("extera.json"), br#"{"maw_glass":true}"#).unwrap();
    let plan = preview_mawgram(&folder, MawGramVersion::V0_7_0).unwrap();
    let mut current = Settings::default();
    current.restore_import(Some(plan.profile()));
    let mut old = serde_json::to_value(&current).unwrap();
    for list in ["main", "bottom"] {
        let items = old["theme"]["navigation"][list].as_array_mut().unwrap();
        items.retain(|item| item != "Contacts");
        items.resize(6, serde_json::Value::Null);
    }
    let old: Settings = serde_json::from_value(old).unwrap();
    assert!(!old.theme.navigation.lists_contacts());
    let file = old.appearance_profile(Some(plan.profile())).unwrap();
    let mut reopened = Settings::default();
    reopened.restore_import(Some(&file));
    assert!(reopened.theme.navigation.lists_contacts());
}

// The path through the offline stand, without a worker or a network.
const FAR: PeerId = PeerId(900_001);
const NAMELESS: PeerId = PeerId(900_002);

#[test]
fn a_contact_outside_the_list_opens_from_the_stand() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp, vec2(1340., 950.));
    lab.app.go(Page::Contacts);
    lab.draw(vec![]);
    lab.click("Анна Синтетическая");
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Chats);
    let m = &lab.app.model;
    assert_eq!(m.primary, Some(FAR));
    assert_eq!(m.timelines[&FAR].rows.len(), 35);
    assert_eq!(m.dialogs[m.filtered[m.filtered.len() - 1]].peer, FAR);
}

#[test]
fn the_first_message_to_a_contact_is_written_in_an_empty_chat() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp, vec2(1340., 950.));
    lab.app.go(Page::Contacts);
    lab.draw(vec![]);
    lab.click("Контакт без имени");
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Chats);
    let texts = visible(&lab.draw(vec![]));
    let empty = "Здесь пока нет сообщений";
    assert!(texts.iter().any(|t| t == empty));
    let m = &mut lab.app.model;
    assert_eq!(m.primary, Some(NAMELESS));
    assert!(m.timelines[&NAMELESS].rows.is_empty());
    m.drafts.insert(NAMELESS.0, "Привет".into());
    m.request_send(NAMELESS);
    lab.draw(vec![]);
    let m = &lab.app.model;
    let rows = &m.timelines[&NAMELESS].rows;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].outgoing && rows[0].text == "Привет");
    assert_ne!(m.dialog(NAMELESS).unwrap().top_message, MessageId(0));
}

#[test]
fn leaving_the_page_cancels_the_choice() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp, vec2(1340., 950.));
    lab.app.go(Page::Contacts);
    lab.draw(vec![]);
    // The answer arrives in the same frame in which the page is left.
    assert!(!lab.app.model.open_contact(FAR));
    for command in std::mem::take(&mut lab.app.model.commands) {
        lab.app.submit(command);
    }
    lab.app.go(Page::Settings);
    lab.app.go(Page::Contacts);
    lab.draw(vec![]);
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Contacts);
    assert_ne!(lab.app.model.primary, Some(FAR));
}

// Finding, adding and removing people (OB-CONTACT-04).
const FOUND: PeerId = crate::contacts::lab::PERSON;
const ADD: &str = "Добавить в контакты";
const REMOVE: &str = "Удалить из контактов";

fn key(lab: &mut Lab, key: egui::Key) {
    let event = |pressed| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Default::default(),
    };
    lab.draw(vec![event(true)]);
    lab.draw(vec![event(false)]);
    lab.draw(vec![]);
}

fn texts(lab: &mut Lab) -> Vec<String> {
    lab.draw(vec![]);
    let out = lab.draw(vec![]);
    visible(&out)
}

fn has(texts: &[String], text: &str) -> bool {
    texts.iter().any(|found| found == text)
}

/// The page of the stand with the result for this name.
fn search(lab: &mut Lab, name: &str) {
    lab.app.go(Page::Contacts);
    lab.draw(vec![]);
    lab.app.model.contacts.query = zeroize::Zeroizing::new(name.into());
    lab.click(&format!(
        "Найти @{} в Telegram",
        name.trim_start_matches('@')
    ));
}

/// A double click is a mistake here, so let the time of one pass.
fn later(lab: &mut Lab) {
    for _ in 0..60 {
        lab.draw(vec![]);
    }
}

#[test]
fn a_found_person_opens_as_a_chat_and_joins_the_contacts() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp, vec2(1340., 950.));
    search(&mut lab, "@vera_test1");
    assert!(has(&texts(&mut lab), "Вера Найденова"));
    lab.click(ADD);
    let shown = texts(&mut lab);
    assert!(has(&shown, "Новый контакт") && has(&shown, "Вера"));
    later(&mut lab);
    lab.click("Добавить");
    assert_eq!(lab.app.model.notice.as_deref(), Some("Контакт добавлен."));
    // The stand remembers the change when the list is loaded again.
    lab.click("Обновить");
    assert!(lab.app.model.contacts.listed(FOUND).is_some());
    lab.click("Открыть чат");
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Chats);
    assert_eq!(lab.app.model.primary, Some(FOUND));
    assert_eq!(lab.app.model.dialog(FOUND).unwrap().title, "Вера Найденова");

    // The details of the open chat remove the same person.
    lab.app.settings.profile = true;
    lab.click(REMOVE);
    let shown = texts(&mut lab);
    assert!(has(&shown, "Удалить из контактов?"));
    later(&mut lab);
    lab.click("Удалить");
    let shown = texts(&mut lab);
    assert!(has(&shown, ADD) && !has(&shown, REMOVE));
    assert!(lab.app.model.contacts.listed(FOUND).is_none());
    // The chat stays open.
    assert_eq!(lab.app.model.primary, Some(FOUND));
    assert!(lab.app.model.dialog(FOUND).is_some());
}

#[test]
fn the_stand_answers_every_kind_of_name() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp, vec2(900., 700.));
    for (name, expected) in [
        ("@helper_bot", "@helper_bot · бот"),
        ("@test_group", "@test_group · группа"),
        ("@test_channel", "@test_channel · канал"),
        ("@nobody_here", "Имя пользователя @nobody_here не найдено."),
    ] {
        search(&mut lab, name);
        assert!(has(&texts(&mut lab), expected), "{name}");
    }
}

#[test]
fn escape_closes_only_the_window_over_a_page_or_a_chat() {
    // In the smaller one the details are a window themselves.
    for size in [vec2(1340., 950.), vec2(420., 480.)] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = lab(&temp, size);
        search(&mut lab, "@vera_test1");
        lab.click(ADD);
        assert!(has(&texts(&mut lab), "Новый контакт"));
        key(&mut lab, egui::Key::Escape);
        let shown = texts(&mut lab);
        assert!(!has(&shown, "Новый контакт") && has(&shown, "Контакты"));
        assert!(lab.app.page == Page::Contacts);

        lab.app.go(Page::Chats);
        lab.app.model.open(PeerId(6));
        lab.draw(vec![]);
        let narrow = size.x < 500.;
        lab.app.settings.profile = !narrow;
        let opener = egui::Id::unique("opener");
        lab.app.model.details = narrow.then_some((PeerId(6), opener));
        lab.click(ADD);
        let shown = texts(&mut lab);
        for text in ["Новый контакт", "Отмена", "Добавить"] {
            assert!(has(&shown, text), "{text} at {size:?}");
        }
        // The chat below must not take the text typed into the window.
        lab.draw(vec![Event::Text("Ю".into())]);
        assert!(texts(&mut lab).iter().any(|text| text.contains('Ю')));
        assert!(lab.app.model.composer(PeerId(6)).is_empty());
        key(&mut lab, egui::Key::Escape);
        let shown = texts(&mut lab);
        assert!(!has(&shown, "Новый контакт") && has(&shown, ADD));
        assert_eq!(lab.app.model.primary, Some(PeerId(6)));
        assert_eq!(lab.app.model.details.is_some(), narrow);
        // The button which opened the window has the focus again.
        key(&mut lab, egui::Key::Enter);
        assert!(has(&texts(&mut lab), "Новый контакт"));
        assert!(lab.app.model.contacts.listed(PeerId(6)).is_none());
    }
}

#[test]
fn the_window_keeps_its_buttons_at_a_large_scale() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp, vec2(420., 480.));
    lab.ctx.set_zoom_factor(1.3);
    search(&mut lab, "@vera_test1");
    lab.click(ADD);
    let shown = texts(&mut lab);
    for text in ["Новый контакт", "Отмена", "Добавить"] {
        assert!(has(&shown, text), "{text}");
    }
}

#[test]
fn a_confirmed_change_is_void_after_a_lock_a_switch_or_another_account() {
    use tg::people_search::Ask;
    for action in [AfterSave::Switch(2), AfterSave::Lock, AfterSave::Close] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = lab(&temp, vec2(900., 700.));
        fill(&mut lab, 3);
        let m = &mut lab.app.model;
        let id = egui::Id::unique("row");
        m.begin_removing(PeerId(2), id, id);
        m.confirm_contact();
        // The command still waits for the worker.
        let Some(command) = m.commands.pop() else {
            panic!("no removal")
        };
        let Command::Person {
            ask: Ask::Change { ticket, .. },
            ..
        } = &command
        else {
            panic!("no removal")
        };
        assert_eq!(ticket.strong_count(), 1);
        lab.app.pending = Some(AfterSave::ConfirmProfile);
        if matches!(action, AfterSave::Switch(_)) {
            lab.app.defer(action);
        } else {
            lab.app.request_protection(&lab.ctx, action);
        }
        assert_eq!(ticket.strong_count(), 0);
        assert!(lab.app.model.contacts.people.unsure());
        lab.app.pending = None;
    }
}

/// Those of the page, and the blurred previews in the memory. The sharp ones have
/// a limit of their own.
fn photographs(lab: &Lab, out: &egui::FullOutput) -> (usize, usize) {
    let textures = lab.ctx.tex_manager();
    let textures = textures.read();
    let photo = |name: &str| name.starts_with("photo");
    let drawn = out.shapes.iter().filter(|s| match &s.shape {
        Shape::Mesh(mesh) => textures
            .meta(mesh.texture_id)
            .is_some_and(|meta| photo(&meta.name)),
        _ => false,
    });
    let kept = textures
        .allocated()
        .filter(|(_, meta)| meta.name == "photo-preview");
    (drawn.count(), kept.count())
}

#[test]
fn photographs_of_contacts_stay_only_while_they_are_seen() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp, vec2(900., 700.));
    fill_from(&mut lab, 100_000, 300);
    lab.app.model.faces.clear();
    let face = |n: i64| {
        let peer = PeerId(100_000 + n);
        (peer, crate::model::fixture::face(peer))
    };
    let scope = lab.app.model.scope;
    let news = Telegram::Faces((0..300).map(face).collect());
    lab.app.model.ingest(scope, news);
    lab.draw(vec![]);
    let out = lab.draw(vec![]);
    let (drawn, kept) = photographs(&lab, &out);
    // The page lays out a few rows beyond its edges. All 300 would be 225.
    assert!(drawn > 4 && kept <= 3 * drawn, "{drawn} {kept}");
    lab.draw(vec![Event::PointerMoved(Pos2::new(450., 400.))]);
    for _ in 0..60 {
        lab.draw(vec![Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., -300.),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Trackpad,
            modifiers: Default::default(),
        }]);
    }
    for _ in 0..30 {
        lab.draw(vec![]);
    }
    let out = lab.draw(vec![]);
    let (drawn, kept) = photographs(&lab, &out);
    assert!(drawn > 4 && kept <= 3 * drawn, "{drawn} {kept}");

    // The mode for streamers covers them here as well.
    let everywhere = u32::from(crate::streamer::Streamer::default()) | 1 | 1 << 2;
    lab.app.settings.theme.streamer = everywhere.into();
    for _ in 0..3 {
        lab.draw(vec![]);
        lab.app.model.loads.ahead += Duration::from_secs(1);
    }
    let out = lab.draw(vec![]);
    assert_eq!(photographs(&lab, &out), (0, 0));
    let ctx = lab.ctx.clone();
    assert!(lab.app.model.loads.wanted(&ctx).is_empty());
}
