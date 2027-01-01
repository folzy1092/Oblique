//! Actual ordered worker with synthetic TL, no live account or network.
use super::*;
use crate::quote_reply_state::{Context, Request, guard::Guard};
use std::cell::Cell;

const USER: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;
const ROW: u32 = f::messages::GetMessages::CONSTRUCTOR_ID;
const SEND: u32 = f::messages::SendMessage::CONSTRUCTOR_ID;
const SCOPE: Scope = Scope {
    account: AccountId(2),
    generation: 1,
};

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
    let mut c = authorized_fixture(&a, rpc).await;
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
        let mut c = authorized_fixture(&a, scripted(script)).await;
        let lease = Arc::new(());
        assert_eq!(c.execute(quote(&row, &lease)).await, Err(error));
        assert!(events.try_recv().is_err());
        assert_eq!(c.auth, Auth::Authorized);
        assert!(c.outbox.pending().is_empty());
    }
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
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
    let mut c = authorized_fixture(&a, rpc).await;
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
            let mut c = authorized_fixture(&a, scripted(vec![])).await;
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
