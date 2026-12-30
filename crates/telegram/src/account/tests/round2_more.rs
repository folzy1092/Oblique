// SPDX-License-Identifier: GPL-3.0-or-later
// Further probes for PR #21, update recovery. Synthetic data only.
// Every test states the wanted behaviour, so a failure is a defect.
use super::*;

const DIFF: u32 = f::updates::GetDifference::CONSTRUCTOR_ID;
const CDIFF: u32 = f::updates::GetChannelDifference::CONSTRUCTOR_ID;
const USERS: u32 = f::users::GetUsers::CONSTRUCTOR_ID;
const HISTORY: u32 = f::messages::GetHistory::CONSTRUCTOR_ID;
const CHANNEL: i64 = 42;

fn ctor(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}
fn empty() -> Vec<u8> {
    e::updates::Difference::Empty(t::updates::DifferenceEmpty { date: 6, seq: 3 }).to_bytes()
}
fn packet(update: e::Update) -> UpdatesLike {
    UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort { update, date: 77 }))
}
fn channel_text(id: i32) -> t::Message {
    let mut m = text(id);
    m.peer_id = t::PeerChannel {
        channel_id: CHANNEL,
    }
    .into();
    m
}
fn post(id: i32, pts: i32) -> e::Update {
    t::UpdateNewChannelMessage {
        message: channel_text(id).into(),
        pts,
        pts_count: 1,
    }
    .into()
}
fn label(event: &Event) -> String {
    match event {
        Event::Auth(a) => format!("{a:?}"),
        Event::Failed(f) => format!("Failed({f:?})"),
        Event::HistoryFailed { error, .. } => format!("HistoryFailed({error:?})"),
        Event::Message(m) if m.edited => format!("Edited({})", m.id.0),
        Event::Message(m) => format!("Message({})", m.id.0),
        Event::Deleted { ids, .. } => {
            format!("Deleted({:?})", ids.iter().map(|i| i.0).collect::<Vec<_>>())
        }
        Event::Inbox {
            through, unread, ..
        } => format!("Inbox({}, unread {unread})", through.0),
        _ => "other".into(),
    }
}
async fn pump(c: &mut Connected<'_>, time: Duration) -> Result<(), Failure> {
    let (_tx, mut commands) = mpsc::channel(1);
    let until = tokio::time::Instant::now() + time;
    loop {
        match tokio::time::timeout_at(until, c.next(&mut commands, 0)).await {
            Err(_) => return Ok(()),
            Ok(input) => c.process(input?).await?,
        }
    }
}
async fn channel_account<'a>(a: &'a Account, script: Script) -> Connected<'a> {
    let mut c = authorized_fixture(a, scripted(vec![])).await;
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
    c.wire = Wire::fixture_active(c.wire.session.clone(), script);
    c
}
fn drain(events: &mut mpsc::Receiver<Event>) -> Vec<String> {
    std::iter::from_fn(|| events.try_recv().ok())
        .map(|e| label(&e))
        .collect()
}
fn difference(last: bool, pts: i32, new: Vec<e::Message>, other: Vec<e::Update>) -> Vec<u8> {
    e::updates::ChannelDifference::Difference(t::updates::ChannelDifference {
        r#final: last,
        pts,
        timeout: None,
        new_messages: new,
        other_updates: other,
        chats: vec![],
        users: vec![],
    })
    .to_bytes()
}
fn edits() -> Vec<e::Update> {
    let mut edited = channel_text(60);
    edited.edit_date = Some(200);
    edited.message = "new text".into();
    vec![
        t::UpdateEditChannelMessage {
            message: edited.into(),
            pts: 501,
            pts_count: 1,
        }
        .into(),
        t::UpdateDeleteChannelMessages {
            channel_id: CHANNEL,
            messages: vec![61],
            pts: 502,
            pts_count: 1,
        }
        .into(),
    ]
}

/// A post was edited and another deleted while one packet was missed.
/// getChannelDifference(500) returns both with their own pts, plus post 62.
async fn missed_edit_and_delete(split: bool) -> Vec<String> {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let calls = std::cell::Cell::new(0);
    let mut c = channel_account(
        &a,
        Box::new(move |b| {
            assert_eq!(ctor(&b), CDIFF);
            calls.set(calls.get() + 1);
            Ok(match (split, calls.get()) {
                (false, 1) => difference(true, 503, vec![channel_text(62).into()], edits()),
                (true, 1) => difference(false, 503, vec![channel_text(62).into()], edits()),
                _ => difference(true, 503, vec![], vec![]),
            })
        }),
    )
    .await;
    // Only the last of three updates reached the client.
    c.process(Input::Update(Box::new(packet(post(62, 503)))))
        .await
        .unwrap();
    pump(&mut c, Duration::from_secs(2)).await.unwrap();
    let pts = c.boxes.session_state().channels[0].pts;
    let shown = drain(&mut events);
    println!("m1 split={split} events {shown:?}, saved pts {pts}");
    shown
}
#[tokio::test]
async fn m1_edits_and_deletions_in_a_final_channel_difference_are_applied() {
    let split = missed_edit_and_delete(true).await;
    assert!(split.contains(&"Edited(60)".into()) && split.contains(&"Deleted([61])".into()));
    let last = missed_edit_and_delete(false).await;
    assert!(
        last.contains(&"Edited(60)".into()) && last.contains(&"Deleted([61])".into()),
        "{last:?}"
    );
}

