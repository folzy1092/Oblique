// SPDX-License-Identifier: GPL-3.0-or-later
//! The question about the end of a chat inside the whole program.
use super::new_group::wait;
use super::*;
use crate::chats::removal::{self, DELETE_UNKNOWN, NOT_DELETED, WAIT};
use std::sync::Weak;
use tg::Failure;

const PEER: tg::PeerId = tg::PeerId(2);

/// The lab with the question about one private chat, ready for an answer.
pub(super) fn asking() -> (tempfile::TempDir, Lab) {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("removal"), false);
    crate::model::fixture::load(&mut lab.app.model, 3, 5);
    lab.app.go(Page::Chats);
    lab.draw(vec![]);
    ask(&mut lab);
    (temp, lab)
}

fn ask(lab: &mut Lab) {
    let row = crate::chat_keys::row_id(lab.app.model.scope, PEER);
    let pos = lab.ctx.read_response(row).unwrap().rect.center();
    for pressed in [true, false] {
        lab.draw(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Secondary,
                modifiers: Default::default(),
            },
        ]);
    }
    lab.click("Удалить чат…");
    assert!(lab.app.model.removal.is_some());
    // The question first has to be on the screen for a while.
    let later = lab.ctx.input(|i| i.time) + 0.6;
    lab.draw_input(RawInput {
        time: Some(later),
        ..Default::default()
    });
}

pub(super) fn shown(lab: &mut Lab, label: &str) -> bool {
    let out = lab.draw(vec![]);
    let mut shapes = out.shapes.iter();
    shapes.any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == label))
}

#[test]
fn the_stand_removes_a_chat_only_after_the_answer() {
    let (_temp, mut lab) = asking();
    assert!(shown(&mut lab, "Удалить чат у себя?"));
    assert!(lab.app.model.dialog(PEER).is_some());
    lab.click("Удалить у себя");
    lab.draw(vec![]);
    assert!(lab.app.model.dialog(PEER).is_none() && lab.app.model.removal.is_none());
    assert_eq!(lab.app.model.notice.as_deref(), Some("Чат удалён у вас."));
    assert!(lab.app.client.is_none());
}

#[test]
fn escape_closes_only_the_question() {
    let (_temp, mut lab) = asking();
    let primary = lab.app.model.primary;
    assert!(primary.is_some());
    lab.draw(vec![Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    }]);
    lab.draw(vec![]);
    assert!(lab.app.model.removal.is_none());
    assert!(lab.app.page == Page::Chats && lab.app.model.primary == primary);
    assert!(lab.app.model.dialog(PEER).is_some());
}

#[test]
fn another_page_the_lock_and_another_account_withdraw_the_question() {
    for case in 0..3 {
        let (_temp, mut lab) = asking();
        match case {
            0 => lab.app.go(Page::Settings),
            1 => lab.app.request_protection(&lab.ctx, AfterSave::Lock),
            _ => lab.app.defer(AfterSave::Switch(2)),
        }
        assert!(lab.app.model.removal.is_none(), "{case}");
        assert!(lab.app.model.commands.is_empty(), "{case}");
    }
}

/// A real profile whose request about the chat waits for its answer.
fn sent(temp: &tempfile::TempDir) -> (Lab, u64, Weak<()>) {
    let root = crate::lab_dir(temp).unwrap().join("removal");
    let mut lab = slot_lab(&root, true);
    let store = &lab.app.local.as_ref().unwrap().store;
    let owner = oblique_store::Record::Owner(1);
    store.write(owner, &900i64.to_le_bytes()).unwrap();
    let m = &mut lab.app.model;
    crate::model::fixture::load(m, 3, 4);
    let defaults = tg::NotifyDefaults {
        owner: Some(tg::PeerId(900)),
        ..Default::default()
    };
    m.ingest(m.scope, tg::Event::NotifyDefaults(defaults));
    m.commands.clear();
    let (request, ticket) = removal::confirmed(m, PEER);
    assert_eq!(ticket.strong_count(), 1);
    (lab, request, ticket)
}

