// SPDX-License-Identifier: GPL-3.0-or-later
//! Verification probes for the type-ahead change. Every test asserts the
//! expected behaviour, so a failure is a reproduced defect.
use super::*;
use crate::profile::{self, Local, Settings};
use crate::{chat_keys, chats};
use eframe::egui::{self, Context, Event as Input, Modifiers};
use oblique_store::Record;
use oblique_telegram::{AccountId, Command, Event, Failure, GroupInfo, SendOptions};
use zeroize::Zeroizing;

const A: PeerId = PeerId(1);
const B: PeerId = PeerId(2);

fn model() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(4),
        generation: 3,
    });
    fixture::load(&mut m, 6, 16);
    #[cfg(feature = "lab")]
    {
        m.offline_fixture = false;
    }
    m.commands.clear();
    m
}

fn later() -> SendOptions {
    SendOptions {
        silent: true,
        no_webpage: false,
        schedule_date: Some(i32::try_from(jiff::Timestamp::now().as_second() + 86_400).unwrap()),
    }
}

/// Type `more` at the end of whatever the editor shows.
fn type_on(m: &mut Model, peer: PeerId, more: &str) {
    let ctx = Context::default();
    let mut text = m.composer(peer).to_owned();
    for c in more.chars() {
        text.push(c);
        m.update_composer(&ctx, peer, text.clone());
        text = m.composer(peer).to_owned();
    }
}

fn set(m: &mut Model, peer: PeerId, text: &str) {
    m.update_composer(&Context::default(), peer, text.into());
}

fn sends(m: &Model) -> Vec<(u64, PeerId, String, Option<MessageId>, SendOptions)> {
    m.commands
        .iter()
        .filter_map(|c| match c {
            Command::Send {
                request,
                peer,
                text,
                reply_to,
                options,
                ..
            } => Some((*request, *peer, text.clone(), *reply_to, *options)),
            _ => None,
        })
        .collect()
}

fn pend(m: &mut Model, which: usize) {
    let (request, peer, text, _, options) = sends(m)[which].clone();
    m.ingest(
        m.scope,
        Event::Pending {
            peer,
            request: Some(request),
            random_id: 900 + request as i64,
            text,
            options,
        },
    );
}

fn refuse(m: &mut Model, which: usize) {
    let (request, peer, ..) = sends(m)[which].clone();
    m.ingest(
        m.scope,
        Event::SendFailed {
            peer,
            request,
            error: Failure::Denied,
        },
    );
}

/// Is the text still anywhere the user can get it back from?
fn recoverable(m: &Model, peer: PeerId, text: &str) -> bool {
    m.composer(peer).contains(text)
        || m.drafts.get(&peer.0).is_some_and(|d| d.contains(text))
        || m.resume
            .drafts(&m.drafts)
            .get(&peer.0)
            .is_some_and(|d| d.contains(text))
        || m.pending.iter().any(|p| p.text.contains(text))
        || m.notice.as_deref().is_some_and(|n| n.contains(text))
}

const FIRST: &str = "Длинное первое сообщение";

#[test]
fn p01_refused_text_is_not_lost_after_typing_the_next_message() {
    let mut m = model();
    set(&mut m, A, FIRST);
    m.request_send(A);
    type_on(&mut m, A, " Далее");
    refuse(&mut m, 0);
    println!(
        "composer={:?} drafts={:?} notice={:?}",
        m.composer(A),
        m.drafts.get(&A.0),
        m.notice
    );
    assert!(m.composer(A).contains("Далее"));
    assert!(recoverable(&m, A, FIRST), "first message is gone");
}

#[test]
fn p02_refused_text_returns_when_the_field_is_empty_again() {
    let mut m = model();
    set(&mut m, A, FIRST);
    m.request_send(A);
    type_on(&mut m, A, "x");
    // Backspace.
    let mut text = m.composer(A).to_owned();
    text.pop();
    set(&mut m, A, &text);
    refuse(&mut m, 0);
    println!(
        "composer={:?} drafts={:?} notice={:?}",
        m.composer(A),
        m.drafts.get(&A.0),
        m.notice
    );
    assert_eq!(m.composer(A), FIRST);
}

