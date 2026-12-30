// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use egui::{Key, Modifiers, os::OperatingSystem};
use tg::PeerId;

const CTRL: Modifiers = Modifiers::CTRL.plus(Modifiers::COMMAND);
const CMD: Modifiers = Modifiers::MAC_CMD.plus(Modifiers::COMMAND);
const EMPTY: &str = "Место свободно. Вход не выполнен.";

fn chord(key: Key, modifiers: Modifiers) -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        })
        .into()
}

fn chats(lab: &mut Lab) {
    let m = &mut lab.app.model;
    m.ingest(m.scope, tg::Event::Auth(Auth::Authorized));
    crate::model::fixture::load(m, 4, 12);
    lab.app.go(Page::Chats);
    lab.draw(Vec::new());
}

fn select(lab: &mut Lab, key: Key, mods: Modifiers, expected: u64) {
    let before = lab.app.model.scope;
    lab.draw(chord(key, mods));
    assert_eq!(lab.app.pending, Some(AfterSave::Switch(expected)));
    assert_eq!(lab.app.model.scope, before);
    wait_for_slot(lab);
    assert_eq!(saved_slot(lab).active, expected);
    assert_eq!(lab.app.settings.active, expected);
    assert_eq!(lab.app.model.scope.account, AccountId(expected));
    assert_eq!(lab.app.model.scope.generation, before.generation + 1);
    assert_eq!(lab.app.model.auth, Auth::Offline);
    assert_eq!(lab.app.page, Page::Login);
    assert!(lab.app.client.is_none() && lab.app.model.commands.is_empty());
}

#[test]
fn opt_in_uses_saved_seven_place_order_and_preserves_the_source_draft() {
    let dir = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&dir).unwrap().join("keys");
    let mut lab = slot_lab(&root, true);
    lab.ctx.set_os(OperatingSystem::Windows);
    let old = serde_json::to_value(&lab.app.settings).unwrap();
    assert!(old.get("account_keys").is_none());
    assert!(
        !serde_json::from_value::<Settings>(old)
            .unwrap()
            .account_keys
    );
    let store = &lab.app.local.as_ref().unwrap().store;
    assert!(store.lease(1).unwrap().bind_owner(101).unwrap());
    chats(&mut lab);
    lab.draw(chord(Key::Num7, CTRL));
    assert!(lab.app.pending.is_none());
    lab.app.go(Page::Settings);
    lab.click("Переключать аккаунты клавишами Ctrl+1…9");
    assert!(lab.app.settings.account_keys);
    lab.draw(chord(Key::Num7, CTRL));
    assert!(lab.app.pending.is_none());
    lab.app.back();
    let m = &mut lab.app.model;
    m.update_composer(&lab.ctx, PeerId(1), "ordinary local draft".into());
    assert!(m.draft_changed);
    select(&mut lab, Key::Num7, CTRL, 3);
    assert!(lab.app.model.drafts.is_empty());

    lab.wait_for_labels(EMPTY, &[]);
    lab.ctx.set_os(OperatingSystem::Mac);
    lab.draw(chord(Key::Num1, CTRL));
    assert!(lab.app.pending.is_none());
    select(&mut lab, Key::Num1, CMD, 1);
    lab.wait_for_labels(
        "После выхода здесь может войти только прежний владелец.",
        &[],
    );
    lab.draw(chord(Key::Num7, CMD));
    assert!(lab.app.pending.is_none());
    lab.app.local.take().unwrap().finish();
    drop(lab);

    let mut lab = slot_lab(&root, false);
    assert_eq!(lab.app.settings.slots, [1, 4, 2, 7, 6, 5, 3]);
    assert!(lab.app.settings.account_keys && lab.app.model.drafts.is_empty());
    let m = &mut lab.app.model;
    m.ingest(m.scope, tg::Event::Auth(Auth::Authorized));
    assert_eq!(m.composer(PeerId(1)), "ordinary local draft");
    lab.app.local.take().unwrap().finish();
}

#[test]
fn empty_places_respect_all_nine_positions_and_lock_takes_precedence() {
    let dir = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&dir).unwrap().join("offline");
    let mut lab = slot_lab(&root, true);
    lab.ctx.set_os(OperatingSystem::Mac);
    lab.app.settings.account_keys = true;
    lab.app.settings.slots.extend([88, 42]);
    for (key, slot) in [
        (Key::Num9, 42),
        (Key::Num8, 88),
        (Key::Num7, 3),
        (Key::Num6, 5),
        (Key::Num5, 6),
        (Key::Num4, 7),
        (Key::Num3, 2),
        (Key::Num2, 4),
        (Key::Num1, 1),
    ] {
        lab.wait_for_labels(EMPTY, &[]);
        select(&mut lab, key, CMD, slot);
    }
    lab.wait_for_labels(EMPTY, &[]);
    for auth in [
        Auth::Login,
        Auth::Code,
        Auth::Password,
        Auth::Qr,
        Auth::RestoreRejected,
    ] {
        lab.app.model.auth = auth;
        lab.draw(chord(Key::Num7, CMD));
        assert!(lab.app.pending.is_none());
    }
    lab.app.model.auth = Auth::Offline;
    lab.app.entry.push_str("synthetic");
    lab.draw(chord(Key::Num7, CMD));
    assert!(lab.app.pending.is_none());
    lab.app.entry.zeroize();
    lab.draw([chord(Key::Num7, CMD), chord(Key::L, CMD)].concat());
    wait_for_slot(&mut lab);
    assert_eq!(lab.app.page, Page::Unlock);
    assert!(lab.app.local.is_none());
    let mut reopened = slot_lab(&root, false);
    assert_eq!(reopened.app.settings.active, 1);
    reopened.app.local.take().unwrap().finish();
}

