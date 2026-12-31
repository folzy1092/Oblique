// SPDX-License-Identifier: GPL-3.0-or-later
//! Native offline Lab checks of the actual pane header and worker command path.
#![cfg(feature = "lab")]
use super::*;
use egui::{Modifiers, PointerButton};
use oblique_telegram::PeerId;

fn fixture() -> (tempfile::TempDir, Lab) {
    fixture_rows(10)
}

fn fixture_rows(messages: usize) -> (tempfile::TempDir, Lab) {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("pinned-bar"), false);
    crate::model::fixture::load(&mut lab.app.model, 3, messages);
    lab.app.go(Page::Chats);
    lab.app.model.notice = None;
    lab.app.model.commands.clear();
    (dir, lab)
}

fn labels(lab: &mut Lab, label: &str) -> Vec<Pos2> {
    let output = lab.draw(vec![]);
    let mut centers: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == label => {
                let at = crate::text_layout_bounds(t).center();
                s.clip_rect.contains(at).then_some(at)
            }
            _ => None,
        })
        .collect();
    centers.sort_by(|a, b| a.x.total_cmp(&b.x));
    centers
}

fn toolbar(lab: &mut Lab, pane: crate::chats::pinned_bar::Pane) -> Option<Pos2> {
    lab.draw(vec![]);
    lab.ctx
        .data_mut(|d| d.get_temp(crate::chats::pinned_bar::toolbar_test_id(pane)))
}

fn click(lab: &mut Lab, pos: Pos2) {
    let event = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    lab.draw(vec![Event::PointerMoved(pos), event(true)]);
    lab.draw(vec![event(false)]);
    lab.draw(vec![]);
}

#[test]
fn automatically_loaded_pinned_header_and_passive_jump_does_not_read_history() {
    use crate::chats::pinned_bar::{self, Pane, Phase};
    let (_dir, mut lab) = fixture();
    for _ in 0..3 {
        lab.draw(vec![]);
    }
    assert!(lab.app.model.pinned_bars.is_open(Pane::Primary));
    assert!(toolbar(&mut lab, Pane::Primary).is_some());
    assert!(toolbar(&mut lab, Pane::Secondary).is_none());
    let key = pinned_bar::current_key(
        &lab.app.model,
        lab.app.settings.theme.streamer,
        Pane::Primary,
        true,
    )
    .unwrap();
    let shown = lab.app.model.pinned_bars.shown(key, true).unwrap();
    assert!(shown.phase == Phase::Ready && shown.complete);
    assert!(!shown.ids.unwrap().is_empty());
    let before = lab.app.model.dialog(PeerId(1)).unwrap().read_inbox_max_id;
    let jump = labels(&mut lab, "Перейти");
    assert_eq!(jump.len(), 1);
    click(&mut lab, jump[0]);
    assert!(lab.app.model.timelines[&PeerId(1)].passive);
    assert_eq!(
        lab.app.model.dialog(PeerId(1)).unwrap().read_inbox_max_id,
        before
    );
    lab.draw_input(egui::RawInput {
        focused: false,
        ..Default::default()
    });
    assert!(!lab.app.model.pinned_bars.is_open(Pane::Primary));
    for _ in 0..3 {
        lab.draw(vec![]);
    }
    assert!(lab.app.model.pinned_bars.is_open(Pane::Primary));
}

#[test]
fn actual_split_resize_revokes_only_secondary_pinned_bar() {
    use crate::chats::pinned_bar::Pane;
    let (_dir, mut lab) = fixture();
    lab.app.model.split_pick = true;
    lab.app.model.open(PeerId(2));
    crate::model::fixture::populate(&mut lab.app.model, PeerId(2), 10);
    for _ in 0..3 {
        lab.draw(vec![]);
    }
    assert_eq!(lab.app.model.drawn, [Some(PeerId(1)), Some(PeerId(2))]);
    let primary = toolbar(&mut lab, Pane::Primary).unwrap();
    let secondary = toolbar(&mut lab, Pane::Secondary).unwrap();
    assert!(primary.x < secondary.x);
    assert!(lab.app.model.pinned_bars.is_open(Pane::Primary));
    assert!(lab.app.model.pinned_bars.is_open(Pane::Secondary));
    lab.viewport = egui::vec2(900., 650.);
    lab.draw(vec![]);
    assert!(!lab.app.model.pinned_bars.is_open(Pane::Secondary));
    assert!(lab.app.model.pinned_bars.is_open(Pane::Primary));
}

#[test]
fn streamer_revokes_closed_pin_entry_without_a_network_read() {
    use crate::chats::pinned_bar::Pane;
    let (_dir, mut lab) = fixture();
    for _ in 0..3 {
        lab.draw(vec![]);
    }
    let at = toolbar(&mut lab, Pane::Primary).unwrap();
    lab.app
        .settings
        .theme
        .streamer
        .set(crate::streamer::MODE, true);
    assert!(toolbar(&mut lab, Pane::Primary).is_none());
    click(&mut lab, at);
    assert!(!lab.app.model.pinned_bars.is_open(Pane::Primary));
    assert!(
        !lab.app
            .model
            .commands
            .iter()
            .any(|c| matches!(c, oblique_telegram::Command::ReadPins { .. }))
    );
}

