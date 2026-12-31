// SPDX-License-Identifier: GPL-3.0-or-later
//! The button in the corner: the way back to an answer and to the end.
use super::*;
use eframe::egui;

const BACK: &str = "Вернуться к ответу";
const NEW: &str = "К новым сообщениям";
const LAST: &str = "К последним сообщениям";

impl Stand {
    /// What the button says, and where it is.
    fn corner(&self) -> Option<(String, Rect)> {
        let names = [BACK, NEW, LAST];
        let mut nodes = self.nodes.iter();
        let button = nodes.find(|(role, name, _)| {
            *role == Role::Button && names.iter().any(|label| name.starts_with(label))
        })?;
        Some((button.1.clone(), button.2))
    }

    fn says(&self) -> Option<String> {
        self.corner().map(|(name, _)| name)
    }

    fn press_corner(&mut self, modifiers: Modifiers) {
        let at = self.corner().unwrap().1.center();
        self.draw(vec![Event::PointerMoved(at)]);
        self.draw(vec![Event::ModifiersChanged(modifiers)]);
        self.at(at, PointerButton::Primary);
        self.draw(vec![Event::ModifiersChanged(Modifiers::NONE)]);
        self.settle();
    }

    /// Longer than a double click and the way of the button.
    fn settle(&mut self) {
        for _ in 0..12 {
            self.draw(vec![]);
        }
    }

    fn wheel(&mut self, y: f32) {
        self.draw(vec![
            Event::PointerMoved(pos2(700., 400.)),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., y),
                source: egui::MouseWheelSource::Unknown,
                phase: egui::TouchPhase::Move,
                modifiers: Default::default(),
            },
        ]);
        self.settle();
    }

    fn rows(&self) -> Vec<(String, Rect)> {
        let rows = self.texts.iter().filter(|(text, rect, _)| {
            rect.left() > 300. && (text.starts_with("Строка ") || text.starts_with("Ответ "))
        });
        rows.map(|(text, rect, _)| (text.clone(), *rect)).collect()
    }

    /// Whatever comes after the message `through` is new.
    fn unread(&mut self, count: u32, through: i32) {
        let dialog = self.m.dialogs.iter_mut().find(|d| d.peer == PEER).unwrap();
        (dialog.unread, dialog.read_inbox_max_id) = (count, MessageId(through));
        self.m.commands.clear();
        self.settle();
    }

    /// The last message which the server has been told about.
    fn read(&mut self) -> Option<i32> {
        let commands = std::mem::take(&mut self.m.commands);
        let through = commands.iter().filter_map(|command| match command {
            Command::Read { through, .. } => Some(through.0),
            _ => None,
        });
        through.max()
    }

    /// Tab goes on until it reaches the button.
    fn focus_corner(&mut self) {
        let (_, place) = self.corner().unwrap();
        let reached = (0..120).any(|_| {
            self.key(Key::Tab);
            let id = self.ctx.memory(|mem| mem.focused());
            let response = id.and_then(|id| self.ctx.read_response(id));
            response.is_some_and(|response| response.rect == place)
        });
        assert!(reached);
    }

    fn at_end(&self) -> bool {
        self.m.timelines[&PEER].at_bottom
    }
}

fn header(x: &mut Stand, line: &str) {
    // The row itself may be on the screen as well, above its answer.
    let at = x.texts(line).pop().unwrap().center();
    x.draw(vec![Event::PointerMoved(at)]);
    x.at(at, PointerButton::Primary);
    x.settle();
}

