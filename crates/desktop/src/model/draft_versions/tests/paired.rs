// SPDX-License-Identifier: GPL-3.0-or-later
//! Interleave the profile writer and the account transaction deterministically.
//! A and B here are two panes. Both revisions under test belong to pane A.
use super::*;
use std::path::Path;

const OWNER: i64 = 8004;
const FIRST: &str = "Да 🌕";
const NEXT: &str = "🌿 Следующее";

fn open(root: &Path, create: bool) -> Local {
    let local = Local::unlock(
        root,
        Zeroizing::new("disposable test material".into()),
        create,
        profile::Settings {
            active: SLOT,
            slots: vec![SLOT],
            ..Default::default()
        },
        Context::default(),
    )
    .unwrap()
    .0;
    if create {
        let lease = local.store.lease(SLOT).unwrap();
        assert!(lease.publish_session(OWNER, b"synthetic").unwrap());
    }
    local
}

fn restore(local: &Local) -> Model {
    let scope = Scope {
        account: AccountId(SLOT),
        generation: 2,
    };
    local.read(scope).unwrap();
    let profile::Reply::Drafts(s, drafts, view) = local.replies.recv().unwrap() else {
        panic!("failed to read the saved draft pair");
    };
    let mut m = Model::new(scope);
    m.stage_view(s, drafts, view);
    m.ingest(scope, Event::Auth(Auth::Authorized));
    m.ingest(
        scope,
        Event::Dialogs {
            archived: false,
            dialogs: model().dialogs,
            more: false,
        },
    );
    assert_eq!((m.primary, m.secondary), (Some(A), Some(B)));
    assert_eq!(m.composer(B), FIRST);
    assert_eq!(m.resume.view.cursor(B), Some(3));
    assert!(
        m.commands
            .iter()
            .all(|c| matches!(c, Command::History { .. } | Command::Dialogs { .. }))
    );
    m.commands.clear();
    m
}

fn send(m: &mut Model, expected: &str) -> Command {
    m.request_send(A);
    assert!(
        matches!(m.commands.as_slice(), [Command::Send { peer: A, text, draft: Some(_), .. }] if text == expected)
    );
    m.commands.pop().unwrap()
}

fn pair(next: &str) -> (Model, Command) {
    let mut m = model();
    #[cfg(feature = "lab")]
    {
        m.offline_fixture = false;
    }
    let cmd = send(&mut m, FIRST);
    m.update_composer(&Context::default(), A, next.into());
    m.resume.view.set_cursor(A, Some(1));
    assert_eq!(m.drafts[&A.0], FIRST);
    assert_eq!(m.resume.view.second(A), Some(next));
    assert_eq!(m.composer(A), next);
    (m, cmd)
}

fn publish(local: &Local, cmd: &Command) {
    let Command::Send {
        request,
        draft: Some((mark, prune)),
        ..
    } = cmd
    else {
        unreachable!()
    };
    local
        .store
        .lease(SLOT)
        .unwrap()
        .publish_intent(OWNER, A.0, *request, b"synthetic intent", mark, *prune)
        .unwrap();
}

fn pending(m: &mut Model, cmd: &Command) {
    let Command::Send {
        request,
        options,
        text,
        ..
    } = cmd
    else {
        unreachable!()
    };
    m.ingest(
        m.scope,
        Event::Pending {
            reply_to: None,
            options: *options,
            peer: A,
            request: Some(*request),
            random_id: 901,
            text: text.clone(),
        },
    );
}

fn save(local: &Local, m: &mut Model) {
    let marks = m.draft_marks().unwrap();
    // Exactly one mark for the pair and one for the unchanged pane.
    assert_eq!(marks.len(), 2);
    local
        .save_drafts(SLOT, &m.drafts, &m.resume.view, marks)
        .unwrap();
    m.draft_changed = false;
    assert!(matches!(
        local.replies.recv().unwrap(),
        profile::Reply::DraftSaved
    ));
    m.confirm_saved_pairs();
}

#[test]
fn restart_before_publication_preserves_both_revisions_and_their_cursors() {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("native");
    let local = open(&root, true);
    let (mut m, cmd) = pair(NEXT);
    save(&local, &mut m);
    drop((m, cmd));
    local.finish();

    let local = open(&root, false);
    assert!(local.store.read(Record::Outbox(SLOT)).unwrap().is_none());
    for keep_first in [true, false] {
        let mut m = restore(&local);
        assert_eq!(m.drafts[&A.0], FIRST);
        assert_eq!(m.resume.view.second(A), Some(NEXT));
        assert_eq!(m.composer(A), NEXT);
        assert_eq!(m.timelines[&A].restore_cursor, Some(1));
        let ctx = Context::default();
        if keep_first {
            m.update_composer(&ctx, A, "pin=0000".into());
            assert!(m.guard.transient(A));
        }
        m.update_composer(&ctx, A, String::new());
        assert_eq!(m.draft_pair(A), Some((FIRST, NEXT)));
        assert_eq!(m.resume.view.cursor(A), Some(1));
        assert!(!m.guard.transient(A));
        m.request_send(A);
        assert!(m.commands.is_empty());
        let (expected, index) = if keep_first {
            m.keep_saved_draft(A);
            (FIRST, 3)
        } else {
            m.keep_next_draft(A);
            (NEXT, 1)
        };
        assert_eq!(m.composer(A), expected);
        assert_eq!(m.resume.view.cursor(A), Some(index));
        assert!(m.resume.view.second(A).is_none());
        assert!(m.commands.is_empty());
        // Restart restores no unsaved options. Reviewing them does not
        // release the writer barrier or enqueue a send.
        assert!(m.draft_review(A).is_some());
        m.accept_draft_review(A);
        // The unresolved pair is still on disk, even after a fresh start.
        m.request_send(A);
        assert!(m.commands.is_empty());
        if !keep_first {
            save(&local, &mut m);
            send(&mut m, expected);
        }
    }
    local.finish();
}

