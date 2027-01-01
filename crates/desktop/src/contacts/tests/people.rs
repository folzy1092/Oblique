// SPDX-License-Identifier: GPL-3.0-or-later
//! The drawn search, windows and buttons. Synthetic people only.
use super::*;
use oblique_telegram::Contact;
use oblique_telegram::contact_edit::{Card, Change, Outcome, Standing};
use oblique_telegram::people_search::{Answer, Ask, Found, FoundKind};

const VERA: PeerId = PeerId(700_001);
const FIND: &str = "Найти @vera_test1 в Telegram";

fn found(kind: FoundKind) -> Found {
    Found {
        peer: VERA,
        kind,
        name: "Вера Тест".into(),
        username: "vera_test1".into(),
    }
}

fn card() -> Card {
    Card {
        peer: VERA,
        standing: Standing::Stranger,
        first: "Вера".into(),
        last: "Тест".into(),
        asks_phone: true,
    }
}

impl Page {
    /// The page with the five fixture contacts.
    fn listed() -> Self {
        let mut page = Self::new();
        page.frame(vec![]);
        page.answer();
        page.frame(vec![]);
        page
    }

    fn texts(&mut self) -> Vec<(String, Pos2)> {
        self.frame(vec![]);
        self.frame(vec![]).0
    }

    /// Reads the page first, as a person does.
    fn press(&mut self, text: &str) -> Option<Choice> {
        self.later();
        let texts = self.texts();
        self.click(at(&texts, text))
    }

    fn key(&mut self, key: Key) -> Option<Choice> {
        let event = |pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let choice = self.frame(vec![event(true)]).1;
        self.frame(vec![event(false)]);
        self.frame(vec![]);
        choice
    }

    fn type_name(&mut self, text: &str) {
        let field = self.field();
        self.ctx.memory_mut(|memory| memory.request_focus(field));
        self.frame(vec![]);
        self.frame(vec![Event::Text(text.into())]);
    }

    /// Longer than a double click takes.
    fn later(&mut self) {
        for _ in 0..60 {
            self.frame(vec![]);
        }
    }

    fn field(&self) -> egui::Id {
        egui::Id::unique(("contact-search", self.m.scope))
    }

    fn row(&self, peer: PeerId) -> egui::Id {
        egui::Id::unique(("contact", self.m.scope, peer))
    }

    fn focused(&self) -> Option<egui::Id> {
        self.ctx.memory(|memory| memory.focused())
    }

    fn reply(&mut self, answer: Result<Answer, Failure>) -> Command {
        assert_eq!(self.m.commands.len(), 1, "expected one request");
        let command = self.m.commands.pop().unwrap();
        let Command::Person { request, .. } = command else {
            panic!("expected a request about a person");
        };
        let event = Telegram::Person {
            request,
            result: answer,
        };
        self.m.ingest(self.m.scope, event);
        command
    }

    fn find(&mut self, answer: Result<Answer, Failure>) {
        self.type_name("@vera_test1");
        self.press(FIND);
        self.reply(answer);
    }

    /// The form of a found person, waiting for the user.
    fn form() -> Self {
        let mut page = Self::listed();
        page.find(Ok(Answer::Found(Some(found(FoundKind::Person)))));
        page.press(ADD);
        let texts = page.texts();
        assert!(has(&texts, "Загружаем сведения…"));
        page.reply(Ok(Answer::Card(card())));
        page.frame(vec![]);
        page.frame(vec![]);
        page
    }

    /// Names, roles and states which a screen reader gets.
    fn nodes(&mut self) -> Vec<egui::accesskit::Node> {
        self.ctx.enable_accesskit();
        self.frame(vec![]);
        let out = self.output(vec![]).0;
        let update = out.platform_output.accesskit_update.unwrap();
        update.nodes.into_iter().map(|(_, node)| node).collect()
    }
}

fn shown(texts: &[(String, Pos2)], part: &str) -> bool {
    texts.iter().any(|(text, _)| text.contains(part))
}