fn fixture(dir: &tempfile::TempDir) -> Lab {
    let mut lab = Lab::new(crate::lab_dir(dir).unwrap().join("fixture"), false);
    lab.ctx.set_os(OperatingSystem::Windows);
    lab.app.settings.account_keys = true;
    lab.app.settings.slots = vec![1, 4, 2, 7, 6, 5, 3];
    chats(&mut lab);
    lab
}

#[test]
fn no_replay_when_a_job_finishes_or_a_writer_fails() {
    let dir = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&dir).unwrap().join("writer");
    let mut lab = slot_lab(&root, true);
    lab.ctx.set_os(OperatingSystem::Windows);
    lab.app.settings.account_keys = true;
    lab.wait_for_labels(EMPTY, &[]);
    let (tx, rx) = mpsc::channel();
    lab.app.job = Some(rx);
    tx.send(Ok(Completion::Report)).unwrap();
    lab.draw(chord(Key::Num7, CTRL));
    assert!(lab.app.pending.is_none() && lab.app.job.is_none());
    lab.app.local.as_ref().unwrap().stop_at_next_barrier();
    lab.draw(chord(Key::Num7, CTRL));
    assert_eq!(lab.app.pending, Some(AfterSave::Switch(3)));
    wait_for_slot(&mut lab);
    assert!(lab.app.save_error);
    lab.draw(chord(Key::Num7, CTRL));
    assert!(lab.app.pending.is_none() && lab.app.job.is_none());
    lab.app.retry_write(&lab.ctx);
    wait_for_slot(&mut lab);
    assert!(!lab.app.save_error);
    assert_eq!(saved_slot(&lab).active, 1);
    assert_eq!(lab.app.model.scope.account, AccountId(1));
    lab.app.local.take().unwrap().finish();
}

#[test]
fn never_apply_a_choice_after_a_generation_change_or_new_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = fixture(&dir);
    let app = &mut lab.app;
    lab.ctx
        .run_ui(
            RawInput {
                events: chord(Key::Num7, CTRL),
                ..Default::default()
            },
            |ui| {
                let ctx = ui.ctx();
                let choice = app.account_key(ctx).unwrap();
                app.model.scope.generation += 1;
                choice.apply(app, ctx);
                assert_eq!(app.settings.active, 1);
                let choice = app.account_key(ctx).unwrap();
                app.model.guard.pending =
                    Some(crate::paste_guard::Prompt::new(&app.model, PeerId(1)));
                choice.apply(app, ctx);
                assert_eq!(app.settings.active, 1);
                assert!(app.model.guard.pending.is_some());
            },
        )
        .drop_without_applying_deltas();
}

#[test]
fn inactive_window_conflicting_input_and_repeats_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = fixture(&dir);
    let source = lab.app.model.scope;
    let shortcut = || chord(Key::Num7, CTRL);
    for mods in [
        Modifiers::NONE,
        Modifiers::COMMAND,
        Modifiers::CTRL,
        CMD,
        CTRL | Modifiers::ALT,
        CTRL | Modifiers::SHIFT,
        CTRL | CMD,
    ] {
        lab.draw(chord(Key::Num7, mods));
    }
    for key in [Key::Num0, Key::Num1, Key::Num8, Key::Num9] {
        lab.draw(chord(key, CTRL));
    }
    for other in [
        chord(Key::Num2, CTRL),
        vec![chord(Key::Num2, CTRL)[1].clone()],
        chord(Key::F, CTRL),
        vec![Event::Ime(egui::ImeEvent::Commit("字".into()))],
        vec![Event::Text("x".into())],
        vec![Event::Paste("synthetic".into())],
        vec![Event::WindowFocused(false), Event::WindowFocused(true)],
    ] {
        lab.draw([shortcut(), other].concat());
    }
    for kind in 0..5 {
        let mut input = RawInput {
            events: shortcut(),
            ..Default::default()
        };
        let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
        match kind {
            0 => input.focused = false,
            1 => viewport.focused = Some(false),
            2 => viewport.minimized = Some(true),
            3 => viewport.occluded = Some(true),
            _ => input.hovered_files.push(Default::default()),
        }
        lab.draw_input(input);
    }
    lab.app.settings.account_keys = false;
    lab.draw(vec![shortcut()[0].clone()]);
    lab.app.settings.account_keys = true;
    lab.draw(shortcut());
    assert_eq!(source, lab.app.model.scope);
    assert_eq!(lab.app.page, Page::Chats);
    assert!(lab.app.model.commands.is_empty());
}

