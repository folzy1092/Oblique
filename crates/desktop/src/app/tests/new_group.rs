//! The real steps on the offline stand, without a worker or a network.
use super::*;
use crate::model::new_group::{PARTLY, Step, Trouble, UNCERTAIN, WAIT, explain};
use egui::{Key, Role};
use tg::{Event as Telegram, Failure, GroupCreation, PeerId};

const FAR: &str = "Анна Синтетическая";
const NAMELESS: &str = "Контакт без имени";
const TITLE: &str = "Поход на озеро";

/// The contact page of the stand with its five people.
pub(super) fn stand(temp: &tempfile::TempDir, viewport: Vec2) -> Lab {
    let mut lab = Lab::new(crate::lab_dir(temp).unwrap().join("group"), true);
    lab.viewport = viewport;
    lab.app.model.notice = None;
    lab.app.go(Page::Contacts);
    lab.draw(vec![]);
    lab.draw(vec![]);
    lab
}

/// The next frame comes after this many seconds.
pub(super) fn wait(lab: &mut Lab, seconds: f64) {
    let time = lab.ctx.input(|i| i.time) + seconds;
    lab.draw_input(RawInput {
        time: Some(time),
        ..Default::default()
    });
}

/// A deliberate click, some time after its button has appeared.
pub(super) fn click(lab: &mut Lab, label: &str) {
    wait(lab, 0.6);
    lab.click(label);
}

fn named(lab: &mut Lab, people: &[&str]) {
    click(lab, "Новая группа");
    for person in people {
        click(lab, person);
    }
    click(lab, "Далее");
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

/// Down and up. Whether a press repeats is up to egui: it does while the key
/// is still down from an earlier one.
pub(super) fn key(key: Key) -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Default::default(),
        })
        .into()
}

/// A deliberate press, some time after its button has appeared.
pub(super) fn press(lab: &mut Lab, pressed: Key) {
    wait(lab, 0.6);
    lab.draw(key(pressed));
    lab.draw(vec![]);
}

/// Texts with their places which are really on the screen.
pub(super) fn texts(lab: &mut Lab) -> Vec<(String, Rect)> {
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

pub(super) fn shows(lab: &mut Lab, text: &str) -> bool {
    texts(lab).iter().any(|(found, _)| found.contains(text))
}

/// The name of the control with the keyboard focus, as a screen reader gets it.
pub(super) fn focused(lab: &mut Lab) -> Option<String> {
    let update = lab.draw(vec![]).platform_output.accesskit_update.unwrap();
    let (_, node) = update.nodes.iter().find(|(id, _)| *id == update.focus)?;
    node.label().map(str::to_owned)
}

pub(super) fn tab_to(lab: &mut Lab, label: &str) {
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
    click(&mut lab, "Новая группа");
    click(&mut lab, FAR);
    click(&mut lab, "Елена");
    assert!(shows(&mut lab, "Выбрано: 2 из 199"));
    click(&mut lab, "Елена");
    click(&mut lab, NAMELESS);
    assert_eq!(chosen(&lab), [900_001, 900_002]);
    click(&mut lab, "Далее");
    assert!(shows(&mut lab, "Выбранные люди: 2"));
    lab.draw(vec![Event::Text(TITLE.into())]);
    click(&mut lab, "Создать");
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
    click(&mut lab, "Далее");
    assert_eq!(lab.app.model.new_group.title.as_str(), TITLE);
    click(&mut lab, "Отмена");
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
    click(&mut lab, "Создаём группу…");
    click(&mut lab, "Создаём группу…");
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
    // The key which has made the request is still down.
    lab.draw(vec![key(Key::Enter)[0].clone()]);
    let request = held(&mut lab);
    answer(&mut lab, request, GroupCreation::Refused(Failure::Denied));
    assert!(shows(
        &mut lab,
        "Группа не создана. Telegram отклонил запрос."
    ));
    assert!(shows(&mut lab, FAR));
    assert_eq!(focused(&mut lab).as_deref(), Some("Создать"));
    // Far beyond the time in which the button ignores a press.
    let events = key(Key::Enter);
    for _ in 0..3 {
        lab.draw(vec![events[0].clone()]);
        wait(&mut lab, 0.6);
    }
    lab.draw(vec![events[1].clone()]);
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
    click(&mut lab, "Новая группа");
    assert!(shows(&mut lab, UNCERTAIN));
    // The list alone would not show the group.
    assert!(UNCERTAIN.contains("Переподключитесь"));
}

fn groups(lab: &Lab) -> usize {
    let dialogs = lab.app.model.dialogs.iter();
    dialogs.filter(|dialog| dialog.title == TITLE).count()
}

pub(super) fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Default::default(),
    }
}

