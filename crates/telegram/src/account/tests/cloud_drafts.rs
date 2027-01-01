// SPDX-License-Identifier: GPL-3.0-or-later
//! Actual ordered worker methods with scripted RPCs and an update-channel
//! fixture. No live account or network.

use super::super::cloud_drafts::{Claim, Request, Sequence};
use super::*;
use crate::cloud_drafts::{
    Body, Current, Inspection, Key, Outcome, Remote, Upload, wire::update_hint,
};
use std::cell::Cell;

const USER: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;
const DIALOG: u32 = f::messages::GetPeerDialogs::CONSTRUCTOR_ID;
const SAVE: u32 = f::messages::SaveDraft::CONSTRUCTOR_ID;
const OWNER: i64 = 5;
const OTHER_OWNER: i64 = 17;
const SCOPE: Scope = Scope {
    account: AccountId(2),
    generation: 1,
};

fn scoped_account() -> (Account, mpsc::Receiver<Event>) {
    let (mut a, events) = account(Arc::new(TestVault::default()));
    a.generation = Some(SCOPE.generation);
    (a, events)
}

fn current() -> Current {
    Current {
        key: Key {
            scope: SCOPE,
            peer: PeerId(6),
            owner: OWNER,
        },
        revision: 1,
        ordinary: true,
    }
}

fn body(text: &str) -> Body {
    Body::new(text.to_owned()).unwrap()
}

fn remote(date: i32, text: &str) -> Remote {
    if text.is_empty() {
        Remote::Empty(Some(date))
    } else {
        Remote::Text {
            date,
            body: body(text),
        }
    }
}

fn request(serial: u64) -> Request {
    Request {
        serial,
        current: current(),
    }
}

fn claim(seq: &mut Sequence, session: &AccountSession, serial: u64, lease: &Arc<()>) -> Claim {
    seq.issue(SCOPE, session, request(serial), &Arc::downgrade(lease))
        .unwrap()
}

fn upload(expected: Remote, local: &str) -> Upload {
    Inspection::new(current(), body(local), expected)
        .unwrap()
        .keep_local(current(), &body(local))
        .unwrap()
}

fn raw_draft(date: i32, text: &str) -> e::DraftMessage {
    if text.is_empty() {
        t::DraftMessageEmpty { date: Some(date) }.into()
    } else {
        t::DraftMessage {
            no_webpage: false,
            invert_media: false,
            reply_to: None,
            message: text.to_owned(),
            entities: None,
            media: None,
            date,
            effect: None,
            suggested_post: None,
            rich_message: None,
        }
        .into()
    }
}

fn response(peer: i64, found: Option<e::DraftMessage>) -> t::messages::PeerDialogs {
    t::messages::PeerDialogs {
        dialogs: vec![
            t::Dialog {
                pinned: false,
                unread_mark: false,
                view_forum_as_messages: false,
                peer: t::PeerUser { user_id: peer }.into(),
                top_message: 1,
                read_inbox_max_id: 0,
                read_outbox_max_id: 0,
                unread_count: 0,
                unread_mentions_count: 0,
                unread_reactions_count: 0,
                unread_poll_votes_count: 0,
                notify_settings: t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap().into(),
                pts: None,
                draft: found,
                folder_id: None,
                ttl_period: None,
            }
            .into(),
        ],
        // This unrelated person and message must not teach peer cache or appear
        // in a UI event. Only the exact draft is returned.
        messages: vec![text(33).into()],
        chats: vec![],
        users: vec![user(peer, false), user(1234, false)],
        state: state().into(),
    }
}

fn dialog(date: i32, text: &str) -> Vec<u8> {
    e::messages::PeerDialogs::Dialogs(response(6, Some(raw_draft(date, text)))).to_bytes()
}
fn full() -> Vec<u8> {
    documents::full(false)
}
fn reads(date: i32, text: &str) -> [(u32, Result<Vec<u8>, RpcFailure>); 3] {
    [
        (USER, Ok(full())),
        (DIALOG, Ok(dialog(date, text))),
        (USER, Ok(full())),
    ]
}

#[tokio::test]
async fn read_returns_only_the_exact_draft_without_a_write_or_cache_learning() {
    let (a, mut events) = scoped_account();
    let mut seq = Sequence::default();
    let lease = Arc::new(());
    let steps = RefCell::new(VecDeque::from(reads(3, "cloud")));
    let rpc: Script = Box::new(move |bytes| {
        let method = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        match method {
            USER => assert!(
                matches!(f::users::GetFullUser::from_boxed_bytes(&bytes).unwrap().id,
                e::InputUser::User(i) if i.user_id == 6)
            ),
            DIALOG => assert!(
                matches!(f::messages::GetPeerDialogs::from_boxed_bytes(&bytes).unwrap().peers.as_slice(),
                [e::InputDialogPeer::Peer(p)] if matches!(&p.peer,e::InputPeer::User(i) if i.user_id==6))
            ),
            _ => panic!("read attempted a mutation or hidden read"),
        }
        let (expected, answer) = steps.borrow_mut().pop_front().unwrap();
        assert_eq!(method, expected);
        answer
    });
    let c = active_read_fixture(&a, rpc).await;
    let (asked, observed) = c
        .cloud_draft_read(claim(&mut seq, &c.wire.session, 1, &lease))
        .await
        .unwrap()
        .take(&c)
        .unwrap();
    assert_eq!(asked, request(1));
    assert_eq!(observed.text(), "cloud");
    assert!(matches!(
        chats::resolve(&c.wire, PeerId(1234)).await,
        Err(Failure::UnknownPeer)
    ));
    assert!(c.outbox.pending().is_empty() && events.try_recv().is_err());
    assert!(matches!(
        seq.issue(SCOPE, &c.wire.session, request(1), &Arc::downgrade(&lease)),
        Err(Failure::Stale)
    ));
}

