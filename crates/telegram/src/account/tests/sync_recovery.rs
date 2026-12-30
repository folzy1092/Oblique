// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

use tokio::time::timeout;

const DIFFERENCE: u32 = f::updates::GetDifference::CONSTRUCTOR_ID;
const CHANNEL: u32 = f::updates::GetChannelDifference::CONSTRUCTOR_ID;
const SEND: u32 = f::messages::SendMessage::CONSTRUCTOR_ID;

fn empty() -> Vec<u8> {
    e::updates::Difference::Empty(t::updates::DifferenceEmpty { date: 6, seq: 3 }).to_bytes()
}

fn limited(seconds: u32) -> RpcFailure {
    RpcFailure::Other(Failure::FloodWait(seconds))
}

fn send(peer: i64) -> Command {
    Command::Send {
        request: 1,
        peer: PeerId(peer),
        text: "synthetic".into(),
        reply_to: None,
        options: SendOptions::default(),
        draft: None,
    }
}

#[tokio::test]
async fn one_history_rpc_failure_keeps_the_other_chat_on_the_same_connection() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(4);
    let mut opened = false;
    let worker = a.run_with_transport(commands, move |session, _, _| {
        assert!(
            !std::mem::replace(&mut opened, true),
            "unexpected reconnect"
        );
        Wire::fixture_active(
            session,
            Box::new(
                |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                    f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                    DIFFERENCE => Ok(empty()),
                    f::messages::GetHistory::CONSTRUCTOR_ID => {
                        let query = f::messages::GetHistory::from_boxed_bytes(&bytes).unwrap();
                        if matches!(query.peer, e::InputPeer::User(ref u) if u.user_id == 6) {
                            Ok(e::messages::Messages::Messages(t::messages::Messages {
                                messages: vec![text(33).into()],
                                chats: vec![],
                                topics: vec![],
                                users: vec![user(6, false)],
                            })
                            .to_bytes())
                        } else {
                            Err(RpcFailure::Other(Failure::Server))
                        }
                    }
                    _ => panic!("unexpected RPC"),
                },
            ),
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        for auth in [Auth::Offline, Auth::Authorized] {
            assert!(matches!(events.recv().await, Some(Event::Auth(actual)) if actual == auth));
        }
        for (request, id) in [(31, 5), (32, 6)] {
            tx.send(Dispatch {
                observed: 1,
                history_seen: 0,
                command: Command::History {
                    peer: PeerId(id),
                    request,
                    before: None,
                },
            })
            .await
            .unwrap();
        }
        assert!(matches!(
            events.recv().await,
            Some(Event::HistoryFailed {
                peer: PeerId(5),
                request: 31,
                error: Failure::Server,
            })
        ));
        assert!(matches!(events.recv().await, Some(Event::History {
            peer: PeerId(6), request: 32, messages, ..
        }) if messages.len() == 1 && messages[0].id == MessageId(33)));
        assert!(events.try_recv().is_err());
    };
    tokio::select! {
        result = worker => panic!("actor stopped early: {result:?}"),
        result = timeout(Duration::from_secs(5), ui) => result.unwrap(),
    }
}

