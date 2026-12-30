//! The real steps on the offline stand, without a worker or a network.
use super::*;
use crate::model::new_group::{Step, Trouble, UNCERTAIN};
use egui::{Key, Role};
use tg::{Event as Telegram, Failure, GroupCreation, PeerId};

const FAR: &str = "Анна Синтетическая";
const NAMELESS: &str = "Контакт без имени";
const TITLE: &str = "Поход на озеро";

/// The contact page of the stand with its five people.
fn stand(temp: &tempfile::TempDir, viewport: Vec2) -> Lab {
    let mut lab = Lab::new(crate::lab_dir(temp).unwrap().join("group"), true);
    lab.viewport = viewport;
    lab.app.model.notice = None;
    lab.app.go(Page::Contacts);
    lab.draw(vec![]);
    lab.draw(vec![]);
    lab
}

fn named(lab: &mut Lab, people: &[&str]) {
    lab.click("Новая группа");
    for person in people {
        lab.click(person);
    }
    lab.click("Далее");
    lab.draw(vec![Event::Text(TITLE.into())]);
}

/// Take the request before the stand answers it.
fn held(lab: &mut Lab) -> u64 {
    lab.app.model.create_group();
    let Some(Command::CreateGroup { request, .. }) = lab.app.model.commands.pop() else {
        panic!("no request")
    };
    lab.draw(vec![]);
    request
}

fn answer(lab: &mut Lab, request: u64, outcome: GroupCreation) {
    let scope = lab.app.model.scope;
    let event = Telegram::GroupCreation { request, outcome };
    lab.app.model.ingest(scope, event);
    lab.draw(vec![]);
    lab.draw(vec![]);
}

fn key(key: Key, repeat: bool) -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: repeat && pressed,
            modifiers: Default::default(),
        })
        .into()
}

fn press(lab: &mut Lab, pressed: Key) {
    lab.draw(key(pressed, false));
    lab.draw(vec![]);
}

/// Texts with their places which are really on the screen.
fn texts(lab: &mut Lab) -> Vec<(String, Rect)> {
    lab.draw(vec![]);
    let screen = Rect::from_min_size(Pos2::ZERO, lab.viewport);
    let out = lab.draw(vec![]);
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) => {
                let bounds = crate::text_layout_bounds(t);
                let clip = s.clip_rect.intersect(screen);
                (clip.top() <= bounds.top() && bounds.bottom() <= clip.bottom())
                    .then(|| (t.galley.text().to_owned(), bounds))
            }
            _ => None,
        })
        .collect()
}

fn shows(lab: &mut Lab, text: &str) -> bool {
    texts(lab).iter().any(|(found, _)| found.contains(text))
}

/// The name of the control with the keyboard focus, as a screen reader gets it.
fn focused(lab: &mut Lab) -> Option<String> {
    let update = lab.draw(vec![]).platform_output.accesskit_update.unwrap();
    let (_, node) = update.nodes.iter().find(|(id, _)| *id == update.focus)?;
    node.label().map(str::to_owned)
}

fn tab_to(lab: &mut Lab, label: &str) {
    for _ in 0..40 {
        if focused(lab).as_deref() == Some(label) {
            return;
        }
        press(lab, Key::Tab);
    }
    panic!("Tab does not reach {label}");
}

fn chosen(lab: &Lab) -> Vec<i64> {
    let people = lab.app.model.new_group.chosen().iter();
    people.map(|person| person.peer.0).collect()
}