#[tokio::test]
async fn no_dialog_when_preflight_rights_are_closed_or_payload_is_malformed() {
    for (answer, error) in [
        (Ok(documents::full(true)), Failure::Denied),
        (Ok(vec![1, 2]), Failure::Unconfirmed),
        (Err(RpcFailure::Other(Failure::Revoked)), Failure::Revoked),
    ] {
        let (a, mut events) = scoped_account();
        let lease = Arc::new(());
        let mut seq = Sequence::default();
        let c = active_read_fixture(&a, scripted(vec![(USER, answer)])).await;
        assert!(
            matches!(c.cloud_draft_read(claim(&mut seq, &c.wire.session, 1,&lease)).await,Err(e) if e==error)
        );
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn changed_foreign_hidden_or_late_closed_proof_never_authorizes_save() {
    let mut hidden = raw_draft(3, "cloud");
    let e::DraftMessage::Message(raw) = &mut hidden else {
        unreachable!()
    };
    raw.no_webpage = true;
    let wrong =
        e::messages::PeerDialogs::Dialogs(response(77, Some(raw_draft(3, "cloud")))).to_bytes();
    let hidden = e::messages::PeerDialogs::Dialogs(response(6, Some(hidden))).to_bytes();
    for (answer, after, reason) in [
        (dialog(4, "cloud"), full(), Failure::Changed),
        (dialog(3, "different"), full(), Failure::Changed),
        (wrong, full(), Failure::Denied),
        (hidden, full(), Failure::Unsupported),
        (dialog(3, "cloud"), documents::full(true), Failure::Denied),
    ] {
        let (a, mut events) = scoped_account();
        let lease = Arc::new(());
        let mut seq = Sequence::default();
        let c = active_read_fixture(
            &a,
            scripted(vec![
                (USER, Ok(full())),
                (DIALOG, Ok(answer)),
                (USER, Ok(after)),
            ]),
        )
        .await;
        assert!(
            matches!(c.cloud_draft_write(claim(&mut seq, &c.wire.session, 1,&lease),upload(remote(3,"cloud"),"local")).await, Err(e) if e==reason)
        );
        assert!(c.outbox.pending().is_empty() && events.try_recv().is_err());
    }
}

#[tokio::test]
async fn accepted_write_or_explicit_clear_is_once_with_the_same_fresh_readback() {
    for local in ["exact 😀", ""] {
        let (a, mut events) = scoped_account();
        let lease = Arc::new(());
        let mut seq = Sequence::default();
        let steps = RefCell::new(VecDeque::from([
            USER, DIALOG, USER, SAVE, USER, DIALOG, USER,
        ]));
        let writes = Rc::new(Cell::new(0));
        let counted = writes.clone();
        let rpc: Script = Box::new(move |bytes| {
            let method = u32::from_le_bytes(bytes[..4].try_into().unwrap());
            assert_eq!(method, steps.borrow_mut().pop_front().unwrap());
            match method {
                USER => Ok(full()),
                DIALOG => Ok(if counted.get() == 0 {
                    dialog(3, "cloud")
                } else {
                    dialog(4, local)
                }),
                SAVE => {
                    let req = f::messages::SaveDraft::from_boxed_bytes(&bytes).unwrap();
                    assert!(matches!(req.peer,e::InputPeer::User(i) if i.user_id==6));
                    assert_eq!(req.message, local);
                    assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 0);
                    counted.set(counted.get() + 1);
                    Ok(true.to_bytes())
                }
                _ => panic!("unexpected RPC"),
            }
        });
        let c = active_read_fixture(&a, rpc).await;
        let receipt = c
            .cloud_draft_write(
                claim(&mut seq, &c.wire.session, 1, &lease),
                upload(remote(3, "cloud"), local),
            )
            .await
            .unwrap();
        assert_eq!(receipt.request, request(1));
        assert_eq!(receipt.outcome, Outcome::AcceptedNeedsReadback);
        assert!(receipt.transport.is_none());
        assert_eq!(writes.get(), 1);
        assert!(matches!(
            seq.issue(SCOPE, &c.wire.session, request(1), &Arc::downgrade(&lease)),
            Err(Failure::Stale)
        ));
        // A separate deliberate inspection is the only confirmation of newer
        // cloud state. Bool true does not make it equal forever.
        let (_, read) = c
            .cloud_draft_read(claim(&mut seq, &c.wire.session, 2, &lease))
            .await
            .unwrap()
            .take(&c)
            .unwrap();
        assert_eq!(read.text(), local);
        assert_eq!(writes.get(), 1);
        assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
    }
}

#[tokio::test]
async fn ambiguous_reply_and_real_transport_are_distinct_and_never_replayed() {
    for (answer, transport) in [
        (Ok(false.to_bytes()), None),
        (Ok(vec![1, 2]), None),
        (
            Err(RpcFailure::Other(Failure::Timeout)),
            Some(Failure::Timeout),
        ),
        (
            Err(RpcFailure::Other(Failure::Revoked)),
            Some(Failure::Revoked),
        ),
    ] {
        let (a, mut events) = scoped_account();
        let lease = Arc::new(());
        let mut seq = Sequence::default();
        let mut steps = Vec::from(reads(3, "cloud"));
        steps.push((SAVE, answer));
        let c = active_read_fixture(&a, scripted(steps)).await;
        let receipt = c
            .cloud_draft_write(
                claim(&mut seq, &c.wire.session, 1, &lease),
                upload(remote(3, "cloud"), "local"),
            )
            .await
            .unwrap();
        assert_eq!(receipt.outcome, Outcome::Unconfirmed);
        assert_eq!(receipt.transport, transport);
        assert!(matches!(
            seq.issue(SCOPE, &c.wire.session, request(1), &Arc::downgrade(&lease)),
            Err(Failure::Stale)
        ));
        assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
    }
}

fn packet() -> UpdatesLike {
    let update = t::UpdateDraftMessage {
        peer: peer(),
        top_msg_id: None,
        saved_peer_id: None,
        draft: raw_draft(4, "changed"),
    };
    assert!(update_hint(current().key, &update));
    UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort {
        update: update.into(),
        date: state().date,
    }))
}

