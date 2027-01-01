// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::chats::forward::selection::{Gate, Row, Target};
use crate::profile::Settings;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};
use oblique_telegram::{AccountId, Auth, Byline, Extra, Message, PeerId, Scope, Seen, TextKind};
use std::{collections::BTreeMap, sync::Arc};

fn gate() -> Gate {
    Gate {
        source_visible: true,
        copy_allowed: true,
        privacy_clear: true,
        online_unlocked: true,
        other_modal_clear: true,
    }
}
fn target() -> Target {
    Target::authorized(
        Scope {
            account: AccountId(1),
            generation: 2,
        },
        &Auth::Authorized,
        Some(12),
        PeerId(7),
        6,
    )
    .unwrap()
}
fn msg(id: i32) -> Message {
    Message {
        peer: PeerId(7),
        id: MessageId(id),
        text: "synthetic".into(),
        text_kind: TextKind::Other,
        outgoing: false,
        date: 1,
        edited: false,
        document: None,
        byline: Byline::default(),
        extra: Extra {
            mark: id as u64 + 1,
            ..Default::default()
        },
    }
}
fn key(key: Key, pressed: bool, repeat: bool, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat,
        modifiers,
    }
}
fn pointer(pos: Pos2, pressed: bool) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        },
    ]
}

struct Drawing {
    labels: Vec<(String, Pos2)>,
    entry: Option<Response>,
    rows: BTreeMap<i32, Response>,
    blocked: bool,
}
impl Drawing {
    fn where_is(&self, label: &str) -> Pos2 {
        self.labels
            .iter()
            .find(|(t, _)| t == label)
            .map(|(_, pos)| *pos)
            .unwrap_or_else(|| panic!("missing {label}: {:?}", self.labels))
    }
    fn has(&self, label: &str) -> bool {
        self.labels.iter().any(|(t, _)| t == label)
    }
}
struct Harness {
    ctx: Context,
    toolbar: Toolbar,
    lease: Arc<()>,
    messages: Vec<Message>,
    visible: Vec<i32>,
    current: bool,
    focused: bool,
    width: f32,
    dark: bool,
    time: f64,
    picked: Vec<Vec<Seen>>,
    background: usize,
    focus: Option<i32>,
    consume_escape: bool,
}
impl Harness {
    fn new(n: i32, width: f32, dark: bool) -> Self {
        Self {
            ctx: Context::default(),
            toolbar: Toolbar::default(),
            lease: Arc::new(()),
            messages: (1..=n).map(msg).collect(),
            visible: (1..=n.min(3)).collect(),
            current: true,
            focused: true,
            width,
            dark,
            time: 0.,
            picked: vec![],
            background: 0,
            focus: None,
            consume_escape: false,
        }
    }
    fn frame(&mut self, events: Vec<Event>) -> Drawing {
        let Self {
            ctx,
            toolbar,
            lease,
            messages,
            visible,
            current,
            focused,
            width,
            dark,
            time,
            picked,
            background,
            focus,
            consume_escape,
        } = self;
        let rows: Vec<_> = messages
            .iter()
            .map(|message| Row {
                message,
                confirmed: true,
                waiting: false,
                drawn: visible.contains(&message.id.0),
                complete_album: true,
            })
            .collect();
        let current = Current::new(
            target(),
            lease,
            if *current { gate() } else { Gate::default() },
            &rows,
        );
        *time += 0.22;
        let raw = RawInput {
            focused: *focused,
            time: Some(*time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(*width, 480.))),
            events,
            ..Default::default()
        };
        let mut drawing = Drawing {
            labels: vec![],
            entry: None,
            rows: BTreeMap::new(),
            blocked: false,
        };
        let out = ctx.run_ui(raw, |ui| {
            let p = Settings::default().theme.palette(*dark);
            p.apply(ui);
            if *consume_escape {
                ui.ctx().input_mut(|i| {
                    i.consume_key(Modifiers::NONE, Key::Escape);
                });
            }
            // Represents routing the chat's ordinary keyboard shortcut before
            // it renders any row controls. Revocation must still block it.
            toolbar.sync(ui.ctx(), current.as_ref());
            drawing.blocked = toolbar.blocking();
            if !drawing.blocked
                && ui.ctx().input(|i| {
                    i.raw.events.iter().any(|e| {
                        matches!(
                            e,
                            Event::Key {
                                key: Key::Enter | Key::Space,
                                pressed: true,
                                ..
                            }
                        )
                    })
                })
            {
                *background += 1;
            }
            if !toolbar.blocking() && current.is_some() {
                let entry = ui.button("Выбрать сообщения");
                toolbar.begin(&entry, current.as_ref(), MessageId(1));
                drawing.entry = Some(entry);
            }
            for id in &*visible {
                if let Some(response) = toolbar.row(ui, current.as_ref(), MessageId(*id)) {
                    if *focus == Some(*id) {
                        response.request_focus();
                    }
                    drawing.rows.insert(*id, response);
                }
            }
            if let Some(picker) = toolbar.show(ui, current.as_ref(), p) {
                picked.push(picker.rows().to_vec());
            }
        });
        *focus = None;
        *consume_escape = false;
        drawing.labels = out
            .shapes
            .iter()
            .filter_map(|s| {
                let Shape::Text(t) = &s.shape else {
                    return None;
                };
                let area = t.visual_bounding_rect();
                s.clip_rect
                    .contains_rect(area)
                    .then(|| (t.galley.text().to_owned(), area.center()))
            })
            .collect();
        out.drop_without_applying_deltas();
        drawing
    }
    fn click(&mut self, pos: Pos2) -> Drawing {
        self.frame(pointer(pos, true));
        self.frame(pointer(pos, false))
    }
    fn begin(&mut self) -> Drawing {
        let d = self.frame(vec![]);
        self.click(d.entry.expect("entry").rect.center());
        self.frame(vec![])
    }
    fn settle(&mut self) -> Drawing {
        for _ in 0..4 {
            self.frame(vec![]);
        }
        self.frame(vec![])
    }
}

