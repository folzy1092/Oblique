// SPDX-License-Identifier: GPL-3.0-or-later
//! CR-T13 and CR-T20. Exercise the real account loop with an entirely scripted transport.
use super::*;
use std::cell::Cell;

const COMMON: u32 = f::updates::GetDifference::CONSTRUCTOR_ID;
const CHANNEL: u32 = f::updates::GetChannelDifference::CONSTRUCTOR_ID;

fn refused(reason: Failure) -> (u32, Result<Vec<u8>, RpcFailure>) {
    (COMMON, Err(RpcFailure::Other(reason)))
}

#[tokio::test]
async fn retries_the_same_gap_on_one_socket_and_disconnect_interrupts_the_wait() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(4);
    let (socket, updates) = mpsc::channel(1);
    let mut updates = Some(updates);
    let (seen, mut calls) = mpsc::channel(4);
    let worker = a.run_with_transport(commands, move |session, _, _| {
        let seen = seen.clone();
        let index = Cell::new(0);
        Wire::fixture_with(
            session,
            Box::new(
                move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                    f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                    COMMON => {
                        let q = f::updates::GetDifference::from_boxed_bytes(&bytes).unwrap();
                        seen.try_send((q.pts, Instant::now())).unwrap();
                        match index.replace(index.get() + 1) {
                            0 | 3 => Err(RpcFailure::Other(Failure::Server)),
                            1 => Err(RpcFailure::Other(Failure::Denied)),
                            2 => Ok(e::updates::Difference::TooLong(
                                t::updates::DifferenceTooLong { pts: 900 },
                            )
                            .to_bytes()),
                            _ => panic!("unexpected retry"),
                        }
                    }
                    _ => panic!("unexpected RPC"),
                },
            ),
            updates.take().expect("unexpected reconnect"),
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        for expected in [Auth::Offline, Auth::Authorized] {
            assert!(matches!(events.recv().await, Some(Event::Auth(actual)) if actual == expected));
        }
        let (pts, first) = calls.recv().await.unwrap();
        assert_eq!(pts, 10);
        let (pts, second) = calls.recv().await.unwrap();
        assert_eq!(pts, 10);
        assert!(second.duration_since(first) >= Duration::from_secs(1));
        let (pts, third) = calls.recv().await.unwrap();
        assert_eq!(pts, 10);
        assert!(third.duration_since(second) >= Duration::from_secs(2));
        assert!(matches!(
            events.recv().await,
            Some(Event::HistoryReset { peer: None })
        ));
        socket.send(UpdatesLike::ConnectionClosed).await.unwrap();
        assert_eq!(calls.recv().await.unwrap().0, 900);
        tx.send(disconnected(Command::Disconnect)).await.unwrap();
        assert!(matches!(
            events.recv().await,
            Some(Event::Auth(Auth::Offline))
        ));
        assert!(events.try_recv().is_err() && calls.try_recv().is_err());
    };
    tokio::select! {
        result = worker => panic!("actor ended early: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(12), ui) => result.unwrap(),
    }
}

#[tokio::test]
async fn restore_preserves_delay_until_a_successful_common_reply() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![refused(Failure::Server)])).await;
    c.boxes = MessageBoxes::load(c.boxes.session_state());
    c.sync().await.unwrap();
    let first = c.difference_deadline();
    assert!(events.try_recv().is_err());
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
                    refused(Failure::Server),
                    (
                        COMMON,
                        Ok(e::updates::Difference::Empty(t::updates::DifferenceEmpty {
                            date: 6,
                            seq: 3,
                        })
                        .to_bytes()),
                    ),
                    refused(Failure::Denied),
                ]),
            )
        })
        .await
        .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Auth(Auth::Authorized))
    ));
    assert_eq!(c.difference_deadline(), first);
    c.sync().await.unwrap();
    assert_eq!(c.difference_deadline(), first);
    // Advance only this fixture's local retry timer. No OS clock changes.
    let expire = || {
        let mut retry = a.common_retry.get().unwrap();
        retry.at = Instant::now();
        a.common_retry.set(Some(retry));
    };
    expire();
    let start = Instant::now();
    c.sync().await.unwrap();
    assert!(c.difference_deadline() >= start + Duration::from_secs(2));
    expire();
    c.sync().await.unwrap();
    assert!(a.common_retry.get().is_none() && c.boxes.get_difference().is_none());
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    c.next_difference = Instant::now();
    c.sync().await.unwrap();
    assert_eq!(a.common_retry.get().unwrap().failures, 1);
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn only_publishing_a_fresh_login_retires_the_previous_gap() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let script = scripted((0..7).map(|_| refused(Failure::Server)).collect());
    let mut c = authorized_fixture(&a, script).await;
    c.boxes = MessageBoxes::load(c.boxes.session_state());
    for seconds in [1, 2, 4, 8, 16, 32, 59] {
        let start = Instant::now();
        c.sync().await.unwrap();
        let mut retry = a.common_retry.get().unwrap();
        assert!(retry.at >= start + Duration::from_secs(seconds));
        assert_eq!(c.boxes.get_difference().unwrap().pts, 10);
        if seconds < 59 {
            retry.at = Instant::now();
            a.common_retry.set(Some(retry));
        }
    }
    let deadline = c.difference_deadline();
    drop(c);
    let users = f::users::GetUsers::CONSTRUCTOR_ID;
    let revoked = scripted(vec![(users, Err(RpcFailure::Other(Failure::Revoked)))]);
    assert!(matches!(
        a.connect(|session, _, _| Wire::fixture(session, revoked))
            .await,
        Err(Failure::Revoked)
    ));

    for reject_publish in [true, false] {
        let fresh = t::updates::State {
            pts: 220,
            ..state()
        };
        let empty = t::updates::DifferenceEmpty { date: 6, seq: 3 };
        let script = scripted(vec![
            (users, Ok(vec![user(5, true)].to_bytes())),
            (
                f::updates::GetState::CONSTRUCTOR_ID,
                Ok(e::updates::State::State(fresh).to_bytes()),
            ),
            (COMMON, Ok(e::updates::Difference::Empty(empty).to_bytes())),
        ]);
        let mut c = a
            .open(true, |session, _, _| Wire::fixture(session, script))
            .await
            .unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Login))));
        assert_eq!(c.common_ready_at(), Some(deadline));
        synthetic_dc(&c).await;
        vault.reject.store(reject_publish, Ordering::Relaxed);
        let result = c.authorize(Proof::SignedIn(5)).await;
        vault.reject.store(false, Ordering::Relaxed);
        if reject_publish {
            assert_eq!(result, Err(Failure::Vault(VaultError::Unavailable)));
            assert_eq!(c.common_ready_at(), Some(deadline));
            assert_eq!(a.common_retry.get().unwrap().failures, 7);
            assert!(events.try_recv().is_err());
            continue;
        }
        result.unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::Auth(Auth::Authorized))
        ));
        assert_eq!(c.boxes.get_difference().unwrap().pts, 220);
        c.sync().await.unwrap();
        assert!(c.boxes.get_difference().is_none() && a.common_retry.get().is_none());
    }
}