#[tokio::test]
async fn idle_actor_catches_up_after_restore_and_each_gap_notice() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(4);
    let (socket, updates) = mpsc::channel(4);
    let mut updates = Some(updates);
    let (sent, mut replies) = mpsc::channel(4);
    let worker = a.run_with_transport(commands, move |session, _, _| {
        let sent = sent.clone();
        Wire::fixture_with(
            session,
            Box::new(
                move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                    f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                    DIFFERENCE => {
                        sent.try_send(()).unwrap();
                        Ok(empty())
                    }
                    SEND => Err(RpcFailure::SlowMode(300)),
                    _ => panic!("unexpected RPC"),
                },
            ),
            updates.take().unwrap(),
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        assert!(matches!(
            events.recv().await,
            Some(Event::Auth(Auth::Offline))
        ));
        assert!(matches!(
            events.recv().await,
            Some(Event::Auth(Auth::Authorized))
        ));
        for notice in [
            None,
            Some(UpdatesLike::ConnectionClosed),
            Some(UpdatesLike::MalformedUpdates),
            Some(UpdatesLike::Updates(e::Updates::TooLong)),
            Some(UpdatesLike::Updates(e::Updates::Updates(t::Updates {
                seq: 5,
                date: 6,
                updates: vec![],
                chats: vec![],
                users: vec![],
            }))),
        ] {
            let restore = notice.is_none();
            if let Some(notice) = notice {
                socket.send(notice).await.unwrap();
            }
            assert_eq!(
                timeout(Duration::from_secs(1), replies.recv())
                    .await
                    .unwrap(),
                Some(())
            );
            // After restore, provoke a real actor-level refusal. Every
            // subsequent recovery must still use this same connection.
            if restore {
                tx.send(Dispatch {
                    observed: 1,
                    history_seen: 0,
                    command: send(6),
                })
                .await
                .unwrap();
                assert!(matches!(events.recv().await, Some(Event::Pending { .. })));
                assert!(matches!(
                    events.recv().await,
                    Some(Event::SendFailed {
                        peer: PeerId(6),
                        error: Failure::FloodWait(300),
                        ..
                    })
                ));
            }
        }
        assert!(events.try_recv().is_err());
    };
    tokio::select! {
        result=worker=>panic!("actor stopped early: {result:?}"),
        result=timeout(Duration::from_secs(8),ui)=>result.unwrap()
    }
}

#[tokio::test]
async fn slow_mode_blocks_only_the_destination_and_survives_reopen_without_restaging() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            (SEND, Err(RpcFailure::SlowMode(300))),
            (DIFFERENCE, Ok(empty())),
        ]),
    )
    .await;
    assert_eq!(c.command(send(6)).await, Err(Failure::FloodWait(300)));
    let Event::Pending { random_id, .. } = events.try_recv().unwrap() else {
        panic!()
    };
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    c.sync().await.unwrap();
    assert!(c.boxes.get_difference().is_none());
    assert_eq!(c.auth, Auth::Authorized);
    assert!(matches!(
        c.command(Command::Retry(random_id)).await,
        Err(Failure::FloodWait(1..=300))
    ));
    drop(c);
    let mut c = a
        .connect(|session, _, _| {
            Wire::fixture_active(
                session,
                scripted(vec![
                    (
                        f::users::GetUsers::CONSTRUCTOR_ID,
                        Ok(vec![user(5, true)].to_bytes()),
                    ),
                    (
                        SEND,
                        Ok(
                            e::Updates::UpdateShortSentMessage(t::UpdateShortSentMessage {
                                out: true,
                                id: 81,
                                pts: 11,
                                pts_count: 1,
                                date: 10,
                                media: None,
                                entities: None,
                                ttl_period: None,
                            })
                            .to_bytes(),
                        ),
                    ),
                ]),
            )
        })
        .await
        .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Auth(Auth::Authorized))
    ));
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Pending { request: None, .. })
    ));
    assert!(matches!(
        c.command(send(6)).await,
        Err(Failure::FloodWait(1..=300))
    ));
    assert!(events.try_recv().is_err());
    c.command(Command::Abort(random_id)).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Aborted(_))));
    c.wire
        .session
        .cache_peers(vec![PeerInfo::from(user(7, false))])
        .await
        .unwrap();
    c.command(send(7)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Pending {
            peer: PeerId(7),
            ..
        })
    ));
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Sent {
            peer: PeerId(7),
            id: MessageId(81),
            ..
        })
    ));
    assert!(c.outbox.pending().is_empty());
}