/// The people step with a choice and a name from before.
fn revised(size: Vec2, unknown: bool) -> (tempfile::TempDir, Lab) {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    named(&mut lab, &[FAR]);
    if unknown {
        let request = held(&mut lab);
        answer(&mut lab, request, GroupCreation::Unknown);
        click(&mut lab, "К списку чатов");
        lab.app.go(Page::Contacts);
        click(&mut lab, "Новая группа");
    } else {
        press(&mut lab, Key::Escape);
    }
    assert_eq!(lab.app.model.new_group.step(), Step::People);
    lab.viewport = size;
    wait(&mut lab, 0.6);
    (temp, lab)
}

#[test]
fn a_second_click_at_the_same_place_creates_nothing() {
    let sizes = [
        vec2(1340., 950.),
        vec2(900., 700.),
        vec2(420., 480.),
        vec2(336., 384.),
    ];
    // The seconds between the clicks, and how long the second one is held.
    let clicks = [(0., 0.), (0.2, 0.), (0.4, 0.), (0.4, 0.6)];
    for (size, unknown) in sizes.into_iter().zip([false, true].into_iter().cycle()) {
        for (pause, hold) in clicks {
            let (_temp, mut lab) = revised(size, unknown);
            let next = texts(&mut lab);
            let next = next.iter().find(|(text, _)| text == "Далее").unwrap();
            let pos = next.1.center();
            lab.draw(vec![Event::PointerMoved(pos), button(pos, true)]);
            lab.draw(vec![button(pos, false)]);
            lab.draw(vec![]);
            assert_eq!(lab.app.model.new_group.step(), Step::Name);
            // The next step has its button exactly here, so only time helps.
            let create = texts(&mut lab);
            let create = create.iter().find(|(text, _)| text == "Создать");
            assert!(create.unwrap().1.contains(pos), "{size:?}");
            wait(&mut lab, pause);
            lab.draw(vec![button(pos, true)]);
            wait(&mut lab, hold);
            lab.draw(vec![button(pos, false)]);
            for _ in 0..3 {
                lab.draw(vec![]);
            }
            let created = groups(&lab);
            assert_eq!(created, 0, "{size:?} {pause} {hold}");
            assert_eq!(lab.app.model.new_group.step(), Step::Name);
            // The very same place works for a click of its own.
            wait(&mut lab, 0.6);
            lab.draw(vec![button(pos, true)]);
            lab.draw(vec![button(pos, false)]);
            lab.draw(vec![]);
            assert_eq!(groups(&lab), 1, "{size:?}");
        }
    }
}

#[test]
fn double_and_triple_clicks_are_not_presses_even_of_an_old_button() {
    for clicks in [2, 3] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = stand(&temp, vec2(900., 700.));
        click(&mut lab, "Новая группа");
        click(&mut lab, FAR);
        click(&mut lab, "Далее");
        wait(&mut lab, 0.6);
        let place = texts(&mut lab);
        let place = place.iter().find(|(text, _)| text == "Создать").unwrap();
        // Also inside the button after the reminder has pushed it down.
        let pos = place.1.center() + vec2(0., 11.);
        lab.draw(vec![Event::PointerMoved(pos)]);
        for count in 1..=clicks {
            lab.draw(vec![button(pos, true)]);
            lab.draw(vec![button(pos, false)]);
            if count == 1 {
                let trouble = lab.app.model.new_group.trouble();
                assert_eq!(trouble, Some(Trouble::NoName));
                lab.app.model.new_group.title.push_str(TITLE);
                lab.draw(vec![]);
            }
            assert_eq!(groups(&lab), 0, "{count} of {clicks}");
        }
        wait(&mut lab, 0.6);
        lab.draw(vec![button(pos, true)]);
        lab.draw(vec![button(pos, false)]);
        lab.draw(vec![]);
        assert_eq!(groups(&lab), 1);
    }
}

