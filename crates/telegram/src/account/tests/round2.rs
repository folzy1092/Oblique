// SPDX-License-Identifier: GPL-3.0-or-later
// Verification probes for PR #21, update recovery. Synthetic data only.
// Every test states the wanted behaviour, so a failure is a defect.
use super::*;
use std::cell::Cell;

const DIFF: u32 = f::updates::GetDifference::CONSTRUCTOR_ID;
const CDIFF: u32 = f::updates::GetChannelDifference::CONSTRUCTOR_ID;
const USERS: u32 = f::users::GetUsers::CONSTRUCTOR_ID;
const CHANNEL: i64 = 42;

fn ctor(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}
fn empty() -> Vec<u8> {
    e::updates::Difference::Empty(t::updates::DifferenceEmpty { date: 6, seq: 3 }).to_bytes()
}
fn channel_peer(id: i64) -> PeerInfo {
    PeerInfo::Channel {
        id,
        auth: Some(grammers_session::types::PeerAuth::from_hash(1)),
        kind: Some(grammers_session::types::ChannelKind::Megagroup),
    }
}
fn packet(update: e::Update) -> UpdatesLike {
    UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort { update, date: 77 }))
}
fn private(id: i32, pts: i32) -> UpdatesLike {
    packet(
        t::UpdateNewMessage {
            message: text(id).into(),
            pts,
            pts_count: 1,
        }
        .into(),
    )
}
fn post(id: i32, pts: i32) -> UpdatesLike {
    let mut m = text(id);
    m.peer_id = t::PeerChannel {
        channel_id: CHANNEL,
    }
    .into();
    packet(
        t::UpdateNewChannelMessage {
            message: m.into(),
            pts,
            pts_count: 1,
        }
        .into(),
    )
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
fn label(event: &Event) -> String {
    match event {
        Event::Auth(a) => format!("{a:?}"),
        Event::Failed(f) => format!("Failed({f:?})"),
        Event::Message(m) => format!("Message({})", m.id.0),
        _ => "other".into(),
    }
}

/// Connect, run the actor for `time`, return (connect seconds, events).
async fn actor(
    prepare: impl AsyncFnOnce(&mut Connected<'_>),
    close_first: bool,
    time: Duration,
    reply: impl Fn(usize, &[u8]) -> Result<Vec<u8>, RpcFailure> + 'static,
) -> (Vec<f32>, Vec<String>) {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    {
        let mut c = authorized_fixture(&a, scripted(vec![])).await;
        prepare(&mut c).await;
        c.dirty = true;
        c.flush().await.unwrap();
    }
    let reply = Rc::new(reply);
    let began = Instant::now();
    let times = Rc::new(RefCell::new(vec![]));
    let trace = times.clone();
    let (tx, commands) = mpsc::channel(4);
    let worker = a.run_with_transport(commands, move |session, _, _| {
        let n = trace.borrow().len();
        trace.borrow_mut().push(began.elapsed().as_secs_f32());
        let reply = reply.clone();
        let script: Script = Box::new(move |bytes| reply(n, &bytes));
        if n == 0 && close_first {
            Wire::fixture(session, script)
        } else {
            Wire::fixture_active(session, script)
        }
    });
    let log = Rc::new(RefCell::new(vec![]));
    let sink = log.clone();
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        while let Some(event) = events.recv().await {
            sink.borrow_mut().push(label(&event));
        }
    };
    tokio::select! {
        r = worker => panic!("worker ended {r:?}"),
        _ = ui => (),
        _ = tokio::time::sleep(time) => (),
    }
    let out = (times.borrow().clone(), log.borrow().clone());
    out
}

// A1: getDifference answers 500 / -503 while everything else works.
#[tokio::test]
async fn p1_server_error_on_common_difference_does_not_flap_the_account() {
    let (times, log) = actor(
        async |_| (),
        false,
        Duration::from_secs(20),
        |_, b| match ctor(b) {
            USERS => Ok(vec![user(5, true)].to_bytes()),
            DIFF => Err(RpcFailure::Other(Failure::Server)),
            _ => panic!(),
        },
    )
    .await;
    println!("p1 connects at {times:?}\n   events {log:?}");
    assert!(times.len() <= 5, "{} connections in 20 s", times.len());
}

// A1b: the same with a permanent 400 on getDifference.
#[tokio::test]
async fn p1b_denied_common_difference_keeps_the_account_usable() {
    let (times, log) = actor(
        async |_| (),
        false,
        Duration::from_secs(6),
        |_, b| match ctor(b) {
            USERS => Ok(vec![user(5, true)].to_bytes()),
            DIFF => Err(RpcFailure::Other(Failure::Denied)),
            _ => panic!(),
        },
    )
    .await;
    println!("p1b connects at {times:?} events {log:?}");
    assert_eq!(log.last().map(String::as_str), Some("Authorized"));
}

// A2: automatic reconnection gets a short FLOOD_WAIT from users.getUsers.
#[tokio::test]
async fn p2_short_flood_wait_during_reconnect_does_not_end_reconnection() {
    let (times, log) = actor(
        async |_| (),
        true,
        Duration::from_secs(15),
        |n, b| match ctor(b) {
            USERS if n == 1 => Err(RpcFailure::Other(Failure::FloodWait(2))),
            USERS => Ok(vec![user(5, true)].to_bytes()),
            DIFF => Ok(empty()),
            _ => panic!(),
        },
    )
    .await;
    println!("p2 connects at {times:?} events {log:?}");
    assert_eq!(log.last().map(String::as_str), Some("Authorized"));
}

// A3: a FLOOD_WAIT on getChannelDifference must not hold back private chats.
#[tokio::test]
async fn p3_channel_flood_wait_does_not_block_common_gap_recovery() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.wire
        .session
        .cache_peer(channel_peer(CHANNEL))
        .await
        .unwrap();
    c.boxes.try_set_channel_state(CHANNEL, 500);
    let asked = Rc::new(RefCell::new(vec![]));
    let trace = asked.clone();
    c.wire = Wire::fixture_active(
        c.wire.session.clone(),
        Box::new(move |b| {
            trace.borrow_mut().push(ctor(&b));
            match ctor(&b) {
                DIFF => Ok(empty()),
                CDIFF => Err(RpcFailure::Other(Failure::FloodWait(300))),
                _ => panic!(),
            }
        }),
    );
    c.process(Input::Update(Box::new(packet(
        t::UpdateChannelTooLong {
            channel_id: CHANNEL,
            pts: None,
        }
        .into(),
    ))))
    .await
    .unwrap();
    pump(&mut c, Duration::from_millis(600)).await.unwrap();
    assert_eq!(*asked.borrow(), [CDIFF]);
    // pts 11 is lost. Three private messages follow it.
    for n in 0..3 {
        c.process(Input::Update(Box::new(private(100 + n, 12 + n))))
            .await
            .unwrap();
    }
    pump(&mut c, Duration::from_secs(5)).await.unwrap();
    let mut shown = vec![];
    while let Ok(event) = events.try_recv() {
        shown.push(label(&event));
    }
    println!(
        "p3 requests {:x?}; events {shown:?}; next request in {:?}",
        asked.borrow(),
        c.difference_deadline()
            .saturating_duration_since(Instant::now())
    );
    assert!(
        asked.borrow().contains(&DIFF),
        "the common gap was not requested 5 s after it was found"
    );
}

