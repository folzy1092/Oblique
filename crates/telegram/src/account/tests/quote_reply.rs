//! Actual ordered worker with synthetic TL, no live account or network.
use super::*;
use crate::quote_reply_state::{Context, Request, guard::Guard};
use crate::wire::ROOM;
use std::cell::Cell;

const USER: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;
const ROW: u32 = f::messages::GetMessages::CONSTRUCTOR_ID;
const SEND: u32 = f::messages::SendMessage::CONSTRUCTOR_ID;
const SCOPE: Scope = Scope {
    account: AccountId(2),
    generation: 1,
};

async fn live_fixture(account: &Account, rpc: Script) -> Connected<'_> {
    let mut c = authorized_fixture(account, scripted(vec![])).await;
    c.wire = Wire::fixture_active(c.wire.session.clone(), rpc);
    c
}

fn source() -> t::Message {
    let mut row = text(9);
    row.message = "😀 original secret".into();
    row
}
fn response(rows: Vec<e::Message>) -> Vec<u8> {
    e::messages::Messages::Messages(t::messages::Messages {
        messages: rows,
        chats: vec![],
        topics: vec![],
        users: vec![],
    })
    .to_bytes()
}
fn quote(row: &t::Message, lease: &Arc<()>) -> Command {
    let expected = chats::project(row.clone().into(), None).unwrap().unwrap();
    let context = Context {
        scope: SCOPE,
        peer: PeerId(6),
        row_revision: 1,
        admitted: true,
    };
    Command::SendQuote {
        scope: SCOPE,
        request: 8,
        peer: PeerId(6),
        text: "my reply".into(),
        quote: Request::new(context, &expected, 5..13).unwrap(),
        options: SendOptions::default(),
        draft: None,
        ticket: Arc::downgrade(lease),
    }
}
fn check_send(bytes: &[u8]) -> i64 {
    let send = f::messages::SendMessage::from_boxed_bytes(bytes).unwrap();
    assert!(matches!(send.peer,e::InputPeer::User(u) if u.user_id==6));
    assert_eq!(send.message, "my reply");
    assert!(!send.allow_paid_floodskip && send.allow_paid_stars.is_none());
    let Some(e::InputReplyTo::Message(reply)) = send.reply_to else {
        panic!("quote absent")
    };
    assert_eq!(
        (
            reply.reply_to_msg_id,
            reply.quote_offset,
            reply.quote_text.as_deref()
        ),
        (9, Some(3), Some("original"))
    );
    assert!(reply.reply_to_peer_id.is_none() && reply.quote_entities.is_none());
    send.random_id
}
fn acknowledged(random: i64) -> Vec<u8> {
    e::Updates::UpdateShort(t::UpdateShort {
        update: t::UpdateMessageId {
            random_id: random,
            id: 72,
        }
        .into(),
        date: 7,
    })
    .to_bytes()
}

