// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::model::fixture;
use egui::{Context, Event, Key, Modifiers, RawInput, ViewportId};
use oblique_telegram::{AccountId, Scope};

const FIRST: PeerId = PeerId(1);
const SECOND: PeerId = PeerId(2);

fn draw(ctx: &Context, model: &mut Model, visibility: (bool, bool, bool), events: Vec<Event>) {
    let (focused, minimized, occluded) = visibility;
    let mut input = RawInput {
        focused,
        events,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440., 820.))),
        ..Default::default()
    };
    let viewport = input.viewports.get_mut(&ViewportId::ROOT).unwrap();
    viewport.minimized = Some(minimized);
    viewport.occluded = Some(occluded);
    let mut settings = Settings::default();
    let palette = settings.theme.palette(false);
    let frame = ctx.run_ui(input, |ui| {
        render(ui, model, &mut settings, palette, &mut Default::default());
        if !focused || minimized || occluded {
            assert!(!ui.input(|i| i.key_pressed(Key::Space) || i.key_pressed(Key::Enter)));
        }
    });
    assert!(
        !frame
            .platform_output
            .commands
            .iter()
            .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(_)))
    );
    frame.drop_without_applying_deltas();
}

fn setup() -> (Context, Model) {
    let ctx = Context::default();
    let mut model = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut model, 2, 6);
    model.split_pick = true;
    model.open(SECOND);
    fixture::populate(&mut model, SECOND, 6);
    model.drafts.insert(FIRST.0, "one".into());
    model.drafts.insert(SECOND.0, "two".into());
    for dialog in &mut model.dialogs {
        dialog.read_inbox_max_id = dialog.top_message;
    }
    for timeline in model.timelines.values_mut() {
        timeline.passive = true;
    }
    draw(&ctx, &mut model, (true, false, false), vec![]);
    ctx.memory_mut(|memory| memory.request_focus(chat_keys::composer_id(model.scope, SECOND)));
    draw(&ctx, &mut model, (true, false, false), vec![]);
    model.commands.clear();
    model.draft_changed = false;
    (ctx, model)
}

fn submit() -> Event {
    Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::CTRL | Modifiers::COMMAND,
    }
}

#[test]
fn inactive_pastes_cannot_edit_either_pane_type_or_submit_the_previous_draft() {
    for visibility in [
        (false, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let (ctx, mut model) = setup();
        let pos = ctx
            .read_response(chat_keys::composer_id(model.scope, FIRST))
            .unwrap()
            .interact_rect
            .center();
        draw(
            &ctx,
            &mut model,
            visibility,
            vec![
                Event::PointerMoved(pos),
                Event::Copy,
                Event::Cut,
                Event::Text(" ".into()),
                Event::Key {
                    key: Key::Space,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                },
                Event::MiddleClickPaste {
                    pos,
                    text: "plain".into(),
                },
                Event::Paste("pin=0000".into()),
                submit(),
            ],
        );
        draw(&ctx, &mut model, (true, false, false), vec![]);
        assert_eq!(model.composer(FIRST), "one");
        assert_eq!(model.composer(SECOND), "two");
        assert!(!model.draft_changed && model.commands.is_empty());
        assert!(model.guard.pending.is_none() && model.send_requested.is_empty());
    }
}

#[test]
fn focused_paste_preserves_the_guard_and_the_submit_shortcut() {
    let (ctx, mut model) = setup();
    draw(
        &ctx,
        &mut model,
        (true, false, false),
        vec![Event::Paste("pin=0000".into())],
    );
    assert!(model.guard.transient(SECOND));
    assert_eq!(model.composer(FIRST), "one");
    assert_eq!(model.drafts[&SECOND.0], "two");
    assert!(
        model
            .commands
            .iter()
            .any(|c| matches!(c, Command::Typing(SECOND)))
    );
    assert!(
        !model
            .commands
            .iter()
            .any(|c| matches!(c, Command::Send { .. }))
    );
    model.commands.clear();
    draw(&ctx, &mut model, (true, false, false), vec![submit()]);
    assert!(
        model
            .guard
            .pending
            .as_ref()
            .is_some_and(|prompt| prompt.peer == SECOND)
    );
    assert!(model.send_requested.is_empty());
    let told = |model: &Model| model.notice.as_deref() == Some(crate::paste_guard::NOT_SENT);
    assert!(!told(&model));
    draw(&ctx, &mut model, (true, false, true), vec![]);
    assert!(model.guard.pending.is_none() && model.send_requested.is_empty());
    assert!(told(&model) && model.composer(SECOND).contains("pin=0000"));
    assert!(
        !model
            .commands
            .iter()
            .any(|c| matches!(c, Command::Send { .. }))
    );
}

#[test]
fn simultaneous_clipboard_delivery_and_submit_never_send_the_old_draft() {
    for command in [Modifiers::CTRL, Modifiers::MAC_CMD] {
        for paste in [
            Event::Paste("plain".into()),
            Event::PasteImage(egui::ColorImage::filled([1, 1], Color32::WHITE).into()),
            Event::MiddleClickPaste {
                pos: Pos2::ZERO,
                text: "plain".into(),
            },
        ] {
            let (ctx, mut model) = setup();
            assert!(ctx.memory(|m| m.has_focus(chat_keys::composer_id(model.scope, SECOND))));
            let chord = Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: command | Modifiers::COMMAND,
            };
            draw(&ctx, &mut model, (true, false, false), vec![chord, paste]);
            assert!(model.send_requested.is_empty() && model.guard.pending.is_none());
            assert!(
                !model
                    .commands
                    .iter()
                    .any(|c| matches!(c, Command::Send { .. }))
            );
        }
    }
}