#[test]
fn pinned_header_preserves_the_visible_scrolled_history_row() {
    use crate::chats::pinned_bar::Pane;
    use egui::{MouseWheelUnit, TouchPhase};
    let (_dir, mut lab) = fixture_rows(140);
    let peer = PeerId(1);
    let timeline = lab.app.model.timelines.get_mut(&peer).unwrap();
    timeline.end = true;
    for row in &mut timeline.rows {
        row.text = format!("anchor fixture {}", row.id.0);
    }
    for _ in 0..5 {
        lab.draw(vec![]);
    }
    let button = toolbar(&mut lab, Pane::Primary).unwrap();
    click(&mut lab, button); // dismiss the automatically loaded header
    let visible_rows = |lab: &mut Lab| -> Vec<(String, Pos2)> {
        lab.draw(vec![])
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text().starts_with("anchor fixture ") => {
                    let at = crate::text_layout_bounds(t).center();
                    s.clip_rect
                        .contains(at)
                        .then(|| (t.galley.text().to_owned(), at))
                }
                _ => None,
            })
            .collect()
    };
    let rows = visible_rows(&mut lab);
    let at = rows[rows.len() / 2].1;
    for _ in 0..8 {
        lab.draw(vec![
            Event::PointerMoved(at),
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: egui::vec2(0., 120.),
                phase: TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    for _ in 0..60 {
        lab.draw(vec![]);
    }
    assert!(!lab.app.model.timelines[&peer].at_bottom);
    let rows = visible_rows(&mut lab);
    let (label, before) = rows[rows.len() / 2].clone();
    let button = toolbar(&mut lab, Pane::Primary).unwrap();
    click(&mut lab, button);
    for _ in 0..5 {
        lab.draw(vec![]);
    }
    let after = labels(&mut lab, &label)
        .into_iter()
        .min_by(|a, b| (a.y - before.y).abs().total_cmp(&(b.y - before.y).abs()))
        .expect("settled row remains visible");
    assert!(
        (after.y - before.y).abs() <= 2.,
        "pin header moved the history row by {}px",
        after.y - before.y
    );
}

#[test]
fn connection_repair_revokes_pending_pin_without_discarding_the_chat() {
    use crate::chats::pinned_bar::{self, Demand, Pane};
    let (_dir, mut lab) = fixture();
    lab.draw(vec![]);
    let streamer = lab.app.settings.theme.streamer;
    let key = pinned_bar::current_key(&lab.app.model, streamer, Pane::Primary, true)
        .expect("the actual current pane");
    pinned_bar::close_all(&mut lab.app.model);
    lab.app.model.commands.clear();
    let demands = lab.app.model.pinned_bars.auto_open(key, true);
    let [
        Demand::Read {
            request, ticket, ..
        },
    ] = demands.as_slice()
    else {
        panic!("expected a fresh read");
    };
    let (request, ticket) = (*request, ticket.clone());
    for demand in demands {
        pinned_bar::dispatch(&lab.ctx, &mut lab.app.model, streamer, demand, true);
    }
    assert_eq!(ticket.strong_count(), 1);
    let before = lab.app.model.timelines[&key.peer].rows.len();
    lab.app.receive(&lab.ctx, tg::Event::Repairing);
    assert_eq!(ticket.strong_count(), 0);
    assert!(!lab.app.model.pinned_bars.is_open(Pane::Primary));
    assert!(lab.app.model.shows_chats() && !lab.app.model.online());
    assert_eq!(lab.app.model.primary, Some(key.peer));
    assert_eq!(lab.app.model.timelines[&key.peer].rows.len(), before);
    assert!(
        !lab.app
            .model
            .commands
            .iter()
            .any(|c| matches!(c, tg::Command::ReadPins { .. }))
    );
    lab.app.receive(
        &lab.ctx,
        tg::Event::Pins {
            scope: key.scope,
            pane: key.pane.wire(),
            request,
            peer: key.peer,
            ids: Some(vec![tg::MessageId(1)]),
            rows: vec![],
            complete: true,
            needs_refresh: false,
            deferred: false,
        },
    );
    assert!(!lab.app.model.pinned_bars.is_open(Pane::Primary));
}

#[test]
fn loaded_pin_header_is_revoked_on_repair_and_reloaded_only_after_chat_proof() {
    use crate::chats::pinned_bar::{self, Pane};
    let (_dir, mut lab) = fixture();
    for _ in 0..3 {
        lab.draw(vec![]);
    }
    let peer = PeerId(1);
    let streamer = lab.app.settings.theme.streamer;
    let key = pinned_bar::current_key(&lab.app.model, streamer, Pane::Primary, true).unwrap();
    assert!(lab.app.model.pinned_bars.panel_visible(key));
    let before = lab.app.model.timelines[&peer].rows.len();
    let dialogs = lab.app.model.dialogs.clone();
    lab.app.receive(&lab.ctx, tg::Event::Repairing);
    assert!(lab.app.model.shows_chats() && !lab.app.model.online());
    assert!(!lab.app.model.pinned_bars.is_open(Pane::Primary));
    assert_eq!(lab.app.model.timelines[&peer].rows.len(), before);
    assert!(toolbar(&mut lab, Pane::Primary).is_none());
    lab.app
        .receive(&lab.ctx, tg::Event::Auth(tg::Auth::Authorized));
    assert!(lab.app.model.waits(peer).is_some());
    assert!(toolbar(&mut lab, Pane::Primary).is_none());
    assert!(!lab.app.model.pinned_bars.is_open(Pane::Primary));
    lab.app.receive(
        &lab.ctx,
        tg::Event::Dialogs {
            archived: false,
            dialogs,
            more: false,
        },
    );
    assert!(lab.app.model.waits(peer).is_none());
    for _ in 0..5 {
        lab.draw(vec![]);
    }
    let key = pinned_bar::current_key(&lab.app.model, streamer, Pane::Primary, true).unwrap();
    assert!(lab.app.model.pinned_bars.is_open(Pane::Primary));
    assert!(lab.app.model.pinned_bars.panel_visible(key));
}
