// SPDX-License-Identifier: GPL-3.0-or-later
//! Adapted from the independent synthetic regression probes in 1380f51.
use super::*;
use std::cell::Cell;

const CH: i64 = 42;
const COMMON: u32 = f::updates::GetDifference::CONSTRUCTOR_ID;
const CDIFF: u32 = f::updates::GetChannelDifference::CONSTRUCTOR_ID;

fn op(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}

fn short(update: e::Update) -> UpdatesLike {
    UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort { update, date: 6 }))
}

fn input(update: UpdatesLike) -> Input {
    Input::Update(Box::new(update))
}

fn hint(channel_id: i64, pts: Option<i32>) -> e::Update {
    t::UpdateChannelTooLong { channel_id, pts }.into()
}

fn post_in(channel_id: i64, id: i32) -> t::Message {
    let mut row = text(id);
    row.peer_id = t::PeerChannel { channel_id }.into();
    row
}

fn new_post(message: e::Message, pts: i32) -> e::Update {
    t::UpdateNewChannelMessage {
        message,
        pts,
        pts_count: 1,
    }
    .into()
}

fn page(
    last: bool,
    pts: i32,
    other_updates: Vec<e::Update>,
    new_messages: Vec<e::Message>,
) -> Vec<u8> {
    e::updates::ChannelDifference::Difference(t::updates::ChannelDifference {
        r#final: last,
        pts,
        timeout: None,
        new_messages,
        other_updates,
        chats: vec![],
        users: vec![],
    })
    .to_bytes()
}

fn empty_common() -> Vec<u8> {
    e::updates::Difference::Empty(t::updates::DifferenceEmpty { date: 6, seq: 3 }).to_bytes()
}

fn channel_info(id: i64) -> PeerInfo {
    PeerInfo::Channel {
        id,
        auth: Some(grammers_session::types::PeerAuth::from_hash(1)),
        kind: Some(grammers_session::types::ChannelKind::Megagroup),
    }
}

async fn with_channel(a: &Account, script: Script) -> Connected<'_> {
    let mut c = authorized_fixture(a, script).await;
    c.wire.session.cache_peer(channel_info(CH)).await.unwrap();
    c.boxes.try_set_channel_state(CH, 500);
    c
}

fn drain(events: &mut mpsc::Receiver<Event>) -> Vec<String> {
    let mut out = Vec::new();
    while let Ok(event) = events.try_recv() {
        out.push(match event {
            Event::Message(m) | Event::RecoveredMessage(m) => {
                format!("Message({}, edited={}, {:?})", m.id.0, m.edited, m.text)
            }
            Event::Deleted { ids, .. } => format!("Deleted({:?})", ids),
            Event::Inbox {
                through, unread, ..
            } => format!("Inbox({}, {unread})", through.0),
            Event::HistoryReset { .. } => "HistoryReset".into(),
            Event::Failed(f) => format!("Failed({f:?})"),
            Event::Auth(s) => format!("Auth({s:?})"),
            _ => "other".into(),
        });
    }
    out
}

/// P-A. A fresh channel gap must be recovered while getDifference is backed off.
/// The real loop runs. Common fails with 500 for `failures` calls.
async fn channel_gap_during(common_fails: bool) -> (Option<Duration>, Vec<String>) {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    {
        // Persist a known channel, exactly as a previous run would.
        let mut c = with_channel(&a, scripted(vec![])).await;
        c.dirty = true;
        c.flush().await.unwrap();
    }
    let (tx, commands) = mpsc::channel(4);
    let (socket, updates) = mpsc::channel(4);
    let mut updates = Some(updates);
    let (seen, mut calls) = mpsc::channel(64);
    let worker = a.run_with_transport(commands, move |session, _, _| {
        let seen = seen.clone();
        let initial = Cell::new(true);
        Wire::fixture_with(
            session,
            Box::new(move |bytes| match op(&bytes) {
                f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                COMMON => {
                    if common_fails {
                        Err(RpcFailure::Other(Failure::Server))
                    } else {
                        Ok(empty_common())
                    }
                }
                CDIFF if initial.replace(false) => Ok(page(true, 500, vec![], vec![])),
                CDIFF => {
                    let q = f::updates::GetChannelDifference::from_boxed_bytes(&bytes).unwrap();
                    assert_eq!(q.pts, 500);
                    seen.try_send(Instant::now()).unwrap();
                    Ok(page(
                        true,
                        502,
                        vec![],
                        vec![post_in(CH, 61).into(), post_in(CH, 62).into()],
                    ))
                }
                other => panic!("unexpected RPC {other:x}"),
            }),
            updates.take().expect("unexpected reconnect"),
        )
    });
    let ui = async {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        // Restore: initial common attempt plus the initial channel difference.
        tokio::time::sleep(Duration::from_millis(900)).await;
        // Post 61 (pts 501) is lost by the socket. 62 arrives and opens a gap.
        let at = Instant::now();
        socket
            .send(short(new_post(post_in(CH, 62).into(), 502)))
            .await
            .unwrap();
        let when = tokio::time::timeout(Duration::from_secs(6), calls.recv())
            .await
            .ok()
            .flatten()
            .map(|t| t.duration_since(at));
        tokio::time::sleep(Duration::from_millis(100)).await;
        (when, drain(&mut events))
    };
    tokio::select! {
        result = worker => panic!("actor ended: {result:?}"),
        result = ui => result,
    }
}

