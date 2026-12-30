// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent review probes for b675321, 542dcd7 and 9ccab76. Synthetic only.
//! Each probe asserts the EXPECTED behaviour, so a failure demonstrates a defect.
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

fn container(updates: Vec<e::Update>) -> UpdatesLike {
    UpdatesLike::Updates(e::Updates::Updates(t::Updates {
        updates,
        users: vec![],
        chats: vec![],
        date: 6,
        seq: 0,
    }))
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

fn edit_post(message: e::Message, pts: i32) -> e::Update {
    t::UpdateEditChannelMessage {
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
            Event::Message(m) => format!("Message({}, edited={}, {:?})", m.id.0, m.edited, m.text),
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

/// P-C. Benign server variations must not take the whole account offline.
async fn page_result(other: Vec<e::Update>, rows: Vec<e::Message>) -> Result<Vec<String>, Failure> {
    let bytes = page(true, 503, other.clone(), rows.clone());
    assert_eq!(
        e::updates::ChannelDifference::from_bytes(&bytes)
            .unwrap()
            .to_bytes(),
        bytes,
        "invalid fixture"
    );
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = with_channel(
        &a,
        scripted(vec![(CDIFF, Ok(page(true, 503, other, rows)))]),
    )
    .await;
    c.process(input(short(hint(CH, None)))).await.unwrap();
    c.recover().await?;
    Ok(drain(&mut events))
}

#[tokio::test]
async fn c1_same_post_with_a_newer_view_count_in_the_second_vector() {
    let mut first = post_in(CH, 60);
    (first.views, first.forwards) = (Some(10), Some(0));
    let mut second = first.clone();
    second.views = Some(11);
    let result = page_result(vec![new_post(first.into(), 501)], vec![second.into()]).await;
    println!("C1 {result:?}");
    assert!(result.is_ok());
}

#[tokio::test]
async fn c2_same_post_twice_in_new_messages_with_another_view_count() {
    let mut first = post_in(CH, 60);
    (first.views, first.forwards) = (Some(10), Some(0));
    let mut second = first.clone();
    second.views = Some(11);
    let result = page_result(vec![], vec![first.into(), second.into()]).await;
    println!("C2 {result:?}");
    assert!(result.is_ok());
}

#[tokio::test]
async fn c3_unordered_update_without_a_pts_value() {
    // Grammers documents pts/qts 0 as "ignore the ordering" and handles it.
    let result = page_result(vec![edit_post(post_in(CH, 60).into(), 0)], vec![]).await;
    println!("C3 {result:?}");
    assert!(result.is_ok());
}

/// C4. The rejected page is served again after every reconnect.
#[tokio::test]
async fn c4_rejected_page_does_not_lock_the_account_out() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    {
        let mut c = with_channel(&a, scripted(vec![])).await;
        c.dirty = true;
        c.flush().await.unwrap();
    }
    let (tx, commands) = mpsc::channel(4);
    let worker = a.run_with_transport(commands, move |session, _, _| {
        Wire::fixture_active(
            session,
            Box::new(|bytes| match op(&bytes) {
                f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                COMMON => Ok(empty_common()),
                CDIFF => {
                    let mut first = post_in(CH, 60);
                    (first.views, first.forwards) = (Some(10), Some(0));
                    let mut second = first.clone();
                    second.views = Some(11);
                    Ok(page(
                        true,
                        503,
                        vec![new_post(first.into(), 501)],
                        vec![second.into()],
                    ))
                }
                other => panic!("unexpected RPC {other:x}"),
            }),
        )
    });
    let ui = async {
        let mut log = Vec::new();
        for _ in 0..3 {
            tx.send(disconnected(Command::Connect)).await.unwrap();
            tokio::time::sleep(Duration::from_millis(900)).await;
            log.push(drain(&mut events));
        }
        log
    };
    let log = tokio::select! {
        result = worker => panic!("actor ended: {result:?}"),
        result = ui => result,
    };
    println!("C4 three manual connects: {log:?}");
    assert!(!log[2].iter().any(|e| e.contains("Offline")));
}

/// P-D. The same edit/deletion guarantee for private chats in the common page.
#[tokio::test]
async fn d1_common_page_cannot_undo_an_edit_or_restore_a_deletion() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut edited = text(60);
    edited.edit_date = Some(8);
    edited.message = "changed".into();
    let reply = e::updates::Difference::Difference(t::updates::Difference {
        new_messages: vec![text(60).into(), text(61).into(), text(62).into()],
        new_encrypted_messages: vec![],
        other_updates: vec![
            t::UpdateEditMessage {
                message: edited.into(),
                pts: 14,
                pts_count: 1,
            }
            .into(),
            t::UpdateDeleteMessages {
                messages: vec![61],
                pts: 15,
                pts_count: 1,
            }
            .into(),
        ],
        users: vec![],
        chats: vec![],
        state: t::updates::State { pts: 15, ..state() }.into(),
    });
    let mut c = authorized_fixture(&a, scripted(vec![(COMMON, Ok(reply.to_bytes()))])).await;
    c.process(input(UpdatesLike::ConnectionClosed))
        .await
        .unwrap();
    c.recover().await.unwrap();
    let events = drain(&mut events);
    println!("D1 {events:?}");
    let last = |id: &str| events.iter().rfind(|e| e.contains(id)).unwrap().clone();
    assert!(last("60").contains("changed"), "{events:?}");
    assert!(last("61").starts_with("Deleted"), "{events:?}");
}

/// P-E. A cursor established earlier in the same container is still the local cursor.
#[tokio::test]
async fn e1_hint_after_the_first_post_of_a_channel_in_one_container() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.process(input(container(vec![
        new_post(post_in(99, 5).into(), 100),
        hint(99, Some(120)),
    ])))
    .await
    .unwrap();
    let request = c.boxes.get_channel_difference().unwrap();
    println!(
        "E1 {:?}; requests from pts {}",
        drain(&mut events),
        request.pts
    );
    assert_eq!(request.pts, 100);
}

