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
                app.model.guard.pending = Some(crate::paste_guard::Prompt::new(
                    &app.model,
                    PeerId(1),
                    false,
                ));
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
            reply_to: None,
            options: Default::default(),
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

#[test]
fn mac_cmd_seven_follows_saved_order_and_keeps_bound_slot_on_cold_preset_undo() {
    use oblique_store::Record;

    fn command(key: Key) -> Vec<Event> {
        [
            vec![
                chord(Key::SuperLeft, Modifiers::NONE)[0].clone(),
                Event::ModifiersChanged(CMD),
            ],
            chord(key, CMD),
            vec![
                chord(Key::SuperLeft, CMD)[1].clone(),
                Event::ModifiersChanged(Modifiers::NONE),
            ],
        ]
        .concat()
    }

    // The roster has one "up" button per row. Use the last rendered button
    // so this edit changes the shortcut destination, even at a different scale.
    fn raise_last(lab: &mut Lab) {
        lab.click("Изменить порядок");
        let pos = lab
            .draw(vec![])
            .shapes
            .iter()
            .rev()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == "Выше" => {
                    Some(crate::text_layout_bounds(t).center())
                }
                _ => None,
            })
            .unwrap();
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        lab.draw(vec![Event::PointerMoved(pos), button(true)]);
        lab.draw(vec![button(false)]);
    }

    const ORDER: [u64; 7] = [1, 4, 2, 7, 6, 3, 5];
    const BOUND: &str = "После выхода здесь может войти только прежний владелец.";
    let temp = tempfile::tempdir().unwrap();
    let base = crate::lab_dir(&temp).unwrap();
    let root = base.join("profile");
    let preset = base.join("accent.mawpreset");
    let bytes = br##"{"format":"mawgram-preset-v1","settings":{"maw_accent_color":"#1843C6","maw_glass_radius":11}}"##;
    std::fs::write(&preset, bytes).unwrap();
    let mut lab = slot_lab(&root, true);
    lab.ctx.set_os(OperatingSystem::Mac);
    lab.viewport.y = 2200.;
    let store = &lab.app.local.as_ref().unwrap().store;
    assert!(store.lease(5).unwrap().bind_owner(505).unwrap());
    let mut expected = saved_slot(&lab);
    lab.click("Настройки");
    lab.click("Перенос настроек");
    lab.app.wizard.stage_test_preset(&preset);
    lab.click("Перенести настройки");
    lab.click("Продолжить");
    lab.click("Настройки");
    lab.click("Переключать аккаунты клавишами Cmd+1…9");
    lab.click("Готово");

    // Cancelling the move must leave position seven mapped to slot 3.
    lab.click("Аккаунты");
    raise_last(&mut lab);
    lab.click("Отменить");
    assert_eq!(lab.app.settings.slots, expected.slots);
    lab.click("Назад");
    lab.wait_for_labels(EMPTY, &[]);
    lab.draw(command(Key::Num7));
    assert_eq!(lab.app.pending, Some(AfterSave::Switch(3)));
    wait_for_slot(&mut lab);
    assert_eq!(saved_slot(&lab).active, 3);
    lab.click("Аккаунты");
    raise_last(&mut lab);
    lab.click("Сохранить порядок");
    lab.wait_for_labels("Записи сеансов Oblique  0 из 7", &[("Тот же владелец", 1)]);
    lab.assert_selected_slot(3);
    assert_eq!(saved_slot(&lab).slots, ORDER);
    lab.click("Назад");
    lab.wait_for_labels(EMPTY, &[("Место №3", 1)]);
    lab.draw(command(Key::Num7));
    assert_eq!(lab.app.pending, Some(AfterSave::Switch(5)));
    wait_for_slot(&mut lab);
    lab.wait_for_labels(BOUND, &[("Место №5", 1)]);
    assert_eq!(lab.app.model.scope.account, AccountId(5));
    assert_eq!(lab.app.model.auth, Auth::Offline);
    assert!(lab.app.client.is_none() && lab.app.model.commands.is_empty());
    let selected = saved_slot(&lab);
    assert_eq!(selected.active, 5);
    assert_eq!(selected.theme.accent, [24, 67, 198]);
    assert_eq!(selected.theme.radius, 11);
    lab.draw(command(Key::L));
    wait_for_slot(&mut lab);
    assert!(lab.app.local.is_none() && lab.app.page == Page::Unlock);
    drop(lab);

    let mut cold = Lab::new(root.clone(), false);
    cold.app.startup.lab = false;
    cold.ctx.set_os(OperatingSystem::Mac);
    cold.viewport.y = 2200.;
    assert_eq!(cold.app.page, Page::Unlock);
    cold.app.entry.push_str("synthetic-local-pass");
    cold.click("Разблокировать");
    wait_for_slot(&mut cold);
    cold.wait_for_labels(BOUND, &[("Место №5", 1)]);
    assert_eq!(cold.app.model.scope.account, AccountId(5));
    assert_eq!(cold.app.model.auth, Auth::Offline);
    assert_eq!(
        serde_json::to_vec(&cold.app.settings).unwrap(),
        serde_json::to_vec(&selected).unwrap()
    );
    assert!(cold.app.settings.account_keys);
    // A signed-out bound place must require explicit navigation.
    cold.draw(command(Key::Num1));
    assert!(cold.app.pending.is_none());
    cold.click("Аккаунты");
    cold.wait_for_labels("Записи сеансов Oblique  0 из 7", &[("Тот же владелец", 1)]);
    cold.assert_selected_slot(5);
    cold.click("Назад");
    cold.click("Настройки");
    cold.click("Перенос настроек");
    cold.click("Откатить перенос");
    cold.click("Оставить как есть");
    assert_eq!(
        serde_json::to_vec(&saved_slot(&cold)).unwrap(),
        serde_json::to_vec(&selected).unwrap()
    );
    cold.click("Откатить перенос");
    cold.click("Подтвердить откат");
    expected.active = 5;
    expected.slots = ORDER.to_vec();
    expected.account_keys = true;
    assert_eq!(
        serde_json::to_vec(&saved_slot(&cold)).unwrap(),
        serde_json::to_vec(&expected).unwrap()
    );
    assert!(
        oblique_migration::reopen(&root.join("import"))
            .unwrap()
            .is_none()
    );
    assert_eq!(cold.app.model.scope.account, AccountId(5));
    assert!(cold.app.client.is_none() && cold.app.model.commands.is_empty());
    let local = cold.app.local.take().unwrap();
    assert_eq!(
        &**local.store.read(Record::Owner(5)).unwrap().unwrap(),
        &505_i64.to_le_bytes()
    );
    assert!(local.store.read(Record::Session(5)).unwrap().is_none());
    assert!(
        (1..=7)
            .filter(|&n| n != 5)
            .all(|n| local.store.vacant(n).unwrap())
    );
    local.finish();
    assert_eq!(std::fs::read(&preset).unwrap(), bytes);
}

