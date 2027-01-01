// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use egui::{
    Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2,
    ViewportEvent, ViewportId, ViewportInfo,
};
use oblique_telegram::AccountId;

fn target() -> Target {
    Target::authorized(
        Scope {
            account: AccountId(1),
            generation: 1,
        },
        1,
        1,
        &Auth::Authorized,
        Some(11),
        11,
    )
    .unwrap()
}
fn draft() -> Phase {
    Phase::Editing(Draft::new(8, ["Тест", "Иванов", "Описание"]))
}
fn form(p: &mut Panel, ctx: &Context, t: Target) -> Witness {
    assert!(p.open(ctx, t, Some(t)));
    let mut seen = None;
    p.dispatch(ctx, Some(t), |cmd| {
        let Command::Read(w) = cmd else { panic!() };
        seen = Some(w);
        true
    });
    let w = seen.unwrap();
    p.form.as_mut().unwrap().phase = draft(); // typed read projection is tested in the Telegram crate
    w
}
fn normal() -> RawInput {
    RawInput {
        focused: true,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640., 500.))),
        ..Default::default()
    }
}
fn run(ctx: &Context, raw: RawInput, mut work: impl FnMut(&Context)) {
    let mut output = ctx.run_ui(raw, |ui| work(ui.ctx()));
    output.textures_delta.clear();
}

#[test]
fn unavailable_or_other_user_is_never_an_edit_target() {
    let t = target();
    let s = t.current.scope;
    for (auth, id, row) in [
        (Auth::Offline, Some(11), 11),
        (Auth::Code, Some(11), 11),
        (Auth::Authorized, None, 11),
        (Auth::Authorized, Some(11), 12),
        (Auth::Authorized, Some(-2), -2),
    ] {
        assert!(Target::authorized(s, 1, 1, &auth, id, row).is_none());
    }
    assert!(Target::authorized(s, 0, 1, &Auth::Authorized, Some(11), 11).is_none());
    assert!(Target::authorized(s, 1, 0, &Auth::Authorized, Some(11), 11).is_none());
}

#[test]
fn editing_only_sends_on_explicit_save_once_and_uncertain_never_retries() {
    let ctx = Context::default();
    let t = target();
    let mut p = Panel::default();
    run(&ctx, normal(), |ctx| {
        let w = form(&mut p, ctx, t);
        let f = p.form.as_mut().unwrap();
        let Phase::Editing(d) = &mut f.phase else {
            panic!()
        };
        *d.fields[2] = "Новое".into();
        p.dispatch(ctx, Some(t), |_| panic!("typing does not send"));
        p.queue_save(ctx, Some(t)); // opening activation cannot save
        assert!(matches!(p.form.as_ref().unwrap().phase, Phase::Editing(_)));
        p.form.as_mut().unwrap().armed = true;
        p.queue_save(ctx, Some(t));
        p.queue_save(ctx, Some(t));
        p.dispatch(ctx, Some(t), |cmd| {
            let Command::Save {
                read,
                serial,
                edit: _,
            } = cmd
            else {
                panic!()
            };
            assert_eq!(serial, 8);
            assert_eq!(read.owner(), 11);
            assert!(read.ticket().ptr_eq(w.ticket()));
            true
        });
        p.dispatch(ctx, Some(t), |_| panic!("one dispatch"));
        p.receive(ctx, Some(t), &w, Receipt::Saved(Err(Error::Uncertain)));
        assert!(matches!(p.form.as_ref().unwrap().phase, Phase::Unknown));
        assert_eq!(w.ticket().strong_count(), 0);
        p.queue_save(ctx, Some(t));
        p.dispatch(ctx, Some(t), |_| panic!("no retry"));
    });
}

fn bad_raw(mode: usize) -> RawInput {
    let mut r = normal();
    match mode {
        0 => r.focused = false,
        1 => r.viewports.get_mut(&ViewportId::ROOT).unwrap().focused = Some(false),
        2 => r.viewports.get_mut(&ViewportId::ROOT).unwrap().minimized = Some(true),
        3 => r
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .events
            .push(ViewportEvent::Close),
        4 => r
            .events
            .extend([Event::WindowFocused(false), Event::WindowFocused(true)]),
        5 => r.events.push(Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }),
        6 => {
            r.viewport_id = ViewportId::from_hash_of("child");
            r.viewports.insert(
                r.viewport_id,
                ViewportInfo {
                    parent: Some(ViewportId::ROOT),
                    focused: Some(true),
                    ..Default::default()
                },
            );
        }
        7 => r.viewports.get_mut(&ViewportId::ROOT).unwrap().occluded = Some(true),
        _ => unreachable!(),
    }
    r
}