#[tokio::test]
async fn a0_control_channel_gap_recovers_in_half_a_second_when_common_is_healthy() {
    let (when, events) = channel_gap_during(false).await;
    println!("A0 healthy common: getChannelDifference after {when:?}; events {events:?}");
    assert!(when.unwrap() < Duration::from_secs(2));
}

#[tokio::test]
async fn a1_channel_gap_recovers_while_common_is_backed_off() {
    let (when, events) = channel_gap_during(true).await;
    println!("A1 common 500s: getChannelDifference after {when:?}; events {events:?}");
    assert!(
        when.is_some(),
        "channel gap never requested in 6 s: {events:?}"
    );
}

/// P-A2. Updates held behind that gap grow without a bound during the outage.
#[tokio::test]
async fn a2_updates_behind_the_blocked_gap_are_released() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = with_channel(
        &a,
        Box::new(|bytes| {
            assert_eq!(op(&bytes), COMMON);
            Err(RpcFailure::Other(Failure::Server))
        }),
    )
    .await;
    c.process(input(UpdatesLike::ConnectionClosed))
        .await
        .unwrap();
    c.sync().await.unwrap();
    let start = Instant::now();
    for id in 0..4_000 {
        c.process(input(short(new_post(
            post_in(CH, 100 + id).into(),
            502 + id,
        ))))
        .await
        .unwrap();
        if (id + 1) % 1_000 == 0 {
            println!("A2 {} updates in {:?}", id + 1, start.elapsed());
        }
    }
    tokio::time::sleep(Duration::from_millis(700)).await;
    c.difference_deadline();
    let held = format!("{:?}", c.boxes)
        .matches("UpdateNewChannelMessage {")
        .count();
    println!(
        "A2 held behind gap: {held}; channel request pending: {}; events {}",
        c.boxes.get_channel_difference().is_some(),
        drain(&mut events).len()
    );
    assert!(c.boxes.get_channel_difference().is_some());
    assert_eq!(held, 0);
    assert_eq!(c.boxes.session_state().channels[0].pts, 500);
}

/// P-B. A permanent 400 for getDifference must not be retried silently forever.
#[tokio::test]
async fn b1_permanent_denial_is_reported_or_repaired() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let calls = std::rc::Rc::new(RefCell::new(Vec::new()));
    let log = calls.clone();
    let mut c = authorized_fixture(
        &a,
        Box::new(move |bytes| {
            log.borrow_mut().push(op(&bytes));
            // redact() of 400 PERSISTENT_TIMESTAMP_INVALID
            Err(RpcFailure::Other(Failure::Denied))
        }),
    )
    .await;
    c.process(input(UpdatesLike::ConnectionClosed))
        .await
        .unwrap();
    for _ in 0..200 {
        c.next_difference = Instant::now();
        if let Some(mut retry) = a.common_retry.get() {
            retry.at = Instant::now();
            a.common_retry.set(Some(retry));
        }
        c.sync().await.unwrap();
    }
    let calls = calls.borrow();
    println!(
        "B1 calls {} all getDifference: {}; failures {:?}; events {:?}; auth {:?}; pts {}",
        calls.len(),
        calls.iter().all(|c| *c == COMMON),
        a.common_retry.get().map(|r| r.failures),
        drain(&mut events),
        c.auth,
        c.boxes.get_difference().unwrap().pts,
    );
    assert!(
        calls.iter().any(|c| *c != COMMON),
        "200 identical refused requests, no repair and no event"
    );
}

