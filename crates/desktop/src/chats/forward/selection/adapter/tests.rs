// SPDX-License-Identifier: GPL-3.0-or-later
use super::super::{Current, Row, Selection, Target};
use super::*;
use crate::chats::forward;
use crate::{model::fixture, profile::Settings};
use eframe::egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};
use oblique_telegram::{AccountId, Auth, Command, MessageId, Scope, Seen};

fn gate() -> Gate {
    Gate {
        source_visible: true,
        copy_allowed: true,
        privacy_clear: true,
        online_unlocked: true,
        other_modal_clear: true,
    }
}
fn model() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(4),
        generation: 2,
    });
    fixture::load(&mut m, 3, 5);
    m.notify_defaults.owner = Some(PeerId(77));
    m.drawn = [Some(PeerId(1)), None];
    for row in &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows {
        row.extra.mark = (row.id.0 + 100) as u64;
        if (2..=3).contains(&row.id.0) {
            row.extra.album = Some(17);
        }
    }
    assert!(m.online() && m.commands.is_empty());
    m
}
fn target(m: &Model) -> Target {
    Target::authorized(
        m.scope,
        &Auth::Authorized,
        m.notify_defaults.owner.map(|p| p.0),
        PeerId(1),
        5,
    )
    .unwrap()
}
fn observed(m: &Model) -> Vec<Row<'_>> {
    m.timelines[&PeerId(1)]
        .rows
        .iter()
        .map(|message| Row {
            message,
            confirmed: m.confirmed(PeerId(1), message.id),
            waiting: m.waits_for(PeerId(1), message.id).is_some(),
            drawn: true,
            complete_album: true,
        })
        .collect()
}
fn input() -> RawInput {
    RawInput {
        focused: true,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(700., 600.))),
        ..Default::default()
    }
}
fn run(ctx: &Context, input: RawInput, mut work: impl FnMut(&Context)) {
    ctx.run_ui(input, |ui| work(ui.ctx()))
        .drop_without_applying_deltas();
}

#[test]
fn exact_rows_install_existing_modal_and_only_real_recipient_confirmation_queues() {
    let ctx = Context::default();
    let lease = Arc::new(());
    let mut m = model();
    let mut selected = Selection::default();
    run(&ctx, input(), |ctx| {
        let rows = observed(&m);
        let current = Current::new(target(&m), &lease, gate(), &rows).unwrap();
        selected.begin(ctx, &current, MessageId(5)).unwrap();
        selected.toggle(ctx, &current, MessageId(2)).unwrap();
        selected.toggle(ctx, &current, MessageId(1)).unwrap();
        assert_eq!(selected.count(), 4);
    });
    let exact: Vec<Seen> = m.timelines[&PeerId(1)]
        .rows
        .iter()
        .filter(|r| [1, 2, 3, 5].contains(&r.id.0))
        .map(oblique_telegram::Message::seen)
        .collect();
    run(&ctx, input(), |ctx| {
        let built = {
            let rows = observed(&m);
            let current = Current::new(target(&m), &lease, gate(), &rows).unwrap();
            selected.freeze(ctx, &current).unwrap();
            let pick = selected.take_for_picker(ctx, &current).unwrap();
            prepare(ctx, &m, pick, 5, &lease, gate(), Streamer::default()).unwrap()
        };
        assert_eq!(
            built
                .forward
                .rows
                .iter()
                .map(oblique_telegram::Message::seen)
                .collect::<Vec<_>>(),
            exact
        );
        assert!(
            built.forward.recipient.is_none()
                && built.forward.pending.is_none()
                && !built.forward.part
        );
        assert!(m.commands.is_empty());
        built
            .install(ctx, &mut m, 5, &lease, gate(), Streamer::default())
            .unwrap();
        assert!(m.commands.is_empty());
    });
    let settings = Settings::default();
    let mut time = 0.;
    let mut frame = |events: Vec<Event>| {
        time += 0.22;
        let raw = RawInput {
            time: Some(time),
            events,
            ..input()
        };
        let out = ctx.run_ui(raw, |ui| {
            let p = settings.theme.palette(false);
            p.apply(ui);
            forward::show(ui.ctx(), &mut m, false, p);
        });
        let texts: Vec<_> = out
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
        (
            texts,
            m.commands
                .iter()
                .filter(|c| matches!(c, Command::Forward { .. }))
                .count(),
        )
    };
    let locate = |list: &[(String, Pos2)], name: &str| {
        list.iter()
            .find(|(t, _)| t == name)
            .map(|p| p.1)
            .unwrap_or_else(|| panic!("missing {name}: {list:?}"))
    };
    let press = |pos, pressed| {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]
    };
    for _ in 0..4 {
        assert_eq!(frame(vec![]).1, 0);
    }
    let pos = locate(&frame(vec![]).0, "2 · Елена");
    assert_eq!(frame(press(pos, true)).1, 0);
    assert_eq!(frame(press(pos, false)).1, 0);
    for _ in 0..4 {
        assert_eq!(frame(vec![]).1, 0);
    }
    let pos = locate(&frame(vec![]).0, "Переслать");
    assert_eq!(frame(press(pos, true)).1, 0);
    assert_eq!(frame(press(pos, false)).1, 1);
    assert_eq!(frame(vec![]).1, 1);
    let [
        Command::Forward {
            source,
            rows,
            destination,
            ticket,
            ..
        },
    ] = &m.commands[..]
    else {
        panic!("expected one queued forward")
    };
    assert_eq!((*source, *destination), (PeerId(1), PeerId(2)));
    assert_eq!(rows, &exact);
    assert_eq!(ticket.strong_count(), 1);
}