#[tokio::test]
async fn send_flood_wait_applies_to_the_method_across_chats_without_blocking_sync() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(SEND, Err(limited(300))), (DIFFERENCE, Ok(empty()))]),
    )
    .await;
    c.wire
        .session
        .cache_peers(vec![PeerInfo::from(user(7, false))])
        .await
        .unwrap();
    assert_eq!(c.command(send(6)).await, Err(Failure::FloodWait(300)));
    assert!(matches!(events.try_recv(), Ok(Event::Pending { .. })));
    assert!(matches!(
        c.command(send(7)).await,
        Err(Failure::FloodWait(1..=300))
    ));
    assert_eq!(c.outbox.pending().len(), 1);
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    c.sync().await.unwrap();
    assert!(c.boxes.get_difference().is_none());
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn difference_wait_preserves_the_gap_and_sleeps_until_the_server_deadline() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.wire = Wire::fixture_active(
        c.wire.session.clone(),
        scripted(vec![
            (DIFFERENCE, Err(limited(1))),
            (DIFFERENCE, Ok(empty())),
        ]),
    );
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    let since = Instant::now();
    c.sync().await.unwrap();
    assert!(c.boxes.get_difference().is_some());
    let due = c.difference_deadline();
    assert!(due >= since + Duration::from_secs(1));
    c.sync().await.unwrap();
    assert_eq!(c.difference_deadline(), due);
    let (_tx, mut commands) = mpsc::channel(1);
    let input = timeout(Duration::from_secs(3), c.next(&mut commands, 0))
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(input, Input::Deadline));
    assert!(Instant::now() >= due);
    c.process(input).await.unwrap();
    assert!(c.boxes.get_difference().is_none());
    assert_eq!(c.auth, Auth::Authorized);
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn channel_and_common_gaps_have_independent_flood_deadlines() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            (DIFFERENCE, Err(limited(300))),
            (CHANNEL, Err(limited(90))),
        ]),
    )
    .await;
    let mut state = c.boxes.session_state();
    state
        .channels
        .push(grammers_session::types::ChannelState { id: 71, pts: 5 });
    c.boxes = MessageBoxes::load(state);
    let mut bytes = vec![0; 8];
    bytes.extend_from_slice(&71i64.to_le_bytes());
    bytes.extend_from_slice(&"fixture".to_owned().to_bytes());
    bytes.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
    bytes.extend_from_slice(&1i32.to_le_bytes());
    let mut channel = t::Channel::from_bytes(&bytes).unwrap();
    channel.access_hash = Some(0);
    c.wire
        .session
        .cache_peers(vec![PeerInfo::from(e::Chat::Channel(channel))])
        .await
        .unwrap();
    c.sync().await.unwrap();
    assert!(c.difference_deadline() <= Instant::now() + Duration::from_secs(1));
    let before = Instant::now();
    c.sync().await.unwrap();
    let next = c.difference_deadline();
    assert!(
        next >= before + Duration::from_secs(90)
            && next <= Instant::now() + Duration::from_secs(90)
    );
    c.sync().await.unwrap();
    assert_eq!(next, c.difference_deadline());
    let restored = Outbox::open(a.vault.clone(), a.id).unwrap();
    assert!(matches!(
        restored.limits().check(DIFFERENCE, None),
        Err(Failure::FloodWait(290..=300))
    ));
    assert!(matches!(
        restored.limits().check(CHANNEL, None),
        Err(Failure::FloodWait(80..=90))
    ));
    restored.check_wait().unwrap();
}