#[test]
fn actual_native_entry_row_and_separate_recipient_button_no_background_action() {
    for (width, dark) in [(420., false), (700., true), (1280., true)] {
        let mut test = Harness::new(4, width, dark);
        let first = test.begin();
        assert_eq!(test.toolbar.selection.count(), 1);
        assert!(first.has("Выбрано: 1 из 100"));
        assert!(first.has(CHOOSE));
        assert!(first.has(CANCEL));
        let second = test.click(first.rows[&2].rect.center());
        assert_eq!(test.toolbar.selection.count(), 2);
        assert!(test.picked.is_empty());
        let early = second.where_is(CHOOSE); // click before the deliberate-settle interval
        test.click(early);
        assert!(test.picked.is_empty());
        let ready = test.settle();
        assert!(ready.has("Выбрано: 2 из 100"));
        let choose = ready.where_is(CHOOSE);
        test.frame(pointer(choose, true));
        assert!(test.picked.is_empty());
        test.frame(pointer(choose, false));
        assert_eq!(
            test.picked,
            vec![
                test.messages[..2]
                    .iter()
                    .map(Message::seen)
                    .collect::<Vec<_>>()
            ]
        );
        assert!(test.toolbar.blocking());
        assert_eq!(test.background, 0);
        let after = test.frame(vec![]);
        assert!(after.rows.is_empty());
        assert!(!after.has("Выбрано: 2 из 100"));
    }
}

#[test]
fn native_focused_checkbox_keyboard_ignores_repeat_and_modified_send_shortcut() {
    let mut test = Harness::new(3, 700., false);
    test.begin();
    test.focus = Some(2);
    test.frame(vec![]);
    test.frame(vec![key(Key::Space, true, false, Modifiers::NONE)]);
    test.frame(vec![key(Key::Space, false, false, Modifiers::NONE)]);
    assert!(test.toolbar.selection.contains(MessageId(2)));
    assert_eq!(test.toolbar.selection.count(), 2);
    test.focus = Some(3);
    test.frame(vec![]);
    // egui normalizes repeat from keys_down: a genuine repeat must follow
    // a press without release. It must not toggle this checkbox back off.
    test.frame(vec![key(Key::Space, true, false, Modifiers::NONE)]);
    assert!(test.toolbar.selection.contains(MessageId(3)));
    test.frame(vec![key(Key::Space, true, true, Modifiers::NONE)]);
    test.frame(vec![key(Key::Space, false, false, Modifiers::NONE)]);
    assert!(test.toolbar.selection.contains(MessageId(3)));
    test.frame(vec![key(Key::Space, true, false, Modifiers::NONE)]);
    test.frame(vec![key(Key::Space, false, false, Modifiers::NONE)]);
    assert!(!test.toolbar.selection.contains(MessageId(3)));
    test.focus = Some(3);
    test.frame(vec![]);
    test.frame(vec![key(Key::Enter, true, false, Modifiers::CTRL)]);
    test.frame(vec![key(Key::Enter, false, false, Modifiers::CTRL)]);
    assert!(!test.toolbar.selection.contains(MessageId(3)));
    assert_eq!(test.background, 0);
    assert!(test.picked.is_empty());
    test.focus = Some(2);
    test.frame(vec![]);
    test.frame(vec![key(Key::Space, true, false, Modifiers::NONE)]);
    test.frame(vec![key(Key::Space, false, false, Modifiers::NONE)]);
    assert_eq!(test.toolbar.selection.count(), 1);
    assert!(test.picked.is_empty());
}