#[tokio::test]
async fn explicit_quote_send_and_retry_preserve_random_id_without_raw_source_journal() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let row = source();
    let batch = response(vec![row.clone().into()]);
    let trace = std::rc::Rc::new(Cell::new(0));
    let observed = trace.clone();
    let steps = std::cell::RefCell::new(std::collections::VecDeque::from([
        USER, ROW, USER, SEND, USER, ROW, USER, SEND,
    ]));
    let rpc: Script = Box::new(move |bytes| {
        let kind = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        assert_eq!(
            kind,
            steps.borrow_mut().pop_front().expect("unexpected RPC")
        );
        match kind {
            USER => Ok(documents::full(false)),
            ROW => {
                let get = f::messages::GetMessages::from_boxed_bytes(&bytes).unwrap();
                assert!(matches!(get.id.as_slice(),[e::InputMessage::Id(id)] if id.id==9));
                Ok(batch.clone())
            }
            SEND => {
                let id = check_send(&bytes);
                if observed.get() == 0 {
                    observed.set(id);
                    Err(RpcFailure::Other(Failure::Timeout))
                } else {
                    assert_eq!(id, observed.get());
                    Ok(acknowledged(id))
                }
            }
            _ => panic!("unexpected RPC"),
        }
    });
    let mut c = live_fixture(&a, rpc).await;
    let lease = Arc::new(());
    assert_eq!(c.execute(quote(&row, &lease)).await, Err(Failure::Timeout));
    let Event::Pending {
        random_id,
        reply_to,
        text,
        ..
    } = events.try_recv().unwrap()
    else {
        panic!("pending receipt")
    };
    assert_eq!(reply_to, Some(MessageId(9)));
    assert_eq!(text, "my reply");
    assert_eq!(random_id, trace.get());
    let stored = vault.load(a.id, Record::Outbox).unwrap().unwrap();
    let json = std::str::from_utf8(&stored).unwrap();
    assert!(json.contains("quote_guard") && json.contains("my reply"));
    assert!(!json.contains("original") && !json.contains("secret"));
    // Reopen the durable journal, not merely the in-memory intent.
    c.outbox = Outbox::open(vault.clone(), a.id).unwrap();
    c.execute(Command::Retry(random_id)).await.unwrap();
    assert!(
        matches!(events.try_recv().unwrap(),Event::Sent{random_id:id,id:MessageId(72),..} if id==random_id)
    );
    assert!(c.outbox.lookup(random_id).is_none());
}

#[tokio::test]
async fn quote_rejects_malformed_closed_hidden_and_stale_before_staging() {
    let row = source();
    let mut hidden = row.clone();
    hidden.noforwards = true;
    for (script, error) in [
        (
            vec![(USER, Ok(documents::full(false))), (ROW, Ok(vec![1, 2]))],
            Failure::Unconfirmed,
        ),
        (vec![(USER, Ok(documents::full(true)))], Failure::Denied),
        (
            vec![
                (USER, Ok(documents::full(false))),
                (ROW, Ok(response(vec![hidden.clone().into()]))),
            ],
            Failure::Denied,
        ),
        (
            vec![
                (USER, Ok(documents::full(false))),
                (
                    ROW,
                    Ok(response(vec![row.clone().into(), row.clone().into()])),
                ),
            ],
            Failure::Unconfirmed,
        ),
        (
            vec![
                (USER, Ok(documents::full(false))),
                (ROW, Ok(response(vec![row.clone().into()]))),
                (USER, Ok(documents::full(true))),
            ],
            Failure::Denied,
        ),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = live_fixture(&a, scripted(script)).await;
        let lease = Arc::new(());
        assert_eq!(c.execute(quote(&row, &lease)).await, Err(error));
        assert!(events.try_recv().is_err());
        assert_eq!(c.auth, Auth::Authorized);
        assert!(c.outbox.pending().is_empty());
    }
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = live_fixture(&a, scripted(vec![])).await;
    let lease = Arc::new(());
    let command = quote(&row, &lease);
    drop(lease);
    assert_eq!(c.execute(command).await, Err(Failure::Stale));
    let lease = Arc::new(());
    c.recovery.missing_seq = true;
    assert_eq!(c.execute(quote(&row, &lease)).await, Err(Failure::Stale));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn changed_retry_keeps_own_pending_and_never_sends_plain_reply() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let row = source();
    let mut edited = row.clone();
    edited.message = "😀 modified secret".into();
    edited.edit_date = Some(124);
    let initial = response(vec![row.clone().into()]);
    let changed = response(vec![edited.into()]);
    let steps = std::cell::RefCell::new(std::collections::VecDeque::from([
        (USER, Ok(documents::full(false))),
        (ROW, Ok(initial)),
        (USER, Ok(documents::full(false))),
        (SEND, Err(RpcFailure::Other(Failure::Timeout))),
        (USER, Ok(documents::full(false))),
        (ROW, Ok(changed)),
        (USER, Ok(documents::full(false))),
    ]));
    let rpc: Script = Box::new(move |bytes| {
        let method = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        let (expected, result) = steps.borrow_mut().pop_front().expect("unexpected RPC");
        assert_eq!(method, expected);
        if method == SEND {
            check_send(&bytes);
        }
        result
    });
    let mut c = live_fixture(&a, rpc).await;
    let lease = Arc::new(());
    assert_eq!(c.execute(quote(&row, &lease)).await, Err(Failure::Timeout));
    let Event::Pending { random_id, .. } = events.try_recv().unwrap() else {
        panic!("pending")
    };
    assert_eq!(
        c.execute(Command::Retry(random_id)).await,
        Err(Failure::Changed)
    );
    assert!(c.outbox.lookup(random_id).is_some());
    assert!(events.try_recv().is_err());
}

