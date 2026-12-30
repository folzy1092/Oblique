// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent review scenarios CR-T6 and CR-T9, adapted from 0b5e096.
use super::*;
const CHANNEL: i64 = 42;

async fn channel_fixture(a: &Account, script: Script) -> Connected<'_> {
    let mut c = authorized_fixture(a, script).await;
    c.wire
        .session
        .cache_peer(PeerInfo::Channel {
            id: CHANNEL,
            auth: Some(grammers_session::types::PeerAuth::from_hash(1)),
            kind: Some(grammers_session::types::ChannelKind::Megagroup),
        })
        .await
        .unwrap();
    c.boxes.try_set_channel_state(CHANNEL, 500);
    c.process(Input::Update(Box::new(UpdatesLike::Updates(
        e::Updates::UpdateShort(t::UpdateShort {
            update: t::UpdateChannelTooLong {
                channel_id: CHANNEL,
                pts: None,
            }
            .into(),
            date: 77,
        }),
    ))))
    .await
    .unwrap();
    c
}

#[tokio::test]
async fn one_unavailable_channel_does_not_close_the_account() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = channel_fixture(
        &a,
        scripted(vec![(
            f::updates::GetChannelDifference::CONSTRUCTOR_ID,
            // redact() of 500 PERSISTENT_TIMESTAMP_OUTDATED
            Err(RpcFailure::Other(Failure::Server)),
        )]),
    )
    .await;
    assert_eq!(c.process(Input::Deadline).await, Ok(()));
    assert_eq!(c.auth, Auth::Authorized);
    assert!(c.boxes.get_channel_difference().is_none());
    assert!(
        c.boxes
            .session_state()
            .channels
            .iter()
            .any(|entry| entry.id == CHANNEL && entry.pts == 500)
    );
}

#[tokio::test]
async fn a_negative_channel_timeout_is_a_protocol_error() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = channel_fixture(
        &a,
        scripted(vec![(
            f::updates::GetChannelDifference::CONSTRUCTOR_ID,
            Ok(
                e::updates::ChannelDifference::Empty(t::updates::ChannelDifferenceEmpty {
                    r#final: true,
                    pts: 500,
                    timeout: Some(-1),
                })
                .to_bytes(),
            ),
        )]),
    )
    .await;
    assert_eq!(c.process(Input::Deadline).await, Err(Failure::Protocol));
}

#[test]
fn prolonged_outages_have_a_bounded_backoff() {
    for (attempt, base) in [(0, 1), (4, 16), (5, 32), (6, 59), (u32::MAX, 59)] {
        let delay = reconnect_delay(attempt);
        assert!(delay >= Duration::from_secs(base) && delay < Duration::from_secs(base + 1));
    }
}

// This exercises the real wall timer. The default suite covers the delay
// bounds without waiting for the network-outage interval.
#[tokio::test]
#[ignore = "real-time synthetic outage lasting over one minute"]
async fn reconnects_after_a_minute_without_replaying_commands() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(4);
    let start = Instant::now();
    let mut first = true;
    let worker = a.run_with_transport(commands, move |session, _, _| {
        let initial = std::mem::take(&mut first);
        let up = initial || start.elapsed() > Duration::from_secs(45);
        let script: Script =
            Box::new(
                move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                    f::users::GetUsers::CONSTRUCTOR_ID if up => Ok(vec![user(5, true)].to_bytes()),
                    f::users::GetUsers::CONSTRUCTOR_ID => Err(RpcFailure::Other(Failure::Offline)),
                    f::updates::GetDifference::CONSTRUCTOR_ID if up => {
                        Ok(e::updates::Difference::Empty(t::updates::DifferenceEmpty {
                            date: 6,
                            seq: 3,
                        })
                        .to_bytes())
                    }
                    _ => panic!("unexpected RPC"),
                },
            );
        if initial {
            Wire::fixture(session, script)
        } else {
            Wire::fixture_active(session, script)
        }
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        let mut online = 0;
        while let Some(event) = events.recv().await {
            if matches!(event, Event::Auth(Auth::Authorized)) {
                online += 1;
                if online == 2 {
                    assert!(start.elapsed() > Duration::from_secs(45));
                    return;
                }
            }
        }
        panic!("lost worker");
    };
    tokio::select! {
        result = worker => panic!("worker ended: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(80),ui) => result.unwrap(),
    }
}