#[tokio::test]
async fn channel_recovery_can_progress_and_flood_wait_still_wins() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            refused(Failure::Server),
            (
                CHANNEL,
                Ok(
                    e::updates::ChannelDifference::Empty(t::updates::ChannelDifferenceEmpty {
                        r#final: true,
                        pts: 8,
                        timeout: None,
                    })
                    .to_bytes(),
                ),
            ),
            refused(Failure::FloodWait(300)),
        ]),
    )
    .await;
    c.wire
        .session
        .cache_peer(PeerInfo::Channel {
            id: 71,
            auth: Some(grammers_session::types::PeerAuth::from_hash(1)),
            kind: Some(grammers_session::types::ChannelKind::Megagroup),
        })
        .await
        .unwrap();
    let mut state = c.boxes.session_state();
    state
        .channels
        .push(grammers_session::types::ChannelState { id: 71, pts: 5 });
    c.boxes = MessageBoxes::load(state);
    c.sync().await.unwrap();
    let retry = a.common_retry.get().unwrap();
    assert!(c.difference_deadline() < retry.at);
    c.sync().await.unwrap();
    assert_eq!(c.boxes.session_state().channels[0].pts, 8);
    assert_eq!(c.difference_deadline(), retry.at);
    a.common_retry.set(Some(CommonRetry {
        at: Instant::now(),
        ..retry
    }));
    c.next_difference = Instant::now();
    let start = Instant::now();
    c.sync().await.unwrap();
    assert!(c.difference_deadline() >= start + Duration::from_secs(300));
    c.sync().await.unwrap();
    assert_eq!(a.common_retry.get().unwrap().failures, 1);
    assert!(c.boxes.get_difference().is_some() && events.try_recv().is_err());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RestoreWait {
    Resume,
    Disconnect,
    FirstConnect,
}

