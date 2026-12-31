// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{chats, model::Model, model::fixture, profile::Settings};
use eframe::egui::{self, Event, Pos2, Rect, Shape, pos2, vec2};
use oblique_telegram::{
    AccountId, Command, Event as Reply, Failure, Message, MessageId, PeerId, Scope, TextKind,
};

const PEER: PeerId = PeerId(2);
const BUTTON: &str = "Предыдущие сообщения";
const PAGE: i32 = 50;
/// Inside the history, away from its rows and its scroll bar.
const HAND: Pos2 = pos2(700., 330.);

struct Stand {
    ctx: egui::Context,
    m: Model,
    time: f64,
    focused: bool,
    shapes: Vec<egui::epaint::ClippedShape>,
}

/// The newest page of a chat, whose rows are numbered up to `newest`.
fn stand(newest: i32) -> Stand {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 3, 5);
    m.open(PEER);
    let mut stand = Stand {
        ctx: Default::default(),
        m,
        time: 0.,
        focused: true,
        shapes: vec![],
    };
    stand.answer(newest);
    stand.rest();
    stand
}

impl Stand {
    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1. / 60.;
        let input = egui::RawInput {
            focused: self.focused,
            time: Some(self.time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000., 700.))),
            events,
            ..Default::default()
        };
        let mut settings = Settings {
            profile: false,
            ..Default::default()
        };
        let m = &mut self.m;
        let mut out = self.ctx.run_ui(input, |ui| {
            let palette = settings.theme.palette(false);
            chats::render(ui, m, &mut settings, palette, &mut Default::default());
        });
        out.textures_delta.clear();
        self.shapes = std::mem::take(&mut out.shapes);
    }

    /// Long enough for every remainder of a movement to fade away.
    fn rest(&mut self) {
        for _ in 0..90 {
            self.frame(vec![]);
        }
    }

    fn wheel(&mut self, y: f32) {
        self.frame(vec![
            Event::PointerMoved(HAND),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., y),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Default::default(),
            },
        ]);
    }

    fn press(&mut self, pos: Pos2, pressed: bool) {
        self.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            },
        ]);
    }

    fn finger(&mut self, pos: Pos2, phase: egui::TouchPhase) {
        let mut events = vec![
            Event::Touch {
                device_id: egui::TouchDeviceId(1),
                id: egui::TouchId(1),
                phase,
                pos,
                force: None,
            },
            Event::PointerMoved(pos),
        ];
        if phase != egui::TouchPhase::Move {
            events.push(Event::PointerButton {
                pos,
                pressed: phase == egui::TouchPhase::Start,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            });
        }
        self.frame(events);
    }

    /// One movement of a finger over six frames.
    fn swipe(&mut self, from: Pos2, y: f32) {
        self.finger(from, egui::TouchPhase::Start);
        for step in 1..=6 {
            self.finger(from + vec2(0., y * step as f32), egui::TouchPhase::Move);
        }
    }

    fn requests(&self) -> usize {
        let history = |c: &&Command| matches!(c, Command::History { peer, .. } if *peer == PEER);
        self.m.commands.iter().filter(history).count()
    }

    fn take_request(&mut self) -> u64 {
        let request = self.m.commands.iter().find_map(|c| match c {
            Command::History { peer, request, .. } if *peer == PEER => Some(*request),
            _ => None,
        });
        self.m.commands.clear();
        request.unwrap()
    }

    /// Rows up to `last`, and nothing before them once they reach the first.
    fn answer(&mut self, last: i32) {
        let first = (last - PAGE + 1).max(1);
        let request = self.take_request();
        let messages = (first..=last).map(|id| Message {
            byline: Default::default(),
            extra: Default::default(),
            peer: PEER,
            id: MessageId(id),
            outgoing: false,
            edited: false,
            date: 1_700_000_000 + id,
            text: format!("text {id}"),
            document: None,
            text_kind: TextKind::Plain,
        });
        let event = Reply::History {
            peer: PEER,
            request,
            head: None,
            next: (first > 1).then_some(MessageId(first)),
            messages: messages.collect(),
        };
        self.m.ingest(self.m.scope, event);
    }

    fn fail(&mut self) {
        let request = self.take_request();
        let event = Reply::HistoryFailed {
            peer: PEER,
            request,
            error: Failure::Offline,
        };
        self.m.ingest(self.m.scope, event);
    }

    fn find(&self, label: &str) -> Option<Pos2> {
        self.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == label => {
                let bounds = crate::text_layout_bounds(t);
                s.clip_rect.contains_rect(bounds).then(|| bounds.center())
            }
            _ => None,
        })
    }

    /// The rows on the screen, from the top.
    fn rows(&self) -> Vec<(String, f32)> {
        let rows = self.shapes.iter().filter_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text().starts_with("text ") => {
                let bounds = crate::text_layout_bounds(t);
                (s.clip_rect.is_positive() && s.clip_rect.contains_rect(bounds))
                    .then(|| (t.galley.text().to_owned(), bounds.center().y))
            }
            _ => None,
        });
        rows.collect()
    }

    /// Scrolls up until a page is asked for.
    fn climb(&mut self) {
        for _ in 0..200 {
            self.wheel(120.);
            if self.requests() > 0 {
                return;
            }
        }
        panic!("nobody asked for older messages");
    }
}

