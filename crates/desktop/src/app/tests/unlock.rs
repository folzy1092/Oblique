// SPDX-License-Identifier: GPL-3.0-or-later
//! What a lock leaves behind, by the button and by the time.
use super::*;
use crate::{
    actions::{Change, Operation},
    chat_keys::composer_id,
    model::fixture,
};
use egui::{Key, Modifiers};
use tg::{MessageId, PeerId, SendOptions};

const PASS: &str = "synthetic-local-pass";
const CHAT: PeerId = PeerId(1);

/// The first chat is open and somebody writes in it.
fn stand(root: &std::path::Path) -> Lab {
    let mut lab = slot_lab(root, true);
    let store = lab.app.local.as_ref().unwrap().store.clone();
    assert!(store.lease(1).unwrap().bind_owner(101).unwrap());
    drop(store);
    lab.app.settings.auto_lock = 60;
    fixture::load(&mut lab.app.model, 4, 30);
    lab.app.go(Page::Chats);
    lab.app.model.primary = Some(CHAT);
    let composer = composer_id(lab.app.model.scope, CHAT);
    lab.draw(vec![]);
    lab.ctx.memory_mut(|mem| mem.request_focus(composer));
    lab.draw(vec![]);
    lab
}

fn lock(lab: &mut Lab, idle: bool) {
    if idle {
        lab.app.idle.passed = [Duration::from_secs(60); 2];
        lab.draw(vec![]);
    } else {
        lab.app.lock(&lab.ctx);
    }
    wait_for_slot(lab);
    assert!(lab.app.page == Page::Unlock && lab.app.local.is_none());
}

fn enter(pressed: bool) -> Event {
    Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

fn unlock(lab: &mut Lab) {
    lab.draw(vec![]);
    lab.draw(vec![Event::Text(PASS.into())]);
    lab.draw(vec![enter(true), enter(false)]);
    wait_for_slot(lab);
    assert_eq!(lab.app.page, Page::Login);
}

/// The account is online again, and the open chat has its history.
fn online(lab: &mut Lab, dialogs: Vec<tg::Dialog>, messages: Vec<tg::Message>) {
    let m = &mut lab.app.model;
    m.ingest(m.scope, tg::Event::Auth(Auth::Authorized));
    let event = tg::Event::Dialogs {
        archived: false,
        dialogs,
        more: false,
    };
    m.ingest(m.scope, event);
    let request = m.commands.iter().find_map(|c| match c {
        Command::History { peer, request, .. } if *peer == CHAT => Some(*request),
        _ => None,
    });
    let event = tg::Event::History {
        peer: CHAT,
        request: request.unwrap(),
        head: None,
        next: None,
        messages,
    };
    m.ingest(m.scope, event);
    m.commands.clear();
}

fn sent(m: &Model) -> Vec<(&str, Option<MessageId>, SendOptions)> {
    let sent = m.commands.iter().filter_map(|c| match c {
        Command::Send {
            text,
            reply_to,
            options,
            ..
        } => Some((text.as_str(), *reply_to, *options)),
        _ => None,
    });
    sent.collect()
}

fn texts(out: &egui::FullOutput) -> String {
    let texts = out.shapes.iter().filter_map(|s| match &s.shape {
        Shape::Text(t) => Some(t.galley.text()),
        _ => None,
    });
    texts.collect::<Vec<_>>().join("\n")
}

#[test]
fn a_planned_reply_leaves_as_planned_after_a_lock() {
    for idle in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = stand(&crate::lab_dir(&temp).unwrap().join("planned"));
        let dialogs = lab.app.model.dialogs.clone();
        let rows: Vec<_> = lab.app.model.timelines[&CHAT]
            .rows
            .iter()
            .cloned()
            .collect();
        lab.draw(vec![Event::Text("С днём рождения!".into())]);
        let tomorrow = jiff::Timestamp::now().as_second() + 86_400;
        let options = SendOptions {
            silent: true,
            no_webpage: false,
            schedule_date: Some(tomorrow.try_into().unwrap()),
        };
        lab.app.model.set_send_options(CHAT, options);
        lab.app.model.replies.insert(CHAT, MessageId(3));
        lab.draw(vec![]);
        lock(&mut lab, idle);
        // Nothing is connected yet, and the next lock comes at once.
        unlock(&mut lab);
        lock(&mut lab, idle);
        unlock(&mut lab);
        assert!(lab.app.model.replies.is_empty());
        online(&mut lab, dialogs.clone(), rows.clone());
        let m = &mut lab.app.model;
        assert_eq!(m.primary, Some(CHAT));
        m.request_send(CHAT);
        assert_eq!(sent(m), [("С днём рождения!", Some(MessageId(3)), options)]);
        lab.app.local.take().unwrap().finish();
    }
}

#[test]
fn a_reply_whose_message_is_gone_after_a_lock_asks_first() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&crate::lab_dir(&temp).unwrap().join("gone"));
    let dialogs = lab.app.model.dialogs.clone();
    let rows = lab.app.model.timelines[&CHAT].rows.iter();
    let rows: Vec<_> = rows.filter(|row| row.id.0 != 3).cloned().collect();
    lab.draw(vec![Event::Text("Спасибо".into())]);
    lab.app.model.replies.insert(CHAT, MessageId(3));
    lab.draw(vec![]);
    lock(&mut lab, true);
    unlock(&mut lab);
    online(&mut lab, dialogs, rows);
    let m = &mut lab.app.model;
    m.request_send(CHAT);
    assert!(sent(m).is_empty());
    assert!(m.notice.as_deref().unwrap().contains("Исходное сообщение"));
    lab.app.local.take().unwrap().finish();
}