async fn exercise_restore_wait(case: RestoreWait) {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(4);
    let (observed, mut calls) = mpsc::channel(4);
    let mut attempt = 0;
    let worker = a.run_with_transport(commands, move |session, _, _| {
        let n = attempt;
        attempt += 1;
        let observed = observed.clone();
        let script: Script =
            Box::new(
                move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                    f::users::GetUsers::CONSTRUCTOR_ID => {
                        observed.try_send(Instant::now()).unwrap();
                        match (case, n) {
                            (RestoreWait::FirstConnect, 0)
                            | (RestoreWait::Disconnect, 1)
                            | (RestoreWait::Resume, 2) => {
                                Err(RpcFailure::Other(Failure::FloodWait(1)))
                            }
                            (RestoreWait::Resume, 1) => {
                                Err(RpcFailure::Other(Failure::FloodWait(2)))
                            }
                            (RestoreWait::Resume | RestoreWait::Disconnect, 0)
                            | (RestoreWait::Resume, 3) => Ok(vec![user(5, true)].to_bytes()),
                            _ => panic!("unexpected restore"),
                        }
                    }
                    COMMON => Ok(e::updates::Difference::Empty(t::updates::DifferenceEmpty {
                        date: 6,
                        seq: 3,
                    })
                    .to_bytes()),
                    _ => panic!("unexpected login or replayed command"),
                },
            );
        if n == 0 && case != RestoreWait::FirstConnect {
            Wire::fixture(session, script)
        } else {
            Wire::fixture_active(session, script)
        }
    });
    let ui = async {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        assert!(matches!(
            events.recv().await,
            Some(Event::Auth(Auth::Offline))
        ));
        if case != RestoreWait::FirstConnect {
            assert!(matches!(
                events.recv().await,
                Some(Event::Auth(Auth::Authorized))
            ));
            assert!(matches!(
                events.recv().await,
                Some(Event::Auth(Auth::Offline))
            ));
            assert!(matches!(
                events.recv().await,
                Some(Event::Failed(Failure::Offline))
            ));
            calls.recv().await.unwrap();
        }
        let first = calls.recv().await.unwrap();
        if case == RestoreWait::Resume {
            assert!(matches!(
                events.recv().await,
                Some(Event::Failed(Failure::FloodWait(2)))
            ));
            // An early manual request cannot open another socket or cancel
            // the automatic retry that is already waiting.
            tx.send(disconnected(Command::Connect)).await.unwrap();
            assert!(matches!(
                events.recv().await,
                Some(Event::Failed(Failure::FloodWait(1..=2)))
            ));
            tx.send(disconnected(Command::Send {
                request: 44,
                peer: PeerId(6),
                text: "test".into(),
                reply_to: None,
                options: SendOptions::default(),
                draft: None,
            }))
            .await
            .unwrap();
            assert!(matches!(
                events.recv().await,
                Some(Event::SendFailed {
                    request: 44,
                    error: Failure::Offline,
                    ..
                })
            ));
            let second = calls.recv().await.unwrap();
            assert!(second.duration_since(first) >= Duration::from_secs(2));
            assert!(matches!(
                events.recv().await,
                Some(Event::Failed(Failure::FloodWait(1)))
            ));
            assert!(calls.recv().await.unwrap().duration_since(second) >= Duration::from_secs(1));
            assert!(matches!(
                events.recv().await,
                Some(Event::Auth(Auth::Authorized))
            ));
            assert!(calls.try_recv().is_err() && events.try_recv().is_err());
            return;
        }
        assert!(matches!(
            events.recv().await,
            Some(Event::Failed(Failure::FloodWait(1)))
        ));
        if case == RestoreWait::Disconnect {
            tx.send(disconnected(Command::Disconnect)).await.unwrap();
            assert!(matches!(
                events.recv().await,
                Some(Event::Auth(Auth::Offline))
            ));
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(2200), events.recv())
                .await
                .is_err()
        );
        assert!(calls.try_recv().is_err());
    };
    tokio::select! {
        result = worker => panic!("worker ended early: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(12), ui) => result.unwrap(),
    }
}

#[tokio::test]
async fn reconnect_respects_successive_restore_waits_without_replaying_a_send() {
    exercise_restore_wait(RestoreWait::Resume).await;
}

#[tokio::test]
async fn disconnect_cancels_the_restore_wait_timer() {
    exercise_restore_wait(RestoreWait::Disconnect).await;
}

#[tokio::test]
async fn initial_connect_does_not_schedule_a_restore_wait_retry() {
    exercise_restore_wait(RestoreWait::FirstConnect).await;
}
