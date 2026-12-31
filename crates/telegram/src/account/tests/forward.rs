// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::ForwardOutcome;
use std::cell::Cell;

const USER: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;
const ROWS: u32 = f::messages::GetMessages::CONSTRUCTOR_ID;
const FORWARD: u32 = f::messages::ForwardMessages::CONSTRUCTOR_ID;

fn command(ticket: &Arc<()>, destination: i64) -> Command {
    Command::Forward {
        request: 91,
        source: chats::project(text(11).into(), None).unwrap().unwrap(),
        destination: PeerId(destination),
        silent: true,
        ticket: Arc::downgrade(ticket),
    }
}

pub(super) fn destination(change: impl FnOnce(&mut t::UserFull)) -> Vec<u8> {
    let e::users::UserFull::Full(mut full) =
        e::users::UserFull::from_bytes(&documents::full(false)).unwrap();
    let e::UserFull::Full(info) = &mut full.full_user;
    info.id = 7;
    change(info);
    full.users = vec![user(7, false)];
    e::users::UserFull::Full(full).to_bytes()
}

pub(super) async fn live(a: &Account, rpc: Script) -> Connected<'_> {
    let c = authorized_fixture(a, rpc).await;
    c.wire
        .session
        .cache_peers(vec![PeerInfo::from(user(7, false))])
        .await
        .unwrap();
    c
}

/// The checks before the write.
fn checks() -> Vec<(u32, Result<Vec<u8>, RpcFailure>)> {
    vec![
        (USER, Ok(destination(|_| {}))),
        (USER, Ok(documents::full(false))),
        (ROWS, Ok(shot::batch(vec![text(11)]))),
    ]
}

/// The checks succeed, and then this is the answer to the only write.
fn written(answer: impl Fn(i64) -> Result<Vec<u8>, RpcFailure> + 'static) -> Script {
    let reads = scripted(checks());
    let sent = Cell::new(false);
    Box::new(move |bytes| {
        if u32::from_le_bytes(bytes[..4].try_into().unwrap()) != FORWARD {
            return reads(bytes);
        }
        assert!(!sent.replace(true));
        let f = f::messages::ForwardMessages::from_boxed_bytes(&bytes).unwrap();
        answer(f.random_id[0])
    })
}

fn receipts(ids: &[(i64, i32)]) -> Vec<u8> {
    let receipt = |&(random_id, id)| t::UpdateMessageId { random_id, id }.into();
    e::Updates::Updates(t::Updates {
        updates: ids.iter().map(receipt).collect(),
        users: vec![],
        chats: vec![],
        date: 125,
        seq: 0,
    })
    .to_bytes()
}

fn outcome(events: &mut mpsc::Receiver<Event>) -> ForwardOutcome {
    match events.try_recv() {
        Ok(Event::Forwarded {
            request: 91,
            outcome,
        }) => outcome,
        _ => panic!("no outcome"),
    }
}