#[test]
fn a_second_press_does_not_answer_a_refusal_that_nobody_has_read() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    lab.ctx.enable_accesskit();
    named(&mut lab, &[FAR]);
    wait(&mut lab, 0.6);
    let request = held(&mut lab);
    // The answer takes its time, but nobody has read it yet either way.
    wait(&mut lab, 0.6);
    answer(&mut lab, request, GroupCreation::Refused(Failure::Busy));
    assert_eq!(focused(&mut lab).as_deref(), Some("Создать"));
    for _ in 0..2 {
        lab.draw(key(Key::Enter));
        lab.draw(vec![]);
    }
    assert!(groups(&lab) == 0 && lab.app.page == Page::Contacts);
    press(&mut lab, Key::Enter);
    assert_eq!(groups(&lab), 1);
}

#[test]
fn a_press_aimed_at_an_older_choice_sends_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    named(&mut lab, &[FAR, "Елена", "Мария"]);
    let refresh = |lab: &mut Lab, people: &[(i64, &str)]| {
        lab.app.model.request_contacts();
        let Some(Command::Contacts { request }) = lab.app.model.commands.pop() else {
            panic!("no contact request")
        };
        let contacts = people.iter().map(|&(peer, name)| tg::Contact {
            peer: PeerId(peer),
            name: name.into(),
        });
        let contacts = contacts.collect();
        let scope = lab.app.model.scope;
        let event = Telegram::Contacts { request, contacts };
        lab.app.model.ingest(scope, event);
    };
    // The first change has already moved the button below its explanation.
    refresh(&mut lab, &[(900_001, FAR), (2, "Елена")]);
    assert_eq!(chosen(&lab), [900_001, 2]);
    wait(&mut lab, 0.6);
    let place = texts(&mut lab);
    let place = place.iter().find(|(text, _)| text == "Создать").unwrap();
    let pos = place.1.center();
    lab.draw(vec![Event::PointerMoved(pos), button(pos, true)]);
    // The next list arrives between two frames of the same click.
    refresh(&mut lab, &[(2, "Елена")]);
    lab.draw(vec![button(pos, false)]);
    lab.draw(vec![]);
    assert!(groups(&lab) == 0 && lab.app.page == Page::Contacts);
    assert_eq!(chosen(&lab), [2]);
    assert!(shows(&mut lab, "Больше нет в контактах и в выборе: 2."));
    // Now the smaller choice has been on the screen.
    click(&mut lab, "Создать");
    assert_eq!(groups(&lab), 1);
}

#[test]
fn people_who_cannot_be_addressed_are_marked_on_the_screen() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    lab.ctx.enable_accesskit();
    named(&mut lab, &[FAR, "Елена"]);
    assert!(shows(&mut lab, "Таймер автоудаления"));
    let request = held(&mut lab);
    assert!(!texts(&mut lab).iter().any(|(text, _)| text == "!"));
    let people = vec![PeerId(900_001)];
    answer(&mut lab, request, GroupCreation::Unreachable(people));
    assert!(shows(
        &mut lab,
        "К отмеченным людям сейчас нельзя обратиться"
    ));
    let texts = texts(&mut lab);
    let line = |label: &str| {
        let mut found = texts.iter().filter(|(text, _)| text == label);
        let place = found.next().unwrap().1;
        assert!(found.next().is_none(), "{label}");
        place.center().y
    };
    assert!((line("!") - line(FAR)).abs() < 3.);
    assert!((line("!") - line("Елена")).abs() > 20.);
    let nodes = lab.draw(vec![]).platform_output.accesskit_update.unwrap();
    let nodes = nodes.nodes.iter().filter_map(|(_, node)| node.value());
    let marked: Vec<_> = nodes.filter(|l| l.contains("недоступен")).collect();
    assert_eq!(marked, [format!("{FAR}. Сейчас недоступен")]);
}

