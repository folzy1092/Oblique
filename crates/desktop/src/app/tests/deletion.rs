// SPDX-License-Identifier: GPL-3.0-or-later
//! The question about one message inside the whole program.
use super::chat_removal::{self, notice, poll, press, shown, unlock};
use super::desktop::{UNSEEN, seen, unseen};
use super::*;
use crate::chats::deletion::{self, COPY_LEFT, NOT_DELETED, UNKNOWN, WAIT};
use std::sync::Weak;
use tg::Failure;

const PEER: tg::PeerId = tg::PeerId(1);
/// The person has written this one.
const ID: tg::MessageId = tg::MessageId(3);
const TITLE: &str = "Удалить сообщение?";
const CTRL: egui::Modifiers = egui::Modifiers::CTRL.plus(egui::Modifiers::COMMAND);

/// The lab with the question about one message, ready for an answer.
fn asking() -> (tempfile::TempDir, Lab) {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("deletion"), false);
    crate::model::fixture::load(&mut lab.app.model, 3, 5);
    lab.app.go(Page::Chats);
    lab.draw(vec![]);
    deletion::ask(&mut lab.app.model, PEER, ID);
    lab.draw(vec![]);
    lab.draw(vec![]);
    // The question first has to be on the screen for a while.
    let later = lab.ctx.input(|i| i.time) + 0.6;
    lab.draw_input(RawInput {
        time: Some(later),
        ..Default::default()
    });
    assert!(shown(&mut lab, TITLE) && shown(&mut lab, "Удалить"));
    (temp, lab)
}

fn there(lab: &Lab) -> bool {
    lab.app.model.timelines[&PEER].has(ID)
}

fn key(key: egui::Key, modifiers: egui::Modifiers) -> Vec<Event> {
    let press = |pressed| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    };
    vec![press(true), press(false)]
}

#[test]
fn the_stand_deletes_a_message_only_after_the_answer() {
    let (_temp, mut lab) = asking();
    assert!(there(&lab));
    lab.click("Удалить");
    lab.draw(vec![]);
    assert!(!there(&lab) && lab.app.model.deletion.is_none());
    assert_eq!(notice(&lab), "");
    assert!(lab.app.client.is_none());
}

#[test]
fn no_key_reaches_the_chat_below_the_question() {
    let (_temp, mut lab) = asking();
    let primary = lab.app.model.primary;
    assert_eq!(primary, Some(PEER));
    lab.draw(key(egui::Key::PageDown, CTRL));
    assert_eq!(lab.app.model.primary, primary);
    // Escape closes only the question.
    lab.draw(key(egui::Key::Escape, Default::default()));
    lab.draw(vec![]);
    assert!(lab.app.model.deletion.is_none() && there(&lab));
    assert!(lab.app.page == Page::Chats && lab.app.model.primary == primary);
    // Neither does one in the very frame in which the question appears.
    deletion::ask(&mut lab.app.model, PEER, ID);
    lab.draw(key(egui::Key::PageDown, CTRL));
    assert_eq!(lab.app.model.primary, primary);
    lab.draw(key(egui::Key::Escape, Default::default()));
    lab.draw(vec![]);
    lab.draw(key(egui::Key::PageDown, CTRL));
    assert_ne!(lab.app.model.primary, primary);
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
        assert!(lab.app.model.deletion.is_none(), "{case}");
        assert!(lab.app.model.commands.is_empty(), "{case}");
    }
}

/// Nobody can see it there, and a click after the return would be an answer to
/// a question from long ago.
#[test]
fn a_window_which_was_away_comes_back_without_the_question() {
    for how in UNSEEN {
        for asked in [asking, chat_removal::asking] {
            let (_temp, mut lab) = asked();
            let open = |lab: &Lab| {
                let m = &lab.app.model;
                m.deletion.is_some() || m.removal.is_some()
            };
            seen(&mut lab);
            assert!(open(&lab));
            unseen(&mut lab, how);
            assert!(!open(&lab), "{how:?}");
            seen(&mut lab);
            assert!(!open(&lab), "{how:?}");
        }
    }
}

/// A real profile whose deletion waits for its answer.
fn sent(temp: &tempfile::TempDir) -> (Lab, u64, Weak<()>) {
    let root = crate::lab_dir(temp).unwrap().join("deletion");
    let mut lab = slot_lab(&root, true);
    let store = &lab.app.local.as_ref().unwrap().store;
    let owner = oblique_store::Record::Owner(1);
    store.write(owner, &900i64.to_le_bytes()).unwrap();
    let m = &mut lab.app.model;
    crate::model::fixture::load(m, 3, 5);
    let (request, ticket) = deletion::confirmed(m, PEER, ID);
    assert!(m.commands.is_empty() && ticket.strong_count() == 1);
    (lab, request, ticket)
}