/// The keys for accounts right after a chat was opened with the mouse.
#[test]
fn account_keys_work_after_a_click_on_a_chat() {
    let mut wrong = vec![];
    for click in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&dir).unwrap().join("after");
        let mut lab = slot_lab(&root, true);
        lab.ctx.set_os(OperatingSystem::Windows);
        lab.app.settings.account_keys = true;
        let store = &lab.app.local.as_ref().unwrap().store;
        assert!(store.lease(1).unwrap().bind_owner(101).unwrap());
        chats(&mut lab);
        lab.app.settings.quick = false;
        if click {
            lab.click("Кирилл");
        } else {
            lab.app.model.open(PeerId(4));
        }
        lab.app.model.commands.clear();
        lab.draw(vec![]);
        assert_eq!(lab.app.model.primary, Some(PeerId(4)));
        lab.draw(chord(Key::Num7, CTRL));
        if lab.app.pending != Some(AfterSave::Switch(3)) {
            wrong.push(click);
        }
        wait_for_slot(&mut lab);
        lab.app.model.draft_changed = false;
        lab.app.local.take().unwrap().finish();
    }
    assert!(
        wrong.is_empty(),
        "Ctrl+7 did nothing, opened with a click: {wrong:?}"
    );
}

#[test]
fn account_switch_revokes_the_pending_automatic_pin_read() {
    let dir = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&dir).unwrap().join("pin-switch");
    let mut lab = slot_lab(&root, true);
    lab.ctx.set_os(OperatingSystem::Windows);
    lab.app.settings.account_keys = true;
    let store = &lab.app.local.as_ref().unwrap().store;
    assert!(store.lease(1).unwrap().bind_owner(101).unwrap());
    chats(&mut lab);
    lab.app.settings.quick = false;
    lab.app.model.open(PeerId(4));
    lab.app.model.commands.clear();
    lab.draw(vec![]);
    use crate::chats::pinned_bar::{self, Demand, Pane};
    let streamer = lab.app.settings.theme.streamer;
    let key = pinned_bar::current_key(&lab.app.model, streamer, Pane::Primary, true)
        .expect("actual current pane");
    pinned_bar::close_all(&mut lab.app.model);
    lab.app.model.commands.clear();
    let demands = lab.app.model.pinned_bars.auto_open(key, true);
    let [Demand::Read { ticket, .. }] = demands.as_slice() else {
        panic!("no actual automatic demand");
    };
    let ticket = ticket.clone();
    for demand in demands {
        pinned_bar::dispatch(&lab.ctx, &mut lab.app.model, streamer, demand, true);
    }
    assert!(matches!(
        lab.app.model.commands.as_slice(),
        [oblique_telegram::Command::ReadPins { .. }]
    ));
    assert_eq!(ticket.strong_count(), 1);
    lab.draw(chord(Key::Num7, CTRL));
    assert_eq!(lab.app.pending, Some(AfterSave::Switch(3)));
    assert_eq!(ticket.strong_count(), 0);
    wait_for_slot(&mut lab);
    lab.app.model.draft_changed = false;
    lab.app.local.take().unwrap().finish();
}