#[test]
fn p03_network_loss_keeps_the_unstaged_message_after_type_ahead() {
    let mut m = model();
    set(&mut m, A, FIRST);
    m.request_send(A);
    type_on(&mut m, A, " Далее");
    let request = sends(&m)[0].0;
    // Order used by account.rs for a transient failure in Command::Send.
    m.ingest(m.scope, Event::Auth(Auth::Offline));
    m.ingest(
        m.scope,
        Event::SendFailed {
            peer: A,
            request,
            error: Failure::Timeout,
        },
    );
    m.ingest(m.scope, Event::Auth(Auth::Authorized));
    println!("drafts={:?} notice={:?}", m.drafts.get(&A.0), m.notice);
    assert!(recoverable(&m, A, FIRST), "first message is gone");
}

#[test]
fn p04_returning_to_the_draft_under_a_secret_keeps_its_reply_and_schedule() {
    let mut m = model();
    let options = later();
    set(&mut m, A, FIRST);
    m.replies.insert(A, MessageId(3));
    m.set_send_options(A, options);
    m.request_send(A);
    set(&mut m, A, "pin=0000");
    assert!(m.guard.transient(A));
    refuse(&mut m, 0);
    // The "Вернуть черновик" button.
    m.guard.forget(A);
    assert_eq!(m.composer(A), FIRST);
    m.commands.clear();
    m.request_send(A);
    let (_, _, text, reply, sent) = sends(&m)[0].clone();
    println!("resent {text:?} reply={reply:?} options={sent:?}");
    assert_eq!((reply, sent), (Some(MessageId(3)), options));
}

#[test]
fn p05_options_picked_for_the_next_message_do_not_attach_to_a_restored_one() {
    let mut m = model();
    let options = later();
    set(&mut m, A, FIRST);
    m.replies.insert(A, MessageId(3));
    m.set_send_options(A, options);
    m.request_send(A);
    let next = SendOptions {
        silent: false,
        no_webpage: true,
        schedule_date: None,
    };
    m.set_send_options(A, next);
    refuse(&mut m, 0);
    println!(
        "{:?} reply={:?} options={:?}",
        m.composer(A),
        m.replies.get(&A),
        m.send_options(A)
    );
    assert_eq!(m.composer(A), FIRST);
    assert_eq!(
        m.send_options(A).schedule_date,
        options.schedule_date,
        "a scheduled message would now leave immediately"
    );
}

#[test]
fn p06_typing_after_a_secret_send_keeps_the_saved_safe_draft() {
    let mut m = model();
    set(&mut m, A, "Сохранённый черновик");
    set(&mut m, A, "pin=0000");
    m.request_send(A);
    m.confirm_send();
    assert_eq!(sends(&m).len(), 1);
    type_on(&mut m, A, "ок");
    pend(&mut m, 0);
    println!(
        "composer={:?} drafts={:?}",
        m.composer(A),
        m.drafts.get(&A.0)
    );
    assert!(recoverable(&m, A, "Сохранённый черновик"));
}

#[test]
fn p07_retyped_same_text_over_a_secret_stays_visible_and_is_sent() {
    let mut m = model();
    set(&mut m, A, "ок");
    m.request_send(A);
    set(&mut m, A, "pin=0000");
    // Select all, then type over the secret.
    set(&mut m, A, "о");
    set(&mut m, A, "ок");
    assert_eq!(m.composer(A), "ок", "the typed text vanished");
}

#[test]
fn p08_unavailable_group_then_back_keeps_schedule() {
    let mut m = model();
    let i = m.indices[&A];
    m.dialogs[i].group = Some(GroupInfo::Partial.into());
    let options = later();
    set(&mut m, A, FIRST);
    m.set_send_options(A, options);
    m.request_send(A);
    m.ingest(
        m.scope,
        Event::Groups(vec![(A, GroupInfo::Unavailable.into())]),
    );
    refuse(&mut m, 0);
    m.ingest(m.scope, Event::Groups(vec![(A, GroupInfo::Partial.into())]));
    println!("{:?} {:?}", m.composer(A), m.send_options(A));
    assert_eq!(m.composer(A), FIRST);
    assert_eq!(m.send_options(A), options);
}

#[test]
fn p10_two_chats_are_independent() {
    let mut m = model();
    let options = later();
    set(&mut m, A, "первое");
    m.replies.insert(A, MessageId(3));
    m.set_send_options(A, options);
    m.request_send(A);
    m.open(B);
    set(&mut m, B, "второе");
    m.request_send(B);
    type_on(&mut m, B, " ещё");
    assert_eq!(m.composer(A), "");
    refuse(&mut m, 0);
    assert_eq!(m.composer(A), "первое");
    assert_eq!(m.replies.get(&A), Some(&MessageId(3)));
    assert_eq!(m.send_options(A), options);
    assert_eq!(m.composer(B), " ещё");
    assert_eq!(m.send_options(B), SendOptions::default());
    pend(&mut m, 1);
    assert_eq!(m.composer(B), " ещё");
    assert_eq!(m.pending.len(), 1);
}

