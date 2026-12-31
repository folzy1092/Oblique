// Second reader's probes for PR 92. Synthetic data only. Not for merging.
use super::*;

fn contents(pts: i32) -> UpdatesLike {
    short(t::UpdateReadMessagesContents {
        messages: vec![1],
        pts,
        pts_count: 1,
        date: None,
    })
}

fn emptied(log: &[String]) -> bool {
    log.iter().any(|l| l.contains("needs_refresh=true"))
}

/// G1. Two ordinary packets of the account arrive in the wrong order. The
/// second fills the gap a quarter of a second later. Nobody touched the pins.
#[tokio::test]
async fn g1_two_packets_in_the_wrong_order() {
    let lease = Arc::new(());
    let log = worker(
        |_, _| slice(rows([9]), 1, vec![]),
        vec![
            Step::Command(read(6, 1, &lease)),
            Step::Packet(contents(12)),
            Step::Packet(contents(11)),
        ],
    )
    .await;
    println!("G1 {log:?}");
    assert!(!emptied(&log), "G1 the bar was emptied");
}

/// G2. The server says "too long", or a stranger writes a short line in an
/// unrelated basic group. The difference is answered at once.
#[tokio::test]
async fn g2_a_difference_which_is_answered_at_once() {
    let mut lost = vec![];
    for kind in ["too long", "a stranger in another group"] {
        let lease = Arc::new(());
        let packet = if kind == "too long" {
            UpdatesLike::Updates(e::Updates::TooLong)
        } else {
            UpdatesLike::Updates(e::Updates::UpdateShortChatMessage(
                t::UpdateShortChatMessage {
                    out: false,
                    mentioned: false,
                    media_unread: false,
                    silent: false,
                    id: 40,
                    from_id: 900,
                    chat_id: 34,
                    message: "fixture".into(),
                    pts: 11,
                    pts_count: 1,
                    date: 6,
                    fwd_from: None,
                    via_bot_id: None,
                    reply_to: None,
                    entities: None,
                    ttl_period: None,
                },
            ))
        };
        let log = worker(
            |_, _| slice(rows([9]), 1, vec![]),
            vec![Step::Command(read(6, 1, &lease)), Step::Packet(packet)],
        )
        .await;
        println!("G2 {kind}: {log:?}");
        if emptied(&log) {
            lost.push(kind);
        }
    }
    assert!(lost.is_empty(), "G2 the bar was emptied by {lost:?}");
}

/// G3. The press comes right after the connection. The proposed automatic
/// question at the opening of a chat would come at the same moment.
#[tokio::test]
async fn g3_a_press_right_after_the_connection() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(8);
    let run = a.run_with_transport(commands, move |session, _, _| {
        Wire::fixture_active(
            session,
            Box::new(move |bytes| match op(&bytes) {
                SEARCH => Ok(slice(rows([9]), 1, vec![])),
                other => Ok(common(other).unwrap()),
            }),
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        for expected in [Auth::Offline, Auth::Authorized] {
            assert!(matches!(events.recv().await, Some(Event::Auth(auth)) if auth == expected));
        }
        let lease = Arc::new(());
        tx.send(sent(read(6, 1, &lease))).await.unwrap();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        drain(&mut events)
    };
    let log = tokio::select! {
        result = run => panic!("actor stopped early: {result:?}"),
        log = ui => log,
    };
    println!("G3 {log:?}");
    assert!(log.iter().any(|l| l.contains("[9]")), "G3 the first press fails");
}

/// G4. What comes while messages.search is under way, and is about the pins.
/// Only of interest with the trial repairs, which drop the waiting() condition.
#[tokio::test]
async fn g4_pin_updates_during_the_request() {
    for kind in ["deleted 9", "unpinned 9", "pinned 12"] {
        let lease = Arc::new(());
        let log = worker(
            move |_, socket| {
                let packet = match kind {
                    "deleted 9" => short(t::UpdateDeleteMessages {
                        messages: vec![9],
                        pts: 11,
                        pts_count: 1,
                    }),
                    _ => short(t::UpdatePinnedMessages {
                        pinned: kind == "pinned 12",
                        peer: peer(),
                        messages: vec![if kind == "pinned 12" { 12 } else { 9 }],
                        pts: 11,
                        pts_count: 1,
                    }),
                };
                socket.try_send(packet).unwrap();
                slice(rows([9, 7]), 2, vec![])
            },
            vec![Step::Command(read(6, 1, &lease))],
        )
        .await;
        println!("G4 {kind}: {log:?}");
    }
}

/// G5. The same odd answers in the ordinary history of the same chat, which
/// the repository reads already. Does the account stay online there?
#[tokio::test]
async fn g5_the_same_oddities_in_the_ordinary_history() {
    for kind in ["count smaller than the rows", "messageEmpty without a peer"] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let answers = Box::new(move |bytes: Vec<u8>| {
            assert_eq!(op(&bytes), HISTORY);
            Ok(if kind.starts_with("count") {
                slice(rows([9, 7]), 1, vec![user(6, false), user(5, true)])
            } else {
                let mut all = rows([9]);
                all.push(t::MessageEmpty { id: 7, peer_id: None }.into());
                slice(all, 2, vec![user(6, false), user(5, true)])
            })
        });
        let mut c = authorized_fixture(&a, answers).await;
        let result = c
            .command(Command::History {
                peer: PeerId(6),
                request: 1,
                before: None,
            })
            .await;
        println!("G5 {kind}: history {result:?} {:?}", drain(&mut events));
        assert!(result.is_ok());
    }
}

