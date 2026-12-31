// SPDX-License-Identifier: GPL-3.0-or-later
use super::LAID;
use crate::{chats, model::Model, model::fixture, profile::Settings};
use eframe::egui::{self, Event, Pos2, Rect, Shape, Vec2, pos2, vec2};
use oblique_telegram::{AccountId, Message, MessageId, PeerId, Scope, TextKind};
use std::collections::BTreeMap;

const PEER: PeerId = PeerId(2);
const HAND: Pos2 = pos2(700., 330.);

struct Stand {
    ctx: egui::Context,
    m: Model,
    time: f64,
    size: Vec2,
    /// The first line of each message on the screen and its place.
    seen: BTreeMap<i32, f32>,
    laid: usize,
}

/// Between one and forty lines, on several days.
fn row(id: i32) -> Message {
    let lines = [1, 7, 1, 1, 40, 2, 1, 16, 3, 1, 28][id as usize % 11];
    Message {
        byline: Default::default(),
        extra: Default::default(),
        peer: PEER,
        id: MessageId(id),
        outgoing: id % 5 == 0,
        edited: false,
        date: 1_700_000_000 + id * 9_000,
        text: format!("row {id}.{}", "\nnext".repeat(lines - 1)),
        document: None,
        text_kind: TextKind::Plain,
    }
}

fn stand(rows: std::ops::RangeInclusive<i32>) -> Stand {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 3, 5);
    m.open(PEER);
    m.commands.clear();
    let t = m.timelines.get_mut(&PEER).unwrap();
    *t = Default::default();
    t.page(PEER, rows.map(row).collect());
    let mut s = Stand {
        ctx: Default::default(),
        m,
        time: 0.,
        size: vec2(1000., 700.),
        seen: Default::default(),
        laid: 0,
    };
    s.rest();
    s
}

impl Stand {
    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1. / 60.;
        let input = egui::RawInput {
            focused: true,
            time: Some(self.time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            events,
            ..Default::default()
        };
        let mut settings = Settings {
            profile: false,
            ..Default::default()
        };
        LAID.set(0);
        let m = &mut self.m;
        let mut out = self.ctx.run_ui(input, |ui| {
            let palette = settings.theme.palette(false);
            chats::render(ui, m, &mut settings, palette, &mut Default::default());
        });
        out.textures_delta.clear();
        self.laid = LAID.get();
        self.seen.clear();
        for shape in &out.shapes {
            let Shape::Text(t) = &shape.shape else {
                continue;
            };
            let bounds = crate::text_layout_bounds(t);
            // The list of chats and the search show the same words.
            if bounds.left() > 330.
                && shape.clip_rect.intersects(bounds)
                && let Some(rest) = t.galley.text().strip_prefix("row ")
                && let Some((id, _)) = rest.split_once('.')
            {
                self.seen.insert(id.parse().unwrap(), t.pos.y);
            }
        }
    }

    fn rest(&mut self) {
        for _ in 0..90 {
            self.frame(vec![]);
        }
    }