/// In an account with groups there is always a packet on its way, mostly about
/// somebody else. The quote must go out all the same, with fresh rights.
#[tokio::test]
async fn a_packet_about_somebody_else_does_not_stop_a_quote() {
    let row = source();
    for retry in [false, true] {
        for (moment, nth) in [(USER, 1), (ROW, 1), (USER, 2)] {
            let (a, mut events) = account(Arc::new(TestVault::default()));
            let mut c = live_fixture(&a, scripted(vec![])).await;
            let (tx, updates) = mpsc::channel(8);
            let sent = std::rc::Rc::new(Cell::new(0));
            let (told, first) = (sent.clone(), Cell::new(retry));
            let met = Cell::new(0);
            let batch = response(vec![row.clone().into()]);
            let rpc: Script = Box::new(move |bytes| {
                let kind = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                if kind == moment && !first.get() {
                    met.set(met.get() + 1);
                    if met.get() == nth {
                        let status = t::UserStatusRecently { by_me: false }.into();
                        let user_id = 777;
                        let update = t::UpdateUserStatus { user_id, status }.into();
                        let date = state().date;
                        let packet = e::Updates::UpdateShort(t::UpdateShort { update, date });
                        tx.try_send(UpdatesLike::Updates(packet)).unwrap();
                    }
                }
                match kind {
                    USER => Ok(documents::full(false)),
                    ROW => Ok(batch.clone()),
                    SEND if first.replace(false) => Err(RpcFailure::Other(Failure::Timeout)),
                    SEND => {
                        told.set(told.get() + 1);
                        Ok(acknowledged(check_send(&bytes)))
                    }
                    _ => panic!("unexpected RPC"),
                }
            });
            c.wire = Wire::fixture_with(c.wire.session.clone(), rpc, updates);
            let lease = Arc::new(());
            let mut result = c.execute(quote(&row, &lease)).await;
            let Event::Pending { random_id, .. } = events.try_recv().unwrap() else {
                panic!("pending receipt")
            };
            if retry {
                assert_eq!(result, Err(Failure::Timeout));
                result = c.execute(Command::Retry(random_id)).await;
            }
            assert_eq!(result, Ok(()), "{moment:x} {nth} {retry}");
            assert_eq!(sent.get(), 1);
            assert_ne!(c.wire.waiting(), 0, "the packet waits for its turn");
        }
    }
}

fn deletion() -> e::Update {
    t::UpdateDeleteMessages {
        messages: vec![9],
        pts: 11,
        pts_count: 1,
    }
    .into()
}

fn packet(update: e::Update) -> UpdatesLike {
    UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort {
        update,
        date: state().date,
    }))
}