fn arrives(lab: &mut Lab, request: u64, result: Result<tg::Deletion, Failure>) {
    let event = tg::Event::MessagesDeleted {
        request,
        peer: PEER,
        result,
    };
    lab.app.model.ingest(lab.app.model.scope, event);
}

fn gone(others_unknown: bool) -> tg::Deletion {
    tg::Deletion {
        gone: 1,
        left: 0,
        others_unknown,
    }
}

#[test]
fn another_account_waits_for_the_answer_about_a_message() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, request, ticket) = sent(&temp);
    // Saving the profile alone is not a reason to stop anything.
    lab.app.defer(AfterSave::ConfirmProfile);
    wait_for_slot(&mut lab);
    assert_eq!(ticket.strong_count(), 1);
    let action = AfterSave::Switch(7);
    lab.app.defer(action);
    assert_eq!(ticket.strong_count(), 0);
    assert!(lab.app.pending.is_none() && lab.app.job.is_none());
    assert_eq!((lab.app.settings.active, notice(&lab)), (1, WAIT));
    arrives(&mut lab, request, Err(Failure::Unconfirmed));
    assert_eq!(notice(&lab), UNKNOWN);
    lab.app.defer(action);
    assert_eq!(lab.app.pending, Some(action));
    wait_for_slot(&mut lab);
    assert_ne!(lab.app.settings.active, 1);
    // The doubt belongs to the first account and waits there.
    assert_eq!(notice(&lab), "");
    lab.app.switch(&lab.ctx.clone(), 1);
    wait_for_slot(&mut lab);
    assert_eq!((lab.app.settings.active, notice(&lab)), (1, UNKNOWN));
    assert!(lab.app.model.error);
    lab.app.local.take().unwrap().finish();
}

/// Another account would stop the request, and the box can be out of sight.
#[test]
fn a_key_for_another_account_does_nothing_before_the_answer() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, request, ticket) = sent(&temp);
    lab.ctx.set_os(egui::os::OperatingSystem::Windows);
    lab.app.settings.account_keys = true;
    lab.app.model.auth = Auth::Authorized;
    lab.app.go(Page::Chats);
    lab.click("Закрыть");
    lab.draw(vec![]);
    assert!(!shown(&mut lab, "Удаляем…"));
    lab.draw(key(egui::Key::Num2, CTRL));
    assert_eq!((ticket.strong_count(), notice(&lab)), (1, ""));
    arrives(&mut lab, request, Ok(gone(false)));
    lab.draw(key(egui::Key::Num2, CTRL));
    assert!(lab.app.pending.is_some());
    wait_for_slot(&mut lab);
    lab.app.local.take().unwrap().finish();
}

#[test]
fn a_lock_waits_for_the_answer_about_a_message_and_tells_it_later() {
    for (result, told) in [
        (Err(Failure::Unconfirmed), UNKNOWN),
        // Nothing was sent, although the person had confirmed it.
        (Err(Failure::Stale), NOT_DELETED),
        (Ok(gone(true)), COPY_LEFT),
        (Ok(gone(false)), ""),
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
        assert_eq!(notice(&lab), told);
        assert!(lab.app.model.error != told.is_empty() && lab.app.advice.is_empty());
        lab.app.local.take().unwrap().finish();
    }
}

/// Without a worker no answer can come, and without a disk no lock can end.
#[test]
fn a_lock_which_cannot_wait_leaves_a_doubt_about_the_message() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, ..) = sent(&temp);
    lab.app.lock(&lab.ctx.clone());
    wait_for_slot(&mut lab);
    unlock(&mut lab);
    assert_eq!(notice(&lab), UNKNOWN);
    lab.app.local.take().unwrap().finish();

    let temp = tempfile::tempdir().unwrap();
    let (mut lab, ..) = sent(&temp);
    lab.app.save_error = true;
    lab.app.lock(&lab.ctx.clone());
    assert_eq!(lab.app.shield, Some(AfterSave::Lock));
    assert!(lab.app.model.deletion.is_none() && notice(&lab).contains(UNKNOWN));
    lab.app.local.take().unwrap().finish();
}

/// The worker answers before it leaves, so nothing is in doubt.
#[test]
fn leaving_the_network_or_the_session_stops_the_deletion_of_a_message() {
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
        assert!(lab.app.model.deletion.is_some());
        arrives(&mut lab, request, Err(Failure::Stale));
        assert!(notice(&lab).starts_with(NOT_DELETED));
        lab.app.client.take().unwrap().shutdown().unwrap();
        lab.app.local.take().unwrap().finish();
    }
}