#[test]
fn clock_correction_rebases_all_new_deadlines_once_and_preserves_old_waits() {
    let vault = Arc::new(TestVault::default());
    let id = AccountId(2);
    let mut outbox = Outbox::open(vault.clone(), id).unwrap();
    outbox.defer(60).unwrap();
    outbox.defer_rpc(SEND, None, 120).unwrap();
    outbox.defer_rpc(SEND, Some(PeerId(6)), 180).unwrap();
    let load = || vault.load(id, Record::Outbox).unwrap().unwrap();
    let save = |data: &serde_json::Value| {
        vault
            .commit(id, Record::Outbox, &serde_json::to_vec(data).unwrap())
            .unwrap()
    };
    let mut record: serde_json::Value = serde_json::from_slice(&load()).unwrap();
    let ahead = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 365 * 86_400;
    let method = SEND.to_string();
    for (path, secs) in [
        ("/limits/account/unix/secs".to_string(), 60),
        (format!("/limits/methods/{method}/unix/secs"), 120),
        ("/limits/destinations/6/unix/secs".to_string(), 180),
    ] {
        *record.pointer_mut(&path).unwrap() = (ahead + secs).into();
    }
    save(&record);
    let restored = Outbox::open(vault.clone(), id).unwrap();
    assert_eq!(restored.check_wait(), Err(Failure::FloodWait(60)));
    assert_eq!(
        restored.limits().check(SEND, None),
        Err(Failure::FloodWait(120))
    );
    assert_eq!(
        restored.limits().check(SEND, Some(PeerId(6))),
        Err(Failure::FloodWait(180))
    );
    let rebased = load();
    let record: serde_json::Value = serde_json::from_slice(&rebased).unwrap();
    assert!(
        record["limits"]["account"]["unix"]["secs"]
            .as_u64()
            .unwrap()
            < ahead
    );
    let again = Outbox::open(vault.clone(), id).unwrap();
    assert!(matches!(
        again.check_wait(),
        Err(Failure::FloodWait(1..=60))
    ));
    assert_eq!(load().as_slice(), rebased.as_slice());

    // The original r12 fixture contains only an absolute deadline. There is
    // no way to distinguish a 60 s wait on a bad clock from a real year-long
    // server limit. Never guess a shorter duration for legacy records.
    save(
        &serde_json::json!({"version":1,"account":2,"owner":null,"retry_until":ahead+60,"pending":[]}),
    );
    assert!(matches!(
        Outbox::open(vault, id).unwrap().check_wait(),
        Err(Failure::FloodWait(31_536_000..))
    ));
}

#[tokio::test]
async fn overflow_keeps_all_40k_destination_timers_and_blocks_background_until_safe() {
    use std::fmt::Write;
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let until = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 600;
    let mut record = String::from(
        r#"{"version":1,"account":2,"owner":5,"pending":[],"retry_until":0,"limits":{"methods":{},"destinations":{"#,
    );
    for id in 100..40_100 {
        if id != 100 {
            record.push(',');
        }
        write!(
            &mut record,
            r#""{id}":{{"unix":{{"secs":{until},"nanos":0}},"seconds":600}}"#
        )
        .unwrap();
    }
    record.push_str("}}}");
    vault
        .commit(a.id, Record::Outbox, record.as_bytes())
        .unwrap();
    let mut c = authorized_fixture(&a, scripted(vec![(SEND, Err(RpcFailure::SlowMode(90)))])).await;
    c.outbox.check_wait().unwrap();
    assert_eq!(c.command(send(6)).await, Err(Failure::FloodWait(90)));
    let Event::Pending { random_id, .. } = events.try_recv().unwrap() else {
        panic!()
    };
    c.command(Command::Abort(random_id)).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Aborted(_))));
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    assert!(c.boxes.get_difference().is_some());
    assert!(c.difference_deadline() > Instant::now() + Duration::from_secs(60));
    c.sync().await.unwrap();
    assert!(c.next_difference > Instant::now() + Duration::from_secs(60));
    assert_eq!(c.auth, Auth::Authorized);
    assert!(events.try_recv().is_err());
    let restored = Outbox::open(vault, a.id).unwrap();
    assert!(matches!(
        restored.check_wait(),
        Err(Failure::FloodWait(60..=90))
    ));
    for peer in [100, 40_099] {
        assert!(matches!(
            restored.limits().check(SEND, Some(PeerId(peer))),
            Err(Failure::FloodWait(550..=600))
        ));
    }
}