#[tokio::test]
async fn forward_rechecks_both_peers_and_exact_row_then_requires_its_own_receipt() {
    for expected in [Ok(()), Err(Failure::Unconfirmed), Err(Failure::Timeout)] {
        let told = match expected {
            Ok(()) => ForwardOutcome::Sent,
            Err(_) => ForwardOutcome::Unknown,
        };
        let vault = Arc::new(TestVault::default());
        let (a, mut events) = account(vault.clone());
        let sent = Rc::new(Cell::new(false));
        let trace = sent.clone();
        let reads = scripted(checks());
        let rpc = Box::new(move |bytes: Vec<u8>| {
            if u32::from_le_bytes(bytes[..4].try_into().unwrap()) != FORWARD {
                return reads(bytes);
            }
            assert!(!trace.replace(true));
            let f = f::messages::ForwardMessages::from_boxed_bytes(&bytes).unwrap();
            assert!(matches!(f.from_peer, e::InputPeer::User(u) if u.user_id == 6));
            assert!(matches!(f.to_peer, e::InputPeer::User(u) if u.user_id == 7));
            assert_eq!(f.id, [11]);
            assert!(f.silent && !f.drop_author && !f.background && !f.from_ephemeral);
            assert!(f.allow_paid_stars.is_none() && !f.allow_paid_floodskip);
            assert!(f.send_as.is_none() && f.reply_to.is_none() && f.schedule_date.is_none());
            let [random_id] = f.random_id.as_slice() else {
                panic!("one message only")
            };
            assert_ne!(*random_id, 0);
            let random_id = match expected {
                Err(Failure::Timeout) => return Err(RpcFailure::Other(Failure::Timeout)),
                Err(_) => 0,
                Ok(()) => *random_id,
            };
            Ok(e::Updates::UpdateShort(t::UpdateShort {
                update: t::UpdateMessageId { random_id, id: 33 }.into(),
                date: 125,
            })
            .to_bytes())
        });
        let mut c = live(&a, rpc).await;
        let ticket = Arc::new(());
        assert_eq!(c.command(command(&ticket, 7)).await, expected);
        assert_eq!(outcome(&mut events), told);
        assert!(sent.get());
        assert!(events.try_recv().is_err());
        assert!(vault.load(a.id, Record::Outbox).unwrap().is_none());
    }
}

#[tokio::test]
async fn forward_rejects_restricted_users_paid_chats_unreviewed_quotes_and_changed_text() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let ticket = Arc::new(());
    for bytes in [
        destination(|u| u.blocked = true),
        destination(|u| u.noforwards_peer_enabled = true),
        destination(|u| u.send_paid_messages_stars = Some(2)),
        destination(|u| u.ttl_period = Some(10)),
        documents::full(false), // different user
    ] {
        let mut c = live(&a, scripted(vec![(USER, Ok(bytes))])).await;
        assert_eq!(c.command(command(&ticket, 7)).await, Err(Failure::Denied));
    }
    let mut c = live(
        &a,
        scripted(vec![
            (USER, Ok(destination(|_| {}))),
            (USER, Ok(documents::full(true))),
        ]),
    )
    .await;
    assert_eq!(c.command(command(&ticket, 7)).await, Err(Failure::Denied));
    drop(c);
    for failure in [Failure::Changed, Failure::Denied] {
        let mut row = text(11);
        if failure == Failure::Denied {
            row.reply_to = Some(t::MessageReplyHeader::from_bytes(&[0; 4]).unwrap().into());
        } else {
            row.message.push('!');
        }
        let mut c = live(
            &a,
            scripted(vec![
                (USER, Ok(destination(|_| {}))),
                (USER, Ok(documents::full(false))),
                (ROWS, Ok(shot::batch(vec![row]))),
            ]),
        )
        .await;
        assert_eq!(c.command(command(&ticket, 7)).await, Err(failure));
    }
}

#[tokio::test]
async fn forward_stops_before_writing_on_cancel_and_scopes_stale_failures() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let ticket = Arc::new(());
    let mut c = live(&a, scripted(vec![])).await;
    for to in [0, -4, 6] {
        assert_eq!(c.command(command(&ticket, to)).await, Err(Failure::Input));
    }
    assert_eq!(c.command(command(&ticket, 5)).await, Err(Failure::Denied));
    let cancelled = command(&Arc::new(()), 7);
    assert_eq!(c.command(cancelled).await, Err(Failure::Stale));
    for error in [Failure::Denied, Failure::Stale] {
        assert_eq!(outcome(&mut events), ForwardOutcome::NotSent(error));
    }
    c.process(Input::Stale(command(&ticket, 7).failure_scope()))
        .await
        .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Forwarded {
            request: 91,
            outcome: ForwardOutcome::NotSent(Failure::Stale)
        })
    ));
    drop(c);
    let cmd = command(&ticket, 7);
    let pending = RefCell::new(Some(ticket));
    let reads = scripted(checks());
    let mut c = live(
        &a,
        Box::new(move |bytes| {
            if u32::from_le_bytes(bytes[..4].try_into().unwrap()) == ROWS {
                pending.borrow_mut().take();
            }
            reads(bytes)
        }),
    )
    .await;
    assert_eq!(c.command(cmd).await, Err(Failure::Stale));
    let stale = ForwardOutcome::NotSent(Failure::Stale);
    assert_eq!(outcome(&mut events), stale);
    assert!(events.try_recv().is_err());
}