#[tokio::test]
async fn queued_draft_change_at_each_read_boundary_prevents_save_without_consuming_packet() {
    for moment in 1..=3 {
        let (a, mut events) = scoped_account();
        let mut c = active_read_fixture(&a, scripted(vec![])).await;
        let lease = Arc::new(());
        let mut seq = Sequence::default();
        let (tx, rx) = mpsc::channel(8);
        let trace = Cell::new(0);
        let rpc: Script = Box::new(move |bytes| {
            let method = u32::from_le_bytes(bytes[..4].try_into().unwrap());
            trace.set(trace.get() + 1);
            if trace.get() == moment {
                tx.try_send(packet()).unwrap();
            }
            match method {
                USER => Ok(full()),
                DIALOG => Ok(dialog(3, "cloud")),
                _ => panic!("write after queued draft update"),
            }
        });
        c.wire = Wire::fixture_with(c.wire.session.clone(), rpc, rx);
        assert!(matches!(
            c.cloud_draft_write(
                claim(&mut seq, &c.wire.session, 1, &lease),
                upload(remote(3, "cloud"), "local")
            )
            .await,
            Err(Failure::Stale)
        ));
        assert_eq!(c.wire.waiting(), 1);
        assert!(matches!(
            c.wire.next().await.unwrap(),
            UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort {
                update: e::Update::DraftMessage(_),
                ..
            }))
        ));
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn pre_dispatch_and_pending_read_receipt_recheck_exact_scope_and_transport() {
    let (a, mut events) = scoped_account();
    let lease = Arc::new(());
    let mut seq = Sequence::default();
    let mut c = active_read_fixture(&a, scripted(vec![])).await;
    let stale = Request {
        current: Current {
            key: Key {
                scope: Scope {
                    generation: 2,
                    ..SCOPE
                },
                ..current().key
            },
            ..current()
        },
        ..request(1)
    };
    assert!(matches!(
        seq.issue(SCOPE, &c.wire.session, stale, &Arc::downgrade(&lease)),
        Err(Failure::Stale)
    ));
    let unconfirmed = claim(&mut seq, &c.wire.session, 1, &lease);
    c.wire.doubt();
    assert!(matches!(
        c.cloud_draft_read(unconfirmed).await,
        Err(Failure::Stale)
    ));
    assert!(matches!(
        c.wire.next().await.unwrap(),
        UpdatesLike::ConnectionClosed
    ));
    c.wire = Wire::fixture_active(
        c.wire.session.clone(),
        scripted(Vec::from(reads(3, "cloud"))),
    );
    let receipt = c
        .cloud_draft_read(claim(&mut seq, &c.wire.session, 2, &lease))
        .await
        .unwrap();
    c.wire.doubt();
    assert!(matches!(receipt.take(&c), Err(Failure::Stale)));
    assert!(matches!(
        c.wire.next().await.unwrap(),
        UpdatesLike::ConnectionClosed
    ));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn cancelled_readback_and_recovery_cannot_expose_a_draft() {
    let (a, mut events) = scoped_account();
    let lease = Arc::new(());
    let mut seq = Sequence::default();
    let mut c = active_read_fixture(&a, scripted(Vec::from(reads(3, "cloud")))).await;
    let read = c
        .cloud_draft_read(claim(&mut seq, &c.wire.session, 1, &lease))
        .await
        .unwrap();
    drop(lease);
    assert!(matches!(read.take(&c), Err(Failure::Stale)));
    c.recovery.missing_seq = true;
    let lease = Arc::new(());
    assert!(matches!(
        c.cloud_draft_read(claim(&mut seq, &c.wire.session, 2, &lease))
            .await,
        Err(Failure::Stale)
    ));
    assert!(events.try_recv().is_err());
}

/// Catch a packet after the final response but before the mutation leaves the
/// worker. The explicit cooperative turn is still followed by the same gate.
#[tokio::test]
async fn the_last_turn_before_dispatch_does_not_jump_a_waiting_draft_update() {
    let (a, mut events) = scoped_account();
    let mut c = active_read_fixture(&a, scripted(vec![])).await;
    let lease = Arc::new(());
    let mut seq = Sequence::default();
    let (tx, rx) = mpsc::channel(8);
    let (last, received) = tokio::sync::oneshot::channel();
    let last = Cell::new(Some(last));
    let full_reads = Cell::new(0);
    let rpc: Script =
        Box::new(
            move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                USER => {
                    full_reads.set(full_reads.get() + 1);
                    if full_reads.get() == 2 {
                        last.take().unwrap().send(()).unwrap();
                    }
                    Ok(full())
                }
                DIALOG => Ok(dialog(3, "cloud")),
                _ => panic!("queued draft mutation was sent"),
            },
        );
    c.wire = Wire::fixture_with(c.wire.session.clone(), rpc, rx);
    let send = c.cloud_draft_write(
        claim(&mut seq, &c.wire.session, 1, &lease),
        upload(remote(3, "cloud"), "local"),
    );
    let (result, ()) = tokio::join!(send, async {
        received.await.unwrap();
        tx.try_send(packet()).unwrap();
    });
    assert!(matches!(result, Err(Failure::Stale)));
    assert_eq!(c.wire.waiting(), 1);
    assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
}