#[test]
fn scrolling_up_asks_for_one_page_at_a_time() {
    let mut s = stand(500);
    assert_eq!(s.requests(), 0);
    // The last screen of a page is still far from its first row.
    s.wheel(120.);
    s.rest();
    assert_eq!(s.requests(), 0);
    s.climb();
    for _ in 0..60 {
        s.wheel(120.);
    }
    assert_eq!(s.requests(), 1);
    s.answer(450);
    // Neither the new rows nor the pane near the old top ask by themselves.
    s.rest();
    assert_eq!(s.requests(), 0);
    s.climb();
    assert_eq!(s.requests(), 1);
}

#[test]
fn a_short_history_asks_only_when_scrolled_up() {
    let mut s = stand(500);
    // Three rows do not even fill the pane.
    let t = s.m.timelines.get_mut(&PEER).unwrap();
    let rows: Vec<_> = t.rows.iter().rev().take(3).cloned().collect();
    *t = Default::default();
    t.page(PEER, rows);
    s.rest();
    s.wheel(-120.);
    s.rest();
    assert_eq!(s.requests(), 0);
    s.wheel(120.);
    s.rest();
    assert_eq!(s.requests(), 1);
}

#[test]
fn the_wheel_works_over_a_window_without_the_keyboard() {
    let mut s = stand(500);
    s.m.commands.clear();
    s.focused = false;
    s.climb();
    // Reading them does not count as long as another window is in front.
    assert_eq!(s.m.commands.len(), 1);
    s.answer(450);
    s.rest();
    assert_eq!(s.requests(), 0);
}

#[test]
fn the_wheel_over_the_list_of_chats_belongs_to_the_list() {
    let mut s = stand(500);
    s.climb();
    s.answer(450);
    s.rest();
    // Close to the first row again, but the pointer is elsewhere.
    s.climb();
    s.answer(400);
    s.rest();
    let t = s.m.timelines.get_mut(&PEER).unwrap();
    t.anchor = Some((MessageId(351), 0.));
    t.restore = true;
    s.rest();
    for _ in 0..20 {
        s.frame(vec![
            Event::PointerMoved(pos2(120., 330.)),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., 120.),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Default::default(),
            },
        ]);
    }
    s.rest();
    assert_eq!(s.requests(), 0);
    s.wheel(10.);
    s.rest();
    assert_eq!(s.requests(), 1);
}

#[test]
fn a_failure_waits_for_the_button() {
    let mut s = stand(500);
    s.climb();
    s.fail();
    for _ in 0..200 {
        s.wheel(120.);
    }
    s.rest();
    assert_eq!(s.requests(), 0);
    let button = s.find(BUTTON).unwrap();
    s.press(button, true);
    s.press(button, false);
    assert_eq!(s.requests(), 1);
    // A page brings the scrolling back.
    s.answer(450);
    s.rest();
    s.climb();
    assert_eq!(s.requests(), 1);
}

#[test]
fn the_text_stays_in_its_place_while_a_page_comes() {
    let mut s = stand(120);
    s.climb();
    s.rest();
    // Read somewhere in the middle, neither at the first row nor at the last.
    let row = (71..=120)
        .find(|id| s.find(&format!("text {id}")).is_some_and(|p| p.y > 300.))
        .map(|id| format!("text {id}"))
        .unwrap();
    let place = s.find(&row).unwrap();
    let stays = |s: &Stand, state: &str| {
        let now = s.find(&row).map(|pos| pos.y);
        let still = now.is_some_and(|y| (y - place.y).abs() < 0.6);
        assert!(still, "{state}: {} {now:?} {:?}", place.y, s.rows());
    };
    s.fail();
    s.rest();
    assert!(s.find(BUTTON).is_some());
    stays(&s, "the button");
    let button = s.find(BUTTON).unwrap();
    s.press(button, true);
    s.press(button, false);
    s.rest();
    assert!(s.find(BUTTON).is_none());
    stays(&s, "the spinner");
    s.answer(70);
    for _ in 0..20 {
        s.frame(vec![]);
        stays(&s, "a page");
    }
    s.m.request_history(PEER);
    s.answer(20);
    for _ in 0..20 {
        s.frame(vec![]);
        stays(&s, "the last page");
    }
    assert!(s.m.timelines[&PEER].end);
    assert!(s.find("Начало истории").is_some());
}