/// P-F. A partial page without progress must not be repeated forever.
#[tokio::test]
async fn f1_partial_channel_page_without_progress_ends() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let calls = std::rc::Rc::new(Cell::new(0));
    let count = calls.clone();
    let mut c = with_channel(
        &a,
        Box::new(move |bytes| {
            assert_eq!(op(&bytes), CDIFF);
            count.set(count.get() + 1);
            Ok(page(false, 500, vec![], vec![post_in(CH, 60).into()]))
        }),
    )
    .await;
    c.process(input(short(hint(CH, None)))).await.unwrap();
    for _ in 0..50 {
        c.next_difference = Instant::now();
        c.sync().await.unwrap();
    }
    println!(
        "F1 calls {}; rows delivered {}",
        calls.get(),
        drain(&mut events).len()
    );
    assert!(calls.get() < 5);
}

/// P-G. Grammers advances its shared deadline past another entry's gap.
/// Two channels, two overlapping gaps. The first closes by itself.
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

/// P-H. A server hint with pts 0 (TDLib treats it as absent) stops the account.
#[tokio::test]
async fn h1_hint_with_zero_pts_is_treated_as_absent() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = with_channel(&a, scripted(vec![])).await;
    let result = c.process(input(short(hint(CH, Some(0))))).await;
    println!("H1 {result:?}");
    assert!(result.is_ok());
}

/// P-I. New unread post that was edited during the gap: which events reach the UI?
#[tokio::test]
async fn i1_unseen_post_edited_in_the_gap_is_still_announced_as_new() {
    let mut edited = post_in(CH, 60);
    edited.edit_date = Some(8);
    edited.message = "changed".into();
    let events = page_result(
        vec![edit_post(edited.into(), 502)],
        vec![post_in(CH, 60).into()],
    )
    .await
    .unwrap();
    println!("I1 {events:?}");
    assert!(events.iter().any(|e| e.contains("edited=false")));
}

/// P-J. A common slice whose state goes backwards must not poison the saved cursor.
#[tokio::test]
async fn j1_common_state_cannot_go_back_and_lock_the_saved_session() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let reply = e::updates::Difference::Difference(t::updates::Difference {
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: vec![],
        users: vec![],
        chats: vec![],
        state: t::updates::State { pts: 0, ..state() }.into(),
    });
    let mut c = authorized_fixture(&a, scripted(vec![(COMMON, Ok(reply.to_bytes()))])).await;
    c.process(input(UpdatesLike::ConnectionClosed))
        .await
        .unwrap();
    let recovered = c.recover().await;
    let flushed = c.flush().await;
    drop(c);
    let reopened = a
        .connect(|session, _, _| Wire::fixture(session, scripted(vec![])))
        .await
        .map(|_| ());
    println!("J1 recover {recovered:?}; flush {flushed:?}; next start {reopened:?}");
    assert!(recovered.is_err());
}

/// P-K. Crash before the next checkpoint: the previous cursor must be reused.
#[tokio::test]
async fn k1_cancelled_delivery_never_saves_the_new_channel_cursor() {
    let vault = Arc::new(TestVault::default());
    let (tx, mut events) = mpsc::channel(1);
    let a = Account::new(
        AccountId(2),
        vault.clone(),
        credentials(),
        Network::default(),
        tx,
    );
    let rows = (60..70).map(|id| post_in(CH, id).into()).collect();
    let mut c = with_channel(
        &a,
        scripted(vec![(CDIFF, Ok(page(true, 510, vec![], rows)))]),
    )
    .await;
    c.dirty = true;
    c.flush().await.unwrap();
    c.process(input(short(hint(CH, None)))).await.unwrap();
    // The UI reads one row, then the worker is cancelled inside emit().
    let got = tokio::select! {
        r = c.recover() => panic!("not blocked: {r:?}"),
        first = async {
            let e = events.recv().await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            e
        } => first,
    };
    assert!(matches!(got, Some(Event::Message(_))));
    println!("K1 in memory {}", c.boxes.session_state().channels[0].pts);
    drop(c);
    let saved = AccountSession::open(vault.as_ref(), a.id, 1).unwrap();
    let pts = saved.updates_state().await.unwrap().channels[0].pts;
    println!("K1 saved {pts}");
    assert_eq!(pts, 500);
}

