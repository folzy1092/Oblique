//! What the forms for a new group and a new channel have in common, on the
//! offline stand, and the size and the keyboard of the longer one.
use super::new_group::{click, focused, key, press, shows, stand, tab_to, wait};
use super::*;
use crate::model::{new_channel, new_group};
use egui::Key;
use tg::{ChannelCreation, ChannelRefusal, Event as Telegram, GroupCreation, PeerId};

const GROUP: &str = "Новая группа";
const CHANNEL: &str = "Новый канал";
const NAME: &str = "Название канала";
const TITLE: &str = "Прогулки у озера";
const ABOUT: &str = "Маршруты";
const FAR: PeerId = PeerId(900_001);

/// Opens the form. The keyboard is in the empty field for the title.
fn open(lab: &mut Lab, form: &str) {
    click(lab, form);
    if form == GROUP {
        click(lab, "Елена");
        click(lab, "Далее");
    }
}

/// Types and waits until the field has saved a point for undo.
fn write(lab: &mut Lab, text: &str) {
    lab.draw(vec![Event::Text(text.into())]);
    wait(lab, 2.);
    wait(lab, 2.);
}

fn title(lab: &Lab, form: &str) -> String {
    let m = &lab.app.model;
    let title = match form {
        GROUP => &m.new_group.title,
        _ => &m.new_channel.title,
    };
    title.to_string()
}

fn rest(lab: &mut Lab) {
    (0..15).for_each(|_| wait(lab, 0.1));
}

fn command(lab: &mut Lab, pressed: Key) {
    for pressed in key(pressed) {
        let Event::Key { key, pressed, .. } = pressed else {
            continue;
        };
        lab.draw(vec![Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }]);
    }
}

/// Sends the draft and takes the request before the stand answers it.
fn sent(lab: &mut Lab, form: &str) -> u64 {
    let m = &mut lab.app.model;
    if form == GROUP {
        m.create_group();
    } else {
        m.create_channel();
    }
    let request = match m.commands.pop() {
        Some(Command::CreateGroup { request, .. } | Command::CreateChannel { request, .. }) => {
            request
        }
        _ => panic!("no request"),
    };
    lab.draw(vec![]);
    request
}

fn declined(lab: &mut Lab, reason: ChannelRefusal) {
    let request = sent(lab, CHANNEL);
    let scope = lab.app.model.scope;
    let outcome = ChannelCreation::Declined(reason);
    let event = Telegram::ChannelCreation { request, outcome };
    lab.app.model.ingest(scope, event);
    rest(lab);
}

#[test]
fn a_contact_chosen_before_does_not_open_in_place_of_what_was_created() {
    for form in [GROUP, CHANNEL] {
        for way in ["Создать", "Отмена", "Назад"] {
            let temp = tempfile::tempdir().unwrap();
            let mut lab = stand(&temp, vec2(1340., 950.));
            let first = lab.app.model.primary;
            assert!(!lab.app.model.open_contact(FAR));
            let Some(Command::PeerDialog { request, .. }) = lab.app.model.commands.pop() else {
                panic!("no lookup")
            };
            lab.draw(vec![]);
            open(&mut lab, form);
            write(&mut lab, TITLE);
            // The chat of the contact arrives only now.
            let dialog = crate::contacts::lab::dialog(&lab.app.model, FAR);
            let scope = lab.app.model.scope;
            let event = Telegram::PeerDialog { request, dialog };
            lab.app.model.ingest(scope, event);
            lab.draw(vec![]);
            assert_eq!(title(&lab, form), TITLE);
            click(&mut lab, way);
            if form == GROUP && way == "Назад" {
                click(&mut lab, way);
            }
            lab.draw(vec![]);
            lab.draw(vec![]);
            let m = &lab.app.model;
            if way == "Создать" {
                assert!(lab.app.page == Page::Chats);
                assert_eq!(m.dialog(m.primary.unwrap()).unwrap().title, TITLE);
            } else {
                assert!(lab.app.page == Page::Contacts && m.primary == first);
            }
        }
    }
}

#[test]
fn undo_does_not_bring_a_dropped_or_used_title_back() {
    for form in [GROUP, CHANNEL] {
        for way in ["Отмена", "Создать"] {
            let temp = tempfile::tempdir().unwrap();
            let mut lab = stand(&temp, vec2(1340., 950.));
            open(&mut lab, form);
            write(&mut lab, TITLE);
            // Before that undo works as everywhere.
            command(&mut lab, Key::Z);
            assert_eq!(title(&lab, form), "");
            write(&mut lab, TITLE);
            click(&mut lab, way);
            lab.draw(vec![]);
            press(&mut lab, Key::Escape);
            lab.app.go(Page::Contacts);
            lab.draw(vec![]);
            open(&mut lab, form);
            assert_eq!(title(&lab, form), "", "{form} {way}");
            command(&mut lab, Key::Z);
            assert_eq!(title(&lab, form), "", "{form} {way}");
        }
    }
}