/// G6. How long another command waits. Each request takes a second. The bar is
/// closed after the first one. Beside it: an ordinary history which is slow.
#[tokio::test]
async fn g6_what_a_closed_bar_holds() {
    for (first, closed) in [("pins", true), ("pins", false), ("history", false)] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        drop(authorized_fixture(&a, scripted(vec![])).await);
        let (tx, commands) = mpsc::channel(8);
        let (seen, mut calls) = mpsc::channel(32);
        let run = a.run_with_transport(commands, move |session, _, _| {
            let seen = seen.clone();
            Wire::fixture_slow(
                session,
                Box::new(move |bytes| {
                    let op = op(&bytes);
                    if op != USER
                        && let Some(answer) = common(op)
                    {
                        return Box::pin(std::future::ready(Ok(answer)));
                    }
                    seen.try_send((op, Instant::now())).unwrap();
                    Box::pin(async move {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        match op {
                            USER => Ok(documents::full(false)),
                            SEARCH => Ok(slice(rows([9]), 1, vec![])),
                            _ => Err(RpcFailure::Other(Failure::Denied)),
                        }
                    })
                }),
            )
        });
        let ui = async move {
            tx.send(disconnected(Command::Connect)).await.unwrap();
            for expected in [Auth::Offline, Auth::Authorized] {
                assert!(matches!(events.recv().await, Some(Event::Auth(a)) if a == expected));
            }
            tokio::time::sleep(Duration::from_millis(700)).await;
            let history = |request| Command::History {
                peer: PeerId(6),
                request,
                before: None,
            };
            let mut lease = Some(Arc::new(()));
            let command = if first == "pins" {
                read(6, 1, lease.as_ref().unwrap())
            } else {
                history(1)
            };
            tx.send(sent(command)).await.unwrap();
            calls.recv().await.unwrap();
            if closed {
                lease = None;
            }
            let asked = Instant::now();
            tx.send(sent(history(2))).await.unwrap();
            let mut between = 0;
            let waited = loop {
                let (op, at) = calls.recv().await.unwrap();
                if op == HISTORY {
                    break at.duration_since(asked);
                }
                between += 1;
            };
            drop(lease);
            (waited, between)
        };
        let (waited, between) = tokio::select! {
            result = run => panic!("actor stopped early: {result:?}"),
            waited = ui => waited,
        };
        println!("G6 {first}, closed {closed}: the next history leaves after {waited:?}, {between} more requests before it");
    }
}

/// G7. A pinned message of the bar becomes protected, or gets a timer, by an
/// edit; and one of two pins is unpinned. What is left in the worker's event?
#[tokio::test]
async fn g7_a_known_pin_changes() {
    for kind in ["protected", "timer", "plain edit", "one unpinned"] {
        let lease = Arc::new(());
        let packet = if kind == "one unpinned" {
            short(t::UpdatePinnedMessages {
                pinned: false,
                peer: peer(),
                messages: vec![9],
                pts: 11,
                pts_count: 1,
            })
        } else {
            let mut row = text(9);
            row.noforwards = kind == "protected";
            row.ttl_period = (kind == "timer").then_some(86_400);
            short(t::UpdateEditMessage {
                message: row.into(),
                pts: 11,
                pts_count: 1,
            })
        };
        let log = worker(
            |_, _| slice(rows([9, 7]), 2, vec![]),
            vec![Step::Command(read(6, 1, &lease)), Step::Packet(packet)],
        )
        .await;
        println!("G7 {kind}: {log:?}");
        if matches!(kind, "protected" | "timer" | "one unpinned") {
            assert!(!log.last().unwrap().contains("Some([9"));
        }
    }
}