    fn turn(&mut self, y: f32) {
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

    /// Turns the wheel once and follows every row until the end. All of them
    /// have to move together, never further than the wheel.
    fn climb(&mut self, by: f32) -> Result<f32, String> {
        let mut way = 0.;
        for step in 0..30 {
            let before = self.seen.clone();
            if step == 0 {
                self.turn(by);
            } else {
                self.frame(vec![]);
            }
            let moves: Vec<_> = before
                .iter()
                .filter_map(|(id, y)| Some((*id, self.seen.get(id)? - y)))
                .collect();
            let first = moves.first().ok_or("no row has stayed")?.1;
            if moves.iter().any(|(_, m)| (m - first).abs() > 0.6) {
                return Err(format!("the rows part in step {step}: {moves:?}"));
            }
            way += first;
            if !(-0.6..=by + 0.6).contains(&way) {
                return Err(format!("{way} instead of {by} in step {step}: {moves:?}"));
            }
        }
        Ok(way)
    }

    fn t(&mut self) -> &mut crate::model::Timeline {
        self.m.timelines.get_mut(&PEER).unwrap()
    }

    fn climb_by(&mut self, y: f32) {
        self.turn(y);
        for _ in 0..30 {
            self.frame(vec![]);
        }
    }

    fn top(&self) -> i32 {
        *self.seen.first_key_value().unwrap().0
    }
}

#[test]
fn reading_back_moves_the_text_as_far_as_the_wheel() {
    let mut s = stand(1..=40);
    assert!(s.seen.contains_key(&40), "{:?}", s.seen);
    let mut turns = 0;
    while s.top() > 4 {
        let way = s.climb(50.).unwrap_or_else(|e| panic!("turn {turns}: {e}"));
        assert!((way - 50.).abs() < 0.7, "turn {turns}: {way}");
        turns += 1;
    }
    assert!(turns > 40, "{turns}");
}

#[test]
fn a_page_which_comes_while_the_wheel_turns_leaves_the_text_in_its_place() {
    let mut s = stand(61..=100);
    while s.top() > 64 {
        s.climb(90.).unwrap();
    }
    for first in [31, 1] {
        s.turn(40.);
        let before = s.seen.clone();
        let t = s.m.timelines.get_mut(&PEER).unwrap();
        // The next request can be under way before the page is shown.
        t.loading = true;
        t.page(PEER, (first..first + 30).map(row).collect());
        s.frame(vec![]);
        let kept: Vec<_> = before
            .iter()
            .filter_map(|(id, y)| Some(s.seen.get(id)? - y))
            .collect();
        assert!(!kept.is_empty());
        assert!(kept.iter().all(|m| (-0.6..=40.6).contains(m)), "{kept:?}");
        s.rest();
        while s.top() > first + 3 {
            s.climb(90.).unwrap();
        }
    }
}

#[test]
fn rows_which_have_changed_out_of_sight_are_measured_again() {
    let mut s = stand(1..=66);
    while s.top() > 60 {
        s.climb(120.).unwrap();
    }
    let t = s.m.timelines.get_mut(&PEER).unwrap();
    for id in 50..58 {
        let mut other = row(id);
        other.text = format!("row {id}.{}", "\nnext".repeat(20));
        t.upsert(other);
    }
    s.rest();
    while s.top() > 52 {
        s.climb(50.).unwrap();
    }
}

/// The changed row stands directly above the view, so that it comes in with
/// the first step of the wheel.
#[test]
fn a_row_which_changes_just_above_the_view_does_not_push_it() {
    for change in ["edit", "reaction", "unread", "scale"] {
        let mut s = stand(1..=66);
        let i = s.m.indices[&PEER];
        let dialog = &mut s.m.dialogs[i];
        (dialog.unread, dialog.read_inbox_max_id) = (17, MessageId(49));
        let t = s.t();
        t.passive = true;
        t.begin_at(MessageId(51));
        s.rest();
        assert_eq!(s.top(), 51);
        match change {
            "edit" => {
                let mut other = row(50);
                other.text = format!("row 50.{}", "\nnext".repeat(20));
                s.t().upsert(other);
            }
            "reaction" => {
                for id in 40..51 {
                    s.t().set_reaction_counts(MessageId(id), vec![("👍", 1)]);
                }
            }
            "unread" => s.m.dialogs[i].unread = 0,
            _ => s.ctx.set_pixels_per_point(1.25),
        }
        s.rest();
        while s.top() > 45 {
            let way = s.climb(50.).unwrap_or_else(|e| panic!("{change}: {e}"));
            assert!((way - 50.).abs() < 0.9, "{change}: {way}");
        }
    }
}

#[test]
fn a_message_which_gets_shorter_while_the_view_moves_leaves_its_neighbour_there() {
    let mut s = stand(1..=66);
    s.t().begin_at(MessageId(59));
    s.rest();
    // Forty lines, all but the last few above the view.
    while !s.seen.get(&59).is_some_and(|y| *y < -400.) {
        s.climb_by(-60.);
    }
    s.turn(-6.);
    let mut short = row(59);
    short.text = "row 59.".into();
    s.t().upsert(short);
    s.frame(vec![]);
    s.rest();
    assert!((59..=60).contains(&s.top()), "{}", s.top());
}

#[test]
fn pulling_the_scroll_bar_down_never_moves_the_text_up() {
    let mut s = stand(1..=1);
    let rows = (1..=600).map(|id| {
        let mut row = row(id);
        row.text = format!("row {id}.{}", "\nnext".repeat(19));
        row
    });
    s.t().page(PEER, rows.collect());
    s.rest();
    let bar = |y: f32| pos2(s.size.x - 7., y);
    let (from, by) = (bar(145.), |y: f32| vec2(0., y));
    let button = |pressed| Event::PointerButton {
        pos: from,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    s.frame(vec![Event::PointerMoved(from)]);
    s.frame(vec![button(true)]);
    s.frame(vec![]);
    let mut last = s.top();
    assert!(last < 200, "the bar was not taken: {last}");
    for y in 1..=12 {
        s.frame(vec![Event::PointerMoved(from + by(y as f32))]);
        s.frame(vec![]);
        assert!(s.top() >= last, "{} after {last} in step {y}", s.top());
        last = s.top();
    }
}

/// The edge of the window is pulled, so each frame has another width.
#[test]
fn another_width_keeps_the_end() {
    let mut s = stand(1..=100);
    for width in (0..20).map(|i| 800. - 2. * i as f32) {
        s.size.x = width;
        s.frame(vec![]);
        assert!(s.seen.contains_key(&100), "{width}: {:?}", s.seen);
        assert!(s.t().at_bottom);
        let first = s.seen.clone();
        s.frame(vec![]);
        assert_eq!(s.seen, first, "{width}");
    }
}

#[test]
fn a_new_message_is_seen_at_the_end_whatever_else_changes() {
    for change in ["removed", "inserted", "older", "width"] {
        let mut s = stand(200..=300);
        match change {
            "removed" => {
                let (peer, ids) = (Some(PEER), vec![MessageId(220)]);
                let event = oblique_telegram::Event::Deleted { peer, ids };
                s.m.ingest(s.m.scope, event);
            }
            "inserted" => {
                s.t().rows.retain(|m| m.id.0 != 220);
                s.t().upsert(row(220));
            }
            "older" => s.t().page(PEER, (100..200).map(row).collect()),
            _ => s.size.x = 790.,
        }
        s.t().upsert(row(301));
        s.frame(vec![]);
        assert!(s.seen.contains_key(&301), "{change}: {:?}", s.seen);
        s.rest();
        assert!(s.t().at_bottom, "{change}");
    }
}

#[test]
fn a_jump_leaves_the_end() {
    let mut s = stand(1..=100);
    assert!(s.t().at_bottom);
    s.t().begin_at(MessageId(40));
    s.frame(vec![]);
    assert_eq!(s.top(), 40);
    s.rest();
    assert_eq!(s.top(), 40);
}

#[test]
fn another_width_keeps_the_first_row() {
    let mut s = stand(1..=66);
    while s.top() > 60 {
        s.climb(120.).unwrap();
    }
    let (top, y) = (s.top(), s.seen[&s.top()]);
    for width in [760., 900., 1000.] {
        s.size.x = width;
        s.frame(vec![]);
        s.frame(vec![]);
        let now = s.seen.get(&top).copied();
        assert!(now.is_some_and(|now| (now - y).abs() < 0.6), "{y} {now:?}");
    }
    while s.top() > 55 {
        s.climb(50.).unwrap();
    }
}

#[test]
fn a_row_which_has_gone_does_not_hold_the_view() {
    let mut s = stand(1..=66);
    let (top, y) = (s.top(), s.seen[&s.top()]);
    let t = s.m.timelines.get_mut(&PEER).unwrap();
    (t.anchor, t.restore) = (Some((MessageId(900), 3.)), true);
    t.at_bottom = false;
    s.frame(vec![]);
    assert_eq!(s.seen.get(&top), Some(&y));
    let t = &s.m.timelines[&PEER];
    assert!(!t.restore && t.anchor.is_some_and(|(id, _)| id.0 <= top));
    while s.top() > 50 {
        s.climb(50.).unwrap();
    }
}

#[test]
fn the_newest_message_stays_in_view_at_the_end() {
    let mut s = stand(1..=120);
    for id in 121..=140 {
        s.m.timelines.get_mut(&PEER).unwrap().upsert(row(id));
        s.frame(vec![]);
        s.frame(vec![]);
        s.frame(vec![]);
        assert!(s.seen.contains_key(&id), "{id} {:?}", s.seen);
        assert!(s.m.timelines[&PEER].at_bottom);
    }
}

#[test]
fn only_one_more_screen_is_laid_out_and_only_after_a_movement() {
    let mut s = stand(1..=10_000);
    // Forty points are the least that a row can take.
    let screen = (s.size.y / 40.) as usize;
    s.turn(120.);
    for _ in 0..30 {
        s.frame(vec![]);
        assert!(s.laid <= 2 * screen + 4, "{}", s.laid);
    }
    s.rest();
    let shown = s.seen.len();
    s.frame(vec![]);
    assert!(s.laid <= shown + 3, "{} for {shown}", s.laid);
}

#[test]
fn a_chat_which_changes_before_its_first_frame_can_be_scrolled() {
    let mut s = stand(1..=30);
    let t = s.m.timelines.get_mut(&PEER).unwrap();
    *t = Default::default();
    t.page(PEER, (1..=30).map(row).collect());
    let (peer, ids) = (Some(PEER), vec![MessageId(3)]);
    s.m.ingest(s.m.scope, oblique_telegram::Event::Deleted { peer, ids });
    s.rest();
    assert!(s.m.timelines[&PEER].anchor.is_some());
    let before = s.top();
    for _ in 0..10 {
        s.climb(300.).unwrap();
    }
    assert!(s.top() < before);
}

#[test]
fn a_chat_opens_at_its_end_in_the_first_frame() {
    for n in [1, 3, 6, 60] {
        let mut s = stand(1..=n);
        let t = s.m.timelines.get_mut(&PEER).unwrap();
        *t = Default::default();
        t.page(PEER, (1..=n).map(row).collect());
        s.ctx = Default::default();
        s.frame(vec![]);
        let first = s.seen.clone();
        assert!(first.contains_key(&n), "{n}: {first:?}");
        assert!(s.m.timelines[&PEER].at_bottom);
        for _ in 0..12 {
            s.frame(vec![]);
            assert_eq!(s.seen, first, "{n}");
        }
    }
}