#[tokio::test(start_paused = true)]
async fn dropping_explicit_lease_cancels_the_bounded_preflight_read() {
    let (a, mut events) = scoped_account();
    let mut c = active_read_fixture(&a, scripted(vec![])).await;
    let lease = Arc::new(());
    let mut seq = Sequence::default();
    let (started, waiting) = tokio::sync::oneshot::channel();
    c.wire = Wire::fixture_pending(c.wire.session.clone(), started);
    let read = c.cloud_draft_read(claim(&mut seq, &c.wire.session, 1, &lease));
    tokio::pin!(read);
    tokio::select! {
        _=&mut read=>panic!("pending read answered"),
        _=waiting=>(),
    }
    drop(lease);
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), read).await,
        Ok(Err(Failure::Stale))
    ));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn a_queued_draft_change_invalidates_an_unpublished_read_receipt() {
    let (a, mut events) = scoped_account();
    let mut c = active_read_fixture(&a, scripted(vec![])).await;
    let lease = Arc::new(());
    let mut seq = Sequence::default();
    let (tx, rx) = mpsc::channel(8);
    c.wire = Wire::fixture_with(
        c.wire.session.clone(),
        scripted(Vec::from(reads(3, "cloud"))),
        rx,
    );
    let receipt = c
        .cloud_draft_read(claim(&mut seq, &c.wire.session, 1, &lease))
        .await
        .unwrap();
    tx.try_send(packet()).unwrap();
    assert!(matches!(receipt.take(&c), Err(Failure::Stale)));
    assert_eq!(c.wire.waiting(), 1);
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn newer_serial_revokes_old_claims_and_receipts_even_with_an_old_ui_lease() {
    let (a, mut events) = scoped_account();
    let mut c = active_read_fixture(&a, scripted(vec![])).await;
    let lease = Arc::new(());
    let mut seq = Sequence::default();
    let obsolete = claim(&mut seq, &c.wire.session, 1, &lease);
    let next = claim(&mut seq, &c.wire.session, 2, &lease);
    assert!(matches!(
        c.cloud_draft_read(obsolete).await,
        Err(Failure::Stale)
    ));
    c.wire = Wire::fixture_active(
        c.wire.session.clone(),
        scripted(Vec::from(reads(3, "cloud"))),
    );
    let receipt = c.cloud_draft_read(next).await.unwrap();
    let _next = claim(&mut seq, &c.wire.session, 3, &lease);
    assert!(matches!(receipt.take(&c), Err(Failure::Stale)));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn old_owner_choice_or_read_receipt_never_crosses_same_scope_reauthorization() {
    for observed in ["identical cloud", ""] {
        let (a, mut events) = scoped_account();
        let lease = Arc::new(());
        let mut seq = Sequence::default();
        let mut c = active_read_fixture(&a, scripted(Vec::from(reads(3, observed)))).await;
        let (old_request, old_remote) = c
            .cloud_draft_read(claim(&mut seq, &c.wire.session, 1, &lease))
            .await
            .unwrap()
            .take(&c)
            .unwrap();
        assert_eq!(old_request.current.key.owner, OWNER);
        let choice = Inspection::new(old_request.current, body("private local"), old_remote)
            .unwrap()
            .keep_local(old_request.current, &body("private local"))
            .unwrap();
        let already_admitted = claim(&mut seq, &c.wire.session, 2, &lease);
        let calls = Rc::new(Cell::new(0));
        let seen = calls.clone();
        // Even if all new-owner responses match the old witness, there must
        // be no new GetFullUser/GetPeerDialogs or SaveDraft RPC.
        let rpc: Script = Box::new(move |bytes| {
            seen.set(seen.get() + 1);
            match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                USER => Ok(full()),
                DIALOG => Ok(dialog(3, observed)),
                SAVE => Ok(true.to_bytes()),
                _ => panic!("unexpected RPC"),
            }
        });
        c.wire.session.replace_owner(OTHER_OWNER);
        c.wire = Wire::fixture_active(c.wire.session.clone(), rpc);
        assert!(matches!(
            c.cloud_draft_write(already_admitted, choice).await,
            Err(Failure::Stale)
        ));
        assert_eq!(calls.get(), 0);
        let old_upload = upload(remote(3, observed), "private local");
        let other = Request {
            current: Current {
                key: Key {
                    owner: OTHER_OWNER,
                    ..current().key
                },
                ..current()
            },
            ..request(3)
        };
        // This is a separate sequence for the changed owner. The old choice
        // fails even if the request itself is correctly admitted for owner 17.
        let mut new_seq = Sequence::default();
        let new_claim = new_seq
            .issue(SCOPE, &c.wire.session, other, &Arc::downgrade(&lease))
            .unwrap();
        assert!(matches!(
            c.cloud_draft_write(new_claim, old_upload).await,
            Err(Failure::Stale)
        ));
        assert!(matches!(
            seq.issue(SCOPE, &c.wire.session, other, &Arc::downgrade(&lease)),
            Err(Failure::Stale)
        ));
        assert!(matches!(
            new_seq.issue(SCOPE, &c.wire.session, request(4), &Arc::downgrade(&lease)),
            Err(Failure::Stale)
        ));
        assert_eq!(calls.get(), 0);
        assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());

        // A receipt that was prepared before reauthorization is never exposed
        // afterwards, even when its lease remains alive and serial is current.
        c.wire.session.replace_owner(OWNER);
        c.wire = Wire::fixture_active(
            c.wire.session.clone(),
            scripted(Vec::from(reads(3, observed))),
        );
        let mut read_seq = Sequence::default();
        let receipt = c
            .cloud_draft_read(claim(&mut read_seq, &c.wire.session, 1, &lease))
            .await
            .unwrap();
        c.wire.session.replace_owner(OTHER_OWNER);
        assert!(matches!(receipt.take(&c), Err(Failure::Stale)));
        assert!(events.try_recv().is_err());

        // The sequence itself reads the actual session owner when issuing.
        // A conflict retires the earlier admitted proof even if the actor
        // unexpectedly restores its old identity afterwards.
        c.wire.session.replace_owner(OWNER);
        c.wire = Wire::fixture_active(
            c.wire.session.clone(),
            scripted(Vec::from(reads(3, observed))),
        );
        let mut read_seq = Sequence::default();
        let receipt = c
            .cloud_draft_read(claim(&mut read_seq, &c.wire.session, 1, &lease))
            .await
            .unwrap();
        c.wire.session.replace_owner(OTHER_OWNER);
        assert!(matches!(
            read_seq.issue(SCOPE, &c.wire.session, request(2), &Arc::downgrade(&lease)),
            Err(Failure::Stale)
        ));
        c.wire.session.replace_owner(OWNER);
        assert!(matches!(receipt.take(&c), Err(Failure::Stale)));
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn owner_change_during_each_read_boundary_prevents_save() {
    for moment in 1..=3 {
        let (a, mut events) = scoped_account();
        let mut c = active_read_fixture(&a, scripted(vec![])).await;
        let lease = Arc::new(());
        let mut seq = Sequence::default();
        let session = c.wire.session.clone();
        let calls = Rc::new(Cell::new(0));
        let seen = calls.clone();
        let rpc: Script = Box::new(move |bytes| {
            seen.set(seen.get() + 1);
            if seen.get() == moment {
                session.replace_owner(OTHER_OWNER);
            }
            match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                USER => Ok(full()),
                DIALOG => Ok(dialog(3, "same cloud")),
                _ => panic!("mutated after owner changed"),
            }
        });
        c.wire = Wire::fixture_active(c.wire.session.clone(), rpc);
        assert!(matches!(
            c.cloud_draft_write(
                claim(&mut seq, &c.wire.session, 1, &lease),
                upload(remote(3, "same cloud"), "private local")
            )
            .await,
            Err(Failure::Stale)
        ));
        assert_eq!(calls.get(), moment);
        assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
    }
}

fn inspect_command(serial: u64, lease: &Arc<()>) -> Command {
    Command::InspectCloudDraft {
        request: request(serial),
        ticket: Arc::downgrade(lease),
    }
}
fn save_command(serial: u64, lease: &Arc<()>) -> Command {
    Command::SaveCloudDraft {
        request: request(serial),
        ticket: Arc::downgrade(lease),
        upload: Some(upload(remote(3, "cloud"), "local")),
    }
}

fn read_event(events: &mut mpsc::Receiver<Event>, serial: u64) {
    match events.try_recv().unwrap() {
        Event::CloudDraftRead {
            request: asked,
            result: Ok(remote),
        } => {
            assert_eq!(asked, request(serial));
            assert_eq!(remote.text(), "cloud");
        }
        _ => panic!("missing scoped draft read"),
    }
}

#[tokio::test]
async fn registered_commands_read_then_write_once_and_reject_replayed_intent() {
    let (a, mut events) = scoped_account();
    let lease = Arc::new(());
    let mut steps = Vec::from(reads(3, "cloud"));
    steps.extend(reads(3, "cloud"));
    steps.push((SAVE, Ok(true.to_bytes())));
    let mut c = active_read_fixture(&a, scripted(vec![])).await;
    // No private read or write before an actual positive inspection.
    assert_eq!(
        c.command(save_command(1, &lease)).await,
        Err(Failure::Stale)
    );
    c.wire = Wire::fixture_active(c.wire.session.clone(), scripted(steps));
    c.command(inspect_command(2, &lease)).await.unwrap();
    read_event(&mut events, 2);
    c.command(save_command(3, &lease)).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::CloudDraftWritten {
        request: asked, result: Ok(Outcome::AcceptedNeedsReadback)
    }) if asked == request(3)));
    assert_eq!(
        c.command(save_command(4, &lease)).await,
        Err(Failure::Stale)
    );
    assert_eq!(
        c.command(inspect_command(2, &lease)).await,
        Err(Failure::Stale)
    );
    assert!(c.outbox.pending().is_empty() && events.try_recv().is_err());
}