fn reports(lab: &mut Lab) -> bool {
    shows(lab, "Добавлены не все")
}

#[test]
fn a_report_waits_for_another_window_and_then_takes_the_keyboard() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    lab.ctx.enable_accesskit();
    named(&mut lab, &[NAMELESS]);
    let request = held(&mut lab);
    click(&mut lab, "К списку чатов");
    let m = &mut lab.app.model;
    m.open(PeerId(1));
    let id = m.timelines[&PeerId(1)].rows[1].id;
    crate::chats::deletion::ask(m, PeerId(1), id);
    assert!(m.deletion.is_some());
    lab.draw(vec![]);
    let outcome = crate::model::fixture::group(request, TITLE, &[PeerId(900_002)]);
    answer(&mut lab, request, outcome);
    // Neither the screen nor a key press is taken from the open question.
    assert!(lab.app.model.new_group.report().is_some());
    assert!(!reports(&mut lab) && shows(&mut lab, "Удалить сообщение?"));
    press(&mut lab, Key::Escape);
    assert!(lab.app.model.deletion.is_none());
    lab.draw(vec![]);
    assert!(reports(&mut lab) && shows(&mut lab, &format!("Группа «{TITLE}» создана")));
    assert_eq!(focused(&mut lab).as_deref(), Some("Понятно"));
    press(&mut lab, Key::Enter);
    assert!(!reports(&mut lab) && lab.app.model.new_group.report().is_none());
}

#[test]
fn reports_about_two_groups_are_read_one_after_another() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    lab.ctx.enable_accesskit();
    for title in ["Первая", "Вторая"] {
        let m = &mut lab.app.model;
        m.new_group();
        m.new_group.toggle(PeerId(900_002), "");
        m.new_group.ask_name();
        m.new_group.title.push_str(title);
        let request = held(&mut lab);
        lab.app.model.leave_group();
        let outcome = crate::model::fixture::group(request, title, &[PeerId(900_002)]);
        answer(&mut lab, request, outcome);
    }
    lab.app.go(Page::Chats);
    lab.draw(vec![]);
    for title in ["Первая", "Вторая"] {
        assert!(shows(&mut lab, &format!("Группа «{title}» создана")));
        assert_eq!(focused(&mut lab).as_deref(), Some("Понятно"));
        // A click meant for something else does not take the list away.
        lab.draw(key(Key::Enter));
        assert!(shows(&mut lab, &format!("Группа «{title}» создана")));
        press(&mut lab, Key::Enter);
        lab.draw(vec![]);
    }
    assert!(!reports(&mut lab));
}

/// A real profile with several places. Nothing connects to a network.
fn profile(temp: &tempfile::TempDir) -> (Lab, u64, std::sync::Weak<()>) {
    let root = crate::lab_dir(temp).unwrap().join("group");
    let mut lab = slot_lab(&root, true);
    let store = &lab.app.local.as_ref().unwrap().store;
    let owner = oblique_store::Record::Owner(1);
    store.write(owner, &1i64.to_le_bytes()).unwrap();
    let m = &mut lab.app.model;
    crate::model::fixture::load(m, 3, 4);
    let contacts = crate::model::fixture::contacts(m);
    m.request_contacts();
    let Some(Command::Contacts { request }) = m.commands.pop() else {
        panic!("no contact request")
    };
    m.ingest(m.scope, Telegram::Contacts { request, contacts });
    m.new_group();
    m.new_group.toggle(PeerId(900_001), FAR);
    m.new_group.ask_name();
    m.new_group.title.push_str(TITLE);
    m.create_group();
    let Some(Command::CreateGroup {
        request,
        ref ticket,
        ..
    }) = m.commands.pop()
    else {
        panic!("no request")
    };
    let ticket = ticket.clone();
    assert_eq!(ticket.strong_count(), 1);
    (lab, request, ticket)
}

