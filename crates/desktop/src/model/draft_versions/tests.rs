// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    model::{Model, fixture},
    profile::{self, Local},
};
use eframe::egui::Context;
use oblique_store::{DraftMark, Record};
use oblique_telegram::{AccountId, Auth, Command, Event, PeerId, Scope};
use zeroize::Zeroizing;

mod paired;

const A: PeerId = PeerId(1);
const B: PeerId = PeerId(2);
const SLOT: u64 = 4;

fn model() -> Model {
    let mut model = Model::new(Scope {
        account: AccountId(SLOT),
        generation: 1,
    });
    fixture::load(&mut model, 3, 20);
    model.split_pick = true;
    model.open(B);
    fixture::populate(&mut model, B, 20);
    model.commands.clear();
    for peer in [A, B] {
        model.drafts.insert(peer.0, "Да 🌕".into());
        model.resume.view.set_cursor(peer, Some(3));
    }
    model.capture_view();
    model
}

fn snapshot(model: &mut Model) -> (Zeroizing<Vec<u8>>, Vec<DraftMark>) {
    let marks = model.draft_marks().unwrap();
    let data = profile::encode_drafts(SLOT, model.resume.drafts(&model.drafts), &model.resume.view)
        .unwrap();
    (data, marks)
}

#[test]
fn late_snapshot_cannot_recreate_a_submitted_draft_even_when_pending_was_lost() {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("native");
    let ctx = Context::default();
    let open = |create| {
        Local::unlock(
            &root,
            Zeroizing::new("disposable test material".into()),
            create,
            serde_json::from_str(include_str!("../../../../../qa/seven-oblique.json")).unwrap(),
            ctx.clone(),
        )
        .unwrap()
        .0
    };
    let local = open(true);
    let lease = local.store.lease(SLOT).unwrap();
    assert!(lease.publish_session(8004, b"synthetic").unwrap());
    let mut model = model();
    let (prior, early) = snapshot(&mut model);
    local
        .store
        .write_drafts(SLOT, &prior, &early, profile::prune_drafts)
        .unwrap();
    model.request_send(A);
    model.request_send(B);
    // Two in-flight sends with the same text and different destinations.
    // Retyping B creates a different draft even before either Pending event.
    model.update_composer(&ctx, B, String::new());
    model.update_composer(&ctx, B, "Да 🌕".into());
    model.resume.view.set_cursor(B, Some(2));
    let (current, revisions) = snapshot(&mut model);
    local
        .store
        .write_drafts(SLOT, &current, &revisions, profile::prune_drafts)
        .unwrap();
    let (delayed, late) = snapshot(&mut model);
    for cmd in model.commands.drain(..) {
        let Command::Send {
            peer,
            request,
            draft: Some((ref mark, prune)),
            ..
        } = cmd
        else {
            panic!("unexpected command")
        };
        lease
            .publish_intent(
                8004,
                peer.0,
                request,
                b"durable synthetic intent",
                mark,
                prune,
            )
            .unwrap();
    }
    // Neither an ack nor local abort needs a draft codec. A snapshot queued
    // earlier must be harmless even after the last intent has gone away.
    local.store.remove(Record::Outbox(SLOT)).unwrap();
    local
        .store
        .write_drafts(SLOT, &delayed, &late, profile::prune_drafts)
        .unwrap();
    model.ingest(model.scope, Event::Auth(Auth::Offline));
    let marks = model.draft_marks().unwrap();
    let drafts = model.resume.drafts(&model.drafts);
    assert!(!drafts.contains_key(&A.0));
    assert_eq!(model.resume.view.cursor(A), None);
    assert_eq!(drafts[&B.0], "Да 🌕");
    assert_eq!(model.resume.view.cursor(B), Some(2));
    local
        .save_drafts(SLOT, drafts, &model.resume.view, marks)
        .unwrap();
    drop(lease);
    local.finish();
    let local = open(false);
    local.read(model.scope).unwrap();
    let profile::Reply::Drafts(_, persisted, view) = local.replies.recv().unwrap() else {
        panic!("unexpected reply")
    };
    assert_eq!(persisted, drafts.clone());
    assert_eq!(
        serde_json::to_value(view).unwrap(),
        serde_json::to_value(&model.resume.view).unwrap()
    );
    assert!(local.store.read(Record::Outbox(SLOT)).unwrap().is_none());
    local.finish();
}