#[test]
fn dropped_texts_leave_the_memory_of_the_page() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(1340., 950.));
    let kept = |lab: &Lab, field: &str| {
        let id = egui::Id::unique(field);
        egui::TextEdit::load_state(&lab.ctx, id).is_some()
    };
    for (form, fields) in [
        (CHANNEL, &["new-channel-title", "new-channel-about"][..]),
        (GROUP, &["new-group-title"]),
    ] {
        open(&mut lab, form);
        write(&mut lab, TITLE);
        if form == CHANNEL {
            press(&mut lab, Key::Enter);
            write(&mut lab, ABOUT);
        }
        assert!(fields.iter().all(|field| kept(&lab, field)), "{form}");
        click(&mut lab, "Отмена");
        lab.draw(vec![]);
        assert!(!fields.iter().any(|field| kept(&lab, field)), "{form}");
    }
}

#[test]
fn cancel_does_not_answer_what_became_of_an_earlier_attempt() {
    for (form, warning) in [
        (GROUP, new_group::UNCERTAIN),
        (CHANNEL, new_channel::UNCERTAIN),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = stand(&temp, vec2(900., 700.));
        open(&mut lab, form);
        write(&mut lab, TITLE);
        let request = sent(&mut lab, form);
        let scope = lab.app.model.scope;
        let event = if form == GROUP {
            let outcome = GroupCreation::Unknown;
            Telegram::GroupCreation { request, outcome }
        } else {
            let outcome = ChannelCreation::Unknown;
            Telegram::ChannelCreation { request, outcome }
        };
        lab.app.model.ingest(scope, event);
        lab.draw(vec![]);
        click(&mut lab, "К списку чатов");
        for _ in 0..2 {
            lab.app.go(Page::Contacts);
            lab.draw(vec![]);
            click(&mut lab, form);
            assert!(shows(&mut lab, warning), "{form}");
            click(&mut lab, "Отмена");
        }
        assert!(lab.app.model.last_advice().unwrap().contains(warning));
    }
}

#[test]
fn enter_goes_on_only_with_a_title_and_types_nothing_while_it_is_held() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    lab.ctx.enable_accesskit();
    open(&mut lab, CHANNEL);
    press(&mut lab, Key::Enter);
    assert_eq!(focused(&mut lab).as_deref(), Some(NAME));
    assert!(shows(&mut lab, "Введите название канала."));
    write(&mut lab, TITLE);
    press(&mut lab, Key::Enter);
    write(&mut lab, ABOUT);
    // The cursor is inside of the description when the keyboard returns there.
    for _ in 0..4 {
        press(&mut lab, Key::ArrowLeft);
    }
    lab.app.model.new_channel.focus_title();
    lab.draw(vec![]);
    assert_eq!(focused(&mut lab).as_deref(), Some(NAME));
    let [down, up] = key(Key::Enter).try_into().unwrap();
    for _ in 0..10 {
        lab.draw(vec![down.clone()]);
    }
    lab.draw(vec![up]);
    assert_eq!(lab.app.model.new_channel.about.as_str(), ABOUT);
    // A new press is a new line.
    press(&mut lab, Key::Enter);
    assert_eq!(lab.app.model.new_channel.about.as_str(), "Марш\nруты");
}

#[test]
fn a_long_description_pushes_nothing_out_of_the_window() {
    let words = "Маршруты по выходным и встречи у озера. ".repeat(7);
    let words: String = words.chars().take(250).collect();
    let lines = "пункт\n".repeat(40);
    for (size, about) in [
        (vec2(280., 320.), &lines),
        (vec2(336., 384.), &words),
        (vec2(420., 480.), &lines),
        (vec2(900., 700.), &lines),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = stand(&temp, size);
        lab.ctx.enable_accesskit();
        open(&mut lab, CHANNEL);
        write(&mut lab, TITLE);
        press(&mut lab, Key::Enter);
        lab.draw(vec![Event::Paste(about.clone())]);
        rest(&mut lab);
        assert!(size.y < 400. || shows(&mut lab, "Создать"), "{size:?}");
        tab_to(&mut lab, "Создать");
        rest(&mut lab);
        assert!(shows(&mut lab, "Создать"), "{size:?}");
        // The field which has to change is in sight, with the reason if the
        // window has the smallest supported size or more.
        for (reason, field, text) in [
            (ChannelRefusal::Title, NAME, "не принял название"),
            (
                ChannelRefusal::About,
                "Описание (необязательно)",
                "не принял описание",
            ),
        ] {
            declined(&mut lab, reason);
            assert_eq!(focused(&mut lab).as_deref(), Some(field), "{size:?}");
            assert!(shows(&mut lab, field), "{size:?}");
            assert!(size.y < 350. || shows(&mut lab, text), "{size:?}");
        }
    }
}