#[tokio::test]
async fn registered_write_after_processed_draft_hint_cannot_dispatch_even_for_equal_bytes() {
    let (a, mut events) = scoped_account();
    let lease = Arc::new(());
    let mut c = active_read_fixture(&a, scripted(Vec::from(reads(3, "cloud")))).await;
    c.command(inspect_command(1, &lease)).await.unwrap();
    read_event(&mut events, 1);

    // Independent update to the same ordinary draft. Scope/owner and peer
    // are metadata only; even equal current cloud bytes cannot re-arm a choice.
    let mut update = t::UpdateDraftMessage {
        peer: t::PeerUser { user_id: 7 }.into(),
        top_msg_id: None,
        saved_peer_id: None,
        draft: raw_draft(3, "cloud"),
    };
    let incoming = |update: t::UpdateDraftMessage| {
        Input::Update(Box::new(UpdatesLike::Updates(e::Updates::UpdateShort(
            t::UpdateShort {
                update: update.into(),
                date: state().date,
            },
        ))))
    };
    c.process(incoming(update.clone())).await.unwrap();
    assert!(events.try_recv().is_err());
    update.peer = peer();
    c.process(incoming(update.clone())).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::CloudDraftHint(key)) if key == current().key));
    assert_eq!(
        c.command(save_command(2, &lease)).await,
        Err(Failure::Stale)
    );
    drop(lease);
    // Even after the lease is dropped, a Same status might still be visible.
    c.process(incoming(update)).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::CloudDraftHint(key)) if key == current().key));
    assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
}