#[test]
fn a_rejection_in_the_other_pane_cannot_make_the_next_message_inherit_a_reply() {
    use oblique_telegram::{Failure, MessageId};
    use std::sync::Arc;
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("native");
    let store = Arc::new(
        oblique_store::Store::create(&root, b"disposable test material", b"synthetic").unwrap(),
    );
    let lease = store.lease(SLOT).unwrap();
    assert!(lease.publish_session(8004, b"synthetic").unwrap());
    let mut m = model();
    m.replies.insert(A, MessageId(3));
    m.request_send(A);
    let Some(Command::Send {
        request,
        ref text,
        draft: Some((ref mark, prune)),
        ..
    }) = m.commands.pop()
    else {
        panic!("expected first send")
    };
    lease
        .publish_intent(8004, A.0, request, b"synthetic intent", mark, prune)
        .unwrap();
    m.request_send(B);
    let Some(Command::Send { request: other, .. }) = m.commands.pop() else {
        panic!("expected second send")
    };
    m.ingest(
        m.scope,
        Event::SendFailed {
            peer: B,
            request: other,
            error: Failure::Busy,
        },
    );
    assert!(m.composer(A).is_empty());
    assert_eq!(m.stored_composer(A), text);
    assert_eq!(m.composer(B), "Да 🌕");
    assert!(!m.replies.contains_key(&A));
    assert_eq!(m.send_requested[&A].reply, Some(MessageId(3)));
    m.ingest(
        m.scope,
        Event::Pending {
            reply_to: None,
            options: Default::default(),
            peer: A,
            request: Some(request),
            random_id: 914,
            text: text.clone(),
        },
    );
    assert!(m.composer(A).is_empty());
    assert_eq!(m.composer(B), "Да 🌕");
    assert!(!m.replies.contains_key(&A));
    m.update_composer(&Context::default(), A, "Следующее".into());
    m.request_send(A);
    assert!(matches!(
        m.commands.as_slice(),
        [Command::Send {
            peer: A,
            reply_to: None,
            ..
        }]
    ));
}

#[test]
fn consumed_receipt_without_pending_clears_only_the_submitted_choices() {
    use oblique_telegram::{Failure, SendOptions};
    use std::sync::Arc;
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("native");
    let store = Arc::new(
        oblique_store::Store::create(&root, b"disposable test material", b"synthetic").unwrap(),
    );
    let lease = store.lease(SLOT).unwrap();
    assert!(lease.publish_session(8004, b"synthetic").unwrap());
    let mut m = model();
    let selected = SendOptions {
        silent: true,
        no_webpage: true,
        schedule_date: None,
    };
    for peer in [A, B] {
        m.set_send_options(peer, selected);
        m.request_send(peer);
        let Some(Command::Send {
            request,
            draft: Some((ref mark, prune)),
            ..
        }) = m.commands.pop()
        else {
            panic!("missing send")
        };
        lease
            .publish_intent(8004, peer.0, request, b"synthetic intent", mark, prune)
            .unwrap();
        if peer == B {
            m.set_send_options(
                peer,
                SendOptions {
                    silent: false,
                    ..selected
                },
            );
        }
        m.ingest(
            m.scope,
            Event::SendFailed {
                peer,
                request,
                error: Failure::Stopped,
            },
        );
        assert!(m.composer(peer).is_empty());
    }
    assert_eq!(m.send_options(A), SendOptions::default());
    assert_eq!(
        m.send_options(B),
        SendOptions {
            silent: false,
            ..selected
        }
    );
}