/// P-A3. The held channel posts arrive once common recovery succeeds (delay, not loss).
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
async fn b2_sequenced_packets_are_visible_while_common_is_refused() {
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
    let events = drain(&mut events);
    println!("B2 events {events:?}");
    assert!(!events.is_empty());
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

/// P-N. One 500 for a channel difference: when is the gap retried?
#[tokio::test]
async fn n1_channel_500_is_retried_soon() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = with_channel(
        &a,
        scripted(vec![(CDIFF, Err(RpcFailure::Other(Failure::Server)))]),
    )
    .await;
    c.process(input(short(hint(CH, Some(510))))).await.unwrap();
    c.sync().await.unwrap();
    let due = c
        .difference_deadline()
        .saturating_duration_since(Instant::now());
    println!(
        "N1 pending {}; next wake in {due:?}",
        c.boxes.get_channel_difference().is_some()
    );
    assert!(due < Duration::from_secs(120));
}

/// P-O. A malformed page must be rejected before any of it is shown.
#[tokio::test]
async fn o1_malformed_read_mark_does_not_publish_half_a_page() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let read = t::UpdateReadChannelInbox {
        folder_id: None,
        channel_id: CH,
        max_id: -1,
        still_unread_count: 0,
        pts: 502,
    };
    let removed = t::UpdateDeleteChannelMessages {
        channel_id: CH,
        messages: vec![61],
        pts: 501,
        pts_count: 1,
    };
    let mut c = with_channel(
        &a,
        scripted(vec![(
            CDIFF,
            Ok(page(true, 503, vec![removed.into(), read.into()], vec![])),
        )]),
    )
    .await;
    c.process(input(short(hint(CH, None)))).await.unwrap();
    let result = c.recover().await;
    let events = drain(&mut events);
    println!(
        "O1 {result:?}; published {events:?}; pts {}",
        c.boxes.session_state().channels[0].pts
    );
    assert!(events.is_empty());
}

/// P-P. A refused channel read forgets the cursor. The next hint then skips the interval.
#[tokio::test]
async fn p1_refused_channel_read_tells_the_view_about_the_skipped_interval() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = with_channel(
        &a,
        scripted(vec![(CDIFF, Err(RpcFailure::Other(Failure::Denied)))]),
    )
    .await;
    c.process(input(short(hint(CH, Some(510))))).await.unwrap();
    c.sync().await.unwrap();
    c.process(input(short(hint(CH, Some(520))))).await.unwrap();
    let next = c.boxes.get_channel_difference().unwrap().pts;
    let events = drain(&mut events);
    println!("P1 next request from pts {next}; events {events:?}");
    assert!(next == 500 || events.contains(&"HistoryReset".to_string()));
}

/// P-R. User commands and a later revocation while getDifference is refused.
#[tokio::test]
async fn r1_commands_work_and_revocation_is_visible_during_backoff() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(4);
    let count = std::rc::Rc::new(Cell::new(0));
    let calls = count.clone();
    let worker = a.run_with_transport(commands, move |session, _, _| {
        let calls = calls.clone();
        Wire::fixture_active(
            session,
            Box::new(move |bytes| match op(&bytes) {
                f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                COMMON => {
                    calls.set(calls.get() + 1);
                    Err(RpcFailure::Other(if calls.get() < 2 {
                        Failure::Server
                    } else {
                        Failure::Revoked
                    }))
                }
                f::messages::GetHistory::CONSTRUCTOR_ID => {
                    Ok(e::messages::Messages::Messages(t::messages::Messages {
                        messages: vec![text(33).into()],
                        chats: vec![],
                        topics: vec![],
                        users: vec![user(6, false)],
                    })
                    .to_bytes())
                }
                other => panic!("unexpected RPC {other:x}"),
            }),
        )
    });
    let ui = async {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        drain(&mut events);
        let at = Instant::now();
        tx.send(Dispatch {
            observed: 1,
            history_seen: 0,
            command: Command::History {
                peer: PeerId(6),
                request: 1,
                before: None,
            },
        })
        .await
        .unwrap();
        assert!(matches!(events.recv().await, Some(Event::History { .. })));
        let latency = at.elapsed();
        tokio::time::sleep(Duration::from_secs(4)).await;
        (latency, drain(&mut events))
    };
    let (latency, rest) = tokio::select! {
        result = worker => panic!("actor ended: {result:?}"),
        result = ui => result,
    };
    println!(
        "R1 history latency {latency:?}; getDifference calls {}; then {rest:?}",
        count.get()
    );
    assert!(latency < Duration::from_millis(500));
    assert_eq!(count.get(), 2);
    assert!(rest.iter().any(|e| e.contains("Revoked")));
}