#[tokio::test(start_paused = true)]
async fn slow_checks_stop_before_the_message_and_keep_the_connection() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let answer = |call: Vec<u8>| match u32::from_le_bytes(call[..4].try_into().unwrap()) {
        USER => {
            let get = f::users::GetFullUser::from_boxed_bytes(&call).unwrap();
            let source = matches!(get.id, e::InputUser::User(u) if u.user_id == 6);
            Ok(if source {
                documents::full(false)
            } else {
                destination(|_| ())
            })
        }
        ROWS => Ok(shot::batch(vec![text(11)])),
        _ => panic!("the message left"),
    };
    let mut c = live(&a, Box::new(answer)).await;
    let consent = Arc::new(());
    c.wire.delay = Duration::from_secs(5);
    assert_eq!(c.command(command(&consent, 7)).await, Err(Failure::Slow));
    let slow = ForwardOutcome::NotSent(Failure::Slow);
    assert_eq!(outcome(&mut events), slow);
}

#[tokio::test]
async fn whatever_fails_before_the_write_is_reported_as_not_sent() {
    use Failure::*;
    let ticket = Arc::new(());
    for at in 0..3 {
        for error in [Timeout, Offline, Server, Revoked, FloodWait(30), Denied] {
            let (a, mut events) = account(Arc::new(TestVault::default()));
            let mut script = checks();
            script.truncate(at + 1);
            script[at].1 = Err(RpcFailure::Other(error));
            let mut c = live(&a, scripted(script)).await;
            // The loop needs the original error to store a wait and to end a
            // lost connection.
            assert_eq!(c.command(command(&ticket, 7)).await, Err(error));
            assert_eq!(outcome(&mut events), ForwardOutcome::NotSent(error));
            if error == FloodWait(30) {
                // A method, not this chat.
                let method = [USER, USER, ROWS][at];
                assert_eq!(c.wire.limits.check(method, None), Err(error));
            }
        }
    }
}

#[tokio::test]
async fn an_answer_to_the_write_is_a_receipt_a_refusal_or_unknown() {
    use crate::ForwardRefusal::{Other, Protected, Wait};
    use Failure::*;
    use ForwardOutcome::{Refused, Sent, Unknown};
    type Answer = fn(i64) -> Result<Vec<u8>, RpcFailure>;
    let cases: [(Answer, ForwardOutcome, Result<(), Failure>); 15] = [
        (|id| Ok(receipts(&[(id, 33)])), Sent, Ok(())),
        (|id| Ok(receipts(&[(id ^ 1, 32), (id, 33)])), Sent, Ok(())),
        // A flag of a later layer beside the receipt.
        (
            |id| {
                let mut news = text(33);
                news.message = "a later flag".into();
                let e::Updates::Updates(mut answer) =
                    e::Updates::from_bytes(&receipts(&[(id, 33)])).unwrap()
                else {
                    panic!()
                };
                answer.updates.push(
                    t::UpdateNewMessage {
                        message: news.clone().into(),
                        pts: 11,
                        pts_count: 1,
                    }
                    .into(),
                );
                let mut body = e::Updates::Updates(answer).to_bytes();
                let news = e::Message::Message(news).to_bytes();
                let at = body.windows(news.len()).position(|part| part == news);
                body[at.unwrap() + 11] |= 0x40;
                Ok(body)
            },
            Sent,
            Ok(()),
        ),
        (|_| Ok(receipts(&[])), Unknown, Err(Unconfirmed)),
        (|id| Ok(receipts(&[(id, 0)])), Unknown, Err(Unconfirmed)),
        (
            |id| Ok(receipts(&[(id, 33), (id, 34)])),
            Unknown,
            Err(Unconfirmed),
        ),
        (|_| Ok(vec![1, 2, 3, 4]), Unknown, Err(Protocol)),
        (|_| Err(RpcFailure::Other(Offline)), Unknown, Err(Offline)),
        (|_| Err(RpcFailure::Other(Server)), Unknown, Err(Server)),
        (|_| Err(RpcFailure::Other(Revoked)), Unknown, Err(Revoked)),
        // Telegram has already seen this random id.
        (
            |_| Err(RpcFailure::Other(Unconfirmed)),
            Unknown,
            Err(Unconfirmed),
        ),
        (
            |_| Err(RpcFailure::Other(Denied)),
            Refused(Other),
            Err(Denied),
        ),
        (
            |_| Err(RpcFailure::Forward(Protected)),
            Refused(Protected),
            Err(Denied),
        ),
        (
            |_| Err(RpcFailure::Other(FloodWait(30))),
            Refused(Wait(30)),
            Err(FloodWait(30)),
        ),
        (
            |_| Err(RpcFailure::SlowMode(30)),
            Refused(Wait(30)),
            Err(FloodWait(30)),
        ),
    ];
    let ticket = Arc::new(());
    for (case, (answer, expected, result)) in cases.into_iter().enumerate() {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, written(answer)).await;
        let given = c.command(command(&ticket, 7)).await;
        assert_eq!((given, outcome(&mut events)), (result, expected), "{case}");
        assert!(events.try_recv().is_err());
        if let Err(FloodWait(_)) = result {
            let waits = |peer| c.wire.limits.check(FORWARD, Some(PeerId(peer))).is_err();
            // The slow mode is a matter of one chat.
            assert_eq!((waits(7), waits(8)), (true, case == 13));
        }
    }
}

