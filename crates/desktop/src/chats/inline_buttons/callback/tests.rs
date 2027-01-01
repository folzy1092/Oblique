// SPDX-License-Identifier: GPL-3.0-or-later
//! Native egui actual inline strip and response host, no Telegram session.
use super::*;
use crate::{model::fixture, profile::Settings};
use egui::{Event as Input, Pos2, RawInput, Shape};
use oblique_telegram::{
    AccountId, Scope,
    folder_projection::{DialogMetadata, Kind as DialogKind},
};
const PEER: PeerId = PeerId(1);
const OWNER: i64 = 77;
fn model() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 3,
    });
    fixture::load(&mut m, 3, 5);
    m.notify_defaults.owner = Some(PeerId(OWNER));
    m.primary = Some(PEER);
    m.secondary = None;
    m.drawn = [Some(PEER), None];
    let row = m.timelines.get_mut(&PEER).unwrap().rows.back_mut().unwrap();
    row.outgoing = false;
    row.extra.mark = 12003;
    row.extra.inline = Some(Arc::new(Keyboard::lab_callback(PEER, row.id)));
    m.ingest(
        m.scope,
        Event::FolderMetadata(vec![DialogMetadata {
            peer: PEER,
            kind: DialogKind::Bot,
            has_unread_mention: None,
            activity: None,
        }]),
    );
    m.commands.clear();
    m
}
fn pointer(pos: Pos2, down: bool) -> Vec<Input> {
    vec![
        Input::PointerMoved(pos),
        Input::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: down,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}
fn draw(ctx: &Context, m: &mut Model, events: Vec<Input>, allowed: bool) -> Vec<(String, Pos2)> {
    let mut raw = RawInput {
        focused: true,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(640., 480.))),
        events,
        ..Default::default()
    };
    let viewport = raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
    viewport.focused = Some(true);
    viewport.minimized = Some(false);
    let out = ctx.run_ui(raw, |ui| {
        sync_model(m, ui.ctx(), allowed);
        let t = &m.timelines[&PEER];
        let row = t.rows.back().unwrap();
        let keyboard = row.extra.inline.as_ref().unwrap().clone();
        let key = Key {
            scope: m.scope,
            owner: OWNER,
            peer: PEER,
            message: row.id,
            secondary: false,
            mark: row.extra.mark,
        };
        let identity = Identity {
            scope: m.scope,
            peer: PEER,
            secondary: false,
            epoch: t.history_epoch,
            message: row.id,
        };
        let p = Settings::default().theme.palette(false);
        p.apply(ui);
        let strip = super::super::Strip::layout(ui, &keyboard, 200., p).unwrap();
        if let Some(action) = strip.paint_with_callback(
            ui,
            Some(&keyboard),
            super::super::Placement {
                origin: ui.cursor().min,
                visible: ui.clip_rect(),
                id: Id::unique(("native-test-callback", m.scope, row.id)),
                identity,
            },
            p,
            true,
            allowed.then_some(super::super::CallbackGate {
                key,
                admit: allowed && !m.bot_callback.busy(),
            }),
        ) {
            begin_model(m, ui.ctx(), action, allowed);
        }
        paint_model(m, ui.ctx(), p, allowed);
    });
    let labels = out
        .shapes
        .iter()
        .filter_map(|s| {
            let Shape::Text(t) = &s.shape else {
                return None;
            };
            let r = crate::text_layout_bounds(t);
            s.clip_rect
                .contains(r.center())
                .then(|| (t.galley.text().to_owned(), r.center()))
        })
        .collect();
    out.drop_without_applying_deltas();
    labels
}
fn position(labels: &[(String, Pos2)], title: &str) -> Pos2 {
    labels
        .iter()
        .find(|(t, _)| t == title)
        .map(|(_, pos)| *pos)
        .unwrap_or_else(|| panic!("missing {title}"))
}
fn count(m: &Model) -> usize {
    m.commands
        .iter()
        .filter(|c| matches!(c, Command::PressBotCallback { .. }))
        .count()
}
#[test]
fn actual_inline_primary_gesture_one_exact_command_and_plain_current_alert() {
    let mut m = model();
    let ctx = Context::default();
    let pos = position(&draw(&ctx, &mut m, vec![], true), "Далее");
    assert_eq!(count(&m), 0);
    draw(&ctx, &mut m, vec![Input::PointerMoved(pos)], true);
    assert_eq!(count(&m), 0);
    draw(&ctx, &mut m, pointer(pos, true), true);
    assert_eq!(count(&m), 0);
    draw(&ctx, &mut m, pointer(pos, false), true);
    assert_eq!(count(&m), 1);
    let command = m.commands.pop().unwrap();
    let Command::PressBotCallback {
        request,
        ref intent,
        ref ticket,
    } = command
    else {
        panic!()
    };
    let key = intent.key();
    assert_eq!(key.peer, PEER);
    assert_eq!(key.owner, OWNER);
    assert_eq!(key.scope, m.scope);
    assert_eq!(key.message, m.timelines[&PEER].rows.back().unwrap().id);
    assert_eq!(ticket.strong_count(), 1);
    assert!(m.bot_callback.admits(&m, request, intent, ticket));
    // Actual painted two-chip row: a different opaque action with the same
    // request, key, selected keyboard Arc and live lease is not admissible.
    let keyboard = m.timelines[&PEER]
        .rows
        .back()
        .unwrap()
        .extra
        .inline
        .as_ref()
        .unwrap();
    let substituted = keyboard.rows()[0][1].callback_intent(key).unwrap();
    assert_eq!(substituted.key(), key);
    assert!(!m.bot_callback.admits(&m, request, &substituted, ticket));
    assert!(m.bot_callback.admits(&m, request, intent, ticket));
    // While awaiting one explicit answer, a second click cannot queue another.
    draw(&ctx, &mut m, pointer(pos, true), true);
    draw(&ctx, &mut m, pointer(pos, false), true);
    assert_eq!(count(&m), 0);
    m.ingest(
        m.scope,
        Event::BotCallbackAnswered {
            request,
            key,
            result: Ok(Answer::lab_text("synthetic alert", true).unwrap()),
        },
    );
    assert_eq!(ticket.strong_count(), 0);
    let visible = (0..4).any(|_| {
        draw(&ctx, &mut m, vec![], true)
            .iter()
            .any(|(t, _)| t == "synthetic alert")
    });
    assert!(visible);
    assert_eq!(count(&m), 0);
    m.notify_defaults.owner = Some(PeerId(88));
    assert!(
        !draw(&ctx, &mut m, vec![], true)
            .iter()
            .any(|(t, _)| t == "synthetic alert")
    );
    assert!(!m.bot_callback.busy());
}
#[test]
fn stale_replaced_row_and_streamer_or_consumed_focus_never_activate() {
    for mode in 0..3 {
        let mut m = model();
        let ctx = Context::default();
        let pos = position(&draw(&ctx, &mut m, vec![], true), "Далее");
        draw(&ctx, &mut m, pointer(pos, true), true);
        assert_eq!(count(&m), 0);
        let mut release = pointer(pos, false);
        if mode == 0 {
            let row = m.timelines.get_mut(&PEER).unwrap().rows.back_mut().unwrap();
            row.extra.inline = Some(Arc::new(Keyboard::lab_callback(PEER, row.id)));
        }
        if mode == 1 {
            release.insert(0, Input::WindowFocused(false));
            release.insert(1, Input::WindowFocused(true));
        }
        draw(&ctx, &mut m, release, mode != 2);
        assert_eq!(count(&m), 0, "mode {mode}");
        assert!(!m.bot_callback.busy());
    }
}
#[test]
fn raw_focus_loss_and_scope_changes_retire_pending_receipt_before_paint() {
    let mut m = model();
    let ctx = Context::default();
    let pos = position(&draw(&ctx, &mut m, vec![], true), "Далее");
    draw(&ctx, &mut m, pointer(pos, true), true);
    draw(&ctx, &mut m, pointer(pos, false), true);
    let command = m.commands.pop().unwrap();
    let Command::PressBotCallback {
        request,
        ref intent,
        ref ticket,
    } = command
    else {
        panic!()
    };
    let key = intent.key();
    assert!(ticket.strong_count() > 0);
    draw(
        &ctx,
        &mut m,
        vec![Input::WindowFocused(false), Input::WindowFocused(true)],
        true,
    );
    assert_eq!(ticket.strong_count(), 0);
    m.ingest(
        m.scope,
        Event::BotCallbackAnswered {
            request,
            key,
            result: Ok(Answer::lab_text("late private reply", false).unwrap()),
        },
    );
    assert!(
        !draw(&ctx, &mut m, vec![], true)
            .iter()
            .any(|(t, _)| t == "late private reply")
    );
    assert_eq!(count(&m), 0);
}