#[tokio::test]
async fn manual_disconnect_cancels_the_reconnect_timer() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(4);
    let mut started = false;
    let worker = a.run_with_transport(commands, move |session, _, _| {
        assert!(
            !std::mem::replace(&mut started, true),
            "unexpected reconnect"
        );
        Wire::fixture(
            session,
            Box::new(
                |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                    f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                    f::updates::GetDifference::CONSTRUCTOR_ID => {
                        Ok(e::updates::Difference::Empty(t::updates::DifferenceEmpty {
                            date: 6,
                            seq: 3,
                        })
                        .to_bytes())
                    }
                    _ => panic!("unexpected RPC"),
                },
            ),
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        loop {
            let event = events.recv().await.unwrap();
            if matches!(event, Event::Failed(Failure::Offline)) {
                break;
            }
        }
        tx.send(disconnected(Command::Disconnect)).await.unwrap();
        assert!(matches!(
            events.recv().await,
            Some(Event::Auth(Auth::Offline))
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(2200), events.recv())
                .await
                .is_err()
        );
    };
    tokio::select! {
        result = worker => panic!("worker ended: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(8),ui) => result.unwrap(),
    }
}

#[tokio::test]
async fn stale_history_commands_do_not_postpone_reconnection() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(10);
    let mut first = true;
    let worker = a.run_with_transport(commands, move |session, _, _| {
        let script: Script =
            Box::new(
                |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                    f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                    f::updates::GetDifference::CONSTRUCTOR_ID => {
                        Ok(e::updates::Difference::Empty(t::updates::DifferenceEmpty {
                            date: 6,
                            seq: 3,
                        })
                        .to_bytes())
                    }
                    _ => panic!("stale operation replayed"),
                },
            );
        if std::mem::take(&mut first) {
            Wire::fixture(session, script)
        } else {
            Wire::fixture_active(session, script)
        }
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        loop {
            let event = events.recv().await.unwrap();
            if matches!(event, Event::Failed(Failure::Offline)) {
                break;
            }
        }
        for request in 1..=6 {
            tx.send(Dispatch {
                observed: 1,
                history_seen: 0,
                command: Command::History {
                    peer: PeerId(6),
                    before: None,
                    request,
                },
            })
            .await
            .unwrap();
        }
        let mut rejected = 0;
        loop {
            match events.recv().await.unwrap() {
                Event::HistoryFailed {
                    error: Failure::Offline,
                    ..
                } => rejected += 1,
                Event::Auth(Auth::Authorized) => break,
                _ => panic!("unexpected event"),
            }
        }
        assert_eq!(rejected, 6);
    };
    tokio::select! {
        result = worker => panic!("worker ended: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(4),ui) => result.unwrap(),
    }
}

#[tokio::test]
async fn pending_disconnect_has_priority_over_an_expired_timer() {
    async fn attempt() -> bool {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        drop(authorized_fixture(&a, scripted(vec![])).await);
        let (tx, commands) = mpsc::channel(16);
        let started = Rc::new(std::cell::Cell::new(0));
        let times = started.clone();
        let mut worker = Box::pin(a.run_with_transport(commands, move |session, _, _| {
            times.set(times.get() + 1);
            let script: Script =
                Box::new(
                    |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                        f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                        f::updates::GetDifference::CONSTRUCTOR_ID => {
                            Ok(e::updates::Difference::Empty(t::updates::DifferenceEmpty {
                                date: 6,
                                seq: 3,
                            })
                            .to_bytes())
                        }
                        _ => panic!("unexpected command"),
                    },
                );
            if times.get() == 1 {
                Wire::fixture(session, script)
            } else {
                Wire::fixture_active(session, script)
            }
        }));
        tx.send(disconnected(Command::Connect)).await.unwrap();
        loop {
            let event = tokio::select! {
                result=&mut worker=>panic!("ended early {result:?}"),
                value=events.recv()=>value.unwrap(),
            };
            if matches!(event, Event::Failed(Failure::Offline)) {
                break;
            }
        }
        // Poll once until waiting for either the reconnect deadline or a command.
        tokio::select! {
            result=&mut worker=>panic!("ended early {result:?}"),
            _=tokio::time::sleep(Duration::from_millis(10))=>(),
        }
        tx.send(disconnected(Command::Disconnect)).await.unwrap();
        // Keep the worker suspended until both branches are ready.
        tokio::time::sleep(Duration::from_millis(2100)).await;
        tokio::select! {
            result=&mut worker=>panic!("ended early {result:?}"),
            _=events.recv()=>(),
        }
        started.get() == 1
    }
    assert!(attempt().await);
}