#[test]
fn either_writer_can_win_without_duplicating_or_losing_the_second_revision() {
    for save_first in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&temp).unwrap().join("native");
        let local = open(&root, true);
        let next = if save_first { NEXT } else { FIRST };
        let (mut m, cmd) = pair(next);
        let (bytes, marks) = snapshot(&mut m);
        assert_eq!(marks.len(), 2);
        let write = || {
            local
                .store
                .write_drafts(SLOT, &bytes, &marks, profile::prune_drafts)
                .unwrap()
        };
        if save_first {
            write();
        }
        publish(&local, &cmd);
        // Lose Pending and close before the UI can persist a corrected view.
        if !save_first {
            write();
        }
        drop((m, cmd));
        local.finish();
        let local = open(&root, false);
        let restored = restore(&local);
        assert_eq!(restored.composer(A), next);
        assert_eq!(restored.drafts[&A.0], next);
        assert_eq!(restored.resume.view.second(A), None);
        assert_eq!(restored.timelines[&A].restore_cursor, Some(1));
        assert!(local.store.read(Record::Outbox(SLOT)).unwrap().is_some());
        local.finish();
    }
}

#[test]
fn a_delayed_pair_cannot_resurrect_a_second_submission() {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("native");
    let local = open(&root, true);
    let (mut m, cmd) = pair(FIRST);
    let (delayed, marks) = snapshot(&mut m);
    m.draft_changed = false;
    publish(&local, &cmd);
    pending(&mut m, &cmd);
    assert!(m.draft_changed);
    assert_eq!(m.composer(A), FIRST);
    assert_eq!(m.resume.view.cursor(A), Some(1));
    m.request_send(A);
    assert!(m.commands.is_empty());
    local
        .store
        .write_drafts(SLOT, &delayed, &marks, profile::prune_drafts)
        .unwrap();
    m.request_send(A);
    assert!(m.commands.is_empty());
    save(&local, &mut m);
    let second = send(&mut m, FIRST);
    publish(&local, &second);
    let restored = restore(&local);
    assert!(restored.composer(A).is_empty());
    assert!(!restored.drafts.contains_key(&A.0));
    assert_eq!(restored.resume.view.second(A), None);
    assert_eq!(restored.resume.view.cursor(A), None);
    local.finish();
}

#[test]
fn no_queued_pair_needs_no_writer_confirmation() {
    let (mut m, cmd) = pair(NEXT);
    pending(&mut m, &cmd);
    send(&mut m, NEXT);
}

#[cfg(feature = "lab")]
#[test]
fn lab_without_a_writer_never_waits_for_a_save_reply() {
    let (mut m, cmd) = pair(NEXT);
    m.offline_fixture = true;
    let _snapshot = snapshot(&mut m);
    pending(&mut m, &cmd);
    send(&mut m, NEXT);
}

#[test]
fn erasing_a_temporary_edit_before_staging_leaves_the_second_draft_intact() {
    let (mut m, cmd) = pair(NEXT);
    let ctx = Context::default();
    m.update_composer(&ctx, A, "pin=0000".into());
    assert!(m.guard.transient(A));
    m.update_composer(&ctx, A, String::new());
    assert!(!m.guard.transient(A));
    assert_eq!(m.composer(A), NEXT);
    assert_eq!(m.drafts[&A.0], FIRST);
    assert_eq!(m.resume.view.cursor(A), Some(1));
    pending(&mut m, &cmd);
    assert_eq!(m.drafts[&A.0], NEXT);
    assert_eq!(m.resume.view.cursor(A), Some(1));
    assert!(m.resume.view.second(A).is_none());
}

#[test]
fn a_volatile_overlay_never_replaces_the_saved_pair() {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("native");
    let local = open(&root, true);
    let (mut m, cmd) = pair(NEXT);
    m.update_composer(&Context::default(), A, "pin=0000".into());
    assert!(m.guard.transient(A));
    save(&local, &mut m);
    let data = local.store.read(Record::Drafts(SLOT)).unwrap().unwrap();
    assert!(!String::from_utf8_lossy(&data).contains("0000"));
    publish(&local, &cmd);
    m.ingest(m.scope, Event::Auth(Auth::Offline));
    assert_eq!(m.resume.drafts(&m.drafts)[&A.0], NEXT);
    assert_eq!(m.resume.view.cursor(A), Some(1));
    let restored = restore(&local);
    assert_eq!(restored.composer(A), NEXT);
    assert_eq!(restored.resume.view.second(A), None);
    assert_eq!(restored.resume.view.cursor(A), Some(1));
    local.finish();
}
