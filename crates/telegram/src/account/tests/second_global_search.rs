// Probes of the second reader for PR 91. Synthetic data only. Not for merging.
// Needs probes.patch of the first reader (its fixtures are used).
use super::probe_global_search::*;
use super::*;

/// X1. The second page overlaps the first by one message, as a list by date
/// does when something has changed between the two requests.
#[tokio::test]
async fn x1_an_overlap_keeps_the_shown_row() {
    let me = || vec![user(5, true)];
    let first = slice(vec![private(5, 10), private(5, 9)], Some(7), 3, me(), vec![]);
    let second = slice(vec![private(5, 9), private(5, 8)], None, 3, me(), vec![]);
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c =
        authorized_fixture(&a, scripted(vec![(SEARCH, Ok(first)), (SEARCH, Ok(second))])).await;
    let lease = Arc::new(());
    let mut shown = vec![];
    for command in [start(1, 1, &lease), next(1, 2, &lease)] {
        c.command(command).await.unwrap();
        let Event::GlobalSearch { status, hits, .. } = events.try_recv().unwrap() else {
            panic!()
        };
        shown = hits.iter().map(|h| h.1.0).collect::<Vec<_>>();
        println!("X1 {status:?} {shown:?}");
    }
    assert_eq!(shown, [10, 9, 8], "X1 a row of the first page has gone");
}

fn left(id: i64) -> e::Chat {
    let e::Chat::Channel(mut c) = channel(id) else {
        panic!()
    };
    c.left = true;
    e::Chat::Channel(c)
}

/// X2. Page 1 ends with a message of a group which is in the loaded list, so its
/// access hash is known. The person leaves the group on another device, then
/// asks for page 2. Step 1 of the proposed repair does not reach this case.
#[tokio::test]
async fn x2_the_next_page_after_leaving_the_last_chat() {
    for leave in [false, true] {
        let peer: e::Peer = t::PeerChannel { channel_id: 71 }.into();
        let list = e::messages::Dialogs::Dialogs(t::messages::Dialogs {
            dialogs: vec![listed(peer, 100)],
            messages: vec![posted(71, 100)],
            chats: vec![channel(71)],
            users: vec![user(5, true)],
        });
        let me = || vec![user(5, true)];
        let first = slice(vec![private(5, 10), posted(71, 9)], Some(7), 3, me(), vec![channel(71)]);
        let second = slice(vec![private(5, 8)], None, 3, me(), vec![]);
        let mut script = vec![
            (f::messages::GetDialogs::CONSTRUCTOR_ID, Ok(list.to_bytes())),
            (SEARCH, Ok(first)),
        ];
        if !leave {
            script.push((SEARCH, Ok(second)));
        }
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(script)).await;
        c.command(Command::Dialogs { archived: false }).await.unwrap();
        while events.try_recv().is_ok() {}
        let lease = Arc::new(());
        c.command(start(1, 1, &lease)).await.unwrap();
        println!("X2 leave={leave} {}", say(&events.try_recv().unwrap()));
        if leave {
            let news = UpdatesLike::Updates(e::Updates::Updates(t::Updates {
                updates: vec![t::UpdateChannel { channel_id: 71 }.into()],
                users: vec![],
                chats: vec![left(71)],
                date: 6,
                seq: 0,
            }));
            c.process(Input::Update(Box::new(news))).await.unwrap();
            while let Ok(event) = events.try_recv() {
                println!("X2 leave={leave} after leaving: {}", say(&event));
            }
        }
        let result = c.command(next(1, 2, &lease)).await;
        println!("X2 leave={leave} page 2: {result:?}");
        // The account loop takes the account offline for Failure::Protocol (W3).
        assert_ne!(result, Err(Failure::Protocol), "X2 the account goes offline");
    }
}

