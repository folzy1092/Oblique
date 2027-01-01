// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use egui::{Context, Event, Key, Modifiers, RawInput, ViewportId, ViewportInfo};
use oblique_telegram::{AccountId, Byline, Extra, Kind, Once, TextKind};

fn target() -> Target {
    Target::authorized(
        Scope {
            account: AccountId(1),
            generation: 1,
        },
        &Auth::Authorized,
        Some(12),
        PeerId(-42),
        4,
    )
    .unwrap()
}
fn message(id: i32, album: Option<i64>) -> Message {
    Message {
        peer: target().source,
        id: MessageId(id),
        text: "synthetic".into(),
        text_kind: TextKind::Other,
        outgoing: false,
        date: 1,
        edited: false,
        document: None,
        byline: Byline::default(),
        extra: Extra {
            mark: id as u64 + 100,
            album,
            ..Default::default()
        },
    }
}
fn rows(messages: &[Message]) -> Vec<Row<'_>> {
    messages
        .iter()
        .map(|message| Row {
            message,
            confirmed: true,
            waiting: false,
            drawn: true,
            complete_album: true,
        })
        .collect()
}
fn gate() -> Gate {
    Gate {
        source_visible: true,
        copy_allowed: true,
        privacy_clear: true,
        online_unlocked: true,
        other_modal_clear: true,
    }
}
fn normal() -> RawInput {
    RawInput {
        focused: true,
        ..Default::default()
    }
}
fn run(ctx: &Context, input: RawInput, mut work: impl FnMut(&Context)) {
    ctx.run_ui(input, |ui| work(ui.ctx()))
        .drop_without_applying_deltas();
}
fn escape() -> Event {
    Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn exact_sorted_rows_album_dedup_selection_and_single_use_picker() {
    let ctx = Context::default();
    let lease = Arc::new(());
    let mut selection = Selection::default();
    let messages = [
        message(1, None),
        message(4, Some(91)),
        message(8, Some(91)),
        message(15, None),
    ];
    let rows = rows(&messages);
    let current = Current::new(target(), &lease, gate(), &rows).unwrap();
    run(&ctx, normal(), |ctx| {
        selection.begin(ctx, &current, MessageId(15)).unwrap();
        selection.toggle(ctx, &current, MessageId(8)).unwrap();
        assert_eq!(selection.count(), 3);
        assert!(selection.contains(MessageId(4)));
        selection.toggle(ctx, &current, MessageId(4)).unwrap();
        assert_eq!(selection.count(), 1);
        selection.toggle(ctx, &current, MessageId(4)).unwrap();
        selection.toggle(ctx, &current, MessageId(1)).unwrap();
        assert_eq!(selection.count(), 4);
        assert!(selection.take_for_picker(ctx, &current).is_none());
        assert_eq!(selection.freeze(ctx, &current), Err(Refusal::SameFrame));
    });
    run(&ctx, normal(), |ctx| {
        selection.freeze(ctx, &current).unwrap();
        assert_eq!(
            selection.toggle(ctx, &current, MessageId(4)),
            Err(Refusal::AlreadyFrozen)
        );
        let picker = selection.take_for_picker(ctx, &current).unwrap();
        assert_eq!(picker.scope(), target().scope);
        assert_eq!(picker.owner(), 12);
        assert_eq!(picker.source(), PeerId(-42));
        assert_eq!(
            picker.rows(),
            &messages.iter().map(Message::seen).collect::<Vec<_>>()
        );
        assert!(selection.take_for_picker(ctx, &current).is_none());
        assert!(selection.blocking());
        assert_eq!(
            selection.begin(ctx, &current, MessageId(1)),
            Err(Refusal::Stale)
        );
    });
    run(&ctx, normal(), |ctx| {
        selection.sync(ctx, Some(&current));
        assert!(!selection.blocking());
    });
}

#[test]
fn max_and_atomic_album_limit() {
    let ctx = Context::default();
    let lease = Arc::new(());
    let mut selection = Selection::default();
    let messages: Vec<_> = (1..=102)
        .map(|id| message(id, (id >= 100).then_some(71)))
        .collect();
    let rows = rows(&messages);
    let current = Current::new(target(), &lease, gate(), &rows).unwrap();
    run(&ctx, normal(), |ctx| {
        selection.begin(ctx, &current, MessageId(1)).unwrap();
        for id in 2..=99 {
            selection.toggle(ctx, &current, MessageId(id)).unwrap();
        }
        assert_eq!(
            selection.toggle(ctx, &current, MessageId(100)),
            Err(Refusal::TooMany)
        );
        assert_eq!(selection.count(), 99);
        for id in 1..=2 {
            selection.toggle(ctx, &current, MessageId(id)).unwrap();
        }
        selection.toggle(ctx, &current, MessageId(100)).unwrap();
        assert_eq!(selection.count(), 100);
        assert!(selection.contains(MessageId(102)));
        assert_eq!(
            selection.toggle(ctx, &current, MessageId(1)),
            Err(Refusal::TooMany)
        );
    });
}

#[test]
fn unavailable_not_drawn_incomplete_and_duplicate_timeline_fail_closed() {
    let ctx = Context::default();
    let lease = Arc::new(());
    let mut selection = Selection::default();
    let mut messages: Vec<_> = (1..=11)
        .map(|id| message(id, (id == 9 || id == 10).then_some(71)))
        .collect();
    messages[0].extra.protected = true;
    messages[1].extra.expires = Some(20);
    messages[2].extra.kind = Kind::Once {
        of: Once::Voice,
        gone: false,
    };
    messages[3].extra.kind = Kind::Paid;
    messages[4].extra.kind = Kind::Unavailable;
    messages[5].extra.mark = 0;
    messages[6].extra.scheduled = true;
    let mut rows = rows(&messages);
    rows[7].drawn = false;
    rows[8].complete_album = false;
    rows[10].waiting = true;
    let current = Current::new(target(), &lease, gate(), &rows).unwrap();
    run(&ctx, normal(), |ctx| {
        for id in 1..=7 {
            assert_eq!(
                selection.begin(ctx, &current, MessageId(id)),
                Err(Refusal::Unavailable)
            );
        }
        assert_eq!(
            selection.begin(ctx, &current, MessageId(8)),
            Err(Refusal::NotDrawn)
        );
        for id in [9, 10] {
            assert_eq!(
                selection.begin(ctx, &current, MessageId(id)),
                Err(Refusal::IncompleteAlbum)
            );
        }
        assert_eq!(
            selection.begin(ctx, &current, MessageId(11)),
            Err(Refusal::Unavailable)
        );
        assert_eq!(selection.count(), 0);
        assert!(!selection.blocking());
    });
    rows.swap(0, 1);
    assert!(Current::new(target(), &lease, gate(), &rows).is_none());
    assert!(Current::new(target(), &lease, Gate::default(), &[]).is_none());
}

#[test]
fn consumed_escape_and_raw_root_loss_revoke_before_handoff() {
    for mode in 0..8 {
        let ctx = Context::default();
        let lease = Arc::new(());
        let mut selection = Selection::default();
        let messages = [message(1, None)];
        let rows = rows(&messages);
        let current = Current::new(target(), &lease, gate(), &rows).unwrap();
        run(&ctx, normal(), |ctx| {
            selection.begin(ctx, &current, MessageId(1)).unwrap()
        });
        run(&ctx, normal(), |ctx| {
            selection.freeze(ctx, &current).unwrap()
        });
        let mut input = normal();
        match mode {
            0 => input.focused = false,
            1 => input
                .events
                .extend([Event::WindowFocused(false), Event::WindowFocused(true)]),
            2 => input.events.push(escape()),
            3 => input.viewports.get_mut(&ViewportId::ROOT).unwrap().focused = Some(false),
            4 => {
                input
                    .viewports
                    .get_mut(&ViewportId::ROOT)
                    .unwrap()
                    .minimized = Some(true)
            }
            5 => input.viewports.get_mut(&ViewportId::ROOT).unwrap().occluded = Some(true),
            6 => input
                .viewports
                .get_mut(&ViewportId::ROOT)
                .unwrap()
                .events
                .push(egui::ViewportEvent::Close),
            7 => {
                input.viewport_id = ViewportId::from_hash_of("child");
                input.viewports.insert(
                    input.viewport_id,
                    ViewportInfo {
                        parent: Some(ViewportId::ROOT),
                        focused: Some(true),
                        ..Default::default()
                    },
                );
            }
            _ => unreachable!(),
        }
        run(&ctx, input, |ctx| {
            ctx.input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::Escape);
            });
            assert!(selection.take_for_picker(ctx, &current).is_none());
            assert_eq!(selection.count(), 0);
            assert!(selection.blocking());
            assert!(!selection.sync(ctx, Some(&current)));
            assert!(selection.blocking());
        });
    }
}

