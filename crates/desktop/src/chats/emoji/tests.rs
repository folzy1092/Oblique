// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::{chats, model::fixture, profile::Settings};
use egui::{Modifiers, PointerButton, Pos2, RawInput, Rect};
use oblique_telegram::{AccountId, Scope};

const LEFT: PeerId = PeerId(1);
const RIGHT: PeerId = PeerId(2);

fn setup() -> (Context, Model) {
    let ctx = Context::default();
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 2, 4);
    m.split_pick = true;
    m.open(RIGHT);
    fixture::populate(&mut m, RIGHT, 4);
    for t in m.timelines.values_mut() {
        t.passive = true;
    }
    m.drafts.insert(LEFT.0, "Привет".into());
    m.drafts.insert(RIGHT.0, "я👩‍💻!".into());
    m.commands.clear();
    (ctx, m)
}

fn draw(ctx: &Context, m: &mut Model, width: f32, events: Vec<Event>, label: &str) -> Option<Pos2> {
    let mut settings = Settings::default();
    let bounds = Rect::from_min_size(Pos2::ZERO, vec2(width, 700.));
    let frame = ctx.run_ui(
        RawInput {
            focused: true,
            screen_rect: Some(bounds),
            events,
            ..Default::default()
        },
        |ui| {
            let p = settings.theme.palette(false);
            p.apply(ui);
            chats::render(ui, m, &mut settings, p, &mut Default::default());
        },
    );
    let pos = frame.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == label => {
            let rect = crate::text_layout_bounds(t);
            (bounds.contains_rect(rect) && s.clip_rect.expand(1.).contains_rect(rect))
                .then(|| rect.center())
        }
        _ => None,
    });
    frame.drop_without_applying_deltas();
    pos
}

fn key(key: Key) -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
            physical_key: None,
        })
        .into()
}

fn selection(start: usize, end: usize) -> CCursorRange {
    CCursorRange::two(CCursor::new(start), CCursor::new(end))
}

#[test]
fn keyboard_search_replaces_only_the_selected_split_draft_and_restores_its_caret() {
    let (ctx, mut m) = setup();
    let id = chat_keys::composer_id(m.scope, RIGHT);
    let frame = |m: &mut Model, events| draw(&ctx, m, 1440., events, "");
    frame(&mut m, vec![]);
    let mut state = TextEdit::load_state(&ctx, id).unwrap();
    state.cursor.set_char_range(Some(selection(3, 2)));
    state.store(&ctx, id);
    ctx.memory_mut(|mem| mem.request_focus(id));
    frame(&mut m, vec![]);
    m.draft_changed = false;
    frame(&mut m, key(Key::Tab));
    frame(&mut m, key(Key::Enter));
    frame(&mut m, vec![]);
    assert!(Popup::is_id_open(&ctx, id.with("emoji")));
    frame(&mut m, vec![Event::Text("Красное СЕРДЦЕ".into())]);
    assert!(!m.draft_changed && m.commands.is_empty());
    frame(&mut m, key(Key::Enter));
    assert_eq!(m.composer(RIGHT), "я❤️!");
    assert_eq!(m.composer(LEFT), "Привет");
    assert_eq!(m.resume.view.cursor(RIGHT), Some(3));
    assert!(ctx.memory(|mem| mem.has_focus(id)));
    assert!(m.draft_changed && !Popup::is_any_open(&ctx));
    assert!(m.commands.is_empty() && m.send_requested.is_empty());
    frame(&mut m, vec![Event::Text(" продолжение".into())]);
    assert_eq!(m.composer(RIGHT), "я❤️ продолжение!");
}

#[test]
fn narrow_picker_changes_category_by_pointer_and_inserts_without_sending() {
    let (ctx, mut m) = setup();
    let id = chat_keys::composer_id(m.scope, LEFT);
    m.timelines.get_mut(&LEFT).unwrap().restore_cursor = Some(2);
    let frame = |m: &mut Model, events, label: &str| draw(&ctx, m, 320., events, label);
    frame(&mut m, vec![], "");
    ctx.memory_mut(|mem| mem.request_focus(id));
    frame(&mut m, vec![], "");
    frame(&mut m, key(Key::Tab), "");
    let trigger = ctx.memory(|mem| mem.focused()).unwrap();
    let click = |m: &mut Model, pos: Pos2| {
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        frame(m, vec![Event::PointerMoved(pos), button(true)], "");
        frame(m, vec![button(false)], "");
        frame(m, vec![], "");
    };
    click(
        &mut m,
        ctx.read_response(trigger).unwrap().interact_rect.center(),
    );
    let food = frame(&mut m, vec![], "🍎").unwrap();
    click(&mut m, food);
    let pizza = frame(&mut m, vec![], "🍕").unwrap();
    click(&mut m, pizza);
    assert_eq!(m.composer(LEFT), "Пр🍕ивет");
    assert_eq!(m.resume.view.cursor(LEFT), Some(3));
    assert!(m.commands.is_empty() && !Popup::is_any_open(&ctx));
}