/// G8. The person leaves the group, or is removed from it, while the pins of it
/// are being read, and while the bar is open.
#[tokio::test]
async fn g8_a_flood_wait_on_the_full_record() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let asked = std::rc::Rc::new(Cell::new(0));
    let counter = asked.clone();
    let answers = Box::new(move |bytes: Vec<u8>| match op(&bytes) {
        USER => {
            counter.set(counter.get() + 1);
            if counter.get() == 2 {
                Err(RpcFailure::Other(Failure::FloodWait(300)))
            } else {
                Ok(documents::full(false))
            }
        }
        SEARCH => Ok(slice(rows([9]), 1, vec![])),
        other => panic!("unexpected {other}"),
    });
    let mut c = authorized_fixture(&a, answers).await;
    let lease = Arc::new(());
    let result = c.command(read(6, 1, &lease)).await;
    println!("G8 pins {result:?} {:?}", drain(&mut events));
    let open = Arc::new(());
    let profile = crate::profile::read(&c.wire, PeerId(6), 1, &Arc::downgrade(&open)).await;
    println!("G8 the card of the person afterwards: {:?}, asked {}", profile.err(), asked.get());
}

/// G9. An odd answer of the pins (A2), and then the search over all chats.
#[tokio::test]
async fn g9_an_odd_answer_and_the_search_over_all_chats() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let answers = Box::new(move |bytes: Vec<u8>| match op(&bytes) {
        USER => Ok(documents::full(false)),
        SEARCH => {
            let mut all = rows([9]);
            all.push(t::MessageEmpty { id: 7, peer_id: None }.into());
            Ok(slice(all, 2, vec![]))
        }
        GLOBAL => Ok(slice(rows([20]), 1, vec![user(6, false)])),
        other => panic!("unexpected {other}"),
    });
    let mut c = authorized_fixture(&a, answers).await;
    let lease = Arc::new(());
    let result = c.command(read(6, 1, &lease)).await;
    println!("G9 pins {result:?} {:?}", drain(&mut events));
    let e::users::UserFull::Full(known) =
        e::users::UserFull::from_bytes(&documents::full(false)).unwrap();
    let e::UserFull::Full(known) = known.full_user;
    c.wire.sharing.full(&known);
    c.sharing().await.unwrap();
    let search = Command::StartGlobalSearch {
        scope: S,
        search: 1,
        request: 1,
        query: "fixture".into(),
        include_archive: false,
        ticket: Arc::downgrade(&lease),
    };
    c.command(search).await.unwrap();
    println!("G9 search {:?}", drain(&mut events));
}

/// T2. Only for the second trial: the words of the pinned messages come with
/// the answer; what is protected or has a timer does not.
#[tokio::test]
async fn t2_the_words_come_with_the_answer() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let answers = Box::new(move |bytes: Vec<u8>| match op(&bytes) {
        USER => Ok(documents::full(false)),
        SEARCH => {
            let mut closed = text(8);
            closed.noforwards = true;
            let mut timed = text(7);
            timed.ttl_period = Some(86_400);
            let all = vec![text(9).into(), closed.into(), timed.into(), text(5).into()];
            Ok(slice(all, 4, vec![user(6, false), user(5, true)]))
        }
        other => panic!("unexpected {other}"),
    });
    let mut c = authorized_fixture(&a, answers).await;
    let lease = Arc::new(());
    c.command(read(6, 1, &lease)).await.unwrap();
    let mut heard = vec![];
    while let Ok(event) = events.try_recv() {
        if let Event::PinRows { rows, .. } = &event {
            heard = rows.iter().map(|r| (r.id.0, r.text.clone())).collect();
        }
        println!("T2 {}", say(&event));
    }
    println!("T2 rows {heard:?}");
    assert_eq!(heard.iter().map(|r| r.0).collect::<Vec<_>>(), [9, 5]);
}