#[test]
fn account_owner_peer_epoch_lease_and_permissions_do_not_rebind() {
    for mode in 0..11 {
        let ctx = Context::default();
        let lease = Arc::new(());
        let other = Arc::new(());
        let mut selection = Selection::default();
        let messages = [message(1, None)];
        let rows = rows(&messages);
        let old = target();
        let current = Current::new(old, &lease, gate(), &rows).unwrap();
        run(&ctx, normal(), |ctx| {
            selection.begin(ctx, &current, MessageId(1)).unwrap()
        });
        let mut new = old;
        match mode {
            0 => new.scope.account = AccountId(2),
            1 => new.scope.generation = 3,
            2 => new.owner = 23,
            3 => new.source = PeerId(7),
            4 => new.pane_epoch = 5,
            _ => {}
        }
        let now = Current::new(
            new,
            if mode == 5 { &other } else { &lease },
            match mode {
                6 => Gate {
                    source_visible: false,
                    ..gate()
                },
                7 => Gate {
                    copy_allowed: false,
                    ..gate()
                },
                8 => Gate {
                    privacy_clear: false,
                    ..gate()
                },
                9 => Gate {
                    online_unlocked: false,
                    ..gate()
                },
                10 => Gate {
                    other_modal_clear: false,
                    ..gate()
                },
                _ => gate(),
            },
            &rows,
        );
        run(&ctx, normal(), |ctx| {
            assert!(!selection.sync(ctx, now.as_ref()));
            assert!(selection.blocking());
            // Restoring rights in this same frame does not resurrect anything.
            assert!(!selection.sync(ctx, Some(&current)));
            assert!(selection.blocking());
            assert!(selection.take_for_picker(ctx, &current).is_none());
        });
    }
    let old = target();
    assert!(
        Target::authorized(
            old.scope,
            &Auth::Offline,
            Some(old.owner),
            old.source,
            old.pane_epoch
        )
        .is_none()
    );
    assert!(
        Target::authorized(
            old.scope,
            &Auth::Authorized,
            None,
            old.source,
            old.pane_epoch
        )
        .is_none()
    );
}