#[test]
fn a_group_is_created_opened_and_reports_who_is_missing() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(1340., 950.));
    lab.click("Новая группа");
    lab.click(FAR);
    lab.click("Елена");
    assert!(shows(&mut lab, "Выбрано: 2 из 199"));
    lab.click("Елена");
    lab.click(NAMELESS);
    assert_eq!(chosen(&lab), [900_001, 900_002]);
    lab.click("Далее");
    assert!(shows(&mut lab, "Выбранные люди: 2"));
    lab.draw(vec![Event::Text(TITLE.into())]);
    lab.click("Создать");
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Chats);
    let m = &lab.app.model;
    let group = m.primary.unwrap();
    assert!(group.0 < 0 && m.dialog(group).unwrap().title == TITLE);
    assert!(m.timelines[&group].rows.is_empty());
    assert!(m.dialogs.iter().filter(|d| d.title == TITLE).count() == 1);
    for text in ["Добавлены не все", NAMELESS, "не отправлены"] {
        assert!(shows(&mut lab, text), "{text}");
    }
    // A click beside the window does not take the only list away.
    let corner = Pos2::new(3., 940.);
    for pressed in [true, false] {
        lab.draw(vec![
            Event::PointerMoved(corner),
            Event::PointerButton {
                pos: corner,
                pressed,
                button: PointerButton::Primary,
                modifiers: Default::default(),
            },
        ]);
    }
    assert!(shows(&mut lab, "Добавлены не все"));
    press(&mut lab, Key::Escape);
    assert!(!shows(&mut lab, "Добавлены не все"));
    // Escape has closed only the window, and the keyboard is in the new chat.
    assert_eq!(lab.app.model.primary, Some(group));
    let composer = crate::chat_keys::composer_id(lab.app.model.scope, group);
    assert!(lab.ctx.memory(|memory| memory.has_focus(composer)));
}

#[test]
fn the_keyboard_alone_is_enough_and_enter_in_the_name_sends_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    lab.ctx.enable_accesskit();
    tab_to(&mut lab, "Новая группа");
    press(&mut lab, Key::Enter);
    assert_eq!(focused(&mut lab).as_deref(), Some("Поиск по имени"));
    // Type, Enter, type the next one. A repeated Enter does not untick.
    for part in ["еле", "анна", "еле"] {
        lab.draw(vec![Event::Text(part.into())]);
        press(&mut lab, Key::Enter);
        assert!(lab.app.model.contacts.query.is_empty());
        assert_eq!(focused(&mut lab).as_deref(), Some("Поиск по имени"));
    }
    press(&mut lab, Key::Enter);
    assert_eq!(chosen(&lab), [2, 900_001]);
    // The people themselves are check boxes.
    tab_to(&mut lab, "Кирилл");
    press(&mut lab, Key::Space);
    assert_eq!(chosen(&lab), [2, 900_001, 4]);
    let nodes = lab.draw(vec![]).platform_output.accesskit_update.unwrap();
    let state = |name: &str| {
        let boxes = nodes.nodes.iter().map(|(_, node)| node);
        let node = boxes
            .into_iter()
            .find(|n| n.role() == Role::CheckBox && n.label() == Some(name));
        node.unwrap().toggled()
    };
    assert_eq!(state("Кирилл"), Some(egui::accesskit::Toggled::True));
    assert_eq!(state("Мария"), Some(egui::accesskit::Toggled::False));
    tab_to(&mut lab, "Далее");
    press(&mut lab, Key::Enter);
    assert_eq!(focused(&mut lab).as_deref(), Some("Название группы"));
    lab.draw(vec![Event::Text(TITLE.into())]);
    press(&mut lab, Key::Enter);
    assert!(
        lab.app.page == Page::Contacts && lab.app.model.dialogs.iter().all(|d| d.title != TITLE)
    );
    assert_eq!(focused(&mut lab).as_deref(), Some("Название группы"));
    tab_to(&mut lab, "Создать");
    press(&mut lab, Key::Enter);
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Chats);
    let m = &lab.app.model;
    assert_eq!(m.dialog(m.primary.unwrap()).unwrap().title, TITLE);
}

#[test]
fn escape_goes_one_step_back_and_cancel_starts_over() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    lab.ctx.enable_accesskit();
    named(&mut lab, &[FAR]);
    press(&mut lab, Key::Escape);
    assert_eq!(lab.app.model.new_group.step(), Step::People);
    assert_eq!(chosen(&lab), [900_001]);
    press(&mut lab, Key::Escape);
    assert!(lab.app.page == Page::Contacts);
    assert_eq!(lab.app.model.new_group.step(), Step::Closed);
    assert_eq!(focused(&mut lab).as_deref(), Some("Новая группа"));
    // The choice and the name wait behind the same button.
    press(&mut lab, Key::Enter);
    lab.click("Далее");
    assert_eq!(lab.app.model.new_group.title.as_str(), TITLE);
    lab.click("Отмена");
    assert!(lab.app.page == Page::Contacts && chosen(&lab).is_empty());
    assert!(lab.app.model.new_group.title.is_empty());
    press(&mut lab, Key::Escape);
    assert!(lab.app.page == Page::Chats);
}