#[test]
fn choices_of_one_account_never_reach_another() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&crate::lab_dir(&temp).unwrap().join("other"));
    lab.draw(vec![Event::Text("Спасибо".into())]);
    lab.app.model.replies.insert(CHAT, MessageId(3));
    lab.draw(vec![]);
    lock(&mut lab, true);
    unlock(&mut lab);
    lab.app.switch(&lab.ctx, 4);
    wait_for_slot(&mut lab);
    assert_eq!(lab.app.settings.active, 4);
    let m = &mut lab.app.model;
    m.ingest(m.scope, tg::Event::Auth(Auth::Authorized));
    assert!(m.replies.is_empty());
    m.ingest(m.scope, tg::Event::Auth(Auth::Offline));
    lab.app.switch(&lab.ctx, 1);
    wait_for_slot(&mut lab);
    let m = &mut lab.app.model;
    m.ingest(m.scope, tg::Event::Auth(Auth::Authorized));
    assert_eq!(m.replies.get(&CHAT), Some(&MessageId(3)));
    lab.app.local.take().unwrap().finish();
}

#[test]
fn a_correction_which_a_lock_has_closed_is_told_after_unlocking() {
    let words = " и ещё одно длинное объяснение";
    for typed in [true, false] {
        let told = typed.then_some(crate::actions::LOST);
        let temp = tempfile::tempdir().unwrap();
        let mut lab = stand(&crate::lab_dir(&temp).unwrap().join("edit"));
        let m = &mut lab.app.model;
        let rows = m.timelines[&CHAT].rows.iter();
        let row = rows
            .rev()
            .find(|row| Change::eligible(row, Operation::Edit))
            .unwrap()
            .clone();
        m.change = Change::new(m.scope, &row, Operation::Edit);
        let editor = egui::Id::unique(("change", m.scope, CHAT, row.id)).with("edit");
        lab.draw(vec![]);
        lab.ctx.memory_mut(|mem| mem.request_focus(editor));
        lab.draw(vec![]);
        if typed {
            lab.draw(vec![Event::Text(words.into())]);
            assert!(texts(&lab.draw(vec![])).contains(words));
        }
        lock(&mut lab, true);
        let shown = texts(&lab.draw(vec![]));
        assert!(lab.app.model.notice.is_none());
        assert!(!shown.contains("правк") && !shown.contains(words));
        unlock(&mut lab);
        assert_eq!(lab.app.model.notice.as_deref(), told, "{typed}");
        // It stays while the connection comes and goes.
        let m = &mut lab.app.model;
        m.ingest(m.scope, tg::Event::Failed(tg::Failure::Offline));
        m.ingest(m.scope, tg::Event::Auth(Auth::Authorized));
        let notice = m.notice.as_deref().unwrap_or_default();
        assert_eq!(told.is_some_and(|told| notice.contains(told)), typed);
        lab.app.local.take().unwrap().finish();
    }
}

#[test]
fn a_text_which_was_only_in_memory_is_told_after_unlocking() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&crate::lab_dir(&temp).unwrap().join("memory"));
    let words = "ключ AKIAABCDEFGHIJKLMNOP и ещё три абзаца";
    lab.draw(vec![Event::Text(words.into())]);
    assert!(lab.app.model.guard.has_transient());
    lock(&mut lab, true);
    let shown = texts(&lab.draw(vec![]));
    assert!(
        !shown.contains("ключ") && !shown.contains("текст"),
        "{shown}"
    );
    unlock(&mut lab);
    let told = lab.app.model.notice.as_deref();
    assert_eq!(told, Some(crate::paste_guard::LOST));
    lab.app.local.take().unwrap().finish();
}

#[test]
fn enter_unlocks_without_a_click_into_the_field() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&crate::lab_dir(&temp).unwrap().join("enter"));
    lock(&mut lab, false);
    lab.draw(vec![]);
    let field = lab.ctx.memory(|mem| mem.focused());
    assert!(field.is_some());
    // An empty field and a key which is still down do nothing.
    lab.draw(vec![enter(true)]);
    assert!(lab.app.job.is_none() && lab.app.model.notice.is_none());
    assert_eq!(lab.ctx.memory(|mem| mem.focused()), field);
    lab.draw(vec![Event::Text("wrong-local-pass".into())]);
    lab.draw(vec![enter(true)]);
    lab.draw(vec![enter(false)]);
    assert!(lab.app.job.is_none());
    lab.draw(vec![enter(true), enter(false)]);
    assert!(lab.app.job.is_some());
    wait_for_slot(&mut lab);
    assert_eq!(lab.app.page, Page::Unlock);
    assert!(lab.app.model.notice.is_some());
    // The field is empty again and waits for another attempt.
    unlock(&mut lab);
    lab.app.local.take().unwrap().finish();
}

/// A lock with an open correction, then no network, then a connection.
#[test]
fn a_failure_leaves_the_screen_and_the_news_of_a_lock_stays() {
    let mut wrong = false;
    for advice in [
        None,
        Some(crate::actions::LOST),
        Some(crate::paste_guard::LOST),
    ] {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 7,
        });
        if let Some(advice) = advice {
            m.recall_advice(advice.into());
        }
        m.ingest(m.scope, tg::Event::Failed(tg::Failure::Offline));
        m.ingest(m.scope, tg::Event::Auth(Auth::Authorized));
        let stale = m
            .notice
            .as_deref()
            .is_some_and(|n| n.contains(&crate::errors::network(tg::Failure::Offline)));
        wrong |= stale;
    }
    assert!(
        !wrong,
        "connected, and the screen says that there is no network"
    );
}
