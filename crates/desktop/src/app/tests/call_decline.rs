// SPDX-License-Identifier: GPL-3.0-or-later
//! Native offline App proof; no real Telegram call, account or audio.
use super::*;

fn fixture() -> (tempfile::TempDir, Lab) {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("call-decline"), false);
    crate::model::fixture::load(&mut lab.app.model, 3, 5);
    lab.app.go(Page::Chats);
    let scope = lab.app.model.scope;
    lab.app
        .model
        .ingest(scope, tg::Event::Auth(tg::Auth::Authorized));
    lab.app.model.commands.clear();
    lab.app.model.sync_delayed = false;
    lab.app.model.notice = None;
    // Let the deterministic Lab answer its own default account identity
    // before introducing a call for that exact account.
    lab.draw_input(input());
    offer(&mut lab);
    (dir, lab)
}
fn offer(lab: &mut Lab) {
    let scope = lab.app.model.scope;
    lab.app.model.ingest(
        scope,
        tg::Event::IncomingCall(Some(
            tg::IncomingCall::lab_decline_hint(scope, lab.app.model.owner_peer().unwrap().0)
                .unwrap(),
        )),
    );
}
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
fn label(out: &egui::FullOutput, name: &str) -> Option<Pos2> {
    out.shapes.iter().find_map(|s| match &s.shape {
        Shape::Text(t) if t.galley.text() == name => {
            let pos = crate::text_layout_bounds(t).center();
            s.clip_rect.contains(pos).then_some(pos)
        }
        _ => None,
    })
}
fn button(lab: &mut Lab) -> Pos2 {
    for _ in 0..4 {
        let out = lab.draw_input(input());
        if let Some(pos) = label(&out, "Отклонить") {
            return pos;
        }
    }
    panic!(
        "ordinary decline control absent: route={} owner={:?} modal={} hint={:?}",
        lab.app.model.call_surface_active,
        lab.app.model.owner_peer(),
        chats::calls::modal_free(&lab.app.model),
        lab.app
            .model
            .incoming_call
            .as_ref()
            .and_then(|h| h.caller())
    );
}
fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}
fn logic_only(lab: &mut Lab, raw: RawInput) {
    let ctx = lab.ctx.clone();
    let mut frame = eframe::Frame::_new_kittest();
    let _ = ctx.run_logic(&raw, |ctx| lab.app.logic(ctx, &mut frame));
}

#[test]
fn actual_decline_press_cannot_target_replacement_with_identical_name() {
    let (_dir, mut lab) = fixture();
    let pos = button(&mut lab);
    let old = lab.app.model.incoming_call.as_ref().unwrap().clone();
    let mut press = input();
    press.events = vec![Event::PointerMoved(pos), pointer(pos, true)];
    lab.draw_input(press);
    assert!(lab.app.model.call_feedback.is_none());
    offer(&mut lab);
    let current = lab.app.model.incoming_call.as_ref().unwrap();
    assert_eq!(current.caller(), old.caller());
    assert!(!current.same_action(&old));
    let mut release = input();
    release.events = vec![pointer(pos, false)];
    lab.draw_input(release);
    assert!(lab.app.model.call_feedback.is_none());
    // A genuinely new click on the replacement is a distinct action.
    let pos = button(&mut lab);
    let mut press = input();
    press.events = vec![Event::PointerMoved(pos), pointer(pos, true)];
    lab.draw_input(press);
    let mut release = input();
    release.events = vec![pointer(pos, false)];
    lab.draw_input(release);
    assert!(lab.app.model.call_feedback.is_some());
    assert!(label(&lab.draw_input(input()), "Отклонить").is_none());
}

#[test]
fn pending_decline_is_revoked_on_logic_only_or_real_combined_focus_and_modal_boundaries() {
    for case in 0..8 {
        let (_dir, mut lab) = fixture();
        button(&mut lab);
        assert!(chats::calls::begin(&mut lab.app.model));
        let command = lab.app.model.commands.pop().unwrap();
        let Command::DeclineIncoming {
            request,
            ref intent,
        } = command
        else {
            panic!()
        };
        assert!(chats::calls::admits(&lab.app.model, request, intent));
        let mut raw = input();
        match case {
            0 => raw.focused = false,
            1 => {
                raw.viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .minimized = Some(true)
            }
            2 => raw.events = vec![Event::WindowFocused(false), Event::WindowFocused(true)],
            3 => lab
                .app
                .settings
                .theme
                .streamer
                .set(crate::streamer::MODE, true),
            4 => lab.app.model.split_pick = true,
            5 => lab
                .app
                .model
                .ingest(lab.app.model.scope, tg::Event::SyncDelayed(true)),
            6 => lab
                .app
                .model
                .ingest(lab.app.model.scope, tg::Event::Owner(tg::PeerId(8))),
            7 => lab.app.go(Page::Settings),
            _ => unreachable!(),
        }
        if case == 2 {
            lab.draw_input(raw);
        } else {
            logic_only(&mut lab, raw);
        }
        assert!(
            !chats::calls::admits(&lab.app.model, request, intent),
            "stale consent survived {case}"
        );
    }
}

