// SPDX-License-Identifier: GPL-3.0-or-later
//! Edits made while the worker is preparing a send, before Pending.
use super::*;
use eframe::egui::Context;
use oblique_telegram::{AccountId, Failure};

const CHAT: PeerId = PeerId(1);

fn submission() -> (Model, SendOptions) {
    let mut m = Model::new(Scope {
        account: AccountId(2),
        generation: 3,
    });
    fixture::load(&mut m, 3, 5);
    m.commands.clear();
    let options = SendOptions {
        silent: true,
        no_webpage: true,
        schedule_date: Some(
            (jiff::Timestamp::now().as_second() + 3600)
                .try_into()
                .unwrap(),
        ),
    };
    m.update_composer(&Context::default(), CHAT, "Привет".into());
    m.replies.insert(CHAT, MessageId(3));
    m.set_send_options(CHAT, options);
    m.request_send(CHAT);
    assert!(
        matches!(m.commands.as_slice(), [Command::Send { request: 1, reply_to:Some(MessageId(3)), text, options:o, .. }] if text=="Привет" && *o == options)
    );
    (m, options)
}

fn stage(m: &mut Model, options: SendOptions) {
    m.ingest(
        m.scope,
        Event::Pending {
            reply_to: None,
            peer: CHAT,
            request: Some(1),
            random_id: 71,
            text: "Привет".into(),
            options,
        },
    );
}

fn fail(m: &mut Model) {
    m.ingest(
        m.scope,
        Event::SendFailed {
            peer: CHAT,
            request: 1,
            error: Failure::Busy,
        },
    );
}

#[test]
fn typing_before_pending_starts_a_new_plain_message() {
    let (mut m, options) = submission();
    let typed = format!("{} Как дела", m.composer(CHAT));
    m.update_composer(&Context::default(), CHAT, typed);
    m.request_send(CHAT);
    assert_eq!(m.commands.len(), 1);
    stage(&mut m, options);
    m.request_send(CHAT);
    assert!(
        matches!(m.commands.last(),Some(Command::Send {request:2, reply_to:None, text, options:o,..}) if text==" Как дела" && *o==SendOptions::default())
    );
}

#[test]
fn only_an_untouched_field_restores_a_rejected_submission() {
    for edited in [false, true] {
        let (mut m, options) = submission();
        assert_eq!(m.composer(CHAT), "");
        assert_eq!(m.send_options(CHAT), SendOptions::default());
        assert!(!m.replies.contains_key(&CHAT));
        if edited {
            m.update_composer(&Context::default(), CHAT, "Следующее".into());
        }
        fail(&mut m);
        if edited {
            assert_eq!(m.composer(CHAT), "Следующее");
            assert_eq!(m.send_options(CHAT), SendOptions::default());
            assert!(!m.replies.contains_key(&CHAT));
        } else {
            assert_eq!(m.composer(CHAT), "Привет");
            assert_eq!(m.send_options(CHAT), options);
            assert_eq!(m.replies[&CHAT], MessageId(3));
        }
    }
}

#[test]
fn erasing_only_the_next_text_keeps_the_first_hidden_until_rejection() {
    let (mut m, options) = submission();
    let ctx = Context::default();
    m.update_composer(&ctx, CHAT, "x".into());
    m.update_composer(&ctx, CHAT, String::new());
    assert!(m.composer(CHAT).is_empty() && m.awaiting_submission(CHAT));
    m.replies.insert(CHAT, MessageId(2));
    m.set_send_options(CHAT, SendOptions::default());
    fail(&mut m);
    assert_eq!(m.composer(CHAT), "Привет");
    assert_eq!(m.replies[&CHAT], MessageId(3));
    assert_eq!(m.send_options(CHAT), options);
}

#[test]
fn rejected_pair_requires_an_explicit_choice_and_a_separate_send() {
    let (mut m, options) = submission();
    m.update_composer(&Context::default(), CHAT, "Следующее".into());
    fail(&mut m);
    m.commands.clear();
    assert_eq!(m.draft_pair(CHAT), Some(("Привет", "Следующее")));
    m.request_send(CHAT);
    assert!(m.commands.is_empty());
    m.keep_saved_draft(CHAT);
    assert_eq!(m.composer(CHAT), "Привет");
    assert_eq!(m.replies[&CHAT], MessageId(3));
    assert_eq!(m.send_options(CHAT), options);
    assert!(m.commands.is_empty());
    m.confirm_saved_pairs();
    m.request_send(CHAT);
    assert!(
        matches!(m.commands.as_slice(),[Command::Send {reply_to:Some(MessageId(3)),options:o,..}] if *o==options)
    );
}