fn arrives(lab: &mut Lab, request: u64, result: Result<bool, Failure>) {
    let event = tg::Event::ChatRemoved {
        request,
        peer: PEER,
        result,
    };
    lab.app.model.ingest(lab.app.model.scope, event);
}

pub(super) fn notice(lab: &Lab) -> &str {
    lab.app.model.notice.as_deref().unwrap_or_default()
}

/// Several rounds, in which a real worker could also report something.
pub(super) fn poll(lab: &mut Lab) {
    for _ in 0..20 {
        lab.app.poll(&lab.ctx);
        thread::sleep(Duration::from_millis(3));
    }
}

pub(super) fn unlock(lab: &mut Lab) {
    assert!(lab.app.page == Page::Unlock && lab.app.local.is_none());
    // A locked profile tells nothing.
    assert_eq!(notice(lab), "");
    let (local, settings) = Local::unlock(
        &lab.app.startup.root,
        Zeroizing::new("synthetic-local-pass".into()),
        false,
        lab.app.settings.clone(),
        lab.ctx.clone(),
    )
    .unwrap();
    lab.app.local = Some(local);
    lab.app.settings = settings;
    lab.app.activate(lab.app.settings.active);
    wait_for_slot(lab);
}

#[test]
fn another_account_waits_for_the_answer_about_a_chat() {
    for action in [AfterSave::Switch(7), AfterSave::Add(8)] {
        let temp = tempfile::tempdir().unwrap();
        let (mut lab, request, ticket) = sent(&temp);
        // Saving the profile alone is not a reason to stop anything.
        lab.app.defer(AfterSave::ConfirmProfile);
        wait_for_slot(&mut lab);
        assert_eq!(ticket.strong_count(), 1);
        lab.app.defer(action);
        // The next part of a long history is not deleted any more.
        assert_eq!(ticket.strong_count(), 0);
        assert!(lab.app.pending.is_none() && lab.app.job.is_none());
        assert_eq!((lab.app.settings.active, notice(&lab)), (1, WAIT));
        arrives(&mut lab, request, Err(Failure::Unconfirmed));
        assert_eq!(notice(&lab), DELETE_UNKNOWN);
        lab.app.defer(action);
        assert_eq!(lab.app.pending, Some(action));
        wait_for_slot(&mut lab);
        assert_ne!(lab.app.settings.active, 1);
        // The doubt belongs to the first account and waits there.
        assert_eq!(notice(&lab), "");
        lab.app.switch(&lab.ctx.clone(), 1);
        wait_for_slot(&mut lab);
        assert_eq!((lab.app.settings.active, notice(&lab)), (1, DELETE_UNKNOWN));
        assert!(lab.app.model.error);
        lab.app.local.take().unwrap().finish();
    }
}

#[test]
fn a_lock_waits_for_the_answer_about_a_chat_and_tells_it_later() {
    for (result, told) in [
        (Err(Failure::Unconfirmed), DELETE_UNKNOWN),
        (Err(Failure::Partly(true)), removal::REST_LEFT),
        (Err(Failure::Partly(false)), removal::REST_UNKNOWN),
        // Nothing was sent, although the user had confirmed it.
        (Err(Failure::Stale), NOT_DELETED),
        (Ok(true), ""),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (mut lab, request, ticket) = sent(&temp);
        network::attach_idle_worker(&mut lab);
        lab.app.lock(&lab.ctx.clone());
        assert_eq!(ticket.strong_count(), 0);
        poll(&mut lab);
        assert_eq!(lab.app.protection, Some(AfterSave::Lock));
        assert!(lab.app.client.is_some() && lab.app.local.is_some());
        arrives(&mut lab, request, result);
        wait_for_slot(&mut lab);
        assert!(lab.app.client.is_none());
        unlock(&mut lab);
        assert_eq!(
            (notice(&lab), lab.app.model.error),
            (told, !told.is_empty())
        );
        // It is told once.
        assert!(lab.app.advice.is_empty());
        lab.app.local.take().unwrap().finish();
    }
}

