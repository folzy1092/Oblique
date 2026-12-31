// SPDX-License-Identifier: GPL-3.0-or-later
//! Native offline Lab checks of the actual pane header and worker command path.
#![cfg(feature = "lab")]
use super::*;
use egui::{Modifiers, PointerButton};
use oblique_telegram::PeerId;

fn fixture() -> (tempfile::TempDir, Lab) {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("pinned-bar"), false);
    crate::model::fixture::load(&mut lab.app.model, 3, 10);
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
fn explicit_pinned_header_reads_and_passive_jump_does_not_read_history() {
    use crate::chats::pinned_bar::{self, Pane, Phase};
    let (_dir, mut lab) = fixture();
    for _ in 0..3 {
        lab.draw(vec![]);
    }
    assert!(!lab.app.model.pinned_bars.is_open(Pane::Primary));
    let buttons = labels(&mut lab, "Закреплённые сообщения");
    assert_eq!(buttons.len(), 1);
    click(&mut lab, buttons[0]);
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
    let buttons = labels(&mut lab, "Закреплённые сообщения");
    assert_eq!(buttons.len(), 2);
    click(&mut lab, buttons[0]);
    let buttons = labels(&mut lab, "Закреплённые сообщения");
    assert_eq!(buttons.len(), 1);
    click(&mut lab, buttons[0]);
    assert!(lab.app.model.pinned_bars.is_open(Pane::Primary));
    assert!(lab.app.model.pinned_bars.is_open(Pane::Secondary));
    lab.viewport = egui::vec2(900., 650.);
    lab.draw(vec![]);
    assert!(!lab.app.model.pinned_bars.is_open(Pane::Secondary));
    assert!(lab.app.model.pinned_bars.is_open(Pane::Primary));
}