#[test]
fn every_raw_barrier_precedes_ingress_paint_and_dispatch_even_if_consumed() {
    for mode in 0..8 {
        for stage in 0..3 {
            let ctx = Context::default();
            let t = target();
            let mut p = Panel::default();
            let mut witness = None;
            run(&ctx, normal(), |ctx| {
                let w = form(&mut p, ctx, t);
                let f = p.form.as_mut().unwrap();
                let Phase::Editing(d) = &mut f.phase else {
                    panic!()
                };
                *d.fields[0] = "Новый".into();
                f.armed = true;
                p.queue_save(ctx, Some(t));
                witness = Some(w);
            });
            let w = witness.unwrap();
            run(&ctx, bad_raw(mode), |ctx| {
                ctx.input_mut(|i| {
                    i.consume_key(Modifiers::NONE, Key::Escape);
                    i.events.retain(|e| !matches!(e, Event::WindowFocused(_)));
                });
                match stage {
                    0 => p.receive(ctx, Some(t), &w, Receipt::Read(Err(Error::Stale))),
                    1 => p.show(ctx, Some(t)),
                    _ => p.dispatch(ctx, Some(t), |_| panic!("canceled save sent")),
                }
                assert!(p.form.is_none() && p.blocking());
                assert_eq!(w.ticket().strong_count(), 0);
                assert!(!p.open(ctx, t, Some(t)));
            });
        }
    }
}

#[test]
fn generation_revision_epoch_owner_switch_and_reopen_revoke_older_replies() {
    let t = target();
    let mut others = vec![None];
    for kind in 0..5 {
        let mut n = t;
        match kind {
            0 => n.owner += 1,
            1 => n.current.scope.account.0 += 1,
            2 => n.current.scope.generation += 1,
            3 => n.current.revision += 1,
            _ => n.page_epoch += 1,
        };
        others.push(Some(n));
    }
    for other in others {
        let ctx = Context::default();
        let mut p = Panel::default();
        run(&ctx, normal(), |ctx| {
            let w = form(&mut p, ctx, t);
            p.receive(ctx, other, &w, Receipt::Saved(Err(Error::Changed)));
            assert_eq!(w.ticket().strong_count(), 0);
            assert!(p.form.is_none());
            assert!(!p.open(ctx, t, Some(t)));
            p.show(ctx, Some(t));
            assert!(p.open(ctx, t, Some(t)));
            p.dispatch(ctx, Some(t), |_| true);
            p.receive(ctx, Some(t), &w, Receipt::Read(Err(Error::Denied)));
            assert!(matches!(p.form.as_ref().unwrap().phase, Phase::Reading));
        });
    }
}
#[test]
fn only_changed_fields_validated_and_long_existing_bio_not_truncated() {
    let long = "ю".repeat(155);
    let mut d = Draft::new(10, ["А", "Б", &long]);
    assert!(d.edit().is_err());
    *d.fields[1] = "".into();
    assert!(d.edit().is_ok());
    *d.fields[0] = "".into();
    assert!(d.edit().is_err());
    *d.fields[0] = "Имя".into();
    *d.fields[2] = "😀".repeat(36);
    assert!(d.edit().is_err());
    *d.fields[2] = "😀".repeat(35);
    assert!(d.edit().is_ok());
}

#[test]
fn actual_egui_button_click_submits_once_dismissal_discards_fields() {
    let ctx = Context::default();
    let t = target();
    let mut p = Panel::default();
    let mut seen = 0;
    let mut step = 0;
    let mut frame = |p: &mut Panel, events: Vec<Event>| {
        let mut r = normal();
        r.events = events;
        step += 1;
        r.time = Some(f64::from(step) * 0.1);
        let mut output = ctx.run_ui(r, |ui| {
            if step == 1 && p.form.is_none() {
                form(p, ui.ctx(), t);
            }
            if step == 3 {
                ui.ctx().memory_mut(|m| m.request_focus(fields_id(1)));
            }
            p.show(ui.ctx(), Some(t));
            p.dispatch(ui.ctx(), Some(t), |c| {
                assert!(matches!(c, Command::Save { serial: 8, .. }));
                seen += 1;
                true
            });
        });
        output.textures_delta.clear();
        output.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(text) if text.galley.text() == "Сохранить" => {
                Some(text.pos + text.galley.size() * 0.5)
            }
            _ => None,
        })
    };
    for _ in 0..3 {
        frame(&mut p, vec![]);
    }
    frame(&mut p, vec![Event::Text("Н".into())]);
    assert!(
        matches!(&p.form.as_ref().unwrap().phase, Phase::Editing(d) if d.fields[1].contains('Н'))
    );
    let pos = frame(&mut p, vec![]).expect("native modal contains Save");
    let click = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(&mut p, vec![Event::PointerMoved(pos), click(true)]);
    frame(&mut p, vec![click(false)]);
    frame(&mut p, vec![]);
    frame(
        &mut p,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert_eq!(seen, 1);
    assert!(p.form.is_none());
    assert!((0..3).all(|i| egui::TextEdit::load_state(&ctx, fields_id(i)).is_none()));
}