// A3b: the other direction, and how much is held.
#[tokio::test]
async fn p3b_common_flood_wait_does_not_block_channel_gap_recovery() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.wire
        .session
        .cache_peer(channel_peer(CHANNEL))
        .await
        .unwrap();
    c.boxes.try_set_channel_state(CHANNEL, 500);
    let asked = Rc::new(RefCell::new(vec![]));
    let trace = asked.clone();
    c.wire = Wire::fixture_active(
        c.wire.session.clone(),
        Box::new(move |b| {
            trace.borrow_mut().push(ctor(&b));
            match ctor(&b) {
                DIFF => Err(RpcFailure::Other(Failure::FloodWait(300))),
                _ => panic!("channel request"),
            }
        }),
    );
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    pump(&mut c, Duration::from_millis(600)).await.unwrap();
    for n in 0..5000 {
        c.process(Input::Update(Box::new(post(1000 + n, 502 + n))))
            .await
            .unwrap();
    }
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        use futures_catch::*;
        catch(pump(&mut c, Duration::from_secs(4))).await
    })
    .await;
    let shown = std::iter::from_fn(|| events.try_recv().ok()).count();
    println!(
        "p3b requests {:x?}; {shown} of 5000 posts shown; result {:?}",
        asked.borrow(),
        result.is_ok()
    );
    assert!(shown > 0, "5000 received posts are held back");
}
mod futures_catch {
    pub async fn catch<T>(f: impl Future<Output = T>) -> T {
        f.await
    }
}