#[test]
fn p11_two_quick_sends_and_late_events_of_the_first() {
    let mut m = model();
    set(&mut m, A, "раз");
    m.request_send(A);
    type_on(&mut m, A, "два");
    m.request_send(A);
    assert_eq!(sends(&m).len(), 1);
    pend(&mut m, 0);
    assert_eq!(m.composer(A), "два");
    m.request_send(A);
    assert_eq!(m.composer(A), "");
    // Late duplicates for request 1 must not disturb request 2.
    pend(&mut m, 0);
    refuse(&mut m, 0);
    assert_eq!(m.composer(A), "");
    refuse(&mut m, 1);
    assert_eq!(m.composer(A), "два");
    assert_eq!(m.pending.len(), 1);
}

#[test]
fn p12_secret_typed_ahead_needs_its_own_confirmation_and_stays_in_memory() {
    for persistent in [true, false] {
        let mut m = model();
        set(
            &mut m,
            A,
            if persistent {
                "обычное"
            } else {
                "pin=1111"
            },
        );
        m.request_send(A);
        m.confirm_send();
        assert_eq!(sends(&m).len(), 1);
        set(&mut m, A, "pin=0000");
        assert!(m.guard.transient(A) && m.needs_warning(A));
        assert!(!m.drafts.values().any(|d| d.contains("pin=")));
        m.request_send(A);
        assert_eq!(sends(&m).len(), 1);
        pend(&mut m, 0);
        assert_eq!(m.composer(A), "pin=0000");
        m.request_send(A);
        assert_eq!(sends(&m).len(), 1, "secret left without a confirmation");
        assert!(m.guard.pending.is_some());
        m.confirm_send();
        assert_eq!(sends(&m).len(), 2);
        assert!(!m.drafts.values().any(|d| d.contains("pin=")));
        refuse(&mut m, 1);
        assert_eq!(m.composer(A), "pin=0000");
        m.request_send(A);
        assert_eq!(sends(&m).len(), 2);
        assert!(m.guard.pending.is_some());
        assert!(!m.drafts.values().any(|d| d.contains("pin=")));
    }
}

fn frame(ctx: &Context, m: &mut Model, events: Vec<Input>) {
    let mut settings = Settings {
        active: m.scope.account.0,
        paste_guard: m.guard.enabled,
        ..Settings::default()
    };
    let mut wallpaper = Default::default();
    let input = egui::RawInput {
        focused: true,
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1440., 840.),
        )),
        events,
        ..Default::default()
    };
    ctx.run_ui(input, |ui| {
        let p = settings.theme.palette(false);
        chats::render(ui, m, &mut settings, p, &mut wallpaper);
    })
    .drop_without_applying_deltas();
}

fn press(key: egui::Key, modifiers: Modifiers) -> Vec<Input> {
    [true, false]
        .map(|pressed| Input::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        })
        .into()
}

fn ready(m: &mut Model) -> Context {
    let ctx = Context::default();
    frame(&ctx, m, vec![]);
    let id = chat_keys::composer_id(m.scope, A);
    ctx.memory_mut(|mem| mem.request_focus(id));
    frame(&ctx, m, vec![]);
    m.commands.clear();
    ctx
}

const CTRL: Modifiers = Modifiers::CTRL.plus(Modifiers::COMMAND);