#[test]
fn the_button_leads_back_to_the_very_place() {
    let mut x = Stand::long(vec![message(5, "Вопрос"), answer(45, 5, None)]);
    assert_eq!(x.says(), None);
    x.wheel(500.);
    assert!(x.text("Ответ 45").is_some() && !x.at_end());
    let before = x.rows();
    header(&mut x, "Вопрос");
    assert_ne!(x.rows(), before);
    assert_eq!(x.found(), Some(5));
    assert_eq!(x.says().as_deref(), Some(BACK));
    x.press_corner(Modifiers::NONE);
    assert_eq!(x.rows(), before);
    assert_eq!(x.found(), Some(45));
    // The place has been reached and the end is not far.
    assert_ne!(x.says().as_deref(), Some(BACK));

    // Another width has other rows at the same offset, so the answer itself
    // comes to the top.
    header(&mut x, "Вопрос");
    x.size.x = 760.;
    x.settle();
    x.press_corner(Modifiers::NONE);
    assert!(x.text("Ответ 45").is_some());
}

#[test]
fn a_chain_of_answers_is_walked_back_step_by_step() {
    let chain = || {
        let rows = vec![
            message(3, "Начало"),
            answer(30, 3, None),
            answer(58, 30, None),
        ];
        let mut x = Stand::long(rows);
        header(&mut x, "Ответ 30");
        assert_eq!(x.found(), Some(30));
        header(&mut x, "Начало");
        assert_eq!((x.found(), x.says().as_deref()), (Some(3), Some(BACK)));
        x
    };
    let mut x = chain();
    x.press_corner(Modifiers::NONE);
    assert_eq!((x.found(), x.says().as_deref()), (Some(30), Some(BACK)));
    x.press_corner(Modifiers::NONE);
    assert_eq!((x.found(), x.says()), (Some(58), None));
    assert!(x.at_end());

    // The answer in the middle has gone meanwhile.
    let mut x = chain();
    let deleted = Network::Deleted {
        peer: Some(PEER),
        ids: vec![MessageId(30)],
    };
    x.m.ingest(x.m.scope, deleted);
    x.settle();
    x.press_corner(Modifiers::NONE);
    assert_eq!(x.found(), Some(58));

    // Ctrl leads to the end at once and forgets the places on the way.
    let mut x = chain();
    x.press_corner(Modifiers::COMMAND);
    assert!(x.at_end() && x.says().is_none());
    x.wheel(2500.);
    assert_eq!(x.says().as_deref(), Some(LAST));
}

#[test]
fn a_place_which_has_been_passed_is_forgotten() {
    let mut x = Stand::long(vec![message(5, "Вопрос"), answer(30, 5, None)]);
    x.wheel(1420.);
    header(&mut x, "Вопрос");
    assert_eq!(x.says().as_deref(), Some(BACK));
    for _ in 0..40 {
        if x.text("Ответ 30").is_some_and(|rect| rect.top() < 300.) {
            break;
        }
        x.wheel(-120.);
    }
    assert!(x.text("Ответ 30").is_some());
    assert_eq!(x.says().as_deref(), Some(LAST));
    x.press_corner(Modifiers::NONE);
    assert!(x.at_end());
    assert_eq!(x.says(), None);
}

#[test]
fn it_leads_to_the_new_messages_first() {
    let mut x = Stand::long(vec![]);
    x.wheel(2500.);
    assert_eq!(x.says().as_deref(), Some(LAST));
    x.unread(30, 30);
    let label = format!("{NEW}. Непрочитанных: 30");
    assert_eq!(x.says(), Some(label));
    assert_eq!(x.read(), None);
    x.press_corner(Modifiers::NONE);
    let first = x.text("Строка 31").unwrap();
    assert!(x.text("Строка 30").is_none() && first.top() < 200.);
    // Only what is on the screen counts as read.
    let through = x.read().unwrap();
    assert!((31..60).contains(&through), "{through}");
    assert!(x.says().unwrap().starts_with(LAST));
    x.press_corner(Modifiers::NONE);
    assert!(x.at_end() && x.text("Строка 60").is_some());
}