#[test]
fn erasing_a_snapshotted_second_draft_before_rejection_waits_for_a_new_save() {
    let (mut m, _) = submission();
    #[cfg(feature = "lab")]
    {
        m.offline_fixture = false;
    }
    let ctx = Context::default();
    m.update_composer(&ctx, CHAT, "Следующее".into());
    m.draft_marks().unwrap();
    m.update_composer(&ctx, CHAT, String::new());
    fail(&mut m);
    m.commands.clear();
    m.request_send(CHAT);
    assert!(m.commands.is_empty());
    m.confirm_saved_pairs();
    m.request_send(CHAT);
    assert!(matches!(m.commands.as_slice(),[Command::Send {text,..}] if text=="Привет"));
}

#[test]
fn rejection_restores_the_original_choices_under_a_transient_edit() {
    let (mut m, options) = submission();
    m.update_composer(&Context::default(), CHAT, "pin=0000".into());
    fail(&mut m);
    m.commands.clear();
    m.request_send(CHAT);
    m.confirm_send();
    assert!(m.commands.is_empty() && m.draft_review(CHAT).is_some());
    m.guard.forget(CHAT);
    assert_eq!(m.composer(CHAT), "Привет");
    m.request_send(CHAT);
    assert!(
        matches!(m.commands.as_slice(),[Command::Send {reply_to:Some(MessageId(3)),options:o,..}] if *o==options)
    );
}

#[test]
fn losing_the_reply_for_either_draft_requires_confirmation_in_both_orders() {
    for keep_first in [true, false] {
        for before in [true, false] {
            let (mut m, _) = submission();
            m.update_composer(&Context::default(), CHAT, "Следующее".into());
            m.replies.insert(CHAT, MessageId(4));
            if !before {
                fail(&mut m);
            }
            m.ingest(
                m.scope,
                Event::Deleted {
                    peer: Some(CHAT),
                    ids: vec![MessageId(if keep_first { 3 } else { 4 })],
                },
            );
            if before {
                fail(&mut m);
            }
            if keep_first {
                m.keep_saved_draft(CHAT);
            } else {
                m.keep_next_draft(CHAT);
            }
            m.confirm_saved_pairs();
            m.commands.clear();
            m.request_send(CHAT);
            assert!(m.commands.is_empty() && m.draft_review(CHAT).is_some());
        }
    }
}

#[test]
fn choosing_the_same_options_again_survives_pending() {
    let (mut m, options) = submission();
    m.set_send_options(CHAT, options);
    m.replies.insert(CHAT, MessageId(3));
    stage(&mut m, options);
    assert_eq!(m.send_options(CHAT), options);
    assert_eq!(m.replies.get(&CHAT), Some(&MessageId(3)));
}

#[test]
fn rejection_cannot_restore_a_deleted_reply() {
    let (mut m, _) = submission();
    m.ingest(
        m.scope,
        Event::Deleted {
            peer: None,
            ids: vec![MessageId(3)],
        },
    );
    fail(&mut m);
    assert_eq!(m.composer(CHAT), "Привет");
    assert!(!m.replies.contains_key(&CHAT));
}

#[test]
fn rejection_restores_the_original_draft_cursor() {
    let (mut m, _) = submission();
    m.resume.view.set_cursor(CHAT, Some(1));
    fail(&mut m);
    assert_eq!(m.timelines[&CHAT].restore_cursor, Some(1));
}

#[test]
fn new_ordinary_draft_after_confirmed_transient_send_is_persistable() {
    let (mut m, _) = submission();
    fail(&mut m);
    m.update_composer(&Context::default(), CHAT, "pin=0000".into());
    m.request_send(CHAT);
    m.confirm_send();
    assert!(m.awaiting_submission(CHAT));
    m.update_composer(&Context::default(), CHAT, "Следующее".into());
    assert!(!m.guard.transient(CHAT));
    assert_eq!(m.drafts[&CHAT.0], "Привет");
    assert_eq!(m.resume.view.second(CHAT), Some("Следующее"));
    m.ingest(m.scope, Event::Auth(Auth::Offline));
    assert_eq!(m.resume.drafts(&m.drafts)[&CHAT.0], "Привет");
    assert_eq!(m.resume.view.second(CHAT), Some("Следующее"));
    assert!(m.composer(CHAT).is_empty());
}