#[test]
fn closing_the_program_waits_for_the_answer_about_a_chat() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, request, ticket) = sent(&temp);
    network::attach_idle_worker(&mut lab);
    let ctx = lab.ctx.clone();
    lab.app.request_protection(&ctx, AfterSave::Close);
    poll(&mut lab);
    assert_eq!(ticket.strong_count(), 0);
    assert!(!lab.app.joining && lab.app.protection == Some(AfterSave::Close));
    arrives(&mut lab, request, Ok(true));
    wait_for_slot(&mut lab);
    assert!(lab.app.joining);
    lab.app.client.take().unwrap().shutdown().unwrap();
    lab.app.local.take().unwrap().finish();
}

/// Without a worker no answer can come, and without a disk no lock can end.
#[test]
fn a_lock_which_cannot_wait_leaves_a_doubt() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, ..) = sent(&temp);
    lab.app.lock(&lab.ctx.clone());
    wait_for_slot(&mut lab);
    unlock(&mut lab);
    assert_eq!(notice(&lab), DELETE_UNKNOWN);
    lab.app.local.take().unwrap().finish();

    let temp = tempfile::tempdir().unwrap();
    let (mut lab, ..) = sent(&temp);
    lab.app.save_error = true;
    lab.app.lock(&lab.ctx.clone());
    assert_eq!(lab.app.shield, Some(AfterSave::Lock));
    assert!(lab.app.model.removal.is_none() && notice(&lab).contains(DELETE_UNKNOWN));
    lab.app.local.take().unwrap().finish();
}

/// One click without a further frame, in which the worker could answer it. The
/// button has been there for a while.
pub(super) fn press(lab: &mut Lab, label: &str) {
    lab.draw(vec![]);
    wait(lab, 0.6);
    let out = lab.draw(vec![]);
    let place = out.shapes.iter().find_map(|s| match &s.shape {
        Shape::Text(t) if t.galley.text() == label => Some(crate::text_layout_bounds(t).center()),
        _ => None,
    });
    let pos = place.unwrap();
    let button = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Default::default(),
    };
    lab.draw(vec![Event::PointerMoved(pos), button(true)]);
    lab.draw(vec![button(false)]);
}

/// The window was busy, and egui gives the click to the place where the pointer
/// has gone in the meantime.
pub(super) fn drift(lab: &mut Lab, label: &str, end: &str) {
    let end = place(lab, end);
    leave(lab, label, end);
}

/// Where the label is after a while.
fn place(lab: &mut Lab, label: &str) -> Pos2 {
    lab.draw(vec![]);
    wait(lab, 0.6);
    let out = lab.draw(vec![]);
    let text = out.shapes.iter().rev().find_map(|s| match &s.shape {
        Shape::Text(t) if t.galley.text() == label => Some(crate::text_layout_bounds(t)),
        _ => None,
    });
    text.unwrap().center()
}

fn leave(lab: &mut Lab, label: &str, end: Pos2) {
    let pos = place(lab, label);
    let button = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Default::default(),
    };
    lab.draw(vec![
        Event::PointerMoved(pos),
        button(true),
        button(false),
        Event::PointerMoved(end),
    ]);
}

#[test]
fn a_click_on_cancel_neither_ends_the_session_nor_drops_the_changes() {
    const LEAVE: &str = "Завершить этот сеанс";
    let temp = tempfile::tempdir().unwrap();
    let mut lab = sent(&temp).0;
    network::attach_idle_worker(&mut lab);
    lab.app.model.removal = None;
    lab.app.go(Page::SignOut);
    drift(&mut lab, "Отмена", LEAVE);
    assert!(lab.app.page == Page::SignOut);
    drift(&mut lab, LEAVE, "Отмена");
    assert!(lab.app.page == Page::SignOut);
    press(&mut lab, LEAVE);
    assert!(lab.app.page == Page::Chats);
    lab.app.client.take().unwrap().shutdown().unwrap();

    const LOSE: &str = "Подтверждаю выход без сохранения";
    lab.app.shield = Some(AfterSave::Close);
    lab.app.confirm_exit = true;
    drift(&mut lab, "Отмена", LOSE);
    assert!(lab.app.confirm_exit && !lab.app.joining);
    drift(&mut lab, LOSE, "Отмена");
    assert!(lab.app.confirm_exit && !lab.app.joining);
    press(&mut lab, LOSE);
    assert!(lab.app.joining);
    lab.app.local.take().unwrap().finish();
}