// The channel was read on another device while the socket was closed.
#[tokio::test]
async fn m2_a_channel_read_receipt_from_the_common_difference_survives() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let log = Rc::new(RefCell::new(vec![]));
    let trace = log.clone();
    let mut c = channel_account(
        &a,
        Box::new(move |b| {
            trace.borrow_mut().push(ctor(&b));
            Ok(match ctor(&b) {
                DIFF => e::updates::Difference::Difference(t::updates::Difference {
                    new_messages: vec![],
                    new_encrypted_messages: vec![],
                    other_updates: vec![
                        t::UpdateReadChannelInbox {
                            folder_id: None,
                            channel_id: CHANNEL,
                            max_id: 63,
                            still_unread_count: 0,
                            pts: 503,
                        }
                        .into(),
                    ],
                    chats: vec![],
                    users: vec![],
                    state: state().into(),
                })
                .to_bytes(),
                CDIFF => difference(
                    true,
                    503,
                    vec![
                        channel_text(61).into(),
                        channel_text(62).into(),
                        channel_text(63).into(),
                    ],
                    vec![],
                ),
                _ => panic!(),
            })
        }),
    )
    .await;
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    pump(&mut c, Duration::from_secs(3)).await.unwrap();
    let shown = drain(&mut events);
    println!("m2 requests {:x?} events {shown:?}", log.borrow());
    assert!(shown.iter().any(|e| e.starts_with("Inbox(63")), "{shown:?}");
}

// Order of a partial read receipt and the messages it already counts.
#[tokio::test]
async fn m3_partial_receipt_is_delivered_after_the_missed_messages() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(
            DIFF,
            Ok(e::updates::Difference::Difference(t::updates::Difference {
                new_messages: (11..=15).map(|id| text(id).into()).collect(),
                new_encrypted_messages: vec![],
                other_updates: vec![
                    t::UpdateReadHistoryInbox {
                        folder_id: None,
                        peer: peer(),
                        top_msg_id: None,
                        max_id: 13,
                        still_unread_count: 2,
                        pts: 16,
                        pts_count: 1,
                    }
                    .into(),
                ],
                chats: vec![],
                users: vec![],
                state: t::updates::State { pts: 16, ..state() }.into(),
            })
            .to_bytes()),
        )]),
    )
    .await;
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    c.process(Input::Deadline).await.unwrap();
    let shown = drain(&mut events);
    println!("m3 {shown:?}");
    assert_eq!(
        shown.last().map(String::as_str),
        Some("Inbox(13, unread 2)")
    );
}

// One chat's history answers 500 (HISTORY_GET_FAILED). Desktop restores the
// open chat after every reconnect, so it asks again each time.
#[tokio::test]
async fn m4_a_500_on_one_history_does_not_close_the_account() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let began = Instant::now();
    let connects = Rc::new(RefCell::new(vec![]));
    let times = connects.clone();
    let (tx, commands) = mpsc::channel(4);
    let worker = a.run_with_transport(commands, move |session, _, _| {
        times.borrow_mut().push(began.elapsed().as_secs_f32());
        Wire::fixture_active(
            session,
            Box::new(|b| match ctor(&b) {
                USERS => Ok(vec![user(5, true)].to_bytes()),
                DIFF => Ok(empty()),
                HISTORY => Err(RpcFailure::Other(Failure::Server)),
                other => panic!("{other:x}"),
            }),
        )
    });
    let log = Rc::new(RefCell::new(vec![]));
    let sink = log.clone();
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        let mut generation = 0;
        while let Some(event) = events.recv().await {
            sink.borrow_mut().push(label(&event));
            if matches!(event, Event::Auth(Auth::Authorized)) {
                generation += 1;
                tx.send(Dispatch {
                    observed: generation,
                    command: Command::History {
                        peer: PeerId(5),
                        before: None,
                        request: generation,
                    },
                })
                .await
                .unwrap();
            }
        }
    };
    tokio::select! {
        r = worker => panic!("worker ended {r:?}"),
        _ = ui => (),
        _ = tokio::time::sleep(Duration::from_secs(15)) => (),
    }
    println!(
        "m4 connects {:?} events {:?}",
        connects.borrow(),
        log.borrow()
    );
    assert_eq!(connects.borrow().len(), 1);
}

