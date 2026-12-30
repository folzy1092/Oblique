// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent review reproductions. Each test states the desired behaviour
//! and is expected to FAIL on the reviewed revision. Synthetic data only.
use super::*;
use std::cell::Cell;

fn difference_empty() -> Vec<u8> {
    e::updates::Difference::Empty(t::updates::DifferenceEmpty { date: 6, seq: 3 }).to_bytes()
}

/// Harmless traffic: any contact going online. No pts, no dialog change.
fn status() -> UpdatesLike {
    UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort {
        update: t::UpdateUserStatus {
            user_id: 6,
            status: e::UserStatus::Empty,
        }
        .into(),
        date: 77,
    }))
}

fn ctor(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}

async fn run_for(worker: impl Future<Output = Result<(), Failure>>, ui: impl Future<Output = ()>) {
    let worker = async {
        worker.await.unwrap();
        pending::<()>().await
    };
    tokio::select! { _ = worker => (), _ = ui => () }
}

fn drain(events: &mut mpsc::Receiver<Event>, log: &mut Vec<String>) {
    while let Ok(event) = events.try_recv() {
        log.push(match event {
            Event::Auth(a) => format!("Auth({a:?})"),
            Event::Failed(f) => format!("Failed({f:?})"),
            Event::SendFailed { error, .. } => format!("SendFailed({error:?})"),
            Event::SearchFailed { error, .. } => format!("SearchFailed({error:?})"),
            Event::Pending { .. } => "Pending".into(),
            Event::Sent { .. } => "Sent".into(),
            Event::History { .. } => "History".into(),
            _ => "other".into(),
        });
    }
}

// ---- NET-R1 -------------------------------------------------------------

#[tokio::test]
async fn r1_every_gap_notice_schedules_a_difference_at_once() {
    let mut late = vec![];
    for (name, notice) in [
        ("connection closed", UpdatesLike::ConnectionClosed),
        ("updatesTooLong", UpdatesLike::Updates(e::Updates::TooLong)),
        ("malformed", UpdatesLike::MalformedUpdates),
    ] {
        let (a, _events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![])).await;
        c.wire = Wire::fixture_active(c.wire.session.clone(), scripted(vec![]));
        c.process(Input::Update(Box::new(notice))).await.unwrap();
        assert!(c.boxes.get_difference().is_some(), "gap was recognised");
        let wait = c
            .boxes
            .check_deadlines()
            .saturating_duration_since(Instant::now());
        println!("{name}: difference is due in {wait:?}");
        let (_tx, mut commands) = mpsc::channel(1);
        let due = tokio::time::timeout(Duration::from_secs(4), c.next(&mut commands, 0)).await;
        if !matches!(due, Ok(Ok(Input::Deadline))) {
            late.push(name);
        }
    }
    assert!(late.is_empty(), "no recovery request within 4 s: {late:?}");
}