/// X3. The person tries the same search again after each return. Real time,
/// about five minutes: the pauses of the worker are 5, 20, 60 and 180 s.
#[tokio::test]
#[ignore]
async fn x3_five_tries_leave_the_account_offline() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(8);
    let run = a.run_with_transport(commands, move |session, _, _| {
        Wire::fixture_active(
            session,
            Box::new(move |bytes| {
                if let Some(answer) = common(op(&bytes)) {
                    return Ok(answer);
                }
                Ok(slice(vec![posted(77, 9)], Some(7), 3, vec![], vec![channel(77)]))
            }),
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        let lease = Arc::new(());
        let began = Instant::now();
        let mut returns = 0;
        // Longer than the longest pause.
        while let Ok(Some(event)) =
            tokio::time::timeout(Duration::from_secs(200), events.recv()).await
        {
            println!("X3 {:.0}s {}", began.elapsed().as_secs_f32(), say(&event));
            if matches!(event, Event::Auth(Auth::Authorized)) {
                returns += 1;
                // Right after the start the worker answers Busy (G5).
                tokio::time::sleep(Duration::from_secs(1)).await;
                for command in [start(returns, 1, &lease), next(returns, 2, &lease)] {
                    let command = Dispatch {
                        observed: returns,
                        history_seen: 0,
                        command,
                    };
                    tx.send(command).await.unwrap();
                }
            }
        }
        println!("X3 {:.0}s nothing more has come for 200 s", began.elapsed().as_secs_f32());
        returns
    };
    let returns = tokio::select! {
        result = run => panic!("actor stopped early: {result:?}"),
        returns = ui => returns,
    };
    println!("X3 authorized {returns} times, then offline for good");
}

/// X4. The opened private chat after an ordinary reconnect. Is its record read
/// again, so that the search may give it?
#[tokio::test]
async fn x4_an_open_chat_after_a_reconnect() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let answer = || {
        let people = vec![user(6, false), user(5, true)];
        (SEARCH, Ok(slice(vec![private(6, 100)], None, 1, people, vec![])))
    };
    let lease = Arc::new(());
    a.shown.send_replace([Some(PeerId(6)), None]);
    let mut last = 0;
    for connection in 1..=2 {
        let mut c = authorized_fixture(&a, scripted(vec![answer()])).await;
        let _ = c.presence.shown.borrow_and_update();
        let asks = c.unread_record().is_some();
        println!("X4 connection {connection}: the worker wants the record: {asks}");
        if asks {
            c.wire.sharing.full(&full(6));
            c.sharing().await.unwrap();
        }
        while events.try_recv().is_ok() {}
        c.command(start(1, 1, &lease)).await.unwrap();
        let event = events.try_recv().unwrap();
        println!("X4 connection {connection}: {}", say(&event));
        let Event::GlobalSearch { hits, .. } = event else {
            panic!()
        };
        last = hits.len();
    }
    assert_eq!(last, 1, "X4 the open chat has left the search with the reconnect");
}

/// X5. A packet which has come before the search was asked for, while another
/// command was running. The search is thrown away without any request.
#[tokio::test]
async fn x5_a_packet_which_waits_already() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let (socket, updates) = mpsc::channel(8);
    c.wire = Wire::fixture_with(
        c.wire.session.clone(),
        Box::new(|_| panic!("X5 the request was sent")),
        updates,
    );
    socket.try_send(status_of(900)).unwrap();
    let lease = Arc::new(());
    let result = c.command(start(1, 1, &lease)).await;
    println!("X5 one waiting packet, nothing sent: {result:?}");
    assert!(result.is_ok(), "X5 the search was not even asked");
}

/// X6. What must never go to the window: protected, timed, withheld and a chat
/// which the person has left, all in chats which the search may give.
#[tokio::test]
async fn x6_withheld_rows_and_a_closed_lease() {
    let change = |id, f: fn(&mut t::Message)| -> e::Message {
        let mut m = text(id);
        m.peer_id = t::PeerUser { user_id: 5 }.into();
        f(&mut m);
        m.into()
    };
    let rows = vec![
        private(5, 20),
        change(19, |m| m.noforwards = true),
        change(18, |m| m.ttl_period = Some(60)),
        posted(71, 17),
        private(5, 16),
    ];
    let page = || slice(rows.clone(), None, 5, vec![user(5, true)], vec![left(71)]);
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c =
        authorized_fixture(&a, scripted(vec![(SEARCH, Ok(page())), (SEARCH, Ok(page()))])).await;
    let lease = Arc::new(());
    c.command(start(1, 1, &lease)).await.unwrap();
    let Event::GlobalSearch { hits, .. } = events.try_recv().unwrap() else {
        panic!()
    };
    let ids: Vec<_> = hits.iter().map(|h| h.1.0).collect();
    println!("X6 given {ids:?}");
    assert_eq!(ids, [20, 16]);
    // Another account's scope, and a search which has been closed.
    let Command::StartGlobalSearch { query, ticket, .. } = &start(2, 1, &lease) else {
        panic!()
    };
    let other = Command::StartGlobalSearch {
        scope: Scope { account: AccountId(3), generation: 1 },
        search: 2,
        request: 1,
        query: query.clone(),
        include_archive: false,
        ticket: ticket.clone(),
    };
    assert_eq!(c.command(other).await, Err(Failure::Stale));
    let command = start(3, 1, &lease);
    drop(lease);
    assert_eq!(c.command(command).await, Err(Failure::Stale));
    assert!(events.try_recv().is_err(), "nothing for a closed search");
    println!("X6 another account and a closed search: Stale, no request, no event");
}