#[test]
fn selected_revisions_and_album_membership_are_rechecked_before_freeze_and_handoff() {
    for mode in 0..6 {
        let ctx = Context::default();
        let lease = Arc::new(());
        let mut selection = Selection::default();
        let messages = [message(1, Some(82)), message(4, Some(82))];
        let initial = rows(&messages);
        let current = Current::new(target(), &lease, gate(), &initial).unwrap();
        run(&ctx, normal(), |ctx| {
            selection.begin(ctx, &current, MessageId(1)).unwrap()
        });
        if mode % 2 == 0 {
            run(&ctx, normal(), |ctx| {
                selection.freeze(ctx, &current).unwrap()
            });
        }
        let mut changed = messages.to_vec();
        match mode {
            0 => changed[0].extra.mark += 1,
            1 => {
                changed.remove(1);
            }
            2 => changed[1].extra.protected = true,
            3 => changed.push(message(5, Some(82))),
            4 => changed[1].extra.album = Some(93),
            _ => {}
        }
        let mut observed = rows(&changed);
        if mode == 5 {
            observed[1].confirmed = false;
        }
        let changed = Current::new(target(), &lease, gate(), &observed).unwrap();
        run(&ctx, normal(), |ctx| {
            if mode % 2 == 0 {
                assert!(selection.take_for_picker(ctx, &changed).is_none());
            } else {
                assert_eq!(selection.freeze(ctx, &changed), Err(Refusal::Stale));
            }
            assert!(selection.blocking());
            assert_eq!(selection.count(), 0);
        });
    }
}