#[tokio::test]
async fn source_or_authority_update_during_last_read_cannot_stage_a_quote() {
    let row = source();
    let mut edit = row.clone();
    edit.message = "changed".into();
    edit.edit_date = Some(8);
    let edit = t::UpdateEditMessage {
        message: edit.into(),
        pts: 11,
        pts_count: 1,
    };
    let blocked = t::UpdatePeerBlocked {
        blocked: true,
        blocked_my_stories_from: false,
        peer_id: t::PeerUser { user_id: 6 }.into(),
    };
    for (incoming, reason) in [
        (packet(deletion()), Failure::Changed),
        (packet(edit.into()), Failure::Changed),
        (packet(blocked.into()), Failure::Denied),
        (UpdatesLike::ConnectionClosed, Failure::Stale),
        (UpdatesLike::Updates(e::Updates::TooLong), Failure::Stale),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = live_fixture(&a, scripted(vec![])).await;
        let (tx, updates) = mpsc::channel(8);
        let batch = response(vec![row.clone().into()]);
        let full_reads = Cell::new(0);
        let incoming = Cell::new(Some(incoming));
        let rpc: Script =
            Box::new(
                move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                    USER => {
                        full_reads.set(full_reads.get() + 1);
                        if full_reads.get() == 2 {
                            tx.try_send(incoming.take().unwrap()).unwrap();
                        }
                        Ok(documents::full(false))
                    }
                    ROW => Ok(batch.clone()),
                    _ => panic!("stale quote sent"),
                },
            );
        c.wire = Wire::fixture_with(c.wire.session.clone(), rpc, updates);
        let lease = Arc::new(());
        assert_eq!(c.execute(quote(&row, &lease)).await, Err(reason));
        assert!(events.try_recv().is_err());
        assert!(c.outbox.pending().is_empty());
        assert_eq!(c.wire.waiting(), 1);
    }
}

#[tokio::test]
async fn deletion_while_pending_receipt_waits_keeps_intent_and_never_dispatches() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let permit = a
        .events
        .reserve_many(a.events.max_capacity())
        .await
        .unwrap();
    let row = source();
    let script = scripted(vec![
        (USER, Ok(documents::full(false))),
        (ROW, Ok(response(vec![row.clone().into()]))),
        (USER, Ok(documents::full(false))),
        // Only a new explicit retry is allowed to perform this fresh lookup.
        (USER, Ok(documents::full(false))),
        (ROW, Ok(response(vec![]))),
    ]);
    let mut c = live_fixture(&a, scripted(vec![])).await;
    let (tx, updates) = mpsc::channel(8);
    c.wire = Wire::fixture_with(c.wire.session.clone(), script, updates);
    let lease = Arc::new(());
    let id = {
        let send = c.execute(quote(&row, &lease));
        tokio::pin!(send);
        tokio::select! {
            biased;
            result = &mut send => panic!("pending receipt did not wait: {result:?}"),
            () = std::future::ready(()) => (),
        }
        let stored = Outbox::open(vault.clone(), a.id).unwrap();
        let pending = stored.pending();
        assert_eq!(
            pending.len(),
            1,
            "staged before the receipt became available"
        );
        tx.try_send(packet(deletion())).unwrap();
        drop(permit);
        assert_eq!(send.await, Err(Failure::Changed));
        let Event::Pending { random_id, .. } = events.try_recv().unwrap() else {
            panic!("pending")
        };
        random_id
    };
    assert!(events.try_recv().is_err() && c.outbox.lookup(id).is_some());
    // An unprocessed deletion cannot be jumped even by another Retry.
    assert_eq!(c.execute(Command::Retry(id)).await, Err(Failure::Changed));
    let deletion = c.wire.next().await.unwrap();
    c.process(Input::Update(Box::new(deletion))).await.unwrap();
    assert!(c.outbox.lookup(id).is_some());
    assert_eq!(
        c.execute(Command::Retry(id)).await,
        Err(Failure::Unconfirmed)
    );
    assert!(c.outbox.lookup(id).is_some());
}