// The same receipt on a live socket: post 63 (pts 503) was read on the phone,
// but its packet and the two before it never arrived here.
#[tokio::test]
async fn m2b_a_live_channel_read_receipt_survives_the_gap_it_reveals() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = channel_account(
        &a,
        Box::new(move |b| {
            assert_eq!(ctor(&b), CDIFF);
            Ok(difference(
                true,
                503,
                vec![
                    channel_text(61).into(),
                    channel_text(62).into(),
                    channel_text(63).into(),
                ],
                vec![],
            ))
        }),
    )
    .await;
    c.process(Input::Update(Box::new(packet(
        t::UpdateReadChannelInbox {
            folder_id: None,
            channel_id: CHANNEL,
            max_id: 63,
            still_unread_count: 0,
            pts: 503,
        }
        .into(),
    ))))
    .await
    .unwrap();
    pump(&mut c, Duration::from_secs(3)).await.unwrap();
    let shown = drain(&mut events);
    println!("m2b events {shown:?}");
    assert!(shown.iter().any(|e| e.starts_with("Inbox(63")), "{shown:?}");
}

// Disconnect while an automatic reconnect waits for a silent server.
#[tokio::test]
async fn m5_disconnect_is_not_blocked_by_a_silent_reconnect() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(4);
    let mut n = 0;
    let (started, hanging) = tokio::sync::oneshot::channel();
    let mut started = Some(started);
    let worker = a.run_with_transport(commands, move |session, _, _| {
        n += 1;
        if n == 1 {
            Wire::fixture(
                session,
                Box::new(|b| match ctor(&b) {
                    USERS => Ok(vec![user(5, true)].to_bytes()),
                    DIFF => Ok(empty()),
                    _ => panic!(),
                }),
            )
        } else {
            Wire::fixture_pending(session, started.take().unwrap())
        }
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        hanging.await.unwrap();
        while events.try_recv().is_ok() {}
        tx.send(disconnected(Command::Disconnect)).await.unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(5), events.recv()).await;
        println!("m5 reply to Disconnect within 5 s: {}", reply.is_ok());
        assert!(reply.is_ok());
    };
    tokio::select! {
        r = worker => panic!("worker ended {r:?}"),
        _ = ui => (),
    }
}

/// Grammers 0.12 notes that Telegram really sends
/// updateNewChannelMessage(messageEmpty) without a peer and ignores it.
fn erased() -> e::Update {
    t::UpdateNewChannelMessage {
        message: t::MessageEmpty {
            id: 70,
            peer_id: None,
        }
        .into(),
        pts: 501,
        pts_count: 1,
    }
    .into()
}
async fn erased_channel_message(live: bool, manual: bool) -> (Vec<f32>, Vec<String>) {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let began = Instant::now();
    let connects = Rc::new(RefCell::new(vec![]));
    let times = connects.clone();
    let (tx, commands) = mpsc::channel(4);
    let (packets, incoming) = mpsc::channel(4);
    let mut incoming = Some(incoming);
    let worker = a.run_with_transport(commands, move |session, _, _| {
        times.borrow_mut().push(began.elapsed().as_secs_f32());
        let script: Script = Box::new(move |b| match ctor(&b) {
            USERS => Ok(vec![user(5, true)].to_bytes()),
            DIFF if live => Ok(empty()),
            DIFF => Ok(e::updates::Difference::Difference(t::updates::Difference {
                new_messages: vec![],
                new_encrypted_messages: vec![],
                other_updates: vec![erased()],
                chats: vec![],
                users: vec![],
                state: state().into(),
            })
            .to_bytes()),
            other => panic!("{other:x}"),
        });
        match incoming.take() {
            Some(incoming) => Wire::fixture_with(session, script, incoming),
            None => Wire::fixture_active(session, script),
        }
    });
    let log = Rc::new(RefCell::new(vec![]));
    let sink = log.clone();
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        if live {
            packets.send(packet(erased())).await.unwrap();
        }
        while let Some(event) = events.recv().await {
            sink.borrow_mut().push(label(&event));
            // The user presses "connect again" after every failure.
            if manual && matches!(event, Event::Failed(_)) && sink.borrow().len() < 12 {
                tx.send(disconnected(Command::Connect)).await.unwrap();
            }
        }
        drop(packets);
    };
    tokio::select! {
        r = worker => panic!("worker ended {r:?}"),
        _ = ui => (),
        _ = tokio::time::sleep(Duration::from_secs(6)) => (),
    }
    let out = (connects.borrow().clone(), log.borrow().clone());
    out
}
#[tokio::test]
async fn m6_an_empty_channel_message_does_not_close_the_account() {
    let (times, log) = erased_channel_message(true, false).await;
    println!("m6 live packet: connects {times:?} events {log:?}");
    assert_eq!(log.last().map(String::as_str), Some("Authorized"));
}
#[tokio::test]
async fn m6b_an_empty_channel_message_in_a_difference_does_not_lock_the_account() {
    let (times, log) = erased_channel_message(false, true).await;
    println!("m6b difference, manual reconnects: connects {times:?} events {log:?}");
    assert_eq!(log.last().map(String::as_str), Some("Authorized"));
}