#[test]
fn p20_real_editor_types_undoes_and_keeps_the_cursor() {
    let mut m = model();
    let ctx = ready(&mut m);
    for c in ["П", "р", "и", "в", "е", "т"] {
        frame(&ctx, &mut m, vec![Input::Text(c.into())]);
    }
    assert_eq!(m.composer(A), "Привет");
    frame(&ctx, &mut m, press(egui::Key::Enter, CTRL));
    assert_eq!(sends(&m).len(), 1);
    assert_eq!(m.composer(A), "");
    frame(&ctx, &mut m, press(egui::Key::Z, CTRL));
    assert_eq!(m.composer(A), "", "undo brought the submitted text back");
    for c in ["К", "а", "к"] {
        frame(&ctx, &mut m, vec![Input::Text(c.into())]);
        assert!(m.resume.view.valid(&m.drafts));
    }
    assert_eq!(m.composer(A), "Как");
    assert_eq!(m.resume.view.cursor(A), Some(3));
    pend(&mut m, 0);
    frame(&ctx, &mut m, vec![Input::Text("!".into())]);
    assert_eq!(m.composer(A), "Как!");
    frame(&ctx, &mut m, press(egui::Key::Enter, CTRL));
    assert_eq!(
        sends(&m).iter().map(|s| s.2.as_str()).collect::<Vec<_>>(),
        ["Привет", "Как!"]
    );
    m.ingest(
        m.scope,
        Event::SendFailed {
            peer: A,
            request: sends(&m)[1].0,
            error: Failure::Busy,
        },
    );
    frame(&ctx, &mut m, vec![Input::Text("?".into())]);
    assert_eq!(m.composer(A), "Как!?");
    assert!(m.resume.view.valid(&m.drafts));
}

#[test]
fn p21_a_line_break_in_the_blank_field_does_not_discard_a_refused_message() {
    let mut m = model();
    let ctx = ready(&mut m);
    frame(&ctx, &mut m, vec![Input::Text("Привет".into())]);
    frame(&ctx, &mut m, press(egui::Key::Enter, CTRL));
    frame(&ctx, &mut m, press(egui::Key::Enter, Modifiers::NONE));
    println!("blank field now {:?}", m.composer(A));
    refuse(&mut m, 0);
    println!("after refusal {:?} notice={:?}", m.composer(A), m.notice);
    assert!(recoverable(&m, A, "Привет"));
}

#[test]
fn p22_undo_never_reveals_a_sent_secret() {
    let mut m = model();
    let ctx = ready(&mut m);
    frame(&ctx, &mut m, vec![Input::Paste("pin=0000".into())]);
    assert!(m.guard.transient(A));
    m.request_send(A);
    m.confirm_send();
    assert_eq!(sends(&m).len(), 1);
    for step in 0..2 {
        frame(&ctx, &mut m, vec![Input::Text("я".into())]);
        for _ in 0..4 {
            frame(&ctx, &mut m, press(egui::Key::Z, CTRL));
            assert!(!m.composer(A).contains("pin"), "step {step}");
            assert!(!m.drafts.values().any(|d| d.contains("pin")));
        }
        if step == 0 {
            pend(&mut m, 0);
        }
    }
}

#[test]
fn p23_secret_pasted_right_after_send_in_the_real_editor() {
    let mut m = model();
    let ctx = ready(&mut m);
    frame(&ctx, &mut m, vec![Input::Text("Привет".into())]);
    frame(&ctx, &mut m, press(egui::Key::Enter, CTRL));
    m.draft_changed = false;
    frame(&ctx, &mut m, vec![Input::Paste("TestWord1".into())]);
    assert_eq!(m.composer(A), "TestWord1");
    assert!(m.guard.transient(A));
    assert!(!m.draft_changed);
    frame(&ctx, &mut m, press(egui::Key::Enter, CTRL));
    assert_eq!(sends(&m).len(), 1);
    pend(&mut m, 0);
    frame(&ctx, &mut m, press(egui::Key::Enter, CTRL));
    assert_eq!(sends(&m).len(), 1);
    assert!(m.guard.pending.is_some());
    assert!(m.drafts.is_empty() && m.resume.view.valid(&m.drafts));
}

