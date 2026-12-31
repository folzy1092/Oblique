// SPDX-License-Identifier: GPL-3.0-or-later
//! Native offline App proof: logic-only privacy boundaries revoke copy leases.
#![cfg(feature = "lab")]
use super::*;
use egui::{Modifiers, OutputCommand};
use oblique_telegram::{MessageId, PeerId, RowEnd, inline_buttons::Keyboard};
use std::sync::Arc;

const PEER: PeerId = PeerId(1);

fn fixture() -> (tempfile::TempDir, Lab) {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("inline-copy"), false);
    crate::model::fixture::load(&mut lab.app.model, 3, 5);
    lab.app.go(Page::Chats);
    let t = lab.app.model.timelines.get_mut(&PEER).unwrap();
    let row = t.rows.back_mut().unwrap();
    assert!(row.id.0 > 0);
    row.extra.inline = Some(Arc::new(Keyboard::lab()));
    row.byline.end = RowEnd::Buttons;
    t.passive = true;
    lab.app.model.commands.clear();
    (dir, lab)
}

fn no_copy(out: &egui::FullOutput) {
    assert!(
        !out.platform_output
            .commands
            .iter()
            .any(|c| matches!(c, OutputCommand::CopyText(_)))
    );
}
fn label(lab: &mut Lab, text: &str) -> Pos2 {
    let start = Instant::now();
    let mut previous: Option<Pos2> = None;
    loop {
        let out = lab.draw(vec![]);
        no_copy(&out);
        let current = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == text => {
                    let pos = crate::text_layout_bounds(t).center();
                    s.clip_rect.contains(pos).then_some(pos)
                }
                _ => None,
            })
            .max_by(|a, b| a.y.total_cmp(&b.y));
        // The pin header also has a «Далее» button above the history,
        // and it can appear after the first frame. Use the lower stable
        // label in the actual message body, not the header or stale geometry.
        if let Some(pos) = current
            && previous.is_some_and(|old| old.distance(pos) < 0.5)
        {
            return pos;
        }
        previous = current;
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "missing label {text}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}
fn click(lab: &mut Lab, pos: Pos2, button: PointerButton) {
    let event = |pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    };
    no_copy(&lab.draw(vec![Event::PointerMoved(pos), event(true)]));
    no_copy(&lab.draw(vec![event(false)]));
}

fn logic_only(lab: &mut Lab, raw: RawInput) {
    let ctx = lab.ctx.clone();
    let mut frame = eframe::Frame::_new_kittest();
    let _ = ctx.run_logic(&raw, |ctx| lab.app.logic(ctx, &mut frame));
}

#[test]
fn inline_copy_does_not_resurrect_after_closed_then_reopened_events() {
    for group in [false, true] {
        let (_dir, mut lab) = fixture();
        // Keep the exact loaded keyboard Arc across both authority updates.
        let allowed = oblique_telegram::GroupDetails {
            kind: oblique_telegram::GroupKind::Group,
            members: Some(3),
            role: Some(oblique_telegram::GroupRole::Member),
            protected: false,
            admin: Box::new([]),
            personal: None,
            defaults: None,
            community: false,
        };
        if group {
            let index = lab
                .app
                .model
                .dialogs
                .iter()
                .position(|d| d.peer == PEER)
                .unwrap();
            lab.app.model.dialogs[index].group = Some(Arc::new(
                oblique_telegram::GroupInfo::Active(allowed.clone()),
            ));
        }
        let at = label(&mut lab, "Далее");
        click(&mut lab, at, PointerButton::Secondary);
        let menu = label(&mut lab, "Скопировать callback");
        assert!(crate::chats::inline_copy_pending(&lab.ctx));
        let before = lab.app.model.timelines[&PEER]
            .rows
            .back()
            .unwrap()
            .extra
            .inline
            .as_ref()
            .unwrap()
            .clone();
        let events = if group {
            let mut denied = allowed.clone();
            denied.personal = Some(oblique_telegram::Limits {
                actions: Box::new([oblique_telegram::GroupAction::ViewMessages]),
                until_date: 0,
            });
            vec![
                tg::Event::Groups(vec![(
                    PEER,
                    Arc::new(oblique_telegram::GroupInfo::Active(denied)),
                )]),
                tg::Event::Groups(vec![(
                    PEER,
                    Arc::new(oblique_telegram::GroupInfo::Active(allowed.clone())),
                )]),
            ]
        } else {
            vec![
                tg::Event::Sharing(vec![(PEER, true)]),
                tg::Event::Sharing(vec![(PEER, false)]),
            ]
        };
        // Same production receive function as the 64-event poll loop;
        // no UI pass between restriction and subsequent reopening.
        for event in events {
            lab.app.receive(&lab.ctx, event);
            assert!(
                !crate::chats::inline_copy_pending(&lab.ctx),
                "lease survived authority boundary"
            );
        }
        let after = lab.app.model.timelines[&PEER]
            .rows
            .back()
            .unwrap()
            .extra
            .inline
            .as_ref()
            .unwrap();
        assert!(
            Arc::ptr_eq(&before, after),
            "unchanged keyboard proves sticky authority fence"
        );
        click(&mut lab, menu, PointerButton::Primary);
        assert!(!crate::chats::inline_copy_pending(&lab.ctx));
        assert!(lab.app.model.commands.iter().all(|c| !matches!(
            c,
            tg::Command::Send { .. } | tg::Command::CopyMessageLink { .. }
        )));
    }
}