#[tokio::test]
async fn registered_ack_after_event_backpressure_never_positively_crosses_owner_lease_or_queue() {
    for case in 0..3 {
        let (a, _) = scoped_account();
        let (tx, mut events) = mpsc::channel(1);
        let a = Account { events: tx, ..a };
        let mut c = active_read_fixture(&a, scripted(vec![])).await;
        let session = c.wire.session.clone();
        let (updates, receiver) = mpsc::channel(8);
        let (issued, seen) = tokio::sync::oneshot::channel();
        let issued = Cell::new(Some(issued));
        let writes = Rc::new(Cell::new(0));
        let counted = writes.clone();
        let mut steps = Vec::from(reads(3, "cloud"));
        steps.extend(reads(3, "cloud"));
        steps.push((SAVE, Ok(true.to_bytes())));
        let ordinary = scripted(steps);
        c.wire = Wire::fixture_with(
            session.clone(),
            Box::new(move |bytes| {
                let method = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                let response = ordinary(bytes);
                if method == SAVE {
                    counted.set(counted.get() + 1);
                    issued.take().unwrap().send(()).unwrap();
                }
                response
            }),
            receiver,
        );
        let mut lease = Some(Arc::new(()));
        c.command(inspect_command(1, lease.as_ref().unwrap()))
            .await
            .unwrap();
        read_event(&mut events, 1);
        a.events.try_send(Event::Auth(Auth::Authorized)).unwrap();
        let work = save_command(2, lease.as_ref().unwrap());
        let (result, ()) = tokio::join!(c.command(work), async {
            seen.await.unwrap();
            tokio::task::yield_now().await;
            match case {
                0 => session.replace_owner(OTHER_OWNER),
                1 => {
                    drop(lease.take());
                }
                _ => updates.try_send(packet()).unwrap(),
            }
            assert!(matches!(
                events.try_recv(),
                Ok(Event::Auth(Auth::Authorized))
            ));
        });
        result.unwrap();
        assert_eq!(writes.get(), 1);
        assert!(matches!(events.try_recv(), Ok(Event::CloudDraftWritten {
            request: asked, result: Ok(Outcome::Unconfirmed)
        }) if asked == request(2)));
        assert!(c.outbox.pending().is_empty() && events.try_recv().is_err());
        if case == 2 {
            assert_eq!(c.wire.waiting(), 1);
        }
    }
}

#[tokio::test]
async fn registered_real_transport_failure_keeps_exact_failed_scope_no_duplicate_or_replay() {
    for error in [Failure::Timeout, Failure::Revoked] {
        let (a, mut events) = scoped_account();
        let lease = Arc::new(());
        let mut steps = Vec::from(reads(3, "cloud"));
        steps.extend(reads(3, "cloud"));
        steps.push((SAVE, Err(RpcFailure::Other(error))));
        let mut c = active_read_fixture(&a, scripted(steps)).await;
        c.command(inspect_command(1, &lease)).await.unwrap();
        read_event(&mut events, 1);
        let work = save_command(2, &lease);
        let scope = work.failure_scope();
        assert_eq!(c.command(work).await, Err(error));
        assert!(events.try_recv().is_err());
        let event = scope.failed(error);
        assert!(
            matches!(&event, Event::CloudDraftWritten { request: asked, result: Err(failure) }
            if *asked == request(2) && *failure == error)
        );
        assert_eq!(event.failure(), Some(error));
        assert_eq!(
            c.command(save_command(3, &lease)).await,
            Err(Failure::Stale)
        );
        assert!(c.outbox.pending().is_empty() && events.try_recv().is_err());
    }
}