#[test]
fn the_search_waits_for_its_button_and_names_what_was_found() {
    let mut page = Page::listed();
    page.type_name("@vera_test1");
    let texts = page.texts();
    assert!(has(&texts, FIND));
    page.key(Key::Enter);
    assert!(page.m.commands.is_empty(), "typing and Enter ask nothing");
    page.press(FIND);
    let texts = page.texts();
    assert!(has(&texts, "Ищем @vera_test1…") && !has(&texts, FIND));
    page.reply(Ok(Answer::Found(Some(found(FoundKind::Person)))));
    let texts = page.texts();
    assert!(has(&texts, "Вера Тест") && has(&texts, "@vera_test1 · человек"));
    assert!(has(&texts, ADD));
    let choice = page.press("Открыть чат");
    assert!(matches!(choice, Some(Choice::Open(VERA))));
}

#[test]
fn each_kind_offers_only_what_really_works() {
    for (kind, label, open, add) in [
        (FoundKind::Person, "человек", true, true),
        (FoundKind::Bot, "бот", true, false),
        (FoundKind::Group, "группа", false, false),
        (FoundKind::Channel, "канал", false, false),
        (FoundKind::Own, "это вы", false, false),
    ] {
        let mut page = Page::listed();
        page.find(Ok(Answer::Found(Some(found(kind)))));
        let texts = page.texts();
        assert!(has(&texts, &format!("@vera_test1 · {label}")));
        assert_eq!(has(&texts, "Открыть чат"), open, "{label}");
        assert_eq!(has(&texts, ADD), add, "{label}");
        let group = matches!(kind, FoundKind::Group | FoundKind::Channel);
        assert_eq!(shown(&texts, "пока нельзя открыть"), group, "{label}");
    }
    // Whether the person is a contact follows the list, however it changes.
    let mut page = Page::listed();
    page.find(Ok(Answer::Found(Some(found(FoundKind::Person)))));
    for listed in [true, false] {
        let scope = page.m.scope;
        page.m.request_contacts();
        let Some(Command::Contacts { request }) = page.m.commands.pop() else {
            panic!("expected a request for the list");
        };
        let contacts = Contact {
            peer: if listed { VERA } else { PeerId(2) },
            name: "Вера Тест".into(),
        };
        let contacts = vec![contacts];
        page.m
            .ingest(scope, Telegram::Contacts { request, contacts });
        let texts = page.texts();
        assert_eq!(has(&texts, "Уже в ваших контактах."), listed);
        assert_eq!(has(&texts, ADD), !listed);
    }
}

#[test]
fn nobody_refusals_and_impossible_names_are_explained() {
    let mut page = Page::listed();
    page.find(Ok(Answer::Found(None)));
    let texts = page.texts();
    assert!(has(&texts, "Имя пользователя @vera_test1 не найдено."));

    let mut page = Page::listed();
    page.find(Err(Failure::FloodWait(30)));
    let texts = page.texts();
    let reason = crate::errors::network(Failure::FloodWait(30));
    assert!(shown(&texts, &reason) && page.m.commands.is_empty());
    page.press("Повторить поиск");
    assert_eq!(page.m.commands.len(), 1);

    let mut page = Page::listed();
    page.type_name("@вера");
    let texts = page.texts();
    assert!(shown(&texts, "латинских букв") && !shown(&texts, "Найти @"));
}

#[test]
fn an_empty_list_still_finds_people() {
    let mut page = Page::new();
    page.frame(vec![]);
    let Some(Command::Contacts { request }) = page.m.commands.pop() else {
        panic!("expected the list");
    };
    let contacts = vec![];
    page.m
        .ingest(page.m.scope, Telegram::Contacts { request, contacts });
    let texts = page.texts();
    assert!(has(&texts, "В этом аккаунте нет контактов."));
    page.type_name("@vera_test1");
    assert!(has(&page.texts(), FIND));
}