#[tokio::test]
async fn g1_second_gap_survives_when_the_first_one_closes_by_itself() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = with_channel(&a, scripted(vec![])).await;
    c.boxes.try_set_channel_state(43, 700);
    c.process(input(short(new_post(post_in(CH, 62).into(), 502))))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    c.process(input(short(new_post(post_in(43, 72).into(), 702))))
        .await
        .unwrap();
    // The missing post of the first channel arrives out of order.
    c.process(input(short(new_post(post_in(CH, 61).into(), 501))))
        .await
        .unwrap();
    let mut asked = None;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        let due = c.difference_deadline();
        if c.boxes.get_channel_difference().is_some() {
            asked = Some(start.elapsed());
            break;
        }
        tokio::time::sleep_until(due.min(Instant::now() + Duration::from_millis(100)).into()).await;
    }
    println!(
        "G1 second gap requested after {asked:?}; next deadline in {:?}",
        c.difference_deadline().duration_since(Instant::now())
    );
    assert!(asked.is_some());
}

#[tokio::test]
async fn a3_the_channel_gap_is_released_by_the_next_common_success() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let first = Cell::new(true);
    let mut c = with_channel(
        &a,
        Box::new(move |bytes| match op(&bytes) {
            COMMON if first.replace(false) => Err(RpcFailure::Other(Failure::Server)),
            COMMON => Ok(empty_common()),
            _ => Ok(page(
                true,
                502,
                vec![],
                vec![post_in(CH, 61).into(), post_in(CH, 62).into()],
            )),
        }),
    )
    .await;
    c.process(input(UpdatesLike::ConnectionClosed))
        .await
        .unwrap();
    c.sync().await.unwrap();
    c.process(input(short(new_post(post_in(CH, 62).into(), 502))))
        .await
        .unwrap();
    let start = Instant::now();
    let mut at = None;
    while start.elapsed() < Duration::from_secs(5) && at.is_none() {
        let due = c.difference_deadline();
        tokio::time::sleep_until(due.min(Instant::now() + Duration::from_millis(50)).into()).await;
        c.sync().await.unwrap();
        if c.boxes.session_state().channels[0].pts == 502 {
            at = Some(start.elapsed());
        }
    }
    println!("A3 released after {at:?}: {:?}", drain(&mut events));
    assert!(at.is_some());
}

/// P-B2. Sequenced packets are discarded for as long as the common gap is open.
#[tokio::test]
async fn b2_warn_once_when_sequenced_packets_are_blocked_by_a_refusal() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = with_channel(
        &a,
        Box::new(|bytes| {
            assert_eq!(op(&bytes), COMMON);
            Err(RpcFailure::Other(Failure::Denied))
        }),
    )
    .await;
    // seq 4 is lost. 5, 6 and 7 each carry one live private message.
    for n in 5..8 {
        c.process(input(UpdatesLike::Updates(e::Updates::Updates(
            t::Updates {
                updates: vec![
                    t::UpdateNewMessage {
                        message: text(90 + n).into(),
                        pts: 6 + n,
                        pts_count: 1,
                    }
                    .into(),
                ],
                users: vec![],
                chats: vec![],
                date: 6,
                seq: n,
            },
        ))))
        .await
        .unwrap();
        c.next_difference = Instant::now();
        c.sync().await.unwrap();
    }
    assert!(matches!(events.try_recv(), Ok(Event::SyncDelayed(true))));
    assert!(events.try_recv().is_err());
}

/// P-M. A channel method wait blocks an unrelated private gap in the same way.
#[tokio::test]
async fn m1_private_gap_is_promoted_during_a_channel_flood_wait() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = with_channel(
        &a,
        scripted(vec![(
            CDIFF,
            Err(RpcFailure::Other(Failure::FloodWait(300))),
        )]),
    )
    .await;
    c.process(input(short(hint(CH, None)))).await.unwrap();
    c.sync().await.unwrap();
    c.process(input(short(
        t::UpdateNewMessage {
            message: text(90).into(),
            pts: 12,
            pts_count: 1,
        }
        .into(),
    )))
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(700)).await;
    let due = c
        .difference_deadline()
        .saturating_duration_since(Instant::now());
    println!(
        "M1 common request {}; next wake in {due:?}",
        c.boxes.get_difference().is_some()
    );
    assert!(c.boxes.get_difference().is_some());
}