fn arrives(lab: &mut Lab, request: u64, outcome: GroupCreation) {
    let scope = lab.app.model.scope;
    let event = Telegram::GroupCreation { request, outcome };
    lab.app.model.ingest(scope, event);
}

fn notice(lab: &Lab) -> &str {
    lab.app.model.notice.as_deref().unwrap_or_default()
}

#[test]
fn another_account_waits_for_the_answer_and_stops_what_has_not_left() {
    for action in [AfterSave::Switch(7), AfterSave::Add(8)] {
        let temp = tempfile::tempdir().unwrap();
        let (mut lab, request, ticket) = profile(&temp);
        // Saving the profile alone is not a reason to stop anything.
        lab.app.defer(AfterSave::ConfirmProfile);
        wait_for_slot(&mut lab);
        assert_eq!(ticket.strong_count(), 1);
        lab.app.defer(action);
        assert_eq!(ticket.strong_count(), 0);
        assert!(lab.app.pending.is_none() && lab.app.job.is_none());
        assert_eq!((lab.app.settings.active, notice(&lab)), (1, WAIT));
        // The answer is unknown. Now the account may change.
        arrives(&mut lab, request, GroupCreation::Unknown);
        assert_eq!(notice(&lab), "");
        lab.app.defer(action);
        assert_eq!(lab.app.pending, Some(action));
        wait_for_slot(&mut lab);
        assert_ne!(lab.app.settings.active, 1);
        // The question belongs to the first account and waits there.
        assert_eq!(notice(&lab), "");
        assert!(!lab.app.model.new_group.unsure());
        lab.app.switch(&lab.ctx.clone(), 1);
        wait_for_slot(&mut lab);
        assert_eq!((lab.app.settings.active, notice(&lab)), (1, UNCERTAIN));
        assert!(lab.app.model.error);
        lab.app.local.take().unwrap().finish();
    }
}

#[test]
fn a_lock_hands_the_result_over_to_the_unlocked_profile() {
    let pass = "synthetic-local-pass";
    for (outcome, told) in [(None, UNCERTAIN), (Some(PeerId(900_002)), PARTLY)] {
        let temp = tempfile::tempdir().unwrap();
        let (mut lab, request, ticket) = profile(&temp);
        lab.app.lock(&lab.ctx.clone());
        assert_eq!(ticket.strong_count(), 0);
        if let Some(person) = outcome {
            // It had left before the lock, and the answer is still read.
            let outcome = crate::model::fixture::group(request, TITLE, &[person]);
            arrives(&mut lab, request, outcome);
        }
        wait_for_slot(&mut lab);
        assert!(lab.app.page == Page::Unlock && lab.app.local.is_none());
        // A locked profile tells nothing.
        assert_eq!(notice(&lab), "");
        let root = lab.app.startup.root.clone();
        let settings = lab.app.settings.clone();
        let wake = lab.ctx.clone();
        let (local, settings) =
            Local::unlock(&root, Zeroizing::new(pass.into()), false, settings, wake).unwrap();
        lab.app.local = Some(local);
        lab.app.settings = settings;
        lab.app.activate(lab.app.settings.active);
        wait_for_slot(&mut lab);
        assert_eq!(notice(&lab), told);
        // A group which exists is no reason to worry.
        assert_eq!(lab.app.model.error, told == UNCERTAIN);
        // It is told once.
        assert!(lab.app.advice.is_empty());
        lab.app.local.take().unwrap().finish();
    }
}

