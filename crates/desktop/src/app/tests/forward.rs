// SPDX-License-Identifier: GPL-3.0-or-later
//! A confirmed forward inside the whole program (OB-FORWARD-01).
use super::chat_removal::{notice, poll, unlock};
use super::*;
use crate::chats::forward::{UNCERTAIN, confirmed};
use tg::{ForwardOutcome, PeerId};

/// A real profile with the chats of the stand.
fn open(temp: &tempfile::TempDir) -> Lab {
    let root = crate::lab_dir(temp).unwrap().join("forward");
    let mut lab = slot_lab(&root, true);
    let store = &lab.app.local.as_ref().unwrap().store;
    let owner = oblique_store::Record::Owner(1);
    store.write(owner, &900i64.to_le_bytes()).unwrap();
    let m = &mut lab.app.model;
    crate::model::fixture::load(m, 6, 10);
    m.offline_fixture = false;
    let defaults = tg::NotifyDefaults {
        owner: Some(PeerId(900)),
        ..Default::default()
    };
    m.ingest(m.scope, tg::Event::NotifyDefaults(defaults));
    m.commands.clear();
    lab
}

#[test]
fn another_page_the_lock_and_another_account_withdraw_a_confirmed_forward() {
    for case in 0..3 {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = open(&temp);
        lab.app.go(Page::Chats);
        let (_, ticket) = confirmed(&mut lab.app.model, 3, PeerId(2));
        assert_eq!(ticket.strong_count(), 1);
        match case {
            0 => lab.app.go(Page::Settings),
            1 => lab.app.request_protection(&lab.ctx, AfterSave::Lock),
            _ => lab.app.defer(AfterSave::Switch(2)),
        }
        assert_eq!(ticket.strong_count(), 0, "{case}");
        assert!(lab.app.model.forward.is_none() && notice(&lab) == UNCERTAIN);
    }
}

/// The lock waits for another answer and hears this one as well.
#[test]
fn a_doubt_which_ends_during_the_lock_does_not_come_back() {
    for answered in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = open(&temp);
        let m = &mut lab.app.model;
        let (removal, _ticket) = crate::chats::removal::confirmed(m, PeerId(4));
        let (request, _) = confirmed(m, 3, PeerId(2));
        network::attach_idle_worker(&mut lab);
        lab.app.lock(&lab.ctx.clone());
        poll(&mut lab);
        assert_eq!(notice(&lab), UNCERTAIN);
        let m = &mut lab.app.model;
        if answered {
            let outcome = ForwardOutcome::Sent;
            m.ingest(m.scope, tg::Event::Forwarded { request, outcome });
        }
        let removed = tg::Event::ChatRemoved {
            request: removal,
            peer: PeerId(4),
            result: Ok(true),
        };
        m.ingest(m.scope, removed);
        wait_for_slot(&mut lab);
        unlock(&mut lab);
        assert_eq!(notice(&lab), if answered { "" } else { UNCERTAIN });
        lab.app.local.take().unwrap().finish();
    }
}

#[test]
fn actual_app_multi_forward_hides_ordinary_panes_and_revokes_raw_focus_before_dispatch() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = open(&temp);
    network::attach_idle_worker(&mut lab);
    lab.app.startup.lab = true;
    lab.app.go(Page::Chats);
    lab.app.model.notice = None;
    let peer = lab.app.model.primary.unwrap();
    let timeline = lab.app.model.timelines.get_mut(&peer).unwrap();
    timeline.passive = true;
    let row = timeline.rows.back_mut().unwrap();
    row.text = "Synthetic multi-forward source".into();
    row.extra.mark = 123456;
    let id = row.id;
    let position = |lab: &mut Lab, label: &str| {
        for _ in 0..8 {
            if let Some(pos) = lab.draw(vec![]).shapes.iter().find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == label => {
                    let pos = crate::text_layout_bounds(t).center();
                    s.clip_rect.contains(pos).then_some(pos)
                }
                _ => None,
            }) {
                return pos;
            }
        }
        panic!("missing visible label: {label}");
    };
    let click = |lab: &mut Lab, pos: Pos2, button: PointerButton| {
        let edge = |pressed| Event::PointerButton {
            pos,
            pressed,
            button,
            modifiers: Default::default(),
        };
        lab.draw(vec![Event::PointerMoved(pos), edge(true)]);
        lab.draw(vec![edge(false)]);
    };
    let start = position(&mut lab, "Synthetic multi-forward source");
    let before = lab.app.model.dialog(peer).unwrap().read_inbox_max_id;
    click(&mut lab, start, PointerButton::Secondary);
    let menu = position(&mut lab, "Выбрать сообщения");
    click(&mut lab, menu, PointerButton::Primary);
    for _ in 0..4 {
        // Real keyboard/pointer acceptance deliberately settles for 500 ms.
        // Advance the actual egui input clock rather than clicking a disabled
        // button after four rapid synthetic frames.
        let time = lab.ctx.input(|i| i.time) + 0.2;
        lab.draw_input(RawInput {
            time: Some(time),
            ..Default::default()
        });
        assert_eq!(lab.app.client.as_ref().unwrap().shown(), [None; 2]);
        assert_eq!(lab.app.model.drawn, [None; 2]);
        assert!(lab.app.model.forward_selection.blocking());
        assert!(lab.app.model.forward.is_none());
        assert_eq!(
            lab.app.model.dialog(peer).unwrap().read_inbox_max_id,
            before
        );
        assert!(
            lab.app
                .model
                .typing
                .remaining(peer, Instant::now())
                .is_none()
        );
    }
    let choose = position(&mut lab, "Выбрать получателя");
    click(&mut lab, choose, PointerButton::Primary);
    assert!(lab.app.model.forward.is_some());
    let before = lab.app.start.let_through;
    // Focus loss wins even if a raw gain arrives in the same frame and no
    // ordinary chat/recipient painter has consumed the earlier loss.
    lab.draw(vec![
        Event::WindowFocused(false),
        Event::WindowFocused(true),
    ]);
    assert!(lab.app.model.forward.is_none());
    assert!(lab.app.model.forward_selection.current_source().is_none());
    assert_eq!(lab.app.start.let_through, before);
    assert!(
        lab.app
            .model
            .pending
            .iter()
            .all(|p| p.peer != peer || p.forward.is_none())
    );
    assert!(
        lab.app.model.timelines[&peer]
            .rows
            .iter()
            .any(|r| r.id == id)
    );
    lab.app.local.take().unwrap().finish();
}