/// X7. What the proposed repair would bring to the window: content::row keeps
/// the words of timed, protected and spoiler messages and only marks them.
#[test]
fn x7_the_rows_of_the_repair_need_their_marks_obeyed() {
    let names = crate::authors::Names::default();
    let row = |f: fn(&mut t::Message)| {
        let mut m = text(9);
        m.peer_id = t::PeerUser { user_id: 5 }.into();
        f(&mut m);
        crate::content::row(m.into(), None, &names, 5).unwrap().unwrap()
    };
    let timed = row(|m| m.ttl_period = Some(60));
    let closed = row(|m| m.noforwards = true);
    let spoiler = row(|m| {
        let whole = t::MessageEntitySpoiler { offset: 0, length: 4 };
        m.entities = Some(vec![whole.into()]);
    });
    println!(
        "X7 timed: {:?}, expires {:?}; protected: {:?}, {}; spoiler: {:?}, uncovered {:?}, {}",
        timed.text, timed.extra.expires, closed.text, closed.extra.protected,
        spoiler.text, spoiler.uncovered(), spoiler.extra.marks.has_spoiler()
    );
    assert!(timed.extra.expires.is_some() && closed.extra.protected);
    assert!(spoiler.extra.marks.has_spoiler());
}

/// X8. W9 without its look at the event of the cancelling: one channel waits for
/// its retry. Is a new search possible?
#[tokio::test]
async fn x8_a_new_search_while_one_channel_waits() {
    const CDIFF: u32 = f::updates::GetChannelDifference::CONSTRUCTOR_ID;
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let answer = || {
        let page = slice(vec![private(5, 10)], None, 1, vec![user(5, true)], vec![]);
        (SEARCH, Ok(page))
    };
    let refused = (CDIFF, Err(RpcFailure::Other(Failure::Server)));
    let mut c = authorized_fixture(&a, scripted(vec![answer(), refused, answer()])).await;
    let info = PeerInfo::Channel {
        id: 42,
        auth: Some(grammers_session::types::PeerAuth::from_hash(1)),
        kind: Some(grammers_session::types::ChannelKind::Broadcast),
    };
    c.wire.session.cache_peer(info).await.unwrap();
    c.boxes.try_set_channel_state(42, 500);
    let lease = Arc::new(());
    c.command(start(1, 1, &lease)).await.unwrap();
    let hint = t::UpdateChannelTooLong { channel_id: 42, pts: None }.into();
    let hint = UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort { update: hint, date: 6 }));
    c.process(Input::Update(Box::new(hint))).await.unwrap();
    c.sync().await.unwrap();
    while let Ok(event) = events.try_recv() {
        println!("X8 {}", say(&event));
    }
    let result = c.command(start(2, 1, &lease)).await;
    println!("X8 a new search: {result:?}");
    assert!(result.is_ok());
    println!("X8 {}", say(&events.try_recv().unwrap()));
}

/// X9. The person presses again after a hidden FloodWait (W8). Does the
/// forbidden request leave a second time?
#[tokio::test]
async fn x9_a_hidden_flood_wait_is_asked_again() {
    for packet in [false, true] {
        let (a, _events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![])).await;
        let (socket, updates) = mpsc::channel(8);
        let sent = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = sent.clone();
        c.wire = Wire::fixture_with(
            c.wire.session.clone(),
            Box::new(move |_| {
                seen.set(seen.get() + 1);
                if packet && seen.get() == 1 {
                    socket.try_send(status_of(900)).unwrap();
                }
                Err(RpcFailure::Other(Failure::FloodWait(300)))
            }),
            updates,
        );
        c.wire.limits = c.outbox.limits().clone();
        let lease = Arc::new(());
        let first = c.command(start(1, 1, &lease)).await;
        // The loop takes the packet before the person can press again.
        if packet {
            let _ = c.wire.next().await;
        }
        let second = c.command(start(2, 1, &lease)).await;
        println!("X9 packet={packet}: {first:?}, then {second:?}, requests sent {}", sent.get());
        assert_eq!(sent.get(), 1, "X9 the forbidden request has left again");
    }
}