fn stored(ahead: &str, save_before: bool, staged: bool) -> (profile::Drafts, Vec<u8>) {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("native");
    let ctx = Context::default();
    let open = |create| {
        Local::unlock(
            &root,
            Zeroizing::new("disposable test material".into()),
            create,
            Settings {
                active: 4,
                slots: vec![4],
                ..Default::default()
            },
            ctx.clone(),
        )
        .unwrap()
        .0
    };
    let local = open(true);
    let lease = local.store.lease(4).unwrap();
    assert!(lease.publish_session(8004, b"synthetic").unwrap());
    let mut m = model();
    set(&mut m, A, FIRST);
    let save = |m: &mut Model| {
        m.capture_view();
        let marks = m.draft_marks().unwrap();
        let data = profile::encode_drafts(4, m.resume.drafts(&m.drafts), &m.resume.view).unwrap();
        local
            .store
            .write_drafts(4, &data, &marks, profile::prune_drafts)
            .unwrap();
        data
    };
    save(&mut m);
    m.request_send(A);
    save(&mut m);
    if !ahead.is_empty() {
        let text = format!("{}{ahead}", m.composer(A));
        set(&mut m, A, &text);
    }
    if save_before {
        save(&mut m);
    }
    if staged {
        let Some(Command::Send {
            request,
            draft: Some((mark, prune)),
            ..
        }) = m
            .commands
            .iter()
            .find(|c| matches!(c, Command::Send { .. }))
        else {
            panic!()
        };
        lease
            .publish_intent(8004, A.0, *request, b"synthetic intent", mark, *prune)
            .unwrap();
    }
    if !save_before {
        save(&mut m);
    }
    // Crash here: no Pending reached the model.
    drop(lease);
    drop(m);
    local.finish();
    let local = open(false);
    local
        .read(Scope {
            account: AccountId(4),
            generation: 3,
        })
        .unwrap();
    let profile::Reply::Drafts(_, drafts, _) = local.replies.recv().unwrap() else {
        panic!()
    };
    let raw = local
        .store
        .read(Record::Drafts(4))
        .unwrap()
        .map(|b| b.to_vec())
        .unwrap_or_default();
    local.finish();
    (drafts, raw)
}

#[test]
fn p30_restart_after_staging_has_neither_duplicate_nor_loss() {
    for save_before in [true, false] {
        let (drafts, _) = stored("", save_before, true);
        assert!(!drafts.contains_key(&A.0), "duplicate, {save_before}");
        let (drafts, _) = stored("Дальше", save_before, true);
        assert_eq!(drafts.get(&A.0).map(String::as_str), Some("Дальше"));
        let (drafts, raw) = stored("pin=0000", save_before, true);
        assert!(!drafts.contains_key(&A.0), "duplicate, {save_before}");
        assert!(!String::from_utf8_lossy(&raw).contains("pin="));
    }
}

#[test]
fn p31_restart_before_staging_keeps_the_unsent_text() {
    let (drafts, _) = stored("", true, false);
    assert_eq!(drafts.get(&A.0).map(String::as_str), Some(FIRST));
    let (drafts, raw) = stored("pin=0000", true, false);
    assert_eq!(drafts.get(&A.0).map(String::as_str), Some(FIRST));
    assert!(!String::from_utf8_lossy(&raw).contains("pin="));
}

#[test]
fn p32_restart_before_staging_keeps_the_unsent_text_after_type_ahead() {
    let (drafts, _) = stored("Дальше", true, false);
    println!("on disk after a crash: {drafts:?}");
    assert!(drafts.values().any(|d| d.contains(FIRST)));
}

#[test]
fn p13_an_open_edit_is_untouched_by_the_send_outcome() {
    use crate::actions::{Change, Operation};
    for refused in [false, true] {
        let mut m = model();
        let row = m.timelines[&A]
            .rows
            .iter()
            .find(|r| Change::eligible(r, Operation::Edit))
            .unwrap()
            .clone();
        set(&mut m, A, FIRST);
        m.request_send(A);
        type_on(&mut m, A, "Дальше");
        m.change = Change::new(m.scope, &row, Operation::Edit);
        assert!(m.change.is_some());
        m.request_send(A);
        assert_eq!(sends(&m).len(), 1);
        if refused {
            refuse(&mut m, 0);
        } else {
            pend(&mut m, 0);
        }
        assert!(m.change.is_some());
        assert_eq!(m.composer(A), "Дальше");
        m.request_send(A);
        assert_eq!(sends(&m).len(), 1, "sent while an edit was open");
    }
}

#[test]
fn p14_reply_and_schedule_picked_during_the_send_belong_to_the_next_message() {
    let mut m = model();
    let first = later();
    let next = SendOptions {
        silent: false,
        no_webpage: true,
        schedule_date: first.schedule_date.map(|d| d + 3600),
    };
    set(&mut m, A, FIRST);
    m.replies.insert(A, MessageId(3));
    m.set_send_options(A, first);
    m.request_send(A);
    m.replies.insert(A, MessageId(5));
    m.set_send_options(A, next);
    type_on(&mut m, A, "Дальше");
    pend(&mut m, 0);
    m.request_send(A);
    let sent = sends(&m);
    assert_eq!((sent[0].3, sent[0].4), (Some(MessageId(3)), first));
    assert_eq!((sent[1].3, sent[1].4), (Some(MessageId(5)), next));
    assert_eq!(sent[1].2, "Дальше");
}
mod sk;
