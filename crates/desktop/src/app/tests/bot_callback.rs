// SPDX-License-Identifier: GPL-3.0-or-later
//! Native actual App: explicit current direct bot button only. Lab dispatch
//! never calls a real bot; the synthetic typed account tests prove the RPC.
use super::*;
use std::sync::Arc;
use tg::{
    PeerId, RowEnd,
    folder_projection::{DialogMetadata, Kind},
    inline_buttons::Keyboard,
};
const PEER: PeerId = PeerId(1);

fn input() -> RawInput {
    let mut raw = RawInput {
        focused: true,
        ..Default::default()
    };
    let viewport = raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
    viewport.focused = Some(true);
    viewport.minimized = Some(false);
    raw
}

fn fixture() -> (tempfile::TempDir, Lab) {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("bot-callback"), false);
    crate::model::fixture::load(&mut lab.app.model, 3, 5);
    lab.app.go(Page::Chats);
    let scope = lab.app.model.scope;
    lab.app
        .model
        .ingest(scope, tg::Event::Auth(tg::Auth::Authorized));
    lab.draw_input(input());
    let owner = lab.app.model.owner_peer().unwrap();
    assert_ne!(owner, PEER);
    let m = &mut lab.app.model;
    m.commands.clear();
    m.notice = None;
    m.sync_delayed = false;
    m.primary = Some(PEER);
    m.secondary = None;
    let t = m.timelines.get_mut(&PEER).unwrap();
    t.passive = true;
    let row = t.rows.back_mut().unwrap();
    row.outgoing = false;
    row.extra.mark = 86753;
    row.extra.inline = Some(Arc::new(Keyboard::lab_callback(PEER, row.id)));
    row.byline.end = RowEnd::Buttons;
    m.ingest(
        scope,
        tg::Event::FolderMetadata(vec![DialogMetadata {
            peer: PEER,
            kind: Kind::Bot,
            has_unread_mention: None,
            activity: None,
        }]),
    );
    (dir, lab)
}

fn label(out: &egui::FullOutput, text: &str) -> Option<Pos2> {
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == text => {
                let pos = crate::text_layout_bounds(t).center();
                s.clip_rect.contains(pos).then_some(pos)
            }
            _ => None,
        })
        .max_by(|a, b| a.y.total_cmp(&b.y))
}
fn position(lab: &mut Lab, text: &str) -> Pos2 {
    let mut previous: Option<Pos2> = None;
    for _ in 0..20 {
        let out = lab.draw_input(input());
        let next = label(&out, text);
        if let Some(pos) = next
            && previous.is_some_and(|old| old.distance(pos) < 0.5)
        {
            return pos;
        }
        previous = next;
    }
    panic!(
        "no stable actual {text}; gate={} owner={:?} drawn={:?}",
        lab.app.bot_callback_allowed(&lab.ctx),
        lab.app.model.owner_peer(),
        lab.app.model.drawn
    );
}
fn pointer(lab: &mut Lab, pos: Pos2, pressed: bool) {
    let mut raw = input();
    raw.events = vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        },
    ];
    let _ = lab.draw_input(raw);
}

#[test]
fn actual_app_current_bot_button_submits_once_and_revokes_response_on_route_change() {
    let (_dir, mut lab) = fixture();
    let pos = position(&mut lab, "Далее");
    assert!(!lab.app.model.bot_callback.busy());
    let before = lab.app.bot_callback_submitted;
    pointer(&mut lab, pos, true);
    assert!(!lab.app.model.bot_callback.busy());
    pointer(&mut lab, pos, false);
    assert!(
        lab.app.model.bot_callback.busy(),
        "no registered callback action"
    );
    // The native Lab explicitly answers Unsupported, not an invented bot
    // response and never a real connection. This proves App::submit ran.
    position(&mut lab, "Ответ не подтвержден");
    assert_eq!(lab.app.bot_callback_submitted, before + 1);
    pointer(&mut lab, pos, true);
    pointer(&mut lab, pos, false);
    assert_eq!(lab.app.bot_callback_submitted, before + 1);
    lab.app.go(Page::Settings);
    assert!(!lab.app.model.bot_callback.busy());
    assert!(label(&lab.draw_input(input()), "Ответ не подтвержден").is_none());
}

#[test]
fn actual_app_focus_loss_or_same_scope_owner_replacement_cancels_held_primary_click() {
    for case in 0..2 {
        let (_dir, mut lab) = fixture();
        let pos = position(&mut lab, "Далее");
        let before = lab.app.bot_callback_submitted;
        pointer(&mut lab, pos, true);
        if case == 0 {
            let mut raw = input();
            raw.events = vec![Event::WindowFocused(false), Event::WindowFocused(true)];
            lab.draw_input(raw);
        } else {
            // The currently loaded row and callback are identical; its
            // previously captured account authority is no longer current.
            let scope = lab.app.model.scope;
            lab.app
                .receive(&lab.ctx.clone(), tg::Event::Owner(PeerId(87_001)));
            assert_eq!(lab.app.model.scope, scope);
        }
        pointer(&mut lab, pos, false);
        assert!(!lab.app.model.bot_callback.busy(), "{case}");
        assert_eq!(lab.app.bot_callback_submitted, before, "{case}");
    }
}