#[tokio::test]
async fn r1_actor_recovers_after_the_socket_closes() {
    let vault = Arc::new(TestVault::default());
    let (actor, mut events) = account(vault.clone());
    drop(authorized_fixture(&actor, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(4);
    let (socket, updates) = mpsc::channel(4);
    let mut updates = Some(updates);
    let calls = Rc::new(Cell::new(0));
    let trace = calls.clone();
    let worker = actor.run_with_transport(commands, move |session, _, _| {
        let trace = trace.clone();
        Wire::fixture_with(
            session,
            Box::new(move |bytes| match ctor(&bytes) {
                f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                f::updates::GetDifference::CONSTRUCTOR_ID => {
                    trace.set(trace.get() + 1);
                    Ok(difference_empty())
                }
                _ => panic!("unexpected RPC"),
            }),
            updates.take().unwrap(),
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        tokio::time::sleep(Duration::from_secs(4)).await;
        let restored = calls.get();
        println!("differences requested 4 s after restore: {restored}");
        // Any traffic lets the pending difference through as a side effect.
        socket.send(status()).await.unwrap();
        tokio::time::sleep(Duration::from_secs(7)).await;
        let settled = calls.get();
        println!("after one unrelated update: {settled}");
        socket.send(UpdatesLike::ConnectionClosed).await.unwrap();
        tokio::time::sleep(Duration::from_secs(8)).await;
        println!("8 s after ConnectionClosed: {}", calls.get());
        let mut log = vec![];
        drain(&mut events, &mut log);
        println!("events: {log:?}");
        assert!(restored > 0, "restore did not catch up");
        assert!(calls.get() > settled, "dead socket was not recovered");
    };
    run_for(worker, ui).await;
}

// ---- NET-R2 -------------------------------------------------------------

#[tokio::test]
async fn r2_slow_mode_in_one_chat_keeps_the_account_online() {
    let vault = Arc::new(TestVault::default());
    let (actor, mut events) = account(vault.clone());
    drop(authorized_fixture(&actor, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(4);
    let (socket, updates) = mpsc::channel(4);
    let mut updates = Some(updates);
    let worker = actor.run_with_transport(commands, move |session, _, _| {
        Wire::fixture_with(
            session,
            Box::new(move |bytes| match ctor(&bytes) {
                f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                f::updates::GetDifference::CONSTRUCTOR_ID => Ok(difference_empty()),
                // wire::redact maps SLOWMODE_WAIT_300 to exactly this value.
                f::messages::SendMessage::CONSTRUCTOR_ID => {
                    Err(RpcFailure::Other(Failure::FloodWait(300)))
                }
                _ => panic!("unexpected RPC"),
            }),
            updates.take().expect("only one connection expected"),
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        tx.send(Dispatch {
            observed: 1,
            command: Command::Send {
                request: 1,
                peer: PeerId(6),
                text: "test".into(),
                reply_to: None,
                options: SendOptions::default(),
                draft: None,
            },
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut log = vec![];
        drain(&mut events, &mut log);
        println!("after the refused send: {log:?}");
        log.clear();
        socket.send(status()).await.unwrap();
        tokio::time::sleep(Duration::from_secs(6)).await;
        drain(&mut events, &mut log);
        println!("6 s after one unrelated update: {log:?}");
        let offline = log.iter().any(|e| e == "Auth(Offline)");
        log.clear();
        tx.send(disconnected(Command::Connect)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        drain(&mut events, &mut log);
        println!("explicit reconnect: {log:?}");
        assert!(!offline, "a per-chat wait closed the whole session");
    };
    run_for(worker, ui).await;
}

// ---- NET-R3 -------------------------------------------------------------

#[tokio::test]
async fn r3_a_full_peer_cache_does_not_stop_updates() {
    let vault = Arc::new(TestVault::default());
    let (a, _events) = account(vault.clone());
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.wire
        .session
        .cache_peers(
            (0..39_998)
                .map(|n| PeerInfo::from(user(1_000_000_000 + n, false)))
                .collect(),
        )
        .await
        .unwrap();
    c.dirty = true;
    let start = Instant::now();
    c.flush().await.unwrap();
    println!(
        "checkpoint without encryption or disk: {:?}, {} bytes",
        start.elapsed(),
        vault.records.lock().unwrap()[&(a.id, Record::Session)].len()
    );
    let mut message = text(50);
    message.message = "hello".into();
    let packet = UpdatesLike::Updates(e::Updates::Updates(t::Updates {
        updates: vec![
            t::UpdateNewMessage {
                message: message.into(),
                pts: 11,
                pts_count: 1,
            }
            .into(),
        ],
        // Any previously unseen person, for example a group participant.
        users: vec![user(6, false), user(777, false)],
        chats: vec![],
        date: 77,
        seq: 0,
    }));
    assert_eq!(c.process(Input::Update(Box::new(packet))).await, Ok(()));
}

// ---- NET-R4 -------------------------------------------------------------

#[tokio::test]
async fn r4_a_full_page_of_media_is_not_the_end_of_history() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let photo = |id| {
        let mut m = text(id);
        m.message = String::new();
        m.media = Some(e::MessageMedia::Empty);
        e::Message::from(m)
    };
    let page = |messages: Vec<e::Message>, count| {
        e::messages::Messages::Slice(t::messages::MessagesSlice {
            inexact: false,
            count,
            next_rate: None,
            offset_id_offset: None,
            search_flood: None,
            messages,
            topics: vec![],
            chats: vec![],
            users: vec![],
        })
    };
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            (
                f::messages::GetHistory::CONSTRUCTOR_ID,
                Ok(page((951..=1000).rev().map(photo).collect(), 1000).to_bytes()),
            ),
            (
                f::messages::GetHistory::CONSTRUCTOR_ID,
                Ok(page(vec![], 0).to_bytes()),
            ),
        ]),
    )
    .await;
    let mut seen = vec![];
    for _ in 0..2 {
        c.command(Command::History {
            peer: PeerId(6),
            before: None,
        })
        .await
        .unwrap();
        let Ok(Event::History { messages, .. }) = events.try_recv() else {
            panic!()
        };
        seen.push(messages.len());
        assert!(events.try_recv().is_err());
    }
    println!("rows for a 50 of 1000 page and for an empty chat: {seen:?}");
    assert_ne!(
        seen[0], seen[1],
        "UI cannot tell 950 older messages from the end"
    );
}

// ---- NET-R5 -------------------------------------------------------------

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
async fn r5_skipped_updates_are_reported_to_the_view() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut lost = vec![];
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
    println!("common pts 10 -> {}", c.boxes.session_state().pts);
    if events.try_recv().is_err() {
        lost.push("account");
    }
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
    let mut c = channel_fixture(
        &a,
        scripted(vec![(
            f::updates::GetChannelDifference::CONSTRUCTOR_ID,
            Ok(too_long.to_bytes()),
        )]),
    )
    .await;
    c.process(Input::Deadline).await.unwrap();
    println!(
        "channel pts 500 -> {:?}",
        c.boxes.session_state().channels[0].pts
    );
    if events.try_recv().is_err() {
        lost.push("channel");
    }
    assert!(lost.is_empty(), "silently skipped updates: {lost:?}");
}

// ---- NET-R6 -------------------------------------------------------------

#[tokio::test]
async fn r6_one_unavailable_channel_does_not_close_the_account() {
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
}

// ---- NET-R7 -------------------------------------------------------------

#[tokio::test]
async fn r7_a_negative_channel_timeout_is_a_protocol_error() {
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

// ---- NET-R8 -------------------------------------------------------------

#[tokio::test]
async fn r8_reconnects_when_the_network_returns_after_a_minute() {
    let vault = Arc::new(TestVault::default());
    let (actor, mut events) = account(vault.clone());
    drop(authorized_fixture(&actor, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(4);
    let began = Instant::now();
    let tries = Rc::new(RefCell::new(vec![]));
    let trace = tries.clone();
    let worker = actor.run_with_transport(commands, move |session, _, _| {
        let n = trace.borrow().len();
        trace.borrow_mut().push(began.elapsed().as_secs());
        let up = n == 0 || began.elapsed() > Duration::from_secs(45);
        let script: Script = Box::new(move |bytes| match ctor(&bytes) {
            f::users::GetUsers::CONSTRUCTOR_ID if up => Ok(vec![user(5, true)].to_bytes()),
            _ => Err(RpcFailure::Other(Failure::Offline)),
        });
        if n == 0 {
            Wire::fixture(session, script) // its update queue closes at once
        } else {
            Wire::fixture_active(session, script)
        }
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        tokio::time::sleep(Duration::from_secs(80)).await;
        let mut log = vec![];
        drain(&mut events, &mut log);
        println!("connection attempts at seconds {:?}", tries.borrow());
        println!("last event: {:?}", log.last());
        assert!(
            tries.borrow().iter().any(|&t| t > 45),
            "no attempt after the network returned"
        );
    };
    run_for(worker, ui).await;
}

// ---- NET-R9 (open PR #8 only) -------------------------------------------

#[tokio::test]
async fn r11_an_incidental_min_user_does_not_disable_private_hints() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut page = t::messages::MessagesSlice {
        inexact: false,
        count: 1,
        next_rate: None,
        offset_id_offset: None,
        search_flood: None,
        messages: vec![text(7).into()],
        topics: vec![],
        chats: vec![],
        users: vec![],
    };
    page.users = vec![user(6, false)]; // complete record, right after the group post
    let page = e::messages::Messages::Slice(page);
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(
            f::messages::GetHistory::CONSTRUCTOR_ID,
            Ok(page.to_bytes()),
        )]),
    )
    .await;
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i32;
    let e::User::User(mut min) = user(6, false) else {
        panic!()
    };
    min.min = true;
    min.access_hash = None;
    // Peer 6 posted in a shared group: its broadcast carries a min user.
    let packet = |update, users, date| {
        Input::Update(Box::new(UpdatesLike::Updates(e::Updates::Updates(
            t::Updates {
                updates: vec![update],
                users,
                chats: vec![],
                date,
                seq: 0,
            },
        ))))
    };
    let other = e::Update::from(t::UpdateUserStatus {
        user_id: 6,
        status: e::UserStatus::Empty,
    });
    c.process(packet(other, vec![min.into()], now - 1))
        .await
        .unwrap();
    c.command(Command::History {
        peer: PeerId(6),
        before: None,
    })
    .await
    .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::History { .. })));
    let typing = e::Update::from(t::UpdateUserTyping {
        user_id: 6,
        top_msg_id: None,
        action: e::SendMessageAction::SendMessageTypingAction,
    });
    c.process(packet(typing, vec![], now)).await.unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Event::Typing { .. })),
        "typing stays disabled although a complete user record was loaded"
    );
}