/// What ends everything can appear right where the last click was, and the rest
/// of a double or triple click would go there.
#[test]
fn a_double_click_neither_ends_the_session_nor_drops_the_changes() {
    let click = |lab: &mut Lab, pos: Pos2| {
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Default::default(),
        };
        lab.draw(vec![Event::PointerMoved(pos), button(true)]);
        lab.draw(vec![button(false)]);
        lab.draw(vec![]);
    };
    // The first one comes too late for a double click. The others come when the
    // button can be pressed already, and are still a part of the first.
    let more = |lab: &mut Lab, pos: Pos2| {
        for pause in [0.35, 0.1, 0.1] {
            wait(lab, pause);
            click(lab, pos);
        }
    };
    const LEAVE: &str = "Завершить этот сеанс";
    let temp = tempfile::tempdir().unwrap();
    let mut lab = sent(&temp).0;
    network::attach_idle_worker(&mut lab);
    lab.app.model.removal = None;
    lab.app.go(Page::SignOut);
    let pos = place(&mut lab, LEAVE);
    // A page which has been left begins anew.
    lab.app.go(Page::Settings);
    lab.draw(vec![]);
    lab.app.go(Page::SignOut);
    lab.draw(vec![]);
    more(&mut lab, pos);
    assert!(lab.app.page == Page::SignOut);
    press(&mut lab, LEAVE);
    assert!(lab.app.page == Page::Chats);
    lab.app.client.take().unwrap().shutdown().unwrap();

    lab.app.shield = Some(AfterSave::Close);
    let pos = place(&mut lab, "Закрыть без сохранения…") + vec2(0., 9.5);
    click(&mut lab, pos);
    assert!(lab.app.confirm_exit);
    more(&mut lab, pos);
    assert!(lab.app.confirm_exit && !lab.app.joining);
    press(&mut lab, "Подтверждаю выход без сохранения");
    assert!(lab.app.joining);
    lab.app.local.take().unwrap().finish();
}

#[test]
fn a_pointer_which_has_left_after_a_click_does_not_close_the_question() {
    const DELETE: &str = "Удалить у себя";
    let (_temp, mut lab) = asking();
    leave(&mut lab, DELETE, Pos2::new(3., 940.));
    lab.draw(vec![]);
    assert!(lab.app.model.removal.is_some() && lab.app.model.dialog(PEER).is_some());
    press(&mut lab, DELETE);
    lab.draw(vec![]);
    assert!(lab.app.model.dialog(PEER).is_none());
}

/// Otherwise either would wait behind every part of a long history.
#[test]
fn leaving_the_network_or_the_session_stops_a_deletion() {
    for (page, button) in [
        (Page::Settings, "Отключиться от сети"),
        (Page::SignOut, "Завершить этот сеанс"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (mut lab, request, ticket) = sent(&temp);
        network::attach_idle_worker(&mut lab);
        lab.viewport.y = 2400.;
        lab.app.go(page);
        lab.draw(vec![]);
        assert_eq!(ticket.strong_count(), 1);
        press(&mut lab, button);
        assert_eq!(ticket.strong_count(), 0, "{button}");
        // The worker still answers before it leaves.
        assert!(lab.app.model.removal.is_some());
        arrives(&mut lab, request, Err(Failure::Stale));
        assert!(notice(&lab).starts_with(NOT_DELETED));
        lab.app.client.take().unwrap().shutdown().unwrap();
        lab.app.local.take().unwrap().finish();
    }
}
