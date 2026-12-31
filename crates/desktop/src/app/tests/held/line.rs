// SPDX-License-Identifier: GPL-3.0-or-later
//! The line about a lost connection has room of its own, and its controls do
//! not take a press which was meant for something else.
use super::repair::{NOT_SENT, STOP, WORKS, account, finish, lasts, receive};
use super::*;
use tg::{Event as Update, Link};

const NARROW: egui::Vec2 = egui::vec2(420., 640.);
const RETURNED: &str = "Соединение восстановлено.";
const NOW: &str = "Подключиться сейчас";

/// What stands on the screen: each text which can be seen, and the round button.
struct Picture {
    texts: Vec<(String, Rect)>,
    corner: Option<Rect>,
}

impl Picture {
    fn of(lab: &mut Lab, events: Vec<Event>) -> Self {
        let out = lab.draw_input(RawInput {
            focused: true,
            events,
            ..Default::default()
        });
        let mut seen = Self {
            texts: vec![],
            corner: None,
        };
        for s in &out.shapes {
            match &s.shape {
                Shape::Text(t) => {
                    let area = crate::text_layout_bounds(t).intersect(s.clip_rect);
                    if area.is_positive() {
                        seen.texts.push((t.galley.text().to_owned(), area));
                    }
                }
                Shape::Circle(c) if (c.radius - 21.).abs() < 0.1 => {
                    seen.corner = Some(Rect::from_center_size(c.center, egui::vec2(42., 42.)));
                }
                _ => (),
            }
        }
        seen
    }

    fn at(&self, label: &str) -> Option<Rect> {
        let mut texts = self.texts.iter();
        texts.find(|(text, _)| text == label).map(|(_, area)| *area)
    }
}

/// The panels need some frames for their size.
fn rest(lab: &mut Lab) -> Picture {
    for _ in 0..30 {
        Picture::of(lab, vec![]);
    }
    Picture::of(lab, vec![])
}

/// A control has been in its place for a while.
fn later(lab: &mut Lab) -> Picture {
    rest(lab);
    rest(lab)
}

fn wheel(lab: &mut Lab, pos: Pos2, y: f32) {
    let turn = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0., y),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Default::default(),
    };
    Picture::of(lab, vec![Event::PointerMoved(pos), turn]);
}

fn press(lab: &mut Lab, pos: Pos2) {
    for pressed in [true, false] {
        let button = Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Default::default(),
        };
        Picture::of(lab, vec![Event::PointerMoved(pos), button]);
    }
}

#[test]
fn the_newest_message_and_the_round_button_stay_above_the_line_of_a_narrow_window() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    lab.viewport = NARROW;
    let newest = lab.app.model.timelines[&CHAT].rows.back().unwrap();
    let newest = newest.text.clone();
    rest(&mut lab);
    receive(&mut lab, Update::Repairing);
    for (seconds, label) in [(2, WORKS), (11, STOP)] {
        lasts(&mut lab, seconds);
        let seen = rest(&mut lab);
        let (text, line) = (seen.at(&newest).unwrap(), seen.at(WORKS).unwrap());
        assert!(text.height() > 10. && text.bottom() < line.top(), "{label}");
        assert!(
            line.bottom() < seen.at("Без звука").unwrap().top(),
            "{label}"
        );
        assert!(seen.at(label).is_some());
    }
    for _ in 0..20 {
        wheel(&mut lab, egui::pos2(200., 200.), 200.);
    }
    let seen = rest(&mut lab);
    let line = seen.at(WORKS).unwrap();
    assert!(seen.corner.expect("the end is far").bottom() < line.top());
}