#[test]
fn a_flick_asks_on_its_way_and_a_finger_which_rests_does_not() {
    let mut s = stand(500);
    let from = pos2(HAND.x, 150.);
    // The window learns from the first touch that it can be dragged.
    s.finger(from, egui::TouchPhase::Start);
    s.finger(from, egui::TouchPhase::End);
    s.rest();
    let place = |s: &Stand| s.rows()[0].clone();
    let before = place(&s);
    s.finger(from, egui::TouchPhase::Start);
    for step in 1..=6 {
        let pos = from + vec2(0., step as f32 * 60.);
        s.finger(pos, egui::TouchPhase::Move);
    }
    // The text follows the finger, still more than three screens away.
    assert_ne!(place(&s), before);
    assert_eq!(s.requests(), 0);
    s.finger(from + vec2(0., 420.), egui::TouchPhase::End);
    assert_eq!(s.requests(), 0);
    s.rest();
    assert_eq!(s.requests(), 1);
}

#[test]
fn a_held_scroll_bar_asks_after_its_release() {
    let mut s = stand(500);
    let rows = s.rows();
    let (top, bottom) = (rows[0].1, rows.last().unwrap().1);
    // The handle is at the end of the bar near the right edge.
    let bar = pos2(990., bottom);
    s.frame(vec![Event::PointerMoved(bar)]);
    s.press(bar, true);
    for step in 1..=40 {
        let y = bottom + (top - bottom) * step as f32 / 40.;
        s.frame(vec![Event::PointerMoved(pos2(bar.x, y))]);
    }
    assert_eq!(s.requests(), 0);
    assert!(!s.m.timelines[&PEER].at_bottom);
    s.press(pos2(bar.x, top), false);
    s.rest();
    assert_eq!(s.requests(), 1);
}

#[test]
fn a_finger_pulls_older_messages_into_a_short_history() {
    let mut s = stand(500);
    let t = s.m.timelines.get_mut(&PEER).unwrap();
    let rows: Vec<_> = t.rows.iter().rev().take(3).cloned().collect();
    *t = Default::default();
    t.page(PEER, rows);
    s.rest();
    let from = pos2(HAND.x, 300.);
    // Up means newer, and a tap means nothing.
    s.swipe(from, -30.);
    s.finger(from - vec2(0., 180.), egui::TouchPhase::End);
    s.finger(from, egui::TouchPhase::Start);
    s.finger(from, egui::TouchPhase::End);
    s.rest();
    assert_eq!(s.requests(), 0);
    s.swipe(from, 40.);
    assert_eq!(s.requests(), 0);
    s.finger(from + vec2(0., 240.), egui::TouchPhase::End);
    s.rest();
    assert_eq!(s.requests(), 1);
    // The list of chats has fingers of its own.
    s.m.commands.clear();
    s.m.timelines.get_mut(&PEER).unwrap().loading = false;
    let list = pos2(120., 300.);
    s.swipe(list, 40.);
    s.finger(list + vec2(0., 240.), egui::TouchPhase::End);
    s.rest();
    assert_eq!(s.requests(), 0);
}

/// A finger in a window above a short history belongs to that window.
#[test]
fn a_finger_in_a_window_above_the_history_asks_for_nothing() {
    let mut s = stand(500);
    let t = s.m.timelines.get_mut(&PEER).unwrap();
    let rows: Vec<_> = t.rows.iter().rev().take(3).cloned().collect();
    *t = Default::default();
    t.page(PEER, rows);
    s.rest();
    let over = |s: &mut Stand, events: Vec<Event>| {
        s.time += 1. / 60.;
        let input = egui::RawInput {
            focused: true,
            time: Some(s.time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000., 700.))),
            events,
            ..Default::default()
        };
        let mut settings = Settings {
            profile: false,
            ..Default::default()
        };
        let m = &mut s.m;
        let out = s.ctx.run_ui(input, |ui| {
            let palette = settings.theme.palette(false);
            chats::render(ui, m, &mut settings, palette, &mut Default::default());
            egui::Modal::new(egui::Id::unique("probe")).show(ui.ctx(), |ui| {
                ui.set_min_size(vec2(300., 300.));
                ui.label("Окно");
            });
        });
        out.drop_without_applying_deltas();
    };
    let from = pos2(650., 300.);
    for _ in 0..5 {
        over(&mut s, vec![]);
    }
    let before = s.requests();
    let touch = |pos: Pos2, phase| {
        let mut events = vec![
            Event::Touch {
                device_id: egui::TouchDeviceId(1),
                id: egui::TouchId(1),
                phase,
                pos,
                force: None,
            },
            Event::PointerMoved(pos),
        ];
        if phase != egui::TouchPhase::Move {
            events.push(Event::PointerButton {
                pos,
                pressed: phase == egui::TouchPhase::Start,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            });
        }
        events
    };
    over(&mut s, touch(from, egui::TouchPhase::Start));
    for step in 1..=4 {
        over(
            &mut s,
            touch(from + vec2(0., 20. * step as f32), egui::TouchPhase::Move),
        );
    }
    over(&mut s, touch(from + vec2(0., 80.), egui::TouchPhase::End));
    for _ in 0..30 {
        over(&mut s, vec![]);
    }
    assert_eq!(s.requests(), before);
}
