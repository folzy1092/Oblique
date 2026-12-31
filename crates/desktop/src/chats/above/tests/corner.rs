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
    let dialog = x.m.dialogs.iter_mut().find(|d| d.peer == PEER).unwrap();
    (dialog.unread, dialog.read_inbox_max_id) = (30, MessageId(30));
    x.m.commands.clear();
    x.settle();
    let label = format!("{NEW}. Непрочитанных: 30");
    assert_eq!(x.says(), Some(label));
    let read = |x: &mut Stand| {
        let commands = std::mem::take(&mut x.m.commands);
        let through = commands.iter().filter_map(|command| match command {
            Command::Read { through, .. } => Some(through.0),
            _ => None,
        });
        through.max()
    };
    assert_eq!(read(&mut x), None);
    x.press_corner(Modifiers::NONE);
    let first = x.text("Строка 31").unwrap();
    assert!(x.text("Строка 30").is_none() && first.top() < 200.);
    // Only what is on the screen counts as read.
    let through = read(&mut x).unwrap();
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
    let (_, place) = x.corner().unwrap();
    let focused = (0..90).any(|_| {
        x.key(Key::Tab);
        let id = x.ctx.memory(|mem| mem.focused());
        let response = id.and_then(|id| x.ctx.read_response(id));
        response.is_some_and(|response| response.rect == place)
    });
    assert!(focused);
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