#[tokio::test]
async fn repair_after_repeated_denial_keeps_channel_cursor_and_fences_old_reads() {
    for returned in [9, 20] {
        let vault = Arc::new(TestVault::default());
        let (a, mut events) = account(vault.clone());
        let mut responses: Vec<_> = (0..3)
            .map(|_| (COMMON, Err(RpcFailure::Other(Failure::Denied))))
            .collect();
        responses.push((
            f::updates::GetState::CONSTRUCTOR_ID,
            Ok(e::updates::State::State(t::updates::State {
                pts: returned,
                seq: 10,
                date: 9,
                ..state()
            })
            .to_bytes()),
        ));
        let mut c = with_channel(&a, scripted(responses)).await;
        c.process(input(UpdatesLike::ConnectionClosed))
            .await
            .unwrap();
        for _ in 0..3 {
            if let Some(mut retry) = a.common_retry.get() {
                retry.at = Instant::now();
                a.common_retry.set(Some(retry));
            }
            c.sync().await.unwrap();
        }
        assert!(matches!(events.try_recv(), Ok(Event::SyncDelayed(true))));
        if returned < 10 {
            assert!(a.common_retry.get().is_some());
            assert_eq!(c.boxes.get_difference().unwrap().pts, 10);
            assert_eq!(c.reads.issued, 0);
        } else {
            assert!(matches!(
                events.try_recv(),
                Ok(Event::HistoryReset { peer: None })
            ));
            assert!(matches!(events.try_recv(), Ok(Event::SyncDelayed(false))));
            assert_eq!(c.reads.issued, 1);
            assert!(a.common_retry.get().is_none());
            assert!(c.boxes.get_difference().is_none());
            c.flush().await.unwrap();
            let saved = AccountSession::open(vault.as_ref(), a.id, 1).unwrap();
            let cursor = saved.updates_state().await.unwrap();
            assert_eq!((cursor.pts, cursor.seq, cursor.date), (20, 10, 9));
            assert_eq!((cursor.channels[0].id, cursor.channels[0].pts), (CH, 500));
        }
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn duplicate_and_closed_gap_do_not_trigger_spurious_differences() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = with_channel(&a, scripted(vec![])).await;
    for id in [62, 61, 61, 62] {
        c.process(input(short(new_post(post_in(CH, id).into(), 440 + id))))
            .await
            .unwrap();
    }
    assert_eq!(drain(&mut events).len(), 2);
    c.recovery
        .promote(&mut c.boxes, Instant::now() + Duration::from_secs(2));
    assert!(c.boxes.get_channel_difference().is_none());
    assert!(c.boxes.get_difference().is_none());
}

#[tokio::test]
async fn slice_channel_gap_is_not_blocked_by_the_next_common_refusal() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let slice = e::updates::Difference::Slice(t::updates::DifferenceSlice {
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: vec![new_post(post_in(CH, 62).into(), 502)],
        users: vec![],
        chats: vec![],
        intermediate_state: state().into(),
    });
    let mut c = with_channel(
        &a,
        scripted(vec![
            (COMMON, Ok(slice.to_bytes())),
            (COMMON, Err(RpcFailure::Other(Failure::Server))),
        ]),
    )
    .await;
    c.process(input(UpdatesLike::ConnectionClosed))
        .await
        .unwrap();
    c.recover().await.unwrap();
    c.recover().await.unwrap();
    assert!(a.common_retry.get().is_some());
    tokio::time::sleep(Duration::from_millis(650)).await;
    c.difference_deadline();
    assert_eq!(c.boxes.get_channel_difference().unwrap().pts, 500);
}