#[test]
fn the_second_press_of_a_double_click_does_nothing_else() {
    let mut x = Stand::long(vec![
        message(3, "Начало"),
        answer(30, 3, None),
        answer(58, 30, None),
    ]);
    header(&mut x, "Ответ 30");
    header(&mut x, "Начало");
    let at = x.corner().unwrap().1.center();
    x.draw(vec![Event::PointerMoved(at)]);
    for _ in 0..2 {
        x.at(at, PointerButton::Primary);
    }
    x.settle();
    // One step back, and no answer to a row which has come under the pointer.
    assert_eq!(x.found(), Some(30));
    assert_eq!(x.says().as_deref(), Some(BACK));
    x.press_corner(Modifiers::NONE);
    x.at(at, PointerButton::Primary);
    assert!(x.m.replies.is_empty());
}

#[test]
fn the_keyboard_reaches_the_button() {
    let mut x = Stand::long(vec![]);
    x.wheel(2500.);
    x.focus_corner();
    x.key(Key::Enter);
    x.settle();
    assert!(x.at_end() && x.says().is_none());
}

#[test]
fn a_short_chat_and_the_end_have_no_button() {
    let x = Stand::new(vec![message(1, "Строка 1")]);
    assert_eq!(x.says(), None);
    let mut x = Stand::long(vec![]);
    assert_eq!(x.says(), None);
    // Less than the reference asks for.
    x.wheel(300.);
    assert!(!x.at_end());
    assert_eq!(x.says(), None);
    x.wheel(300.);
    assert_eq!(x.says().as_deref(), Some(LAST));
}

/// egui counts every repetition of a held key as a press.
#[test]
fn a_held_key_makes_one_step() {
    let mut x = Stand::long(vec![]);
    x.wheel(2500.);
    x.unread(30, 30);
    x.focus_corner();
    x.enter(false);
    x.settle();
    for _ in 0..3 {
        x.enter(true);
    }
    x.settle();
    // What has not been on the screen is not read.
    assert!(!x.at_end() && x.text("Строка 31").is_some());
    assert!(x.read().is_some_and(|through| through < 60));

    let mut x = Stand::long(vec![
        message(3, "Начало"),
        answer(30, 3, None),
        answer(58, 30, None),
    ]);
    header(&mut x, "Ответ 30");
    header(&mut x, "Начало");
    x.focus_corner();
    x.enter(false);
    x.settle();
    x.enter(true);
    x.settle();
    assert_eq!(x.found(), Some(30));
}

/// The chat has changed since the person has left the answer.
#[test]
fn the_way_back_ends_where_the_answer_can_be_seen() {
    let changes: [fn(&mut Stand); 6] = [
        |_| (),
        // The line above the field makes the history lower.
        |x| {
            x.m.replies.insert(PEER, MessageId(5));
        },
        |x| {
            let draft = "Одна\nДве\nТри\nЧетыре\nПять";
            x.m.drafts.insert(PEER.0, draft.into());
        },
        |x| x.size.y = 500.,
        |x| {
            let mut row = message(55, &"длинная строка ".repeat(150));
            row.edited = true;
            x.m.ingest(x.m.scope, Network::Message(row));
        },
        // The answer itself has become longer than the view.
        |x| {
            let mut row = answer(60, 5, None);
            row.text = format!("{}Ответ 60", "длинная строка ".repeat(400));
            row.edited = true;
            x.m.ingest(x.m.scope, Network::Message(row));
        },
    ];
    for (i, change) in changes.into_iter().enumerate() {
        let mut x = Stand::long(vec![message(5, "Вопрос"), answer(60, 5, None)]);
        header(&mut x, "Вопрос");
        change(&mut x);
        x.settle();
        assert_eq!(x.says().as_deref(), Some(BACK), "{i}");
        x.press_corner(Modifiers::NONE);
        assert_eq!(x.found(), Some(60), "{i}");
        let seen = |text: &str| x.whole.iter().any(|one| one == text);
        if i < 5 {
            assert!(seen("Ответ 60"), "{i}");
        } else {
            // It begins with the message which it answers.
            assert!(seen("Вопрос"), "{i}");
        }
        assert!((0..80).any(|_| {
            x.draw(vec![]);
            !x.ctx.has_requested_repaint()
        }));
    }
}