#[tokio::test]
async fn real_worker_pre_dispatch_owner_and_history_barriers_reject_obsolete_draft_action() {
    let (a, mut events) = scoped_account();
    let lease = Arc::new(());
    let mut c = active_read_fixture(&a, scripted(Vec::from(reads(3, "cloud")))).await;
    c.command(inspect_command(1, &lease)).await.unwrap();
    read_event(&mut events, 1);
    let work = save_command(2, &lease);
    let queued = disconnected(work);
    c.reads.reset(Some(current().key.peer)).unwrap();
    assert!(c.reads.stale(&queued));
    c.process(Input::Stale(queued.command.failure_scope()))
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::CloudDraftWritten {
        request: asked, result: Err(Failure::Stale)
    }) if asked == request(2)));
    c.wire.session.replace_owner(OTHER_OWNER);
    // Exhausted script: any read or write under the replacement is a failure.
    assert_eq!(
        c.command(save_command(3, &lease)).await,
        Err(Failure::Stale)
    );
    c.wire.session.replace_owner(OWNER);
    // Same-scope owner conflict remains quarantined.
    assert_eq!(
        c.command(inspect_command(4, &lease)).await,
        Err(Failure::Stale)
    );
    assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
}

#[tokio::test]
async fn definitive_read_and_write_receipt_fences_follow_shared_permission_lock() {
    use super::super::cloud_drafts::after_permission_for_test;

    for case in 0..3 {
        let (a, mut events) = scoped_account();
        let lease = Arc::new(());
        let mut seq = Sequence::default();
        let mut c = active_read_fixture(&a, scripted(vec![])).await;
        let session = c.wire.session.clone();
        let (tx, rx) = mpsc::channel(8);
        c.wire = Wire::fixture_with(session.clone(), scripted(Vec::from(reads(3, "cloud"))), rx);
        let receipt = c
            .cloud_draft_read(claim(&mut seq, &c.wire.session, 1, &lease))
            .await
            .unwrap();
        // Keep the other guards live in each case so every failure has
        // exactly the changed owner, order or lease as its reason.
        let _lease_keep = (case != 0).then(|| lease.clone());
        let _sender_keep = tx.clone();
        // Exactly the state changes that can happen while the real shared
        // exclusion lock waits. Positive publication must check afterwards.
        after_permission_for_test(move || match case {
            0 => drop(lease),
            1 => session.replace_owner(OTHER_OWNER),
            _ => tx.try_send(packet()).unwrap(),
        });
        assert!(matches!(receipt.take(&c), Err(Failure::Stale)));
        assert!(events.try_recv().is_err());
    }

    let (a, mut events) = scoped_account();
    let lease = Arc::new(());
    let mut seq = Sequence::default();
    let mut steps = Vec::from(reads(3, "cloud"));
    steps.push((SAVE, Ok(true.to_bytes())));
    let c = active_read_fixture(&a, scripted(steps)).await;
    let receipt = c
        .cloud_draft_write(
            claim(&mut seq, &c.wire.session, 1, &lease),
            upload(remote(3, "cloud"), "local"),
        )
        .await
        .unwrap();
    after_permission_for_test(move || drop(lease));
    assert_eq!(receipt.take(&c), Ok((request(1), Outcome::Unconfirmed)));
    assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
}

#[tokio::test]
async fn final_pre_dispatch_permission_boundary_does_not_send_after_revocation() {
    use super::super::cloud_drafts::after_permission_for_test;

    let (a, mut events) = scoped_account();
    let mut c = active_read_fixture(&a, scripted(vec![])).await;
    let lease = Arc::new(());
    let mut seq = Sequence::default();
    let (tx, rx) = mpsc::channel(8);
    let (last, received) = tokio::sync::oneshot::channel();
    let last = Cell::new(Some(last));
    let full_reads = Cell::new(0);
    let script: Script =
        Box::new(
            move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                USER => {
                    full_reads.set(full_reads.get() + 1);
                    if full_reads.get() == 2 {
                        last.take().unwrap().send(()).unwrap();
                    }
                    Ok(full())
                }
                DIALOG => Ok(dialog(3, "cloud")),
                _ => panic!("write passed revoked final permission fence"),
            },
        );
    c.wire = Wire::fixture_with(c.wire.session.clone(), script, rx);
    let work = c.cloud_draft_write(
        claim(&mut seq, &c.wire.session, 1, &lease),
        upload(remote(3, "cloud"), "local"),
    );
    let (result, ()) = tokio::join!(work, async {
        received.await.unwrap();
        after_permission_for_test(move || {
            // The final gate's acquired exclusion lock has just returned;
            // both new raw work and lost user intent defeat stale authority.
            tx.try_send(packet()).unwrap();
            drop(lease);
        });
    });
    assert!(matches!(result, Err(Failure::Stale)));
    assert_eq!(c.wire.waiting(), 1);
    assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
}