#[tokio::test]
async fn retry_fenced_after_exact_read_preserves_the_original_intent() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let row = source();
    let mut c = live_fixture(&a, scripted(vec![])).await;
    let (tx, updates) = mpsc::channel(8);
    let read = Cell::new(0);
    let batch = response(vec![row.clone().into()]);
    let sends = std::rc::Rc::new(Cell::new(0));
    let dispatched = sends.clone();
    let rpc: Script =
        Box::new(
            move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                USER => {
                    read.set(read.get() + 1);
                    if read.get() == 4 {
                        tx.try_send(packet(deletion())).unwrap();
                    }
                    Ok(documents::full(false))
                }
                ROW => Ok(batch.clone()),
                SEND => {
                    check_send(&bytes);
                    dispatched.set(dispatched.get() + 1);
                    Err(RpcFailure::Other(Failure::Timeout))
                }
                _ => panic!("unexpected RPC"),
            },
        );
    c.wire = Wire::fixture_with(c.wire.session.clone(), rpc, updates);
    let lease = Arc::new(());
    assert_eq!(c.execute(quote(&row, &lease)).await, Err(Failure::Timeout));
    let Event::Pending { random_id, .. } = events.try_recv().unwrap() else {
        panic!("pending")
    };
    assert_eq!(
        c.execute(Command::Retry(random_id)).await,
        Err(Failure::Changed)
    );
    assert_eq!(
        sends.get(),
        1,
        "only the initial ambiguous send reached transport"
    );
    assert!(events.try_recv().is_err() && c.outbox.lookup(random_id).is_some());
}

fn status(user_id: i64) -> UpdatesLike {
    packet(
        t::UpdateUserStatus {
            user_id,
            status: t::UserStatusRecently { by_me: false }.into(),
        }
        .into(),
    )
}

fn inspect(up: &UpdatesLike) -> Result<(), Failure> {
    crate::quote_reply_state::submit::queued(up, PeerId(6), MessageId(9))
}

async fn take_status(wire: &mut Wire, expected: i64) {
    let UpdatesLike::Updates(e::Updates::UpdateShort(short)) = wire.next().await.unwrap() else {
        panic!("expected presence before later packets")
    };
    assert!(matches!(short.update, e::Update::UserStatus(u) if u.user_id == expected));
}

#[tokio::test]
async fn inspected_packets_retain_fifo_and_backpressure_is_bounded() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = live_fixture(&a, scripted(vec![])).await;
    let (tx, rx) = mpsc::channel(32);
    c.wire = Wire::fixture_with(c.wire.session.clone(), scripted(vec![]), rx);
    for n in 1..=16 {
        tx.try_send(status(n)).unwrap();
    }
    assert_eq!(c.wire.check_waiting(inspect), Ok(()));
    tx.try_send(status(17)).unwrap();
    tx.try_send(packet(deletion())).unwrap();
    assert_eq!(c.wire.check_waiting(inspect), Err(Failure::Stale));
    assert_eq!(c.wire.waiting(), 18);
    for n in 1..=17 {
        take_status(&mut c.wire, n).await;
    }
    assert_eq!(c.wire.check_waiting(inspect), Err(Failure::Changed));
    assert_eq!(c.wire.waiting(), 1);
    assert!(matches!(
        c.wire.next().await.unwrap(),
        UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort {
            update: e::Update::DeleteMessages(_),
            ..
        }))
    ));
    assert_eq!(c.wire.waiting(), 0);
    tx.try_send(status(18)).unwrap();
    assert_eq!(c.wire.check_waiting(inspect), Ok(()));
    drop(tx);
    assert_eq!(c.wire.check_waiting(inspect), Err(Failure::Stale));
    take_status(&mut c.wire, 18).await;
}

#[tokio::test]
async fn already_inspected_presence_cannot_hide_or_shift_a_receiver_overflow() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = live_fixture(&a, scripted(vec![])).await;
    let (tx, rx) = mpsc::channel(ROOM);
    c.wire = Wire::fixture_with(c.wire.session.clone(), scripted(vec![]), rx);
    tx.try_send(status(1)).unwrap();
    assert_eq!(c.wire.check_waiting(inspect), Ok(()));
    let end = ROOM as i64 + 1;
    for n in 2..=end {
        tx.try_send(status(n)).unwrap();
    }
    assert!(tx.try_send(status(end + 1)).is_err());
    assert_eq!(c.wire.check_waiting(inspect), Err(Failure::Stale));
    take_status(&mut c.wire, 1).await;
    take_status(&mut c.wire, 2).await;
    tx.try_send(status(end + 2)).unwrap();
    for n in 3..=end {
        take_status(&mut c.wire, n).await;
    }
    assert_eq!(c.wire.check_waiting(inspect), Err(Failure::Stale));
    assert!(matches!(
        c.wire.next().await.unwrap(),
        UpdatesLike::ConnectionClosed
    ));
    take_status(&mut c.wire, end + 2).await;
    assert_eq!(c.wire.waiting(), 0);
}