#[tokio::test]
async fn repair_probe_flood_preserves_the_gap_and_limits_only_get_state() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut replies: Vec<_> = (0..3)
        .map(|_| (COMMON, Err(RpcFailure::Other(Failure::Denied))))
        .collect();
    let probe = f::updates::GetState::CONSTRUCTOR_ID;
    replies.push((probe, Err(RpcFailure::Other(Failure::FloodWait(300)))));
    replies.push((COMMON, Ok(empty_common())));
    let mut c = with_channel(&a, scripted(replies)).await;
    c.process(input(UpdatesLike::ConnectionClosed))
        .await
        .unwrap();
    for _ in 0..3 {
        if let Some(mut retry) = a.common_retry.get() {
            retry.at = Instant::now();
            a.common_retry.set(Some(retry));
        }
        c.sync().await.unwrap();
    }
    assert!(matches!(events.try_recv(), Ok(Event::SyncDelayed(true))));
    assert!(events.try_recv().is_err());
    assert_eq!(c.boxes.get_difference().unwrap().pts, 10);
    assert_eq!(c.reads.issued, 0);
    assert!(c.wire.limits.ready_at(probe).is_some());
    assert!(c.wire.limits.ready_at(COMMON).is_none());
    let mut retry = a.common_retry.get().unwrap();
    retry.at = Instant::now();
    a.common_retry.set(Some(retry));
    c.sync().await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::SyncDelayed(false))));
    assert!(c.boxes.get_difference().is_none());
    assert!(c.wire.limits.ready_at(probe).is_some());
}

#[tokio::test]
async fn channel_slice_with_private_gap_survives_channel_wait() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let private = t::UpdateNewMessage {
        message: text(90).into(),
        pts: 12,
        pts_count: 1,
    };
    let mut c = with_channel(
        &a,
        scripted(vec![
            (CDIFF, Ok(page(false, 501, vec![private.into()], vec![]))),
            (CDIFF, Err(RpcFailure::Other(Failure::FloodWait(300)))),
        ]),
    )
    .await;
    c.process(input(short(hint(CH, None)))).await.unwrap();
    c.sync().await.unwrap();
    c.next_difference = Instant::now();
    c.sync().await.unwrap();
    assert!(c.wire.limits.ready_at(CDIFF).is_some());
    tokio::time::sleep(Duration::from_millis(650)).await;
    c.difference_deadline();
    assert_eq!(c.boxes.get_difference().unwrap().pts, 10);
}

// Short-lived actors must never persist an unusable checkpoint. Exercise
// both intermediate and terminal states through a second, fresh Account.
#[tokio::test]
async fn malformed_common_page_cannot_poison_a_restart() {
    for slice in [false, true] {
        for bad in [
            t::updates::State { pts: 0, ..state() },
            t::updates::State { pts: -5, ..state() },
            t::updates::State { pts: 9, ..state() },
            t::updates::State { seq: -1, ..state() },
            t::updates::State { seq: 2, ..state() },
            t::updates::State { qts: -1, ..state() },
            t::updates::State { date: 0, ..state() },
            t::updates::State { date: 4, ..state() },
            t::updates::State {
                unread_count: -1,
                ..state()
            },
        ] {
            if slice && bad.seq == 2 {
                // A partial page can still advance pts without advancing seq.
                continue;
            }
            let response = if slice {
                e::updates::Difference::Slice(t::updates::DifferenceSlice {
                    new_messages: vec![text(90).into()],
                    new_encrypted_messages: vec![],
                    other_updates: vec![],
                    chats: vec![],
                    users: vec![],
                    intermediate_state: bad.into(),
                })
            } else {
                e::updates::Difference::Difference(t::updates::Difference {
                    new_messages: vec![text(90).into()],
                    new_encrypted_messages: vec![],
                    other_updates: vec![],
                    chats: vec![],
                    users: vec![],
                    state: bad.into(),
                })
            };
            let vault = Arc::new(TestVault::default());
            {
                let (a, mut events) = account(vault.clone());
                let mut c =
                    authorized_fixture(&a, scripted(vec![(COMMON, Ok(response.to_bytes()))])).await;
                c.process(input(UpdatesLike::ConnectionClosed))
                    .await
                    .unwrap();
                assert_eq!(c.recover().await, Err(Failure::Protocol));
                assert!(events.try_recv().is_err());
                assert_eq!(c.boxes.get_difference().unwrap().pts, 10);
                assert_eq!(c.boxes.session_state().seq, 3);
                c.dirty = true;
                c.flush().await.unwrap();
            }
            let (a, _events) = account(vault);
            let mut c = a
                .connect(|session, _, _| {
                    Wire::fixture(
                        session,
                        Box::new(|bytes| match op(&bytes) {
                            f::users::GetUsers::CONSTRUCTOR_ID => {
                                Ok(vec![user(5, true)].to_bytes())
                            }
                            COMMON => {
                                let request =
                                    f::updates::GetDifference::from_boxed_bytes(&bytes).unwrap();
                                assert_eq!(request.pts, 10);
                                assert_eq!(request.date, 5);
                                Ok(empty_common())
                            }
                            other => panic!("unexpected RPC {other:x}"),
                        }),
                    )
                })
                .await
                .unwrap();
            assert!(c.boxes.get_difference().is_some());
            assert_eq!(c.boxes.session_state().seq, 3);
            c.recover().await.unwrap();
            assert!(c.boxes.get_difference().is_none());
        }
    }
}