#[test]
fn a_person_is_added_once_and_only_by_the_button() {
    let mut page = Page::form();
    let texts = page.texts();
    let share = "Показывать этому человеку мой номер телефона";
    for text in ["Новый контакт", "Имя", "Фамилия", "Вера", "Тест", share]
    {
        assert!(has(&texts, text), "{text}");
    }
    let window = egui::Id::unique("contact-window-names");
    assert_eq!(page.focused(), Some(window.with("first")));
    // Enter walks through the fields to the button, but sends nothing.
    page.key(Key::Enter);
    assert_eq!(page.focused(), Some(window.with("last")));
    page.key(Key::Enter);
    assert!(page.m.commands.is_empty());
    let button = page.focused();
    assert!(button.is_some() && button != Some(window.with("last")));
    // The second press changes nothing in the window which already waits.
    page.key(Key::Enter);
    page.key(Key::Enter);
    let texts = page.texts();
    assert!(!has(&texts, "Добавить"));
    let done = Outcome::Done(Contact {
        peer: VERA,
        name: "Вера Тест".into(),
    });
    let command = page.reply(Ok(Answer::Changed(done)));
    let Command::Person {
        ask: Ask::Change { peer, change, .. },
        ..
    } = &command
    else {
        panic!("expected a change");
    };
    assert_eq!(*peer, VERA);
    assert!(matches!(
        change,
        Change::Add { first, last, asks_phone: true, share_phone: false }
            if first.as_str() == "Вера" && last.as_str() == "Тест"
    ));
    let texts = page.texts();
    assert!(!has(&texts, "Новый контакт"));
    assert!(has(&texts, "Уже в ваших контактах."));
    assert_eq!(page.focused(), Some(page.field()));
    page.m.contacts.query.clear();
    assert!(has(&page.texts(), "Вера Тест"));
}