#[test]
fn real_old_keyboard_focus_cannot_act_on_replacement_or_hidden_route() {
    let (_dir, mut lab) = fixture();
    let pos = button(&mut lab);
    let widget = || egui::Id::unique("decline-test-widget");
    let old: egui::Id = lab.ctx.data(|d| d.get_temp(widget())).unwrap();
    lab.ctx.memory_mut(|m| m.request_focus(old));
    offer(&mut lab);
    let new = button(&mut lab);
    let revised: egui::Id = lab.ctx.data(|d| d.get_temp(widget())).unwrap();
    assert_ne!(old, revised);
    let mut raw = input();
    raw.events = vec![Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }];
    lab.draw_input(raw);
    assert!(lab.app.model.call_feedback.is_none());
    // Focus loss in the middle of a pointer hold also invalidates the same
    // call's widget, even though no replacement arrived.
    let mut press = input();
    press.events = vec![Event::PointerMoved(new), pointer(new, true)];
    lab.draw_input(press);
    let mut loss = input();
    loss.events = vec![Event::WindowFocused(false), Event::WindowFocused(true)];
    lab.draw_input(loss);
    let mut release = input();
    release.events = vec![pointer(new, false)];
    lab.draw_input(release);
    assert!(lab.app.model.call_feedback.is_none());
    let returned = button(&mut lab);
    let revisited: egui::Id = lab.ctx.data(|d| d.get_temp(widget())).unwrap();
    assert_ne!(revised, revisited);
    assert!((returned - pos).length() < 5.0);
}

#[test]
fn actual_self_profile_modal_revokes_call_consent_before_logic_and_submit() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = slot_lab(
        &crate::lab_dir(&temp).unwrap().join("call-with-profile"),
        true,
    );
    // Same idle synthetic worker as the own-profile native test; it never
    // Connects. Exercise its real Settings button, not a mock modal flag.
    lab.app.startup.lab = true;
    network::attach_idle_worker(&mut lab);
    lab.app.model.auth = Auth::Authorized;
    lab.app.model.held = None;
    lab.app.model.sync_delayed = false;
    lab.app.model.commands.clear();
    lab.app.model.dialogs.clear();
    lab.app
        .receive(&lab.ctx.clone(), tg::Event::Owner(tg::PeerId(88)));
    lab.app.go(Page::Settings);
    lab.click("Мой профиль");
    assert!(lab.app.self_profile.blocking());

    // Simulate a queued chat command coinciding with the newly opened profile
    // form before the route's next logic pass. Direct assignment is deliberate:
    // normal navigation would already revoke both forms in App::go.
    lab.app.page = Page::Chats;
    offer(&mut lab);
    lab.app.model.call_surface_active = true;
    assert!(chats::calls::begin(&mut lab.app.model));
    let command = lab.app.model.commands.pop().unwrap();
    assert!(matches!(command, Command::DeclineIncoming { .. }));
    let passed = lab.app.start.let_through;
    lab.app.submit(command);
    assert_eq!(lab.app.start.let_through, passed);
    assert!(lab.app.self_profile.blocking());

    // A replacement may not exploit the interval before the next paint or
    // worker poll. Keep its exact weak witness outside the command queue.
    offer(&mut lab);
    lab.app.model.call_surface_active = true;
    assert!(chats::calls::begin(&mut lab.app.model));
    let command = lab.app.model.commands.pop().unwrap();
    let Command::DeclineIncoming {
        request,
        ref intent,
    } = command
    else {
        panic!()
    };
    assert!(chats::calls::admits(&lab.app.model, request, intent));
    logic_only(&mut lab, input());
    assert!(!chats::calls::admits(&lab.app.model, request, intent));
    let _ = lab.app.client.take().unwrap().shutdown();
    lab.app.local.take().unwrap().finish();
}