#[tokio::test]
async fn common_sequence_survives_partial_progress_and_rejects_stale_final_replies() {
    let slice = |pts, seq| {
        e::updates::Difference::Slice(t::updates::DifferenceSlice {
            new_messages: vec![],
            new_encrypted_messages: vec![],
            other_updates: vec![],
            chats: vec![],
            users: vec![],
            intermediate_state: t::updates::State {
                pts,
                seq,
                date: 6,
                ..state()
            }
            .into(),
        })
        .to_bytes()
    };
    let stale = e::updates::Difference::Difference(t::updates::Difference {
        new_messages: vec![text(90).into()],
        new_encrypted_messages: vec![],
        other_updates: vec![],
        chats: vec![],
        users: vec![],
        state: t::updates::State {
            pts: 14,
            seq: 3,
            date: 6,
            ..state()
        }
        .into(),
    });
    let empty = |seq| {
        e::updates::Difference::Empty(t::updates::DifferenceEmpty { date: 6, seq }).to_bytes()
    };
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let responses = scripted(vec![
        (COMMON, Ok(slice(11, 0))),
        (COMMON, Ok(slice(12, 2))),
        (COMMON, Ok(slice(13, 4))),
        (COMMON, Ok(stale.to_bytes())),
        (COMMON, Ok(empty(3))),
        (COMMON, Ok(empty(4))),
    ]);
    let mut c = authorized_fixture(&a, responses).await;
    c.process(input(UpdatesLike::ConnectionClosed))
        .await
        .unwrap();
    for (pts, seq) in [(11, 3), (12, 3), (13, 4)] {
        c.recover().await.unwrap();
        assert_eq!(c.boxes.get_difference().unwrap().pts, pts);
        assert_eq!(c.boxes.get_difference().unwrap().date, 6);
        assert_eq!(c.boxes.session_state().seq, seq);
    }
    for _ in 0..2 {
        assert_eq!(c.recover().await, Err(Failure::Protocol));
        assert_eq!(c.boxes.get_difference().unwrap().pts, 13);
        assert_eq!(c.boxes.session_state().seq, 4);
        assert!(events.try_recv().is_err());
    }
    c.recover().await.unwrap();
    assert!(c.boxes.get_difference().is_none());
    assert_eq!(c.boxes.session_state().seq, 4);
}

#[tokio::test]
async fn empty_difference_cannot_undo_a_live_date_advance() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let empty = |date| {
        e::updates::Difference::Empty(t::updates::DifferenceEmpty { date, seq: 3 }).to_bytes()
    };
    let script = scripted(vec![(COMMON, Ok(empty(7))), (COMMON, Ok(empty(8)))]);
    let mut c = authorized_fixture(&a, script).await;
    let row = t::UpdateNewMessage {
        message: text(90).into(),
        pts: 11,
        pts_count: 1,
    };
    c.process(input(UpdatesLike::Updates(e::Updates::UpdateShort(
        t::UpdateShort {
            update: row.into(),
            date: 8,
        },
    ))))
    .await
    .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Message(_))));
    c.process(input(UpdatesLike::ConnectionClosed))
        .await
        .unwrap();
    assert_eq!(c.boxes.get_difference().unwrap().date, 8);
    assert_eq!(c.recover().await, Err(Failure::Protocol));
    assert_eq!(c.boxes.get_difference().unwrap().date, 8);
    assert!(events.try_recv().is_err());
    c.recover().await.unwrap();
    assert!(c.boxes.get_difference().is_none());
    assert_eq!(c.boxes.session_state().date, 8);
    assert_eq!(c.boxes.session_state().pts, 11);
}