#[tokio::test]
async fn successful_short_difference_invalidates_published_draft_without_a_delay_warning() {
    let (a, mut events) = scoped_account();
    let lease = Arc::new(());
    let recovered = t::updates::Difference {
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: vec![
            t::UpdateDraftMessage {
                peer: peer(),
                top_msg_id: None,
                saved_peer_id: None,
                draft: raw_draft(4, "new private draft"),
            }
            .into(),
        ],
        users: vec![],
        chats: vec![],
        state: t::updates::State { date: 6, ..state() }.into(),
    };
    let mut steps = Vec::from(reads(3, "cloud"));
    steps.push((
        f::updates::GetDifference::CONSTRUCTOR_ID,
        Ok(e::updates::Difference::Difference(recovered).to_bytes()),
    ));
    let mut c = active_read_fixture(&a, scripted(steps)).await;
    c.command(inspect_command(1, &lease)).await.unwrap();
    read_event(&mut events, 1);

    // Normal short recovery: no delay dialog and no destructive history reset.
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::CloudDraftHint(key)) if key == current().key));
    assert!(events.try_recv().is_err());
    c.sync().await.unwrap();
    assert_eq!(c.auth, Auth::Authorized);
    assert!(!c.search_sync_uncertain());
    assert!(!c.recovery.warned);
    // The recovered body never crosses to the UI; there is no duplicate hint
    // and no new private read or write. The script is now exhausted.
    assert!(events.try_recv().is_err());
    assert_eq!(
        c.command(save_command(2, &lease)).await,
        Err(Failure::Stale)
    );
    assert!(c.outbox.pending().is_empty() && events.try_recv().is_err());
}

fn competing_call(mode: u8) -> Input {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .try_into()
        .unwrap();
    let raw = t::PhoneCallRequested {
        video: mode == 1,
        id: 77711,
        access_hash: 1901,
        date: if mode == 3 { now - 60 } else { now },
        admin_id: 6,
        participant_id: if mode == 4 { OTHER_OWNER } else { OWNER },
        g_a_hash: vec![7; 32],
        protocol: t::PhoneCallProtocol {
            udp_p2p: false,
            udp_reflector: true,
            min_layer: 65,
            max_layer: 92,
            library_versions: vec!["13.0.0".into()],
        }
        .into(),
    };
    Input::Update(Box::new(UpdatesLike::Updates(e::Updates::Updates(
        t::Updates {
            updates: vec![
                t::UpdatePhoneCall {
                    phone_call: raw.into(),
                }
                .into(),
            ],
            users: if mode == 2 {
                vec![]
            } else {
                vec![user(6, false)]
            },
            chats: vec![],
            date: now,
            seq: 0,
        },
    ))))
}

#[tokio::test]
async fn actionable_call_retires_cloud_draft_before_call_receipt_is_consumed() {
    let (a, mut events) = scoped_account();
    let lease = Arc::new(());
    let mut c = active_read_fixture(&a, scripted(Vec::from(reads(3, "cloud")))).await;
    c.command(inspect_command(1, &lease)).await.unwrap();
    read_event(&mut events, 1);
    c.process(competing_call(0)).await.unwrap();
    assert!(c.draft_call_competes(SCOPE, OWNER));
    // The UI has not consumed the call or metadata hint; both old write
    // and a new explicit read are denied before any scripted RPC.
    assert_eq!(
        c.command(save_command(2, &lease)).await,
        Err(Failure::Stale)
    );
    assert_eq!(
        c.command(inspect_command(3, &lease)).await,
        Err(Failure::Stale)
    );
    let mut retired = false;
    let mut offered = false;
    while let Ok(event) = events.try_recv() {
        match event {
            Event::CloudDraftHint(key) => {
                assert_eq!(key, current().key);
                assert!(!retired && !offered);
                retired = true;
            }
            Event::IncomingCall(Some(hint)) => {
                assert!(retired && !offered && hint.belongs_to(SCOPE, OWNER));
                offered = true;
            }
            Event::CloudDraftRead { .. } | Event::CloudDraftWritten { .. } => {
                panic!("unexpected receipt")
            }
            _ => (),
        }
    }
    assert!(retired && offered && c.outbox.pending().is_empty());
}

#[tokio::test]
async fn nonactionable_video_anonymous_expired_or_other_owner_does_not_retire_draft() {
    for mode in 1..=4 {
        let (a, mut events) = scoped_account();
        let lease = Arc::new(());
        let mut steps = Vec::from(reads(3, "cloud"));
        steps.extend(reads(3, "cloud"));
        steps.push((SAVE, Ok(true.to_bytes())));
        let mut c = active_read_fixture(&a, scripted(steps)).await;
        c.command(inspect_command(1, &lease)).await.unwrap();
        read_event(&mut events, 1);
        c.process(competing_call(mode)).await.unwrap();
        assert!(!c.draft_call_competes(SCOPE, OWNER), "mode {mode}");
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(event, Event::CloudDraftHint(_)), "mode {mode}");
        }
        c.command(save_command(2, &lease)).await.unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::CloudDraftWritten {
            request: asked, result: Ok(Outcome::AcceptedNeedsReadback)
        }) if asked == request(2)));
        assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
    }
}