#[test]
fn a_running_request_cannot_be_pressed_again() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    named(&mut lab, &[FAR]);
    let request = held(&mut lab);
    assert!(!shows(&mut lab, "Отмена") && !shows(&mut lab, "Создать"));
    lab.click("Создаём группу…");
    lab.click("Создаём группу…");
    lab.draw(vec![Event::Text("!".into())]);
    let m = &lab.app.model;
    assert!(m.new_group.busy() && m.new_group.title.as_str() == TITLE);
    assert!(m.dialogs.iter().all(|dialog| dialog.title != TITLE));
    // Escape leaves the page, but does not pretend to cancel the request.
    press(&mut lab, Key::Escape);
    assert!(lab.app.page == Page::Chats && lab.app.model.new_group.busy());
    let outcome = crate::model::fixture::group(request, TITLE, &[PeerId(900_001)]);
    let primary = lab.app.model.primary;
    answer(&mut lab, request, outcome);
    assert_eq!(lab.app.model.primary, primary);
    assert!(shows(&mut lab, "Группа создана. Она в списке чатов."));
}

#[test]
fn a_refusal_returns_to_the_button_and_a_held_key_does_not_repeat_it() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    lab.ctx.enable_accesskit();
    named(&mut lab, &[FAR]);
    let request = held(&mut lab);
    answer(&mut lab, request, GroupCreation::Refused(Failure::Denied));
    assert!(shows(
        &mut lab,
        "Группа не создана: Telegram отклонил запрос."
    ));
    assert!(shows(&mut lab, FAR));
    assert_eq!(focused(&mut lab).as_deref(), Some("Создать"));
    // The key which made the request is still down.
    let down = key(Key::Enter, true)[0].clone();
    lab.ctx
        .input_mut(|input| input.keys_down.insert(Key::Enter));
    for _ in 0..3 {
        lab.draw(vec![down.clone()]);
    }
    lab.draw(vec![key(Key::Enter, false)[1].clone()]);
    assert!(lab.app.page == Page::Contacts && !lab.app.model.new_group.busy());
    let refused = Trouble::Refused(Failure::Denied);
    assert_eq!(lab.app.model.new_group.trouble(), Some(refused));
    press(&mut lab, Key::Enter);
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Chats);
}

#[test]
fn an_unknown_result_leads_to_the_chat_list() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    lab.ctx.enable_accesskit();
    named(&mut lab, &[FAR]);
    let request = held(&mut lab);
    answer(&mut lab, request, GroupCreation::Unknown);
    assert!(shows(&mut lab, "Группа могла быть создана."));
    for button in ["Создать", "Назад", "Повторить"] {
        assert!(!texts(&mut lab).iter().any(|(text, _)| text == button));
    }
    assert_eq!(focused(&mut lab).as_deref(), Some("К списку чатов"));
    press(&mut lab, Key::Enter);
    assert!(lab.app.page == Page::Chats);
    lab.app.go(Page::Contacts);
    lab.click("Новая группа");
    assert!(shows(&mut lab, "Прошлая попытка не подтверждена."));
}

#[test]
fn a_lost_connection_keeps_the_advice_on_the_screen() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    named(&mut lab, &[FAR]);
    held(&mut lab);
    lab.app.worker_lost(&lab.ctx.clone(), Failure::Stopped);
    assert!(lab.app.page == Page::Login);
    assert!(shows(&mut lab, UNCERTAIN));
}

#[test]
fn locking_drops_the_draft_and_the_permission_before_the_profile_is_saved() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    named(&mut lab, &[FAR]);
    lab.app.model.create_group();
    let Some(Command::CreateGroup { ref ticket, .. }) = lab.app.model.commands.pop() else {
        panic!("no request")
    };
    assert_eq!(ticket.strong_count(), 1);
    let ctx = lab.ctx.clone();
    lab.app
        .request_protection_with(&ctx, AfterSave::Lock, |_, _, _| Ok(()));
    assert_eq!(ticket.strong_count(), 0);
    let group = &lab.app.model.new_group;
    assert!(group.chosen().is_empty() && group.title.is_empty());
}