#[test]
fn a_double_click_sends_one_change_and_the_ticked_number() {
    let mut page = Page::form();
    page.press("Показывать этому человеку мой номер телефона");
    let texts = page.texts();
    let button = at(&texts, "Добавить");
    let press = |pressed| Event::PointerButton {
        pos: button,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    page.frame(vec![Event::PointerMoved(button)]);
    page.later();
    page.frame(vec![press(true), press(false), press(true), press(false)]);
    page.click(button);
    page.click(pos2(4., 4.));
    page.key(Key::Escape);
    assert_eq!(page.m.commands.len(), 1);
    let texts = page.texts();
    assert!(has(&texts, ADDING) && shown(&texts, "не отменит запрос"));
    // The page below shows the same progress and offers no second change.
    assert!(!has(&texts, ADD));
    let command = page.reply(Ok(Answer::Changed(Outcome::Unknown)));
    assert!(matches!(
        &command,
        Command::Person {
            ask: Ask::Change {
                change: Change::Add {
                    share_phone: true,
                    ..
                },
                ..
            },
            ..
        }
    ));
    let texts = page.texts();
    assert!(has(&texts, "Результат неизвестен") && !has(&texts, "Добавить"));
    page.key(Key::Escape);
    let texts = page.texts();
    assert!(has(&texts, UNSURE) && page.m.commands.is_empty());
    page.press(REFRESH);
    page.answer();
    assert!(!has(&page.texts(), UNSURE));
}

#[test]
fn without_the_choice_the_window_says_what_decides_about_the_number() {
    let mut page = Page::listed();
    page.find(Ok(Answer::Found(Some(found(FoundKind::Person)))));
    page.press(ADD);
    let card = Card {
        asks_phone: false,
        ..card()
    };
    page.reply(Ok(Answer::Card(card)));
    page.frame(vec![]);
    let texts = page.texts();
    // The window has its full height at once and does not move any more.
    let button = at(&texts, "Добавить");
    page.later();
    assert_eq!(at(&page.texts(), "Добавить"), button);
    assert!(shown(
        &texts,
        "сможет увидеть ваш номер телефона, если настройки конфиденциальности"
    ));
    assert!(!shown(&texts, "Показывать этому человеку"));
}

#[test]
fn delete_on_a_row_asks_first_and_the_focus_returns() {
    let mut page = Page::listed();
    let peer = PeerId(2);
    let row = page.row(peer);
    page.ctx.memory_mut(|memory| memory.request_focus(row));
    assert!(shown(&page.texts(), "Delete удалит из контактов"));
    page.key(Key::Delete);
    let texts = page.texts();
    assert!(has(&texts, "Удалить из контактов?"));
    assert!(shown(&texts, "«Елена»") && shown(&texts, "Чат с этим человеком останется"));
    // «Отмена» has the focus, so a stray Enter or Space changes nothing.
    assert_ne!(page.focused(), Some(row));
    page.key(Key::Enter);
    assert!(!has(&page.texts(), "Удалить из контактов?"));
    assert!(page.m.commands.is_empty());
    assert_eq!(page.focused(), Some(row));
    // On a Mac the key called delete is Backspace.
    page.key(Key::Backspace);
    assert!(has(&page.texts(), "Удалить из контактов?"));
    page.key(Key::Escape);
    assert_eq!(page.focused(), Some(row));

    page.key(Key::Delete);
    page.press("Удалить");
    let texts = page.texts();
    assert!(has(&texts, REMOVING));
    let done = Outcome::Done(Contact {
        peer,
        name: "Елена".into(),
    });
    let command = page.reply(Ok(Answer::Changed(done)));
    assert!(matches!(
        &command,
        Command::Person {
            ask: Ask::Change {
                peer: PeerId(2),
                change: Change::Remove,
                ..
            },
            ..
        }
    ));
    let texts = page.texts();
    assert!(!has(&texts, "Елена") && has(&texts, "Кирилл"));
    // The row is gone, so the search field takes the focus.
    assert_eq!(page.focused(), Some(page.field()));
}

#[test]
fn the_cross_of_a_row_opens_the_window_and_not_the_chat() {
    let mut page = Page::listed();
    let texts = page.texts();
    let cross = pos2(page.size.x - 86. - SIDE / 2., at(&texts, "Елена").y);
    assert!(page.click(cross).is_none());
    let texts = page.texts();
    assert!(has(&texts, "Удалить из контактов?") && shown(&texts, "«Елена»"));
    page.press("Отмена");
    assert!(page.m.commands.is_empty());
    assert!(matches!(page.press("Елена"), Some(Choice::Open(PeerId(2)))));
}

/// The button of the chat's details can lie right under the new window.
#[test]
fn the_click_which_opens_a_window_never_confirms_it() {
    let mut page = Page::listed();
    let field = page.field();
    let opener = page.row(PeerId(2));
    page.m.begin_removing(PeerId(2), opener, field);
    let texts = page.texts();
    let button = at(&texts, "Удалить");
    page.m.close_contact_window();
    page.texts();
    let press = |pressed| Event::PointerButton {
        pos: button,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    // The second one also comes too late for a double click of egui.
    for wait in [0, 22] {
        page.m.close_contact_window();
        page.later();
        page.frame(vec![Event::PointerMoved(button)]);
        page.frame(vec![press(true)]);
        page.frame(vec![press(false)]);
        page.m.commands.clear();
        page.m.begin_removing(PeerId(2), opener, field);
        page.texts();
        for _ in 0..wait {
            page.frame(vec![]);
        }
        page.frame(vec![press(true)]);
        page.frame(vec![press(false)]);
        assert!(page.m.commands.is_empty(), "{wait}");
        assert!(has(&page.texts(), "Удалить из контактов?"));
    }
    // The same place accepts a click of its own.
    page.later();
    page.click(button);
    assert_eq!(page.m.commands.len(), 1);
}

/// The window was busy, and egui gives the click to the place where the pointer
/// has gone in the meantime.
#[test]
fn a_click_on_another_button_never_removes_the_contact() {
    let mut page = Page::listed();
    let (row, field) = (page.row(PeerId(2)), page.field());
    page.m.begin_removing(PeerId(2), row, field);
    let texts = page.texts();
    let (cancel, remove) = (at(&texts, "Отмена"), at(&texts, "Удалить"));
    page.later();
    let press = |pressed| Event::PointerButton {
        pos: cancel,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    page.frame(vec![
        Event::PointerMoved(cancel),
        press(true),
        press(false),
        Event::PointerMoved(remove),
    ]);
    assert!(page.m.commands.is_empty());
    assert!(has(&page.texts(), "Удалить из контактов?"));
    page.click(remove);
    assert_eq!(page.m.commands.len(), 1);
}

#[test]
fn the_second_click_of_a_pair_does_not_close_the_window() {
    let mut page = Page::listed();
    let beside = pos2(4., 4.);
    let press = |pressed| Event::PointerButton {
        pos: beside,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    page.frame(vec![Event::PointerMoved(beside)]);
    page.m
        .begin_removing(PeerId(2), page.row(PeerId(2)), page.field());
    // The first frame only measures the window, and the second shows it.
    page.frame(vec![]);
    page.frame(vec![]);
    for pressed in [true, false] {
        page.frame(vec![press(pressed)]);
    }
    assert!(has(&page.texts(), "Удалить из контактов?"));
    // Escape is always meant, and so is a later click.
    page.key(Key::Escape);
    assert!(!has(&page.texts(), "Удалить из контактов?"));
    page.m
        .begin_removing(PeerId(2), page.row(PeerId(2)), page.field());
    page.texts();
    page.later();
    page.click(beside);
    assert!(!has(&page.texts(), "Удалить из контактов?"));
    assert!(page.m.commands.is_empty());
}

#[test]
fn a_held_key_counts_as_one_press() {
    let event = |key, pressed| Event::Key {
        key,
        physical_key: None,
        pressed,
        // egui decides this itself from the keys which are down.
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let hold = |page: &mut Page, key| {
        for _ in 0..30 {
            page.frame(vec![event(key, true)]);
        }
    };
    // Each time the key goes down, the focus moves by one field.
    let mut page = Page::form();
    let id = egui::Id::unique("contact-window-names");
    assert_eq!(page.focused(), Some(id.with("first")));
    hold(&mut page, Key::Enter);
    page.frame(vec![event(Key::Enter, false)]);
    assert_eq!(page.focused(), Some(id.with("last")));
    hold(&mut page, Key::Enter);
    assert!(page.m.commands.is_empty());
    page.frame(vec![event(Key::Enter, false)]);
    hold(&mut page, Key::Enter);
    assert_eq!(page.m.commands.len(), 1);

    // The key which has opened a window does not close it by being held.
    for key in [Key::Enter, Key::Space] {
        let mut page = Page::listed();
        page.frame(vec![event(key, true)]);
        page.m
            .begin_removing(PeerId(2), page.row(PeerId(2)), page.field());
        hold(&mut page, key);
        assert!(has(&page.texts(), "Удалить из контактов?"));
        page.frame(vec![event(key, false)]);
        // Nor does the one which closes it open the chat of the row below.
        hold(&mut page, key);
        assert!(!has(&page.texts(), "Удалить из контактов?"));
        assert_ne!(page.focused(), Some(page.row(PeerId(2))));
        page.frame(vec![event(key, false)]);
        page.frame(vec![]);
        assert_eq!(page.focused(), Some(page.row(PeerId(2))));
        assert!(page.m.commands.is_empty());
        let choice = page.key(key);
        assert!(matches!(choice, Some(Choice::Open(PeerId(2)))));
    }

    // The choice about the number changes once.
    let mut page = Page::form();
    page.key(Key::Tab);
    page.key(Key::Tab);
    for _ in 0..2 {
        hold(&mut page, Key::Space);
        page.frame(vec![event(Key::Space, false)]);
    }
    hold(&mut page, Key::Space);
    let toggled = |page: &mut Page| {
        let nodes = page.nodes();
        let share = nodes
            .iter()
            .find(|n| n.role() == egui::accesskit::Role::CheckBox);
        share.unwrap().toggled() == Some(egui::accesskit::Toggled::True)
    };
    assert!(toggled(&mut page));
}

/// The list cannot be loaded, so the person was looked at instead.
#[test]
fn the_form_says_that_an_unclear_removal_did_happen() {
    let mut page = Page::listed();
    let peer = PeerId(2);
    page.m.begin_removing(peer, page.row(peer), page.field());
    page.press("Удалить");
    page.reply(Ok(Answer::Changed(Outcome::Unknown)));
    page.press("Закрыть");
    page.m.request_contacts();
    let Some(Command::Contacts { request }) = page.m.commands.pop() else {
        panic!("expected a request for the list");
    };
    let error = Failure::Timeout;
    page.m
        .ingest(page.m.scope, Telegram::ContactsFailed { request, error });
    let opener = page.field();
    page.m.begin_adding(peer, "Елена", opener, opener);
    page.reply(Ok(Answer::Card(Card { peer, ..card() })));
    assert!(shown(&page.texts(), "уже нет в ваших контактах"));
}

/// egui keeps the text of a field for its undo history.
#[test]
fn typed_names_leave_no_trace_after_the_window_is_gone() {
    let traces = |page: &Page| {
        let id = egui::Id::unique("contact-window-names");
        page.ctx.data_mut(|data| {
            ["first", "last"]
                .map(|field| data.get_temp::<egui::text_edit::TextEditState>(id.with(field)))
                .iter()
                .any(Option::is_some)
        })
    };
    let ways: [fn(&mut Page); 3] = [
        |page| {
            page.key(Key::Escape);
        },
        |page| {
            let scope = page.m.scope;
            let offline = Telegram::Auth(oblique_telegram::Auth::Offline);
            page.m.ingest(scope, offline);
        },
        |page| page.m.contacts.leave(),
    ];
    for way in ways {
        let mut page = Page::form();
        page.frame(vec![Event::Text("Ю".into())]);
        page.texts();
        assert!(traces(&page));
        way(&mut page);
        page.texts();
        assert!(!traces(&page));
    }
}

#[test]
fn a_refused_change_stays_in_the_window_with_its_reason() {
    let mut page = Page::form();
    page.press("Добавить");
    page.reply(Err(Failure::FloodWait(30)));
    let texts = page.texts();
    let reason = crate::errors::network(Failure::FloodWait(30));
    assert!(shown(&texts, "Контакт не добавлен.") && shown(&texts, &reason));
    assert!(has(&texts, "Вера") && has(&texts, "Добавить"));
    assert!(page.m.commands.is_empty());
}

#[test]
fn a_screen_reader_gets_the_names_and_the_state() {
    use egui::accesskit::{Role, Toggled};
    let mut page = Page::listed();
    let nodes = page.nodes();
    let label = format!("{REMOVE}: Елена");
    assert!(nodes.iter().any(|n| n.label() == Some(&label)));
    let mut page = Page::form();
    let nodes = page.nodes();
    let fields = nodes
        .iter()
        .filter(|n| n.role() == Role::TextInput && !n.labelled_by().is_empty());
    assert_eq!(fields.count(), 2);
    let share = nodes
        .iter()
        .find(|n| n.role() == Role::CheckBox)
        .expect("no choice about the number");
    assert_eq!(share.toggled(), Some(Toggled::False));
}

#[test]
fn every_window_fits_a_narrow_and_low_screen() {
    let long = "Константинопольская ".repeat(3);
    for size in [vec2(420., 480.), vec2(320., 360.)] {
        for step in 0..4 {
            let mut page = match step {
                0 => Page::form(),
                1 => {
                    let mut page = Page::form();
                    page.press("Добавить");
                    page.reply(Err(Failure::Denied));
                    page
                }
                2 => {
                    let mut page = Page::form();
                    page.press("Добавить");
                    page.reply(Ok(Answer::Changed(Outcome::Unknown)));
                    page
                }
                _ => {
                    let mut page = Page::listed();
                    let row = page.row(PeerId(2));
                    page.ctx.memory_mut(|memory| memory.request_focus(row));
                    page.frame(vec![]);
                    page.key(Key::Delete);
                    page
                }
            };
            // A long name must not push the buttons out.
            let mut window = page.m.contacts.people.take_window().unwrap();
            if step < 3 {
                window.name = zeroize::Zeroizing::new(long.clone());
            }
            page.m.contacts.people.put_window(window);
            page.size = size;
            page.texts();
            let texts = page.texts();
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            let buttons: &[&str] = match step {
                0 | 1 => &["Отмена", "Добавить", "Новый контакт"],
                2 => &["Закрыть", "Обновить список контактов"],
                _ => &["Отмена", "Удалить", "Удалить из контактов?"],
            };
            for button in buttons {
                assert!(
                    screen.contains(at(&texts, button)),
                    "{button} at {size:?}, step {step}"
                );
            }
        }
    }
}

/// The name reaches neither the picture nor a screen reader, but the change
/// still sends exactly what the window holds.
#[test]
fn streamer_mode_hides_the_person_in_the_result_and_in_both_windows() {
    let everywhere = 1 | 1 << 2;
    let mask = |page: &mut Page| {
        let default = u32::from(crate::streamer::Streamer::default());
        page.streamer = (default | everywhere).into();
    };
    let private = |page: &mut Page, part: &str| {
        let mut texts: Vec<String> = page.texts().into_iter().map(|(text, _)| text).collect();
        for node in page.nodes() {
            texts.extend(node.label().map(str::to_owned));
            texts.extend(node.value().map(str::to_owned));
        }
        texts.iter().any(|text| text.contains(part))
    };
    let mut page = Page::listed();
    page.find(Ok(Answer::Found(Some(found(FoundKind::Person)))));
    assert!(private(&mut page, "Вера"));
    mask(&mut page);
    assert!(!private(&mut page, "Вера") && !private(&mut page, "Тест"));
    assert!(has(&page.texts(), "человек"));

    let mut page = Page::form();
    assert!(private(&mut page, "Вера"));
    mask(&mut page);
    assert!(!private(&mut page, "Вера") && !private(&mut page, "Тест"));
    page.later();
    page.press("Добавить");
    let sent = page.m.commands.pop();
    let Some(Command::Person {
        ask:
            Ask::Change {
                change: Change::Add { first, last, .. },
                ..
            },
        ..
    }) = &sent
    else {
        panic!("expected one change")
    };
    assert_eq!((first.as_str(), last.as_str()), ("Вера", "Тест"));

    let mut page = Page::listed();
    page.m
        .begin_removing(PeerId(2), page.row(PeerId(2)), page.field());
    let name = page.m.contacts.listed(PeerId(2)).unwrap();
    let name = name.name().unwrap().to_owned();
    assert!(private(&mut page, &name));
    mask(&mut page);
    assert!(!private(&mut page, &name));
    assert!(has(&page.texts(), "Удалить из контактов?"));
}

#[test]
fn a_click_beside_the_form_keeps_typed_names() {
    const TITLE: &str = "Новый контакт";
    let beside = pos2(4., 4.);
    let mut page = Page::form();
    page.later();
    page.frame(vec![Event::Text(" Новая".into())]);
    let texts = page.texts();
    assert!(has(&texts, "Вера Новая"));
    let name = at(&texts, "Вера Новая");
    let press = |pressed| Event::PointerButton {
        pos: name,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    // The window was busy, and the pointer has left it since the click.
    let goes = Event::PointerMoved;
    page.frame(vec![goes(name), press(true), press(false), goes(beside)]);
    assert!(has(&page.texts(), "Вера Новая"));
    page.later();
    page.click(beside);
    let texts = page.texts();
    assert!(has(&texts, TITLE) && has(&texts, "Вера Новая"));
    page.key(Key::Escape);
    assert!(!has(&page.texts(), TITLE));
    // The names of the card alone can be had again.
    let mut page = Page::form();
    page.later();
    page.click(beside);
    assert!(!has(&page.texts(), TITLE));
    assert!(page.m.commands.is_empty());
}