#[tokio::test]
async fn skipped_updates_reset_only_the_affected_histories() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(
            f::updates::GetDifference::CONSTRUCTOR_ID,
            Ok(
                e::updates::Difference::TooLong(t::updates::DifferenceTooLong { pts: 90_000 })
                    .to_bytes(),
            ),
        )]),
    )
    .await;
    c.process(Input::Update(Box::new(UpdatesLike::Updates(
        e::Updates::TooLong,
    ))))
    .await
    .unwrap();
    c.process(Input::Deadline).await.unwrap();
    assert_eq!(c.boxes.session_state().pts, 90_000);
    assert!(matches!(
        events.try_recv(),
        Ok(Event::HistoryReset { peer: None })
    ));
    assert!(events.try_recv().is_err());
    drop(c);

    let too_long = e::updates::ChannelDifference::TooLong(t::updates::ChannelDifferenceTooLong {
        r#final: true,
        timeout: None,
        dialog: t::Dialog {
            peer: t::PeerChannel {
                channel_id: CHANNEL,
            }
            .into(),
            top_message: 9000,
            pinned: false,
            unread_mark: false,
            view_forum_as_messages: false,
            read_inbox_max_id: 1,
            read_outbox_max_id: 0,
            unread_count: 400,
            unread_mentions_count: 0,
            unread_reactions_count: 0,
            unread_poll_votes_count: 0,
            notify_settings: t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap().into(),
            pts: Some(9500),
            draft: None,
            folder_id: None,
            ttl_period: None,
        }
        .into(),
        messages: vec![],
        chats: vec![],
        users: vec![],
    });
    let mut stalled = too_long.clone();
    let e::updates::ChannelDifference::TooLong(partial) = &mut stalled else {
        unreachable!()
    };
    partial.r#final = false;
    let e::Dialog::Dialog(row) = &mut partial.dialog else {
        unreachable!()
    };
    row.pts = Some(500);
    let mut waiting = channel_fixture(
        &a,
        scripted(vec![(
            f::updates::GetChannelDifference::CONSTRUCTOR_ID,
            Ok(stalled.to_bytes()),
        )]),
    )
    .await;
    waiting.process(Input::Deadline).await.unwrap();
    assert!(events.try_recv().is_err());
    assert!(waiting.boxes.get_channel_difference().is_none());
    assert_eq!(waiting.auth, Auth::Authorized);
    drop(waiting);

    let mut c = channel_fixture(&a, scripted(vec![])).await;
    // Keep the synthetic update stream open while racing dispatch and recovery.
    c.wire = Wire::fixture_active(
        c.wire.session.clone(),
        scripted(vec![
            (
                f::updates::GetChannelDifference::CONSTRUCTOR_ID,
                Ok(too_long.to_bytes()),
            ),
            (
                f::channels::ReadHistory::CONSTRUCTOR_ID,
                Ok(true.to_bytes()),
            ),
        ]),
    );
    let (mut client, mut rx) = cancel::handle(&a, events);
    let expected = PeerId(channel_id(CHANNEL).unwrap().bot_api_dialog_id().unwrap());
    let read = |peer, request| Command::Read {
        peer,
        request,
        through: MessageId(4),
    };
    // These are already in the worker queue before the recovery deadline.
    client.submit(client.scope(), read(expected, 1)).unwrap();
    client.submit(client.scope(), read(PeerId(6), 2)).unwrap();
    c.process(Input::Deadline).await.unwrap();
    let stale = c.next(&mut rx, 0).await.unwrap();
    assert!(matches!(
        stale,
        Input::Stale(crate::FailureScope::Read(_, 1, _))
    ));
    c.process(stale).await.unwrap();
    assert!(matches!(
        c.next(&mut rx, 0).await.unwrap(),
        Input::Command(Command::Read {
            peer: PeerId(6),
            request: 2,
            ..
        })
    ));
    // A submit before the UI observes the reset must also fail.
    client.submit(client.scope(), read(expected, 3)).unwrap();
    assert!(matches!(client.poll(),Ok(Some(Event::HistoryReset {peer:Some(id)})) if id==expected));
    assert!(
        matches!(client.poll(),Ok(Some(Event::Inbox {peer,through:MessageId(1),unread:400})) if peer==expected)
    );
    assert!(matches!(
        client.poll(),
        Ok(Some(Event::ReadFailed {
            request: 1,
            error: Failure::Stale,
            ..
        }))
    ));
    assert!(matches!(
        c.next(&mut rx, 0).await.unwrap(),
        Input::Stale(crate::FailureScope::Read(_, 3, _))
    ));
    client.submit(client.scope(), read(expected, 4)).unwrap();
    let fresh = c.next(&mut rx, 0).await.unwrap();
    c.process(fresh).await.unwrap();
    assert!(matches!(
        client.poll(),
        Ok(Some(Event::Read { request: 4, .. }))
    ));
    assert!(client.poll().unwrap().is_none());
    assert_eq!(c.auth, Auth::Authorized);

    client.submit(client.scope(), read(PeerId(6), 5)).unwrap();
    c.reset_history(None).await.unwrap();
    assert!(matches!(
        c.next(&mut rx, 0).await.unwrap(),
        Input::Stale(crate::FailureScope::Read(_, 5, _))
    ));
    assert!(matches!(
        client.poll(),
        Ok(Some(Event::HistoryReset { peer: None }))
    ));
    client.submit(client.scope(), read(PeerId(6), 6)).unwrap();
    assert!(matches!(
        c.next(&mut rx, 0).await.unwrap(),
        Input::Command(Command::Read { request: 6, .. })
    ));
}

#[tokio::test]
async fn invalid_difference_does_not_reset_the_view_or_rewind_the_checkpoint() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(
            f::updates::GetDifference::CONSTRUCTOR_ID,
            Ok(
                e::updates::Difference::TooLong(t::updates::DifferenceTooLong { pts: 1 })
                    .to_bytes(),
            ),
        )]),
    )
    .await;
    c.process(Input::Update(Box::new(UpdatesLike::Updates(
        e::Updates::TooLong,
    ))))
    .await
    .unwrap();
    let previous = c.boxes.session_state().pts;
    assert_eq!(c.process(Input::Deadline).await, Err(Failure::Protocol));
    assert_eq!(c.boxes.session_state().pts, previous);
    assert!(events.try_recv().is_err());
}