#[test]
fn changed_live_model_owner_scope_rights_marks_pane_streamer_and_lease_refuse_picker() {
    for mode in 0..11 {
        let mut live = model();
        let original = model();
        let lease = Arc::new(());
        let wrong_lease = Arc::new(());
        let ctx = Context::default();
        let mut selected = Selection::default();
        let rows = observed(&original);
        let current = Current::new(target(&original), &lease, gate(), &rows).unwrap();
        run(&ctx, input(), |ctx| {
            selected.begin(ctx, &current, MessageId(2)).unwrap()
        });
        match mode {
            0 => live.scope.generation += 1,
            1 => live.notify_defaults.owner = Some(PeerId(88)),
            2 => live.drawn = [None; 2],
            3 => {
                live.closed_sharing.insert(PeerId(1));
            }
            4 => {
                live.timelines.get_mut(&PeerId(1)).unwrap().rows[1]
                    .extra
                    .mark += 1
            }
            5 => {
                live.timelines.get_mut(&PeerId(1)).unwrap().rows[2]
                    .extra
                    .protected = true
            }
            6 => {
                live.timelines.get_mut(&PeerId(1)).unwrap().rows[3]
                    .extra
                    .album = Some(17)
            }
            7 => live.auth = Auth::Offline,
            _ => {}
        }
        run(&ctx, input(), |ctx| {
            selected.freeze(ctx, &current).unwrap();
            let pick = selected.take_for_picker(ctx, &current).unwrap();
            let result = prepare(
                ctx,
                &live,
                pick,
                if mode == 8 { 6 } else { 5 },
                if mode == 9 { &wrong_lease } else { &lease },
                gate(),
                if mode == 10 {
                    Streamer::from(1u32)
                } else {
                    Streamer::default()
                },
            );
            assert!(result.is_err(), "mode {mode} unexpectedly prepared");
            assert!(live.commands.is_empty() && live.forward.is_none());
        });
    }
}

#[test]
fn old_handoff_and_consumed_escape_cannot_build_a_dialogue() {
    for mode in 0..3 {
        let m = model();
        let lease = Arc::new(());
        let ctx = Context::default();
        let mut selected = Selection::default();
        let rows = observed(&m);
        let current = Current::new(target(&m), &lease, gate(), &rows).unwrap();
        run(&ctx, input(), |ctx| {
            selected.begin(ctx, &current, MessageId(1)).unwrap()
        });
        let mut pick = None;
        run(&ctx, input(), |ctx| {
            selected.freeze(ctx, &current).unwrap();
            pick = selected.take_for_picker(ctx, &current);
        });
        let mut raw = input();
        if mode == 1 {
            raw.events.push(Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
        }
        if mode == 2 {
            raw.focused = false;
        }
        run(&ctx, raw, |ctx| {
            ctx.input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::Escape);
            });
            assert!(
                prepare(
                    ctx,
                    &m,
                    pick.take().unwrap(),
                    5,
                    &lease,
                    gate(),
                    Streamer::default()
                )
                .is_err()
            );
            assert!(m.commands.is_empty());
        });
    }
}