// A4: a joined channel whose reference was evicted.
#[tokio::test]
async fn p4_joined_channels_survive_peer_eviction() {
    let vault = Arc::new(TestVault::default());
    let (a, _events) = account(vault.clone());
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.wire
        .session
        .cache_peer(channel_peer(CHANNEL))
        .await
        .unwrap();
    c.boxes.try_set_channel_state(CHANNEL, 500);
    c.wire
        .session
        .cache_peers(
            (0..40_000)
                .map(|n| PeerInfo::from(user(1_000_000_000 + n, false)))
                .collect(),
        )
        .await
        .unwrap();
    c.dirty = true;
    c.flush().await.unwrap();
    drop(c);
    let session = Arc::new(AccountSession::open(vault.as_ref(), a.id, 1).unwrap());
    let saved = session.updates_state().await.unwrap();
    println!("p4 saved channel positions {:?}", saved.channels);
    let asked = Rc::new(Cell::new(0));
    let trace = asked.clone();
    let wire = Wire::fixture_active(
        session,
        Box::new(move |b| match ctor(&b) {
            DIFF => Ok(empty()),
            CDIFF => {
                trace.set(trace.get() + 1);
                Err(RpcFailure::Other(Failure::Server))
            }
            _ => panic!(),
        }),
    );
    let mut c = Connected::new(&a, wire, Outbox::open(vault.clone(), a.id).unwrap());
    c.auth = Auth::Authorized;
    c.boxes = MessageBoxes::load(saved);
    pump(&mut c, Duration::from_secs(2)).await.unwrap();
    println!(
        "p4 channel requests {}; positions afterwards {:?}",
        asked.get(),
        c.boxes.session_state().channels
    );
    assert!(asked.get() == 1 && !c.boxes.session_state().channels.is_empty());
}

// A5: updateChannelTooLong carries the server's current pts.
#[tokio::test]
async fn p5_channel_too_long_resumes_from_the_local_position() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.wire
        .session
        .cache_peer(channel_peer(CHANNEL))
        .await
        .unwrap();
    c.boxes.try_set_channel_state(CHANNEL, 500);
    let from = Rc::new(Cell::new(0));
    let trace = from.clone();
    c.wire = Wire::fixture_active(
        c.wire.session.clone(),
        Box::new(move |b| match ctor(&b) {
            // Reply of the first getDifference after a closed socket.
            DIFF => Ok(e::updates::Difference::Difference(t::updates::Difference {
                new_messages: vec![],
                new_encrypted_messages: vec![],
                other_updates: vec![
                    t::UpdateChannelTooLong {
                        channel_id: CHANNEL,
                        pts: Some(520),
                    }
                    .into(),
                ],
                chats: vec![],
                users: vec![],
                state: state().into(),
            })
            .to_bytes()),
            CDIFF => {
                let q = f::updates::GetChannelDifference::from_boxed_bytes(&b).unwrap();
                trace.set(q.pts);
                Ok(
                    e::updates::ChannelDifference::Empty(t::updates::ChannelDifferenceEmpty {
                        r#final: true,
                        pts: 520,
                        timeout: None,
                    })
                    .to_bytes(),
                )
            }
            _ => panic!(),
        }),
    );
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    pump(&mut c, Duration::from_secs(1)).await.unwrap();
    println!(
        "p5 local position 500, difference requested from {}",
        from.get()
    );
    assert_eq!(from.get(), 500);
}

// A6: a zero or negative position from the server must not be saved.
#[tokio::test]
async fn p6_an_invalid_common_position_cannot_break_the_saved_session() {
    let mut broken = vec![];
    for pts in [0, -5] {
        let vault = Arc::new(TestVault::default());
        let (a, _events) = account(vault.clone());
        let mut c = authorized_fixture(
            &a,
            scripted(vec![(
                DIFF,
                Ok(
                    e::updates::Difference::TooLong(t::updates::DifferenceTooLong { pts })
                        .to_bytes(),
                ),
            )]),
        )
        .await;
        c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
            .await
            .unwrap();
        let sync = c.process(Input::Deadline).await;
        c.dirty = true;
        let flush = c.flush().await;
        drop(c);
        let open = a
            .connect(|session, _, _| {
                Wire::fixture_active(
                    session,
                    Box::new(|b| match ctor(&b) {
                        USERS => Ok(vec![user(5, true)].to_bytes()),
                        _ => panic!(),
                    }),
                )
            })
            .await
            .err();
        println!("p6 pts {pts}: sync {sync:?} flush {flush:?} next connect {open:?}");
        if open.is_some() {
            broken.push(pts);
        }
    }
    assert!(
        broken.is_empty(),
        "account cannot be opened after {broken:?}"
    );
}