#[test]
fn signing_out_revokes_the_permission_and_says_what_is_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, _, ticket) = profile(&temp);
    // The worker is idle and never told to connect.
    network::attach_idle_worker(&mut lab);
    lab.app.go(Page::SignOut);
    lab.draw(vec![]);
    click(&mut lab, "Завершить этот сеанс");
    assert_eq!(ticket.strong_count(), 0);
    let m = &lab.app.model;
    assert!(m.new_group.chosen().is_empty() && m.new_group.title.is_empty());
    assert!(notice(&lab).contains(UNCERTAIN));
    lab.app.client.take().unwrap().shutdown().unwrap();
    lab.app.local.take().unwrap().finish();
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
        click(&mut lab, "Новая группа");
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
        click(&mut lab, "Назад");
        check(&mut lab, &["Далее", "Назад", "Отмена", FAR]);
        click(&mut lab, "Далее");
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
        // The longest reason together with the warning about the last attempt,
        // which also stands above the page. The page starts at its top again.
        lab.ctx.data_mut(|data| data.clear());
        lab.app.model.notice = Some(UNCERTAIN.into());
        let request = held(&mut lab);
        let denied = Failure::Denied;
        answer(&mut lab, request, GroupCreation::Refused(denied));
        let reason = explain(Trouble::Refused(denied));
        // The page scrolls to the button smoothly.
        (0..8).for_each(|_| wait(&mut lab, 0.1));
        check(&mut lab, &["Создать", &reason]);
        let request = held(&mut lab);
        answer(&mut lab, request, outcome);
        check(&mut lab, &["Добавлены не все", NAMELESS, "Понятно"]);
    }
}

#[test]
fn streamer_mode_hides_the_people_in_every_step_and_in_the_report() {
    use crate::streamer::{EVERYWHERE, MODE};
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(1340., 950.));
    named(&mut lab, &[FAR, NAMELESS]);
    lab.app.settings.theme.streamer = Default::default();
    lab.app.settings.theme.streamer.set(MODE | EVERYWHERE, true);
    lab.ctx.enable_accesskit();
    let hidden = |lab: &mut Lab| {
        lab.draw(vec![]);
        let out = lab.draw(vec![]);
        let update = out.platform_output.accesskit_update.unwrap();
        let spoken = update.nodes.iter().flat_map(|(_, node)| {
            let texts = [node.label(), node.value(), node.description()];
            texts.map(|text| text.unwrap_or_default().to_owned())
        });
        let drawn = out.shapes.iter().filter_map(|s| match &s.shape {
            Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        });
        let all: Vec<_> = spoken.chain(drawn).collect();
        assert!(all.iter().any(|text| text.contains("•••")));
        // The letter of a picture would be the whole text.
        !all.iter()
            .any(|text| text.contains("Анна") || text.contains(NAMELESS) || text == "А")
    };
    assert!(hidden(&mut lab), "names of the chosen people");
    click(&mut lab, "Назад");
    assert!(hidden(&mut lab), "names in the list");
    click(&mut lab, "Далее");
    click(&mut lab, "Создать");
    assert!(shows(&mut lab, "Добавлены не все"));
    assert!(hidden(&mut lab), "names in the report");
    assert!(!shows(&mut lab, TITLE));
}

#[test]
fn a_removed_contact_leaves_the_choice_at_once() {
    use tg::{contact_edit::Outcome, people_search::Answer};
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(1340., 950.));
    named(&mut lab, &[FAR, "Елена"]);
    let before = chosen(&lab);
    assert_eq!(before.len(), 2);
    let m = &mut lab.app.model;
    let gone = PeerId(before[0]);
    let opener = egui::Id::unique("opener");
    m.begin_removing(gone, opener, opener);
    m.confirm_contact();
    let Some(Command::Person { request, .. }) = m.commands.pop() else {
        panic!("no removal")
    };
    let contact = tg::Contact {
        peer: gone,
        name: FAR.into(),
    };
    let result = Ok(Answer::Changed(Outcome::Done(contact)));
    m.ingest(m.scope, Telegram::Person { request, result });
    lab.draw(vec![]);
    assert_eq!(chosen(&lab), before[1..]);
    assert!(shows(&mut lab, "Больше нет в контактах и в выборе: 1."));
}

/// The window was busy, and egui gives the click to the place where the pointer
/// has gone in the meantime.
#[test]
fn a_click_on_cancel_creates_no_group() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(1340., 950.));
    named(&mut lab, &[FAR]);
    let made = |lab: &Lab| lab.app.model.dialogs.iter().any(|d| d.title == TITLE);
    super::chat_removal::drift(&mut lab, "Отмена", "Создать");
    lab.draw(vec![]);
    assert!(!made(&lab));
    click(&mut lab, "Создать");
    lab.draw(vec![]);
    assert!(made(&lab));
}