#[test]
fn prepared_question_cannot_install_after_same_pass_source_or_gate_changes() {
    for mode in 0..9 {
        let mut m = model();
        let ctx = Context::default();
        let lease = Arc::new(());
        let new_lease = Arc::new(());
        let mut selection = Selection::default();
        run(&ctx, input(), |ctx| {
            let rows = observed(&m);
            let current = Current::new(target(&m), &lease, gate(), &rows).unwrap();
            selection.begin(ctx, &current, MessageId(2)).unwrap();
        });
        run(&ctx, input(), |ctx| {
            let prepared = {
                let rows = observed(&m);
                let current = Current::new(target(&m), &lease, gate(), &rows).unwrap();
                selection.freeze(ctx, &current).unwrap();
                let pick = selection.take_for_picker(ctx, &current).unwrap();
                prepare(ctx, &m, pick, 5, &lease, gate(), Streamer::default()).unwrap()
            };
            match mode {
                0 => m.notify_defaults.owner = Some(PeerId(99)),
                1 => m.scope.generation += 1,
                2 => m.timelines.get_mut(&PeerId(1)).unwrap().rows[1].extra.mark += 1,
                3 => {
                    m.closed_sharing.insert(PeerId(1));
                }
                4 => m.drawn = [None; 2],
                5 => ctx.input_mut(|i| i.raw.events.push(Event::WindowFocused(false))),
                _ => {}
            }
            let current_gate = if mode == 7 {
                Gate {
                    privacy_clear: false,
                    ..gate()
                }
            } else {
                gate()
            };
            assert!(
                prepared
                    .install(
                        ctx,
                        &mut m,
                        5,
                        if mode == 6 { &new_lease } else { &lease },
                        current_gate,
                        if mode == 8 {
                            Streamer::from(1u32)
                        } else {
                            Streamer::default()
                        }
                    )
                    .is_err()
            );
            assert!(m.forward.is_none() && m.commands.is_empty());
        });
    }
}

#[test]
fn prepared_question_dies_on_next_frame_and_relayout_pass() {
    for relayout in [false, true] {
        let mut m = model();
        let ctx = Context::default();
        let lease = Arc::new(());
        let mut selection = Selection::default();
        run(&ctx, input(), |ctx| {
            let rows = observed(&m);
            let current = Current::new(target(&m), &lease, gate(), &rows).unwrap();
            selection.begin(ctx, &current, MessageId(1)).unwrap();
        });
        let mut prepared = None;
        let mut rejected = false;
        run(&ctx, input(), |ctx| {
            if let Some(question) = prepared.take() {
                // A discard/re-layout creates a new egui pass in the same root frame.
                let question: Prepared = question;
                assert!(
                    question
                        .install(ctx, &mut m, 5, &lease, gate(), Streamer::default())
                        .is_err()
                );
                rejected = true;
                return;
            }
            let rows = observed(&m);
            let current = Current::new(target(&m), &lease, gate(), &rows).unwrap();
            selection.freeze(ctx, &current).unwrap();
            let pick = selection.take_for_picker(ctx, &current).unwrap();
            prepared =
                Some(prepare(ctx, &m, pick, 5, &lease, gate(), Streamer::default()).unwrap());
            if relayout {
                ctx.request_discard("test new pass before installation");
            }
        });
        if !relayout {
            run(&ctx, input(), |ctx| {
                assert!(
                    prepared
                        .take()
                        .unwrap()
                        .install(ctx, &mut m, 5, &lease, gate(), Streamer::default())
                        .is_err()
                );
                rejected = true;
            });
        }
        assert!(rejected && m.forward.is_none() && m.commands.is_empty());
    }
}