#[test]
fn actual_egui_two_gestures_produce_one_unsent_picker_input() {
    // Synthetic host controls only. This exercises egui's real hit testing,
    // focus and button release, not a mock recipient or Telegram request.
    let ctx = Context::default();
    let lease = Arc::new(());
    let messages = [message(1, None), message(2, None)];
    let rows = rows(&messages);
    let current = Current::new(target(), &lease, gate(), &rows).unwrap();
    let mut selection = Selection::default();
    let mut picked = Vec::new();
    let mut time = 0.;
    let mut frame = |events: Vec<Event>| {
        time += 0.22;
        let input = RawInput {
            time: Some(time),
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(420., 480.),
            )),
            events,
            ..normal()
        };
        let mut points = [egui::Pos2::ZERO; 2];
        ctx.run_ui(input, |ui| {
            selection.sync(ui.ctx(), Some(&current));
            let first = ui.button("Select existing message");
            points[0] = first.rect.center();
            if first.clicked() && !selection.blocking() {
                selection.begin(ui.ctx(), &current, MessageId(1)).unwrap();
            }
            let next = ui.add_enabled(selection.count() > 0, egui::Button::new("Review selected"));
            points[1] = next.rect.center();
            if next.clicked() {
                selection.freeze(ui.ctx(), &current).unwrap();
                let request = selection.take_for_picker(ui.ctx(), &current).unwrap();
                picked.push(request.rows().to_vec());
            }
        })
        .drop_without_applying_deltas();
        (points, picked.len())
    };
    let (points, count) = frame(vec![]);
    assert_eq!(count, 0);
    let press = |pos, pressed| {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]
    };
    assert_eq!(frame(press(points[0], true)).1, 0);
    assert_eq!(frame(press(points[0], false)).1, 0);
    let (points, count) = frame(vec![]);
    assert_eq!(count, 0);
    assert_eq!(frame(press(points[1], true)).1, 0);
    assert_eq!(frame(press(points[1], false)).1, 1);
    assert_eq!(frame(vec![]).1, 1);
    assert_eq!(frame(press(points[1], true)).1, 1);
    assert_eq!(frame(press(points[1], false)).1, 1);
    assert_eq!(picked, vec![vec![messages[0].seen()]]);
}

#[test]
fn album_ambiguity_is_atomic_but_scrolled_off_confirmed_rows_stay_selected() {
    let ctx = Context::default();
    let lease = Arc::new(());
    let mut selection = Selection::default();
    let messages = [message(1, Some(91)), message(3, None), message(5, Some(91))];
    let first = rows(&messages);
    let current = Current::new(target(), &lease, gate(), &first).unwrap();
    run(&ctx, normal(), |ctx| {
        assert_eq!(
            selection.begin(ctx, &current, MessageId(1)),
            Err(Refusal::IncompleteAlbum)
        );
        selection.begin(ctx, &current, MessageId(3)).unwrap();
        assert_eq!(selection.count(), 1);
        assert_eq!(
            selection.toggle(ctx, &current, MessageId(5)),
            Err(Refusal::IncompleteAlbum)
        );
        assert_eq!(selection.count(), 1);
    });
    let mut scrolled = rows(&messages);
    scrolled[1].drawn = false;
    let scrolled = Current::new(target(), &lease, gate(), &scrolled).unwrap();
    run(&ctx, normal(), |ctx| {
        assert!(selection.sync(ctx, Some(&scrolled)));
        selection.freeze(ctx, &scrolled).unwrap();
        assert_eq!(
            selection.take_for_picker(ctx, &scrolled).unwrap().rows(),
            &[messages[1].seen()]
        );
    });
}