#[test]
fn inline_copy_repairing_revokes_menu_until_chat_and_row_confirmed() {
    let (_dir, mut lab) = fixture();
    let at = label(&mut lab, "Далее");
    click(&mut lab, at, PointerButton::Secondary);
    let menu = label(&mut lab, "Скопировать callback");
    assert!(crate::chats::inline_copy_pending(&lab.ctx));
    let target = lab.app.model.timelines[&PEER].rows.back().unwrap().id;
    lab.app.receive(&lab.ctx, tg::Event::Repairing);
    assert!(!crate::chats::inline_copy_pending(&lab.ctx));
    assert!(lab.app.model.shows_chats());
    assert!(lab.app.model.waits_for(PEER, target).is_some());
    lab.app
        .receive(&lab.ctx, tg::Event::Auth(tg::Auth::Authorized));
    assert!(!crate::chats::inline_copy_pending(&lab.ctx));
    assert!(lab.app.model.waits_for(PEER, target).is_some());
    // The old cached row remains, but cannot supply a new callback witness
    // before this connection has confirmed its chat and message.
    let out = lab.draw(vec![]);
    no_copy(&out);
    assert!(out.shapes.iter().all(|s| !matches!(&s.shape, Shape::Text(t)
        if t.galley.text() == "Далее" || t.galley.text() == "Скопировать callback")));
    click(&mut lab, menu, PointerButton::Primary);
    assert!(!crate::chats::inline_copy_pending(&lab.ctx));
}

#[test]
fn inline_copy_menu_and_press_are_revoked_without_paint() {
    for case in 0..4 {
        let (_dir, mut lab) = fixture();
        let at = label(&mut lab, "Далее");
        click(&mut lab, at, PointerButton::Secondary);
        let menu = label(&mut lab, "Скопировать callback");
        assert!(crate::chats::inline_copy_pending(&lab.ctx));
        let mut raw = RawInput {
            focused: true,
            ..Default::default()
        };
        match case {
            0 => raw.focused = false,
            1 => lab.app.desk.hidden = true,
            2 => lab.app.desk.screen_locked = true,
            3 => raw.events = vec![Event::WindowFocused(false), Event::WindowFocused(true)],
            _ => unreachable!(),
        }
        if case == 3 {
            // egui 0.38 run_logic only imports window state, not queued
            // input events. Exercise the next real UI pass, with loss and
            // recovery delivered together before any menu can process input.
            raw.events.extend([
                Event::PointerMoved(menu),
                Event::PointerButton {
                    pos: menu,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                Event::PointerButton {
                    pos: menu,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ]);
            no_copy(&lab.draw_input(raw));
        } else {
            logic_only(&mut lab, raw);
        }
        assert!(
            !crate::chats::inline_copy_pending(&lab.ctx),
            "menu lease survived focus or privacy boundary {case}"
        );
        lab.app.desk.hidden = false;
        lab.app.desk.screen_locked = false;
        logic_only(
            &mut lab,
            RawInput {
                focused: true,
                ..Default::default()
            },
        );
        click(&mut lab, menu, PointerButton::Primary);
        assert!(!crate::chats::inline_copy_pending(&lab.ctx));
        assert!(lab.app.model.commands.iter().all(|c| !matches!(
            c,
            tg::Command::Send { .. } | tg::Command::CopyMessageLink { .. }
        )));
    }
    // A held right press cannot create a fresh menu after losing focus.
    let (_dir, mut lab) = fixture();
    let at = label(&mut lab, "Далее");
    let right = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    no_copy(&lab.draw(vec![Event::PointerMoved(at), right(true)]));
    assert!(crate::chats::inline_copy_pending(&lab.ctx));
    logic_only(
        &mut lab,
        RawInput {
            focused: false,
            ..Default::default()
        },
    );
    assert!(!crate::chats::inline_copy_pending(&lab.ctx));
    no_copy(&lab.draw(vec![right(false)]));
    assert!(!crate::chats::inline_copy_pending(&lab.ctx));
    assert_ne!(
        lab.app.model.timelines[&PEER].rows.back().unwrap().id,
        MessageId(0)
    );
}