// A7: one malformed channel reply against the whole account.
#[tokio::test]
async fn p7_a_malformed_reply_for_one_channel_is_contained() {
    let (times, log) = actor(
        async |c| {
            c.wire
                .session
                .cache_peer(channel_peer(CHANNEL))
                .await
                .unwrap();
            c.boxes.try_set_channel_state(CHANNEL, 500);
        },
        false,
        Duration::from_secs(6),
        |_, b| match ctor(b) {
            USERS => Ok(vec![user(5, true)].to_bytes()),
            DIFF => Ok(empty()),
            CDIFF => Ok(
                e::updates::ChannelDifference::Empty(t::updates::ChannelDifferenceEmpty {
                    r#final: true,
                    pts: 500,
                    timeout: Some(-1),
                })
                .to_bytes(),
            ),
            _ => panic!(),
        },
    )
    .await;
    println!("p7 connects at {times:?} events {log:?}");
    assert_eq!(log.last().map(String::as_str), Some("Authorized"));
}

// A8: application start before the network is up.
#[tokio::test]
async fn p8_first_connection_without_network_is_retried() {
    let (times, log) = actor(
        async |_| (),
        false,
        Duration::from_secs(8),
        |n, b| match ctor(b) {
            USERS if n == 0 => Err(RpcFailure::Other(Failure::Offline)),
            USERS => Ok(vec![user(5, true)].to_bytes()),
            DIFF => Ok(empty()),
            _ => panic!(),
        },
    )
    .await;
    println!("p8 connects at {times:?} events {log:?}");
    assert_eq!(log.last().map(String::as_str), Some("Authorized"));
}

// ---- second set ---------------------------------------------------------

/// `n` channels wait for their first difference after a restore.
async fn many_channels<'a>(a: &'a Account, n: i64, script: Script) -> Connected<'a> {
    let mut c = authorized_fixture(a, scripted(vec![])).await;
    let ids = 1000..1000 + n;
    c.wire
        .session
        .cache_peers(ids.clone().map(channel_peer).collect())
        .await
        .unwrap();
    let mut saved = c.boxes.session_state();
    saved.channels = ids
        .map(|id| grammers_session::types::ChannelState { id, pts: 500 })
        .collect();
    c.boxes = MessageBoxes::load(saved);
    c.wire = Wire::fixture_active(c.wire.session.clone(), script);
    c
}

// B1: no flood wait at all. A gap in private chats during an ordinary restore.
#[tokio::test]
async fn q1_common_gap_is_not_queued_behind_every_channel() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let began = Instant::now();
    let log = Rc::new(RefCell::new(vec![]));
    let trace = log.clone();
    let mut c = many_channels(
        &a,
        40,
        Box::new(move |b| {
            let id = ctor(&b);
            trace.borrow_mut().push((id, began.elapsed().as_secs_f32()));
            Ok(match id {
                DIFF => empty(),
                CDIFF => e::updates::ChannelDifference::Empty(t::updates::ChannelDifferenceEmpty {
                    r#final: true,
                    pts: 500,
                    timeout: None,
                })
                .to_bytes(),
                _ => panic!(),
            })
        }),
    )
    .await;
    pump(&mut c, Duration::from_millis(600)).await.unwrap();
    let found = began.elapsed().as_secs_f32();
    for n in 0..3 {
        c.process(Input::Update(Box::new(private(100 + n, 12 + n))))
            .await
            .unwrap();
    }
    pump(&mut c, Duration::from_secs(14)).await.unwrap();
    let asked = log
        .borrow()
        .iter()
        .find(|(id, at)| *id == DIFF && *at > found)
        .map(|(_, at)| at - found);
    println!(
        "q1 gap found at {found:.1} s with 40 channels queued; common difference {asked:?} s later; {} events",
        std::iter::from_fn(|| events.try_recv().ok()).count()
    );
    assert!(asked.is_some_and(|s| s < 2.0), "{asked:?}");
}