#[test]
fn the_buttons_stay_in_sight_while_tab_walks_through_many_people() {
    for size in [vec2(420., 480.), vec2(900., 700.)] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = stand(&temp, size);
        lab.ctx.enable_accesskit();
        // Taken before App::submit answers it with the five fixture contacts.
        lab.app.model.request_contacts();
        let Some(Command::Contacts { request }) = lab.app.model.commands.pop() else {
            panic!("no contact request")
        };
        let contacts = (100..300)
            .map(|i| tg::Contact {
                peer: PeerId(i),
                name: format!("Имя {i}"),
            })
            .collect();
        let scope = lab.app.model.scope;
        let event = Telegram::Contacts { request, contacts };
        lab.app.model.ingest(scope, event);
        lab.click("Новая группа");
        for name in ["Имя 100", "Имя 130"] {
            tab_to(&mut lab, name);
        }
        press(&mut lab, Key::Space);
        assert_eq!(chosen(&lab), [130]);
        let before = texts(&mut lab);
        let place = |texts: &[(String, Rect)], label: &str| {
            let found = texts.iter().find(|(text, _)| text == label);
            found.unwrap_or_else(|| panic!("{label} at {size:?}")).1
        };
        for label in ["Далее", "Отмена", "Имя 130"] {
            place(&before, label);
        }
        // Only the list scrolls. The page around it has nothing to hide.
        let heading = place(&before, "Новая группа");
        lab.draw(vec![Event::PointerMoved(heading.center())]);
        for _ in 0..10 {
            lab.draw(vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., -50.),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Trackpad,
                modifiers: Default::default(),
            }]);
        }
        let after = texts(&mut lab);
        assert_eq!(place(&after, "Новая группа"), heading, "at {size:?}");
    }
}

#[test]
fn every_step_fits_small_windows_and_large_scales() {
    let temp = tempfile::tempdir().unwrap();
    // The smallest window, the same window at 125 %, and larger ones.
    for size in [
        vec2(420., 480.),
        vec2(336., 384.),
        vec2(900., 700.),
        vec2(2560., 1440.),
    ] {
        let mut lab = stand(&temp, vec2(900., 700.));
        named(&mut lab, &[FAR, NAMELESS]);
        lab.viewport = size;
        let check = |lab: &mut Lab, labels: &[&str]| {
            lab.draw(vec![]);
            let texts = texts(lab);
            for label in labels {
                let place = texts.iter().find(|(text, _)| text == label);
                let (_, place) = place.unwrap_or_else(|| panic!("{label} at {size:?}"));
                let inside = place.left() >= 0. && place.right() <= size.x;
                assert!(inside, "{label} at {size:?}: {place:?}");
            }
        };
        check(&mut lab, &["Создать", "Назад", "Отмена", TITLE, FAR]);
        let request = held(&mut lab);
        check(&mut lab, &["Создаём группу…", "К списку чатов", FAR]);
        answer(&mut lab, request, GroupCreation::Refused(Failure::Busy));
        lab.click("Назад");
        check(&mut lab, &["Далее", "Назад", "Отмена", FAR]);
        lab.click("Далее");
        let request = held(&mut lab);
        answer(&mut lab, request, GroupCreation::Unknown);
        check(&mut lab, &["Новая группа"]);
        // Its explanation is long, so the button may need scrolling to.
        press(&mut lab, Key::Enter);
        assert!(lab.app.page == Page::Chats);
        lab.app.go(Page::Contacts);
        let outcome = crate::model::fixture::group(9, TITLE, &[PeerId(900_002)]);
        lab.app.model.new_group();
        lab.app.model.new_group.ask_name();
        let request = held(&mut lab);
        answer(&mut lab, request, outcome);
        check(&mut lab, &["Добавлены не все", NAMELESS, "Понятно"]);
    }
}