#[test]
fn the_last_chat_of_the_list_can_be_reached_above_the_line() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, _) = account(&temp);
    crate::model::fixture::load_at(&mut lab.app.model, 40, 20, CHAT);
    lab.app.model.pages = [crate::model::DialogPage::End; 2];
    lab.viewport = egui::vec2(1000., 700.);
    rest(&mut lab);
    let m = &lab.app.model;
    let last = m.dialogs[*m.filtered.last().unwrap()].title.clone();
    receive(&mut lab, Update::Repairing);
    lasts(&mut lab, 11);
    rest(&mut lab);
    for _ in 0..40 {
        wheel(&mut lab, egui::pos2(200., 300.), -500.);
    }
    let seen = rest(&mut lab);
    let (row, line) = (seen.at(&last).unwrap(), seen.at(WORKS).unwrap());
    assert!(
        row.height() > 10. && row.bottom() < line.top(),
        "{row} {line}"
    );
    finish(lab);
}

#[test]
fn a_control_which_has_just_come_does_not_take_a_press() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, _) = account(&temp);
    lab.viewport = NARROW;
    rest(&mut lab);
    receive(&mut lab, Update::Repairing);
    lasts(&mut lab, 9);
    rest(&mut lab);
    lasts(&mut lab, 11);
    let place = rest(&mut lab).at(STOP).unwrap().center();
    press(&mut lab, place);
    assert!(lab.app.client.is_some() && lab.app.model.held.is_some());
    later(&mut lab);
    // Another one comes above it, and this one stays where it is.
    lab.app.start.link = Some(Link::Waiting {
        at: Instant::now() + Duration::from_secs(300),
        left: None,
        demanded: false,
    });
    let seen = rest(&mut lab);
    assert_eq!(seen.at(STOP).unwrap().center(), place);
    let now = seen.at(NOW).unwrap().center();
    let through = lab.app.start.let_through;
    press(&mut lab, now);
    assert_eq!(lab.app.start.let_through, through);
    later(&mut lab);
    press(&mut lab, now);
    assert_eq!(lab.app.start.let_through, through + 1);
    // Another page was in this place meanwhile.
    lab.app.go(Page::Settings);
    rest(&mut lab);
    lab.app.back();
    let place = rest(&mut lab).at(STOP).unwrap().center();
    press(&mut lab, place);
    assert!(lab.app.client.is_some());
    later(&mut lab);
    press(&mut lab, place);
    wait_for_slot(&mut lab);
    assert!(lab.app.client.is_none() && lab.app.model.held.is_none());
    finish(lab);
}

#[test]
fn nothing_takes_the_place_of_the_controls_when_the_connection_returns() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, _) = account(&temp);
    crate::model::fixture::load_at(&mut lab.app.model, 40, 20, CHAT);
    lab.app.model.pages = [crate::model::DialogPage::End; 2];
    rest(&mut lab);
    receive(&mut lab, Update::Repairing);
    lasts(&mut lab, 11);
    let place = rest(&mut lab).at(STOP).unwrap().center();
    receive(&mut lab, Update::Auth(Auth::Authorized));
    let open = lab.app.model.primary;
    press(&mut lab, place);
    assert!(rest(&mut lab).at(RETURNED).is_some());
    assert_eq!(lab.app.model.primary, open);
    assert!(later(&mut lab).at(RETURNED).is_none());
    // Without a control there is nothing to wait for.
    receive(&mut lab, Update::Repairing);
    lasts(&mut lab, 2);
    assert!(rest(&mut lab).at(WORKS).is_some());
    receive(&mut lab, Update::Auth(Auth::Authorized));
    let seen = rest(&mut lab);
    assert!(seen.at(WORKS).is_none() && seen.at(RETURNED).is_none());
    finish(lab);
}

#[test]
fn a_press_for_sending_shows_the_line_at_once() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    let ctx = lab.ctx.clone();
    lab.app.model.update_composer(&ctx, CHAT, "Привет".into());
    receive(&mut lab, Update::Repairing);
    assert!(Picture::of(&mut lab, vec![]).at(WORKS).is_none());
    lab.app.model.request_send(CHAT);
    let seen = rest(&mut lab);
    assert!(seen.at(NOT_SENT).is_some() && seen.at(WORKS).is_some());
    assert!(seen.at(STOP).is_none());
}