#[tokio::test]
async fn ambiguous_denial_does_not_forget_the_channel_interval() {
    let vault = Arc::new(TestVault::default());
    {
        let (a, mut events) = account(vault.clone());
        let mut c = with_channel(
            &a,
            scripted(vec![(CDIFF, Err(RpcFailure::Other(Failure::Denied)))]),
        )
        .await;
        c.process(input(short(hint(CH, Some(510))))).await.unwrap();
        c.recover().await.unwrap();
        assert!(c.boxes.get_channel_difference().is_none());
        assert!(events.try_recv().is_err());
        c.dirty = true;
        c.flush().await.unwrap();
        c.process(input(short(hint(CH, Some(520))))).await.unwrap();
        assert_eq!(c.boxes.get_channel_difference().unwrap().pts, 500);
    }
    let (a, _events) = account(vault);
    let mut c = a
        .connect(|session, _, _| {
            Wire::fixture(
                session,
                scripted(vec![
                    (
                        f::users::GetUsers::CONSTRUCTOR_ID,
                        Ok(vec![user(5, true)].to_bytes()),
                    ),
                    (COMMON, Ok(empty_common())),
                    (CDIFF, Ok(page(true, 520, vec![], vec![]))),
                ]),
            )
        })
        .await
        .unwrap();
    c.recover().await.unwrap();
    assert_eq!(c.boxes.get_channel_difference().unwrap().pts, 500);
    c.recover().await.unwrap();
    assert!(c.boxes.get_channel_difference().is_none());
}

#[tokio::test]
async fn channel_server_error_retries_without_another_socket_packet() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = with_channel(
        &a,
        scripted(vec![
            (CDIFF, Err(RpcFailure::Other(Failure::Server))),
            (CDIFF, Err(RpcFailure::Other(Failure::Server))),
            (
                CDIFF,
                Ok(page(
                    true,
                    503,
                    vec![],
                    (61..=63).map(|id| post_in(CH, id).into()).collect(),
                )),
            ),
        ]),
    )
    .await;
    for pts in [502, 503] {
        c.process(input(short(new_post(post_in(CH, pts - 440).into(), pts))))
            .await
            .unwrap();
    }
    c.recovery
        .promote(&mut c.boxes, Instant::now() + Duration::from_secs(1));
    for seconds in [5, 10] {
        assert_eq!(c.boxes.get_channel_difference().unwrap().pts, 500);
        let before = Instant::now();
        c.recover().await.unwrap();
        let due = c.recovery.promote(&mut c.boxes, before).unwrap();
        assert!(c.difference_deadline() <= due);
        assert!(due >= before + Duration::from_secs(seconds));
        assert!(due <= Instant::now() + Duration::from_secs(seconds));
        assert!(events.try_recv().is_err());
        assert!(c.boxes.get_channel_difference().is_none());
        c.recovery.promote(&mut c.boxes, due);
    }
    c.recover().await.unwrap();
    for id in 61..=63 {
        assert!(matches!(events.try_recv(),Ok(Event::Message(row)) if row.id == MessageId(id)));
    }
    assert!(events.try_recv().is_err());
    c.recovery
        .promote(&mut c.boxes, Instant::now() + Duration::from_secs(600));
    assert!(c.boxes.get_channel_difference().is_none());
}

#[tokio::test]
async fn waiting_channel_allows_a_neighbour_then_honours_the_method_limit() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = with_channel(
        &a,
        scripted(vec![
            (CDIFF, Err(RpcFailure::Other(Failure::Server))),
            (CDIFF, Err(RpcFailure::Other(Failure::FloodWait(300)))),
            (COMMON, Ok(empty_common())),
        ]),
    )
    .await;
    c.wire
        .session
        .cache_peer(channel_info(CH + 1))
        .await
        .unwrap();
    c.boxes.try_set_channel_state(CH + 1, 700);
    c.process(input(short(hint(CH, None)))).await.unwrap();
    c.sync().await.unwrap();
    let due = c.difference_deadline();
    c.process(input(short(hint(CH, Some(580))))).await.unwrap();
    assert!(c.boxes.get_channel_difference().is_none());
    c.process(input(short(hint(CH + 1, None)))).await.unwrap();
    assert_eq!(c.boxes.get_channel_difference().unwrap().pts, 700);
    c.next_difference = Instant::now();
    c.sync().await.unwrap();
    let limit = c.wire.limits.ready_at(CDIFF).unwrap();
    c.recovery.promote(&mut c.boxes, due);
    c.process(input(UpdatesLike::ConnectionClosed))
        .await
        .unwrap();
    c.next_difference = Instant::now();
    c.sync().await.unwrap();
    assert!(c.boxes.get_difference().is_none());
    assert_eq!(c.difference_deadline(), limit);
    assert_eq!(c.difference_deadline(), limit);
}