// B2: commands stay responsive while hundreds of channels recover.
#[tokio::test]
async fn q2_commands_are_served_while_channels_recover() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = many_channels(
        &a,
        300,
        Box::new(|b| {
            Ok(match ctor(&b) {
                DIFF => empty(),
                CDIFF => e::updates::ChannelDifference::Empty(t::updates::ChannelDifferenceEmpty {
                    r#final: true,
                    pts: 500,
                    timeout: None,
                })
                .to_bytes(),
                f::messages::SetTyping::CONSTRUCTOR_ID => true.to_bytes(),
                _ => panic!(),
            })
        }),
    )
    .await;
    let (tx, mut commands) = mpsc::channel(1);
    let mut worst = Duration::ZERO;
    for _ in 0..20 {
        let sent = Instant::now();
        tx.send(disconnected(Command::Typing(PeerId(6))))
            .await
            .unwrap();
        loop {
            let input = c.next(&mut commands, 0).await.unwrap();
            let command = matches!(input, Input::Command(_));
            c.process(input).await.unwrap();
            if command {
                break;
            }
        }
        worst = worst.max(sent.elapsed());
        pump(&mut c, Duration::from_millis(100)).await.unwrap();
    }
    println!("q2 slowest of 20 commands: {worst:?}");
    assert!(worst < Duration::from_secs(1));
}

// B3: posts already received for a channel whose difference answers 500.
#[tokio::test]
async fn q3_received_posts_are_not_lost_for_15_minutes_after_a_channel_500() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.wire
        .session
        .cache_peer(channel_peer(CHANNEL))
        .await
        .unwrap();
    c.boxes.try_set_channel_state(CHANNEL, 500);
    let asked = Rc::new(Cell::new(0));
    let trace = asked.clone();
    c.wire = Wire::fixture_active(
        c.wire.session.clone(),
        Box::new(move |b| match ctor(&b) {
            CDIFF => {
                trace.set(trace.get() + 1);
                Err(RpcFailure::Other(Failure::Server))
            }
            _ => panic!(),
        }),
    );
    for pts in [502, 503] {
        c.process(Input::Update(Box::new(post(pts, pts))))
            .await
            .unwrap();
    }
    pump(&mut c, Duration::from_secs(5)).await.unwrap();
    let due = c
        .difference_deadline()
        .saturating_duration_since(Instant::now());
    let shown = std::iter::from_fn(|| events.try_recv().ok()).count();
    println!(
        "q3 requests {}, posts shown {shown} of 2, next attempt in {due:?}",
        asked.get()
    );
    assert!(shown == 2 || due < Duration::from_secs(120));
}

// B4 (CR-T11): a wait stored by this version while the clock was a year ahead.
#[tokio::test]
async fn q4_new_waits_survive_a_clock_correction() {
    let vault = Arc::new(TestVault::default());
    let id = AccountId(2);
    let mut outbox = Outbox::open(vault.clone(), id).unwrap();
    outbox.defer(60).unwrap();
    let mut raw: serde_json::Value =
        serde_json::from_slice(&vault.load(id, Record::Outbox).unwrap().unwrap()).unwrap();
    let secs = raw["limits"]["account"]["unix"]["secs"].as_u64().unwrap();
    raw["limits"]["account"]["unix"]["secs"] = (secs + 365 * 86_400).into();
    vault
        .commit(id, Record::Outbox, &serde_json::to_vec(&raw).unwrap())
        .unwrap();
    let wait = Outbox::open(vault, id).unwrap().check_wait();
    println!("q4 {wait:?}");
    assert!(matches!(wait, Err(Failure::FloodWait(1..=60))));
}

// B5 (CR-T1): no unpaused loop while a server limit is active and the state is dirty.
#[tokio::test]
async fn q5_waiting_for_a_limit_does_not_spin() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.wire = Wire::fixture_active(
        c.wire.session.clone(),
        scripted(vec![(DIFF, Err(RpcFailure::Other(Failure::FloodWait(60))))]),
    );
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    c.dirty = true;
    let (_tx, mut commands) = mpsc::channel(1);
    let until = tokio::time::Instant::now() + Duration::from_secs(7);
    let mut turns = 0;
    while let Ok(input) = tokio::time::timeout_at(until, c.next(&mut commands, 0)).await {
        c.process(input.unwrap()).await.unwrap();
        c.dirty = true;
        turns += 1;
    }
    println!("q5 {turns} wake-ups in 7 s");
    assert!(turns <= 5);
}