#[test]
fn final_recipient_confirmation_refuses_album_change_continuity_owner_or_source_lease() {
    for mode in 0..6 {
        let ctx = Context::default();
        let mut m = model();
        let lease = Arc::new(());
        let mut selected = Selection::default();
        run(&ctx, input(), |ctx| {
            let rows = observed(&m);
            let current = Current::new(target(&m), &lease, gate(), &rows).unwrap();
            selected.begin(ctx, &current, MessageId(2)).unwrap();
        });
        run(&ctx, input(), |ctx| {
            let built = {
                let rows = observed(&m);
                let current = Current::new(target(&m), &lease, gate(), &rows).unwrap();
                selected.freeze(ctx, &current).unwrap();
                let pick = selected.take_for_picker(ctx, &current).unwrap();
                prepare(ctx, &m, pick, 5, &lease, gate(), Streamer::default()).unwrap()
            };
            built
                .install(ctx, &mut m, 5, &lease, gate(), Streamer::default())
                .unwrap();
        });
        let mut question = m.forward.take().unwrap();
        question.recipient = Some(forward::Recipient {
            peer: PeerId(2),
            title: zeroize::Zeroizing::new("Елена".into()),
        });
        assert!(question.ended(&m).is_none());
        let mut keep = Some(lease);
        match mode {
            0 => m.timelines.get_mut(&PeerId(1)).unwrap().rows[3].extra.album = Some(17),
            1 => {
                let timeline = m.timelines.get_mut(&PeerId(1)).unwrap();
                timeline.rows.pop_front();
                timeline.end = false;
            }
            2 => m.notify_defaults.owner = Some(PeerId(88)),
            3 => {
                drop(keep.take());
            }
            4 => {
                m.primary = Some(PeerId(3));
                m.secondary = Some(PeerId(1));
            }
            5 => m.sync_delayed = true,
            _ => unreachable!(),
        }
        assert!(question.ended(&m).is_some(), "mode {mode}");
        question.confirm(&mut m);
        assert!(
            m.commands.is_empty() && question.pending.is_none(),
            "mode {mode}"
        );
        m.forward = Some(question);
        forward::revoke(&mut m);
        assert!(m.forward.is_none() && m.commands.is_empty());
        drop(keep);
    }
}

#[test]
fn legacy_single_forward_keeps_explicit_partial_album_behavior() {
    let mut m = model();
    let timeline = m.timelines.get_mut(&PeerId(1)).unwrap();
    timeline.rows.pop_front();
    timeline.end = false;
    forward::begin(&mut m, PeerId(1), MessageId(2));
    let mut question = m.forward.take().unwrap();
    assert!(question.part && question.multi.is_none());
    question.recipient = Some(forward::Recipient {
        peer: PeerId(2),
        title: zeroize::Zeroizing::new("Елена".into()),
    });
    question.confirm(&mut m);
    assert!(matches!(m.commands.as_slice(), [Command::Forward { rows, .. }] if rows.len() == 2));
}

#[test]
fn recipient_modal_raw_consumed_escape_and_streamer_never_dispatch_multi_selection() {
    for streamer in [false, true] {
        let ctx = Context::default();
        let mut m = model();
        let lease = Arc::new(());
        let mut selected = Selection::default();
        run(&ctx, input(), |ctx| {
            let rows = observed(&m);
            let current = Current::new(target(&m), &lease, gate(), &rows).unwrap();
            selected.begin(ctx, &current, MessageId(2)).unwrap();
        });
        run(&ctx, input(), |ctx| {
            let built = {
                let rows = observed(&m);
                let current = Current::new(target(&m), &lease, gate(), &rows).unwrap();
                selected.freeze(ctx, &current).unwrap();
                let pick = selected.take_for_picker(ctx, &current).unwrap();
                prepare(ctx, &m, pick, 5, &lease, gate(), Streamer::default()).unwrap()
            };
            built
                .install(ctx, &mut m, 5, &lease, gate(), Streamer::default())
                .unwrap();
        });
        let mut settings = Settings::default();
        if streamer {
            settings.theme.streamer = Streamer::from(1u32);
        }
        let raw = if streamer {
            input()
        } else {
            RawInput {
                events: vec![Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..input()
            }
        };
        let out = ctx.run_ui(raw, |ui| {
            ui.input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::Escape);
            });
            let p = settings.theme.palette(false);
            p.apply(ui);
            forward::show(ui.ctx(), &mut m, false, p);
        });
        out.drop_without_applying_deltas();
        assert!(m.forward.is_none() && m.commands.is_empty());
    }
}