#[test]
fn a_click_on_the_number_belongs_to_the_button() {
    let rows = (1..=60).map(|id| message(id, &format!("Строка {id}, она довольно длинная")));
    let mut x = Stand::new(rows.collect());
    x.wheel(2000.);
    x.unread(30, 30);
    // The list of chats shows the same number.
    let mut numbers = x.texts.iter().filter(|(text, ..)| text == "30");
    let (_, number, _) = numbers.next_back().unwrap();
    let at = number.center_top();
    x.draw(vec![Event::PointerMoved(at)]);
    for _ in 0..2 {
        x.at(at, PointerButton::Primary);
    }
    x.settle();
    assert!(x.m.replies.is_empty());
    assert!(x.text("Строка 31, она довольно длинная").unwrap().top() < 200.);
}

#[test]
fn a_click_which_closes_a_menu_moves_nothing() {
    let mut x = Stand::long(vec![]);
    x.wheel(2500.);
    let before = x.rows();
    let row = before[0].1.center();
    x.draw(vec![Event::PointerMoved(row)]);
    x.at(row, PointerButton::Secondary);
    x.draw(vec![]);
    assert!(egui::Popup::is_any_open(&x.ctx));
    x.press_corner(Modifiers::NONE);
    assert!(!egui::Popup::is_any_open(&x.ctx));
    assert_eq!(x.rows(), before);
    x.press_corner(Modifiers::NONE);
    assert!(x.at_end());
}

#[test]
fn an_open_field_for_a_search_does_not_keep_new_messages_unread() {
    let mut x = Stand::long(vec![]);
    crate::chat_keys::show_search(&x.ctx, x.m.scope, PEER, true);
    x.wheel(2500.);
    x.unread(30, 30);
    assert_eq!(x.read(), None);
    x.press_corner(Modifiers::NONE);
    let through = x.read().unwrap();
    assert!((31..60).contains(&through), "{through}");
    // Only the press itself reads.
    assert!(x.m.timelines[&PEER].passive);
}

/// Nobody has drawn them since the page above them came, so they count as
/// lines of text.
#[test]
fn photographs_below_keep_the_button() {
    let rows = (101..=140).map(|id| message(id, &format!("Строка {id}")));
    let photos = (141..=144).map(|id| photo(message(id, &format!("Строка {id}"))));
    let mut x = Stand::new(rows.chain(photos).collect());
    for _ in 0..5 {
        x.wheel(300.);
    }
    assert_eq!(x.says().as_deref(), Some(LAST));
    let before = x.rows();
    let older = (51..=100).map(|id| message(id, &format!("Строка {id}")));
    let t = x.m.timelines.get_mut(&PEER).unwrap();
    t.page(PEER, older.collect());
    x.settle();
    assert_eq!(x.rows().len(), before.len());
    assert_eq!(x.says().as_deref(), Some(LAST));
    x.press_corner(Modifiers::NONE);
    assert!(x.at_end() && x.says().is_none());
}

#[test]
fn the_hint_names_the_key_of_the_system() {
    use egui::os::OperatingSystem::{Mac, Windows};
    for (os, unread, wanted) in [
        (Mac, false, "С клавишей Cmd: к последним сообщениям"),
        (Windows, false, "С клавишей Ctrl: к последним сообщениям"),
        (Windows, true, "С клавишей Ctrl: к новым сообщениям"),
    ] {
        let mut x = Stand::long(vec![message(5, "Вопрос"), answer(30, 5, None)]);
        x.ctx.set_os(os);
        x.wheel(1420.);
        header(&mut x, "Вопрос");
        if unread {
            x.unread(20, 40);
        }
        let at = x.corner().unwrap().1.center();
        x.draw(vec![Event::PointerMoved(at)]);
        for _ in 0..40 {
            x.draw(vec![]);
        }
        assert!(x.text(wanted).is_some(), "{wanted}");
        x.press_corner(Modifiers::COMMAND);
        assert_eq!(x.at_end(), !unread);
    }
}