#[tokio::test]
async fn separate_lane_session_refusal_waits_for_actor_recovery_not_quote_dispatch() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = live_fixture(&a, scripted(vec![])).await;
    let (tx, rx) = mpsc::channel(8);
    let rpc = scripted(vec![(
        f::updates::GetState::CONSTRUCTOR_ID,
        Err(RpcFailure::Other(Failure::Revoked)),
    )]);
    c.wire = Wire::fixture_with(c.wire.session.clone(), rpc, rx);
    tx.try_send(status(7)).unwrap();
    assert_eq!(c.wire.check_waiting(inspect), Ok(()));
    let lane = c.wire.courier();
    assert!(matches!(
        lane.ask(&f::updates::GetState {}).await,
        Err(RpcFailure::Other(Failure::Revoked))
    ));
    let lease = Arc::new(());
    assert_eq!(
        c.execute(quote(&source(), &lease)).await,
        Err(Failure::Stale)
    );
    assert!(c.outbox.pending().is_empty());
    take_status(&mut c.wire, 7).await;
    assert!(matches!(
        c.wire.next().await.unwrap(),
        UpdatesLike::ConnectionClosed
    ));
}

#[tokio::test]
async fn search_transport_doubt_fences_quotes_until_the_actor_handles_it() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = live_fixture(&a, scripted(vec![])).await;
    let (tx, rx) = mpsc::channel(8);
    c.wire = Wire::fixture_with(c.wire.session.clone(), scripted(vec![]), rx);
    tx.try_send(status(7)).unwrap();
    assert_eq!(c.wire.check_waiting(inspect), Ok(()));
    c.wire.doubt();
    assert_eq!(
        c.execute(quote(&source(), &Arc::new(()))).await,
        Err(Failure::Stale)
    );
    assert!(c.outbox.pending().is_empty());
    take_status(&mut c.wire, 7).await;
    assert_eq!(c.wire.check_waiting(inspect), Err(Failure::Stale));
    assert!(matches!(
        c.wire.next().await.unwrap(),
        UpdatesLike::ConnectionClosed
    ));
    assert_eq!(c.wire.check_waiting(inspect), Ok(()));
}

/// The journal knows texts with a quote and forwards, never both in one.
#[test]
fn a_forward_with_a_quote_is_no_journal_of_ours() {
    let (vault, id) = (Arc::new(TestVault::default()), AccountId(2));
    let mut outbox = Outbox::open(vault.clone(), id).unwrap();
    outbox.bind(Some(5)).unwrap();
    let guard = Guard::new(PeerId(6), &source(), 3, 8).unwrap();
    let options = SendOptions::default();
    outbox
        .stage_quote(
            PeerId(6),
            "my reply".into(),
            MessageId(9),
            guard,
            options,
            None,
        )
        .unwrap();
    let stored = vault.load(id, Record::Outbox).unwrap().unwrap();
    let mut journal: serde_json::Value = serde_json::from_slice(&stored).unwrap();
    let opens = |journal: &serde_json::Value| {
        vault
            .commit(id, Record::Outbox, journal.to_string().as_bytes())
            .unwrap();
        Outbox::open(vault.clone(), id).is_ok()
    };
    assert!(opens(&journal));
    let item = journal["pending"][0].as_object_mut().unwrap();
    item["text"] = "".into();
    let guard = item.remove("quote_guard").unwrap();
    let rows = [serde_json::json!({"id": 1, "random_id": 2, "mark": 3})];
    let forward = serde_json::json!({"source": 7, "hide": "Nothing", "rows": rows});
    item.insert("forward".into(), forward);
    assert!(opens(&journal));
    journal["pending"][0]["quote_guard"] = guard;
    assert!(!opens(&journal));
}