// B6: a live message seen while its difference is pending, then replayed.
#[tokio::test]
async fn q6_replayed_messages_keep_position_and_order() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(
            DIFF,
            Ok(e::updates::Difference::Difference(t::updates::Difference {
                new_messages: vec![text(50).into(), text(51).into()],
                new_encrypted_messages: vec![],
                other_updates: vec![],
                chats: vec![],
                users: vec![],
                state: t::updates::State { pts: 12, ..state() }.into(),
            })
            .to_bytes()),
        )]),
    )
    .await;
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    c.process(Input::Update(Box::new(private(51, 12))))
        .await
        .unwrap();
    // Nothing may be persisted ahead of the difference.
    c.dirty = true;
    c.flush().await.unwrap();
    assert_eq!(c.wire.session.updates_state().await.unwrap().pts, 10);
    c.process(Input::Deadline).await.unwrap();
    c.dirty = true;
    c.flush().await.unwrap();
    assert_eq!(c.wire.session.updates_state().await.unwrap().pts, 12);
    // A late duplicate of the same packet.
    c.process(Input::Update(Box::new(private(51, 12))))
        .await
        .unwrap();
    let mut seen = vec![];
    while let Ok(event) = events.try_recv() {
        seen.push(label(&event));
    }
    println!("q6 {seen:?}");
    assert_eq!(seen, ["Message(51)", "Message(50)", "Message(51)"]);
}

// B7: a failure in the middle of a batch must not advance the saved position.
#[tokio::test]
async fn q7_a_failed_batch_is_requested_again() {
    let vault = Arc::new(TestVault::default());
    let (a, _events) = account(vault.clone());
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(
            DIFF,
            Ok(e::updates::Difference::Difference(t::updates::Difference {
                new_messages: vec![text(50).into(), text(-1).into()],
                new_encrypted_messages: vec![],
                other_updates: vec![],
                chats: vec![],
                users: vec![],
                state: t::updates::State { pts: 12, ..state() }.into(),
            })
            .to_bytes()),
        )]),
    )
    .await;
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    assert_eq!(c.process(Input::Deadline).await, Err(Failure::Protocol));
    drop(c);
    let saved = AccountSession::open(vault.as_ref(), a.id, 1).unwrap();
    assert_eq!(saved.updates_state().await.unwrap().pts, 10);
}

// B8 (CR-T6): the remaining channels continue after one answers 500.
#[tokio::test]
async fn q8_other_channels_continue_after_a_500() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = many_channels(
        &a,
        3,
        Box::new(|b| match ctor(&b) {
            DIFF => Ok(empty()),
            CDIFF => {
                let q = f::updates::GetChannelDifference::from_boxed_bytes(&b).unwrap();
                let e::InputChannel::Channel(channel) = q.channel else {
                    panic!()
                };
                if channel.channel_id == 1000 {
                    return Err(RpcFailure::Other(Failure::Server));
                }
                let mut m = text(70);
                m.peer_id = t::PeerChannel {
                    channel_id: channel.channel_id,
                }
                .into();
                Ok(
                    e::updates::ChannelDifference::Difference(t::updates::ChannelDifference {
                        r#final: true,
                        pts: 501,
                        timeout: None,
                        new_messages: vec![m.into()],
                        other_updates: vec![],
                        chats: vec![],
                        users: vec![],
                    })
                    .to_bytes(),
                )
            }
            _ => panic!(),
        }),
    )
    .await;
    pump(&mut c, Duration::from_secs(3)).await.unwrap();
    let shown = std::iter::from_fn(|| events.try_recv().ok()).count();
    let saved: Vec<_> = c.boxes.session_state().channels;
    println!("q8 {shown} posts from the other channels; {saved:?}");
    assert_eq!(shown, 2);
    assert_eq!(
        saved.iter().map(|c| c.pts).collect::<Vec<_>>(),
        [500, 501, 501]
    );
}

// A1c: a temporary failure in the first seconds, then a healthy server.
#[tokio::test]
async fn p1c_a_short_server_failure_costs_no_session() {
    let began = Instant::now();
    let (times, log) = actor(
        async |_| (),
        false,
        Duration::from_secs(14),
        move |_, b| match ctor(b) {
            USERS => Ok(vec![user(5, true)].to_bytes()),
            DIFF if began.elapsed() < Duration::from_secs(8) => {
                Err(RpcFailure::Other(Failure::Server))
            }
            DIFF => Ok(empty()),
            _ => panic!(),
        },
    )
    .await;
    let offline = log.iter().filter(|e| *e == "Offline").count() - 1;
    println!("p1c connects at {times:?}; view cleared {offline} times");
    assert!(offline <= 1);
}