#[test]
fn popups_modals_editors_and_ime_keep_input_in_the_original_account() {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = fixture(&dir);
    let source = lab.app.model.scope;
    let key = || chord(Key::Num7, CTRL);
    egui::Popup::open_id(&lab.ctx, egui::Id::unique("test-account-popup"));
    lab.draw(key());
    egui::Popup::close_all(&lab.ctx);
    lab.ctx
        .run_ui(RawInput::default(), |ui| {
            egui::Modal::new(egui::Id::unique("test-account-modal")).show(ui.ctx(), |ui| {
                ui.label("Synthetic modal");
            });
        })
        .drop_without_applying_deltas();
    assert!(lab.ctx.memory(|mem| mem.top_modal_layer().is_some()));
    lab.draw(key());
    lab.draw(Vec::new());
    lab.draw(chord(Key::F6, CTRL));
    assert!(lab.ctx.text_edit_focused());
    lab.draw(key());
    lab.draw(vec![Event::Ime(egui::ImeEvent::Preedit {
        text: "字".into(),
        active_range_chars: None,
    })]);
    lab.draw(key());
    assert!(lab.ctx.text_edit_focused());
    assert_eq!(lab.app.model.scope, source);
}

#[test]
fn hidden_volatile_input_edit_requests_and_inflight_sends_survive_a_shortcut() {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = fixture(&dir);
    let source = lab.app.model.scope;
    let key = || chord(Key::Num7, CTRL);
    let other = PeerId(2);
    lab.app.settings.paste_guard = false;
    lab.app
        .model
        .update_composer(&lab.ctx, other, "Код доступа: 0000".into());
    assert!(lab.app.model.guard.transient(other));
    lab.draw(key());
    assert_eq!(lab.app.model.composer(other), "Код доступа: 0000");
    lab.app.model.guard.forget(other);

    let peer = PeerId(1);
    let row = &lab.app.model.timelines[&peer].rows[1];
    lab.app.model.change =
        crate::actions::Change::new(source, row, crate::actions::Operation::Edit);
    lab.draw(key());
    assert!(lab.app.model.change.is_some());
    lab.app.model.change = None;
    lab.draw(Vec::new());
    forget_inputs(&lab.ctx);
    let m = &mut lab.app.model;
    m.update_composer(&lab.ctx, peer, "synthetic draft".into());
    m.request_send(peer);
    let Some(Command::Send { request, .. }) = m.commands.pop() else {
        panic!()
    };
    lab.draw(key());
    assert!(lab.app.model.send_requested.contains_key(&peer));
    lab.app.model.ingest(
        source,
        tg::Event::Pending {
            peer,
            request: Some(request),
            random_id: 37,
            text: "synthetic draft".into(),
        },
    );
    lab.draw(key());
    assert_eq!(lab.app.model.pending.len(), 1);
    assert_eq!(lab.app.model.scope, source);
    assert!(lab.app.model.commands.is_empty());
}

#[test]
fn physical_command_keys_work_across_native_event_batches() {
    // egui-winit sends a physical key event for Ctrl or Cmd as well as
    // ModifiersChanged and per-digit modifiers. The batch boundaries vary.
    for (os, command, left, right, foreign) in [
        (
            OperatingSystem::Windows,
            CTRL,
            Key::ControlLeft,
            Key::ControlRight,
            Key::SuperLeft,
        ),
        (
            OperatingSystem::Mac,
            CMD,
            Key::SuperLeft,
            Key::SuperRight,
            Key::ControlRight,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut lab = fixture(&dir);
        lab.ctx.set_os(os);
        let press = |key| chord(key, Modifiers::NONE)[0].clone();
        let release = |key| chord(key, command)[1].clone();
        let key = |key| chord(key, command);
        for other in [foreign, Key::ShiftLeft, Key::AltRight, Key::F2] {
            lab.draw(vec![press(other)]);
            lab.draw(key(Key::Num7));
            lab.draw(vec![release(other)]);
            assert_eq!(lab.app.settings.active, 1);
            lab.draw([vec![press(other)], key(Key::Num7), vec![release(other)]].concat());
            assert_eq!(lab.app.settings.active, 1);
        }
        lab.draw(vec![press(left), Event::ModifiersChanged(command)]);
        lab.draw(vec![key(Key::Num7)[0].clone()]);
        assert_eq!(lab.app.settings.active, 3);
        lab.draw(vec![
            key(Key::Num7)[1].clone(),
            release(left),
            Event::ModifiersChanged(Modifiers::NONE),
        ]);
        assert_eq!(lab.app.settings.active, 3);
        lab.draw(
            [
                vec![press(right), Event::ModifiersChanged(command)],
                key(Key::Num1),
                vec![release(right), Event::ModifiersChanged(Modifiers::NONE)],
            ]
            .concat(),
        );
        assert_eq!(lab.app.settings.active, 1);
    }
}