#[test]
fn identical_single_edit_gets_an_autosave_even_at_the_same_cursor() {
    use std::sync::Arc;
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("native");
    let pass = b"disposable test material";
    let store = Arc::new(oblique_store::Store::create(&root, pass, b"synthetic").unwrap());
    let lease = store.lease(SLOT).unwrap();
    assert!(lease.publish_session(8004, b"synthetic").unwrap());
    let mut m = model();
    let (prior, marks) = snapshot(&mut m);
    store
        .write_drafts(SLOT, &prior, &marks, profile::prune_drafts)
        .unwrap();
    m.draft_changed = false;
    m.request_send(A);
    let Some(Command::Send {
        request,
        ref text,
        draft: Some((ref mark, prune)),
        ..
    }) = m.commands.pop()
    else {
        panic!("missing send")
    };
    assert!(!m.draft_changed);
    m.update_composer(&Context::default(), A, text.clone());
    assert!(m.draft_changed);
    lease
        .publish_intent(8004, A.0, request, b"synthetic intent", mark, prune)
        .unwrap();
    m.ingest(
        m.scope,
        Event::Pending {
            reply_to: None,
            options: Default::default(),
            peer: A,
            request: Some(request),
            random_id: 915,
            text: text.clone(),
        },
    );
    if m.draft_changed {
        let (data, versions) = snapshot(&mut m);
        store
            .write_drafts(SLOT, &data, &versions, profile::prune_drafts)
            .unwrap();
    }
    drop(lease);
    drop(store);
    let reopened = oblique_store::Store::open(&root, pass, false).unwrap();
    let persisted = reopened.read(Record::Drafts(SLOT)).unwrap().unwrap();
    let json = |bytes: &[u8]| serde_json::from_slice::<serde_json::Value>(bytes).unwrap();
    assert_eq!(json(&persisted), json(&prior));
}

#[test]
fn a_paused_writer_keeps_live_marks_without_accumulating_dead_peers() {
    let mut m = model();
    let first = m.mark_submission(A, 1);
    for id in 2..=10_000 {
        drop(m.mark_submission(PeerId(id), id as u64));
    }
    assert!(m.draft_versions.len() <= 4096);
    assert!(m.draft_versions[&A].in_use());
    drop(first);
    assert!(!m.draft_versions[&A].in_use());
}

#[test]
fn a_volatile_submission_never_consumes_the_safe_draft_under_it() {
    let mut model = model();
    model.update_composer(&Context::default(), A, "pin=0000".into());
    model.request_send(A);
    model.confirm_send();
    let Command::Send {
        request,
        draft: None,
        ref text,
        ..
    } = model.commands.pop().unwrap()
    else {
        panic!("unsafe draft handoff")
    };
    model.ingest(
        model.scope,
        Event::Pending {
            reply_to: None,
            options: Default::default(),
            peer: A,
            request: Some(request),
            random_id: 777,
            text: text.clone(),
        },
    );
    assert_eq!(model.composer(A), "Да 🌕");
    assert_eq!(model.resume.view.cursor(A), Some(3));
    let (encoded, _) = snapshot(&mut model);
    assert!(!String::from_utf8_lossy(&encoded).contains("0000"));
}

#[test]
fn an_unaccepted_send_cannot_remove_drafts_and_unreferenced_versions_are_collected() {
    let mut model = model();
    model.request_send(A);
    model.ingest(model.scope, Event::Auth(Auth::Offline));
    assert_eq!(model.resume.drafts(&model.drafts).len(), 2);
    model.ingest(model.scope, Event::Auth(Auth::Authorized));
    let (_, versions) = snapshot(&mut model);
    model.drafts.clear();
    model.draft_marks().unwrap();
    assert_eq!(model.draft_versions.len(), 2);
    drop(versions);
    model.draft_marks().unwrap();
    assert!(model.draft_versions.is_empty());
}