#[test]
fn full_limit_and_forbidden_row_show_disabled_reason_but_deselect_stays_available() {
    let mut test = Harness::new(102, 700., true);
    test.messages[101].extra.protected = true;
    {
        let rows: Vec<_> = test
            .messages
            .iter()
            .map(|message| Row {
                message,
                confirmed: true,
                waiting: false,
                drawn: true,
                complete_album: true,
            })
            .collect();
        let current = Current::new(target(), &test.lease, gate(), &rows).unwrap();
        test.ctx
            .run_ui(RawInput::default(), |ui| {
                test.toolbar
                    .selection
                    .begin(ui.ctx(), &current, MessageId(1))
                    .unwrap();
                for id in 2..=100 {
                    test.toolbar
                        .selection
                        .toggle(ui.ctx(), &current, MessageId(id))
                        .unwrap();
                }
            })
            .drop_without_applying_deltas();
    }
    test.visible = vec![1, 101, 102];
    let full = test.settle();
    assert!(full.has("Выбрано: 100 из 100"));
    assert!(full.has(LIMIT));
    assert!(full.has(reason(Refusal::Unavailable)));
    assert!(full.rows[&1].enabled());
    assert!(!full.rows[&101].enabled());
    assert!(!full.rows[&102].enabled());
    test.click(full.rows[&101].rect.center());
    assert_eq!(test.toolbar.selection.count(), 100);
    let full = test.frame(vec![]);
    test.click(full.rows[&1].rect.center());
    assert_eq!(test.toolbar.selection.count(), 99);
    let open = test.frame(vec![]);
    assert!(open.rows[&101].enabled());
    assert!(open.has("Выбрано: 99 из 100"));
    assert!(test.picked.is_empty());
}

#[test]
fn native_cancel_rights_loss_consumed_escape_and_focus_fence_clear_every_hidden_count() {
    for mode in 0..4 {
        let mut test = Harness::new(3, 420., true);
        test.begin();
        let d = test.settle();
        let choose = d.where_is(CHOOSE);
        let mut next = vec![];
        match mode {
            0 => {
                test.click(d.where_is(CANCEL));
            }
            1 => {
                test.current = false;
                next.push(key(Key::Enter, true, false, Modifiers::NONE));
            }
            2 => {
                test.consume_escape = true;
                next.extend([
                    key(Key::Escape, true, false, Modifiers::NONE),
                    key(Key::Enter, true, false, Modifiers::NONE),
                ]);
            }
            3 => {
                next.extend([
                    Event::WindowFocused(false),
                    Event::WindowFocused(true),
                    key(Key::Enter, true, false, Modifiers::NONE),
                ]);
            }
            _ => unreachable!(),
        }
        let closed = test.frame(next);
        assert!(closed.rows.is_empty());
        assert_eq!(test.toolbar.selection.count(), 0);
        assert!(!closed.has("Выбрано: 1 из 100"));
        assert!(!closed.has(CHOOSE));
        if mode == 1 {
            assert!(closed.has(STALE));
        }
        assert_eq!(test.background, 0);
        assert!(test.picked.is_empty());
        // A release at the old primary action can never create a picker.
        test.current = true;
        test.frame(pointer(choose, false));
        assert!(test.picked.is_empty());
        // A held Enter intentionally retains the neutral fence, even if egui
        // consumed its press or the focus returned. Release before resting.
        if [1, 2, 3].contains(&mode) {
            assert!(test.toolbar.blocking(), "held key mode {mode}");
            test.frame(vec![
                key(Key::Enter, false, false, Modifiers::NONE),
                key(Key::Escape, false, false, Modifiers::NONE),
            ]);
        }
        test.frame(vec![]);
        assert!(!test.toolbar.blocking(), "mode {mode}");
    }
}