/// The window hears the outcome before the connection ends, and then the error
/// of the command once more.
#[tokio::test(start_paused = true)]
async fn the_outcome_comes_before_the_end_of_the_connection() {
    for write in [false, true] {
        let (actor, mut events) = account(Arc::new(TestVault::default()));
        // The next connection needs the way to both people.
        let before = live(&actor, scripted(vec![])).await;
        let session = &before.wire.session;
        session.publish(actor.vault.as_ref(), 5).unwrap();
        drop(before);
        let (commands, incoming) = mpsc::channel(8);
        let worker = actor.run_with_transport(incoming, move |session, _, _| {
            let mut script = checks();
            if !write {
                script.pop();
            }
            script.push((
                if write { FORWARD } else { ROWS },
                Err(RpcFailure::Other(Failure::Offline)),
            ));
            let reads = scripted(script);
            Wire::fixture_active(
                session,
                Box::new(
                    move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                        f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                        f::updates::GetDifference::CONSTRUCTOR_ID => {
                            let empty = t::updates::DifferenceEmpty { date: 6, seq: 3 };
                            Ok(e::updates::Difference::Empty(empty).to_bytes())
                        }
                        _ => reads(bytes),
                    },
                ),
            )
        });
        let ticket = Arc::new(());
        let window = async {
            let submit = |observed, command| {
                commands.send(Dispatch {
                    observed,
                    history_seen: 0,
                    command,
                })
            };
            submit(0, Command::Resume).await.unwrap();
            while !matches!(events.recv().await, Some(Event::Auth(Auth::Authorized))) {}
            submit(1, command(&ticket, 7)).await.unwrap();
            let mut told = vec![];
            while told.len() < 3 {
                match events.recv().await.unwrap() {
                    Event::Forwarded { outcome, .. } => told.push(Some(outcome)),
                    Event::Repairing => told.push(None),
                    Event::Auth(_) | Event::Failed(_) => panic!("the break is repaired"),
                    _ => (),
                }
            }
            told
        };
        let told = tokio::select! {
            biased;
            told = window => told,
            () = tokio::time::sleep(Duration::from_secs(3600)) => panic!("nothing happens"),
            result = worker => panic!("the worker ended: {result:?}"),
        };
        let failed = ForwardOutcome::NotSent(Failure::Offline);
        let first = if write {
            ForwardOutcome::Unknown
        } else {
            failed
        };
        assert_eq!(told, [Some(first), None, Some(failed)]);
    }
}