// ---- NET-R12 ------------------------------------------------------------

#[tokio::test]
async fn r12_a_clock_correction_does_not_lock_the_slot_for_a_year() {
    let id = AccountId(2);
    let vault = Arc::new(TestVault::default());
    // A 60 second wait stored while the local clock was one year ahead.
    let wrong = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 365 * 86_400;
    let data = serde_json::json!({
        "version": 1, "account": 2, "owner": null, "retry_until": wrong + 60, "pending": []
    });
    vault
        .commit(id, Record::Outbox, &serde_json::to_vec(&data).unwrap())
        .unwrap();
    let wait = Outbox::open(vault, id).unwrap().check_wait();
    println!("{wait:?}");
    assert!(!matches!(wait, Err(Failure::FloodWait(86_401..))));
}

// ---- NET-R10 ------------------------------------------------------------

#[tokio::test]
async fn r10_qr_login_tolerates_a_local_clock_31_seconds_fast() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    // A 30 second token issued at (local now - 31), i.e. the true server time.
    let token = e::auth::LoginToken::Token(t::auth::LoginToken {
        expires: SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i32
            - 31
            + 30,
        token: vec![0; 32],
    });
    let mut c = fixture(
        &a,
        scripted(vec![(
            f::auth::ExportLoginToken::CONSTRUCTOR_ID,
            Ok(token.to_bytes()),
        )]),
    );
    c.auth = Auth::Login;
    assert_eq!(c.command(Command::LoginQr).await, Ok(()));
}