#[test]
fn ime_and_submit_do_not_accept_a_result_and_escape_preserves_the_split() {
    let (ctx, mut m) = setup();
    let id = chat_keys::composer_id(m.scope, RIGHT);
    let frame = |m: &mut Model, events| draw(&ctx, m, 1440., events, "");
    ctx.memory_mut(|mem| mem.request_focus(id));
    frame(&mut m, vec![]);
    frame(&mut m, key(Key::Tab));
    frame(&mut m, key(Key::Space));
    frame(&mut m, vec![]);
    frame(
        &mut m,
        vec![Event::Ime(ImeEvent::Preedit {
            text: "pizza".into(),
            active_range_chars: None,
        })],
    );
    frame(&mut m, key(Key::Enter));
    frame(&mut m, vec![Event::Ime(ImeEvent::Commit("pizza".into()))]);
    let mut submit = key(Key::Enter);
    for e in &mut submit {
        if let Event::Key { modifiers, .. } = e {
            *modifiers = Modifiers::CTRL | Modifiers::COMMAND;
        }
    }
    frame(&mut m, submit);
    assert!(Popup::is_any_open(&ctx));
    frame(&mut m, key(Key::Escape));
    assert!(!Popup::is_any_open(&ctx));
    assert!(ctx.memory(|mem| mem.has_focus(id)));
    assert_eq!(m.secondary, Some(RIGHT));
    assert_eq!(m.composer(RIGHT), "я👩‍💻!");
    assert!(m.commands.is_empty() && m.send_requested.is_empty());
}

#[test]
fn local_edit_respects_graphemes_volatile_buffers_and_utf16_limit() {
    let (ctx, mut m) = setup();
    assert!(insert(&ctx, &mut m, RIGHT, selection(2, 2), "👍"));
    assert_eq!(m.composer(RIGHT), "я👩‍💻👍!");
    assert_eq!(m.resume.view.cursor(RIGHT), Some(5));
    m.update_composer(&ctx, RIGHT, "pin=0000".into());
    m.draft_changed = false;
    assert!(insert(&ctx, &mut m, RIGHT, selection(0, 0), "👋"));
    assert!(m.guard.transient(RIGHT));
    assert_eq!(m.composer(RIGHT), "👋pin=0000");
    assert_eq!(m.drafts[&RIGHT.0], "я👩‍💻👍!");
    assert_eq!(m.resume.view.cursor(RIGHT), Some(5));
    assert!(!m.draft_changed);
    let state = TextEdit::load_state(&ctx, chat_keys::composer_id(m.scope, RIGHT)).unwrap();
    assert!(!state.undoer().has_undo(&Default::default()));
    let full = "a".repeat(indicators::TEXT_LIMIT - 1);
    m.drafts.insert(LEFT.0, full.clone());
    assert!(!insert(&ctx, &mut m, LEFT, selection(0, 0), "❤️"));
    assert_eq!(m.composer(LEFT), full);
    assert!(insert(&ctx, &mut m, LEFT, selection(0, 1), "❤️"));
    assert_eq!(
        m.composer(LEFT).encode_utf16().count(),
        indicators::TEXT_LIMIT
    );
    assert!(m.commands.is_empty());
}

#[test]
fn search_spans_categories_and_every_result_is_one_grapheme() {
    for (_, entries) in catalog::GROUPS {
        for (symbol, _, _) in *entries {
            assert_eq!(symbol.graphemes(true).count(), 1);
        }
    }
    assert_eq!(catalog::matches(0, "PIZZA")[0].0, "🍕");
    assert_eq!(catalog::matches(0, "желтое сердце")[0].0, "💛");
    assert!(catalog::matches(0, "ничего_подобного").is_empty());
}
