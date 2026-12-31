// Review probes for PR 91. Synthetic data only. Not for merging.
use super::*;
use crate::GlobalSearchStatus as Status;
use std::cell::Cell;

pub(super) const SEARCH: u32 = f::messages::SearchGlobal::CONSTRUCTOR_ID;
const HISTORY: u32 = f::messages::GetHistory::CONSTRUCTOR_ID;
const COMMON: u32 = f::updates::GetDifference::CONSTRUCTOR_ID;
const USERS: u32 = f::users::GetUsers::CONSTRUCTOR_ID;
pub(super) const S: Scope = Scope {
    account: AccountId(2),
    generation: 1,
};

pub(super) fn op(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}

pub(super) fn private(peer: i64, id: i32) -> e::Message {
    let mut item = text(id);
    item.peer_id = t::PeerUser { user_id: peer }.into();
    item.into()
}

pub(super) fn posted(channel_id: i64, id: i32) -> e::Message {
    let mut item = text(id);
    item.peer_id = t::PeerChannel { channel_id }.into();
    item.into()
}

pub(super) fn channel(id: i64) -> e::Chat {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&id.to_le_bytes());
    bare.extend_from_slice(&"Local channel".to_owned().to_bytes());
    bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
    bare.extend_from_slice(&1_i32.to_le_bytes());
    let mut c = t::Channel::from_bytes(&bare).unwrap();
    c.access_hash = Some(17);
    c.megagroup = true;
    c.into()
}

pub(super) fn slice(
    rows: Vec<e::Message>,
    rate: Option<i32>,
    count: i32,
    users: Vec<e::User>,
    chats: Vec<e::Chat>,
) -> Vec<u8> {
    e::messages::Messages::Slice(t::messages::MessagesSlice {
        inexact: false,
        count,
        next_rate: rate,
        offset_id_offset: None,
        search_flood: None,
        messages: rows,
        topics: vec![],
        chats,
        users,
    })
    .to_bytes()
}

pub(super) fn start(search: u64, request: u64, lease: &Arc<()>) -> Command {
    Command::StartGlobalSearch {
        scope: S,
        search,
        request,
        query: "fixture".into(),
        include_archive: false,
        ticket: Arc::downgrade(lease),
    }
}

pub(super) fn next(search: u64, request: u64, lease: &Arc<()>) -> Command {
    Command::ContinueGlobalSearch {
        scope: S,
        search,
        request,
        retry: false,
        ticket: Arc::downgrade(lease),
    }
}

fn sent(command: Command) -> Dispatch {
    Dispatch {
        observed: 1,
        history_seen: 0,
        command,
    }
}

pub(super) fn say(event: &Event) -> String {
    match event {
        Event::Auth(auth) => format!("Auth({auth:?})"),
        Event::GlobalSearch { status, hits, .. } => {
            format!("GlobalSearch({status:?}, {} hits)", hits.len())
        }
        Event::GlobalSearchFailed {
            error, retryable, ..
        } => format!("GlobalSearchFailed({error:?}, retryable={retryable})"),
        Event::Failed(error) => format!("Failed({error:?})"),
        Event::History { .. } => "History".into(),
        Event::HistoryFailed { error, .. } => format!("HistoryFailed({error:?})"),
        Event::Sharing(_) => "Sharing".into(),
        Event::HistoryReset { .. } => "HistoryReset".into(),
        _ => "other".into(),
    }
}

pub(super) fn common(op: u32) -> Option<Vec<u8>> {
    match op {
        USERS => Some(vec![user(5, true)].to_bytes()),
        COMMON => Some(
            e::updates::Difference::Empty(t::updates::DifferenceEmpty { date: 6, seq: 3 })
                .to_bytes(),
        ),
        _ => None,
    }
}

/// The real account loop. Answers of searchGlobal in their order.
async fn worker(answers: Vec<Vec<u8>>, commands_to_send: Vec<Command>) -> Vec<String> {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(8);
    let run = a.run_with_transport(commands, move |session, _, _| {
        let answers = RefCell::new(VecDeque::from(answers.clone()));
        Wire::fixture_active(
            session,
            Box::new(move |bytes| {
                let op = op(&bytes);
                if let Some(answer) = common(op) {
                    return Ok(answer);
                }
                assert_eq!(op, SEARCH, "unexpected RPC");
                Ok(answers.borrow_mut().pop_front().expect("one more search"))
            }),
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        for expected in [Auth::Offline, Auth::Authorized] {
            assert!(matches!(events.recv().await, Some(Event::Auth(auth)) if auth == expected));
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
        let mut log = vec![];
        for command in commands_to_send {
            tx.send(sent(command)).await.unwrap();
            tokio::time::sleep(Duration::from_millis(150)).await;
            while let Ok(event) = events.try_recv() {
                log.push(say(&event));
            }
        }
        log
    };
    tokio::select! {
        result = run => panic!("actor stopped early: {result:?}"),
        log = ui => log,
    }
}

pub(super) fn full(id: i64) -> t::UserFull {
    let e::users::UserFull::Full(full) =
        e::users::UserFull::from_bytes(&documents::full(false)).unwrap();
    let e::UserFull::Full(mut user) = full.full_user;
    user.id = id;
    user.noforwards_my_enabled = false;
    user.noforwards_peer_enabled = false;
    user
}

/// W1. The word stands in ten private chats. One has been opened, so its full
/// record is known. The worker gives away one address of ten.
#[tokio::test]
async fn w1_ten_private_chats_one_opened() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let rows = (6..16).map(|id| private(id, 100 + id as i32)).collect();
    let people = (6..16).map(|id| user(id, false)).chain([user(5, true)]);
    let answer = slice(rows, None, 10, people.collect(), vec![]);
    let mut c = authorized_fixture(&a, scripted(vec![(SEARCH, Ok(answer))])).await;
    c.wire.sharing.full(&full(6));
    c.sharing().await.unwrap();
    let lease = Arc::new(());
    c.command(start(1, 1, &lease)).await.unwrap();
    let Event::GlobalSearch { status, hits, .. } = events.try_recv().unwrap() else {
        panic!()
    };
    println!("W1 status {status:?}, hits {} of 10: {:?}", hits.len(), hits.iter().map(|h| h.0.0).collect::<Vec<_>>());
    assert_eq!(hits.len(), 10, "W1: addresses given to the window");
}

/// W2. The same person after a reconnect or a gap. Nobody reads the record
/// again, so the chat, though it is open, has left the search for good.
#[tokio::test]
async fn w2_an_open_chat_is_lost_after_a_gap_and_never_asked_again() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let answer = || {
        let people = vec![user(6, false), user(5, true)];
        (SEARCH, Ok(slice(vec![private(6, 100)], None, 1, people, vec![])))
    };
    let mut c = authorized_fixture(&a, scripted(vec![answer(), answer()])).await;
    a.shown.send_replace([Some(PeerId(6)), None]);
    let _ = c.presence.shown.borrow_and_update();
    println!("W2 before the record: asks for {:?}", c.unread_record().map(|r| r.0.0));
    c.wire.sharing.full(&full(6));
    c.sharing().await.unwrap();
    let lease = Arc::new(());
    c.command(start(1, 1, &lease)).await.unwrap();
    println!("W2 {}", say(&events.try_recv().unwrap()));
    // A gap for a moment, as any lost packet makes.
    c.recovery.missing_seq = true;
    c.global_search_sync_barrier().await.unwrap();
    c.recovery.missing_seq = false;
    println!("W2 {}", say(&events.try_recv().unwrap()));
    println!("W2 after the gap: asks for {:?}", c.unread_record().map(|r| r.0.0));
    c.command(start(2, 1, &lease)).await.unwrap();
    let event = events.try_recv().unwrap();
    println!("W2 {}", say(&event));
    assert!(matches!(event, Event::GlobalSearch { hits, .. } if hits.len() == 1));
}

/// W3. The last row of the first page is in a chat whose page of the list has
/// not been loaded. The answer itself names the peer and its access hash.
#[tokio::test]
async fn w3_next_page_after_an_unlisted_chat() {
    let first = slice(
        vec![private(5, 10), posted(77, 9)],
        Some(7),
        3,
        vec![user(5, true)],
        vec![channel(77)],
    );
    let second = slice(vec![private(5, 8)], None, 3, vec![user(5, true)], vec![]);
    let lease = Arc::new(());
    let log = worker(vec![first, second], vec![start(1, 1, &lease), next(1, 2, &lease)]).await;
    println!("W3 {log:?}");
    assert!(!log.contains(&"Auth(Offline)".to_owned()), "W3 the account went offline");
}

/// W4. The server repeats the last page with the same next_rate. MawGram ends
/// the search there (`rateUpdated`, dialogs_widget.cpp).
#[tokio::test]
async fn w4_a_repeated_page_ends_the_search() {
    let page = || slice(vec![private(5, 10)], Some(7), 2, vec![user(5, true)], vec![]);
    let lease = Arc::new(());
    let log = worker(vec![page(), page()], vec![start(1, 1, &lease), next(1, 2, &lease)]).await;
    println!("W4 {log:?}");
    assert!(!log.contains(&"Auth(Offline)".to_owned()), "W4 the account went offline");
}

/// W5. An empty page which still has a next_rate.
#[tokio::test]
async fn w5_an_empty_page_with_a_rate() {
    let first = slice(vec![private(5, 10)], Some(7), 2, vec![user(5, true)], vec![]);
    let second = slice(vec![], Some(8), 2, vec![], vec![]);
    let lease = Arc::new(());
    let log = worker(vec![first, second], vec![start(1, 1, &lease), next(1, 2, &lease)]).await;
    println!("W5 {log:?}");
    assert!(!log.contains(&"Auth(Offline)".to_owned()), "W5 the account went offline");
}

/// W5b. A deleted message at the end of a page, as messageEmpty without peer.
#[tokio::test]
async fn w5b_an_empty_message_without_peer() {
    let gone = t::MessageEmpty { id: 9, peer_id: None }.into();
    let first = slice(vec![private(5, 10), gone], None, 2, vec![user(5, true)], vec![]);
    let lease = Arc::new(());
    let log = worker(vec![first], vec![start(1, 1, &lease)]).await;
    println!("W5b {log:?}");
    assert!(!log.contains(&"Auth(Offline)".to_owned()), "W5b the account went offline");
}

pub(super) fn status_of(user_id: i64) -> UpdatesLike {
    UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort {
        update: t::UpdateUserStatus {
            user_id,
            status: t::UserStatusOnline { expires: i32::MAX }.into(),
        }
        .into(),
        date: 6,
    }))
}

/// W6. Somebody comes online while the search is on its way.
#[tokio::test]
async fn w6_any_packet_during_the_request_throws_the_search_away() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(8);
    let run = a.run_with_transport(commands, move |session, _, _| {
        let (socket, updates) = mpsc::channel(8);
        let answers = Cell::new(0);
        Wire::fixture_with(
            session,
            Box::new(move |bytes| {
                let op = op(&bytes);
                if let Some(answer) = common(op) {
                    return Ok(answer);
                }
                assert_eq!(op, SEARCH);
                answers.set(answers.get() + 1);
                // Page 1 is quiet. During page 2 a stranger comes online.
                if answers.get() == 2 {
                    socket.try_send(status_of(900)).unwrap();
                }
                let rate = (answers.get() == 1).then_some(7);
                let id = 11 - answers.get();
                Ok(slice(vec![private(5, id)], rate, 2, vec![user(5, true)], vec![]))
            }),
            updates,
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        for expected in [Auth::Offline, Auth::Authorized] {
            assert!(matches!(events.recv().await, Some(Event::Auth(auth)) if auth == expected));
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
        let lease = Arc::new(());
        let mut log = vec![];
        for command in [start(1, 1, &lease), next(1, 2, &lease)] {
            tx.send(sent(command)).await.unwrap();
            tokio::time::sleep(Duration::from_millis(150)).await;
            while let Ok(event) = events.try_recv() {
                log.push(say(&event));
            }
        }
        log
    };
    let log = tokio::select! {
        result = run => panic!("actor stopped early: {result:?}"),
        log = ui => log,
    };
    println!("W6 {log:?}");
    assert!(!log.iter().any(|l| l.contains("Cancelled")), "W6 the search was thrown away");
}

/// W7. The search takes three seconds. How long does a history wait, and does
/// closing the search let it go first?
#[tokio::test]
async fn w7_a_slow_search_holds_the_commands_of_the_account() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(8);
    let (seen, mut calls) = mpsc::channel(8);
    let run = a.run_with_transport(commands, move |session, _, _| {
        let seen = seen.clone();
        Wire::fixture_slow(
            session,
            Box::new(move |bytes| {
                let op = op(&bytes);
                if let Some(answer) = common(op) {
                    return Box::pin(std::future::ready(Ok(answer)));
                }
                seen.try_send((op, Instant::now())).unwrap();
                if op == SEARCH {
                    Box::pin(async {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                        Ok(slice(vec![], None, 0, vec![], vec![]))
                    })
                } else {
                    Box::pin(std::future::ready(Err(RpcFailure::Other(Failure::Denied))))
                }
            }),
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        for expected in [Auth::Offline, Auth::Authorized] {
            assert!(matches!(events.recv().await, Some(Event::Auth(auth)) if auth == expected));
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
        let lease = Arc::new(());
        let cancel = Command::CancelGlobalSearch {
            scope: S,
            search: 1,
            request: 2,
            ticket: Arc::downgrade(&lease),
        };
        tx.send(sent(start(1, 1, &lease))).await.unwrap();
        assert_eq!(calls.recv().await.unwrap().0, SEARCH);
        // The person gives up and opens a chat instead.
        drop(lease);
        let asked = Instant::now();
        tx.send(sent(cancel)).await.unwrap();
        let history = Command::History {
            peer: PeerId(6),
            request: 1,
            before: None,
        };
        tx.send(sent(history)).await.unwrap();
        let (op, at) = calls.recv().await.unwrap();
        assert_eq!(op, HISTORY);
        at.duration_since(asked)
    };
    let waited = tokio::select! {
        result = run => panic!("actor stopped early: {result:?}"),
        waited = ui => waited,
    };
    println!("W7 a history asked for after closing the search left after {waited:?}");
    assert!(waited < Duration::from_secs(1), "W7 the closed search held the account");
}

/// W8. A demanded wait which comes together with any packet.
#[tokio::test]
async fn w8_a_flood_wait_together_with_a_packet_is_not_kept() {
    for packet in [false, true] {
        let vault = Arc::new(TestVault::default());
        let (a, _events) = account(vault.clone());
        let mut c = authorized_fixture(&a, scripted(vec![])).await;
        let (socket, updates) = mpsc::channel(8);
        c.wire = Wire::fixture_with(
            c.wire.session.clone(),
            Box::new(move |_| {
                if packet {
                    socket.try_send(status_of(900)).unwrap();
                }
                Err(RpcFailure::Other(Failure::FloodWait(300)))
            }),
            updates,
        );
        let lease = Arc::new(());
        let result = c.command(start(1, 1, &lease)).await;
        // What the next connection or the next start of the program knows.
        let kept = Outbox::open(vault, a.id).unwrap();
        let left = kept.limits().ready_at(SEARCH).is_some();
        println!("W8 packet={packet}: told {result:?}, the wait is kept: {left}");
        assert!(left, "W8 the wait is forgotten (packet={packet})");
    }
}

/// W9. One channel whose difference the server has refused, by the ordinary
/// way of a packet and a sync. Results are on the screen at that time.
#[tokio::test]
async fn w9_trouble_in_one_channel_closes_every_search() {
    const CDIFF: u32 = f::updates::GetChannelDifference::CONSTRUCTOR_ID;
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let answer = slice(vec![private(5, 10)], None, 1, vec![user(5, true)], vec![]);
    let refused = (CDIFF, Err(RpcFailure::Other(Failure::Server)));
    let mut c = authorized_fixture(&a, scripted(vec![(SEARCH, Ok(answer)), refused])).await;
    c.wire
        .session
        .cache_peer(PeerInfo::Channel {
            id: 42,
            auth: Some(grammers_session::types::PeerAuth::from_hash(1)),
            kind: Some(grammers_session::types::ChannelKind::Broadcast),
        })
        .await
        .unwrap();
    c.boxes.try_set_channel_state(42, 500);
    let lease = Arc::new(());
    c.command(start(1, 1, &lease)).await.unwrap();
    println!("W9 {}", say(&events.try_recv().unwrap()));
    let hint = UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort {
        update: t::UpdateChannelTooLong {
            channel_id: 42,
            pts: None,
        }
        .into(),
        date: 6,
    }));
    c.process(Input::Update(Box::new(hint))).await.unwrap();
    let event = events.try_recv().unwrap();
    println!("W9 the results on the screen after the packet: {}", say(&event));
    c.sync().await.unwrap();
    assert!(c.boxes.get_channel_difference().is_none(), "nothing is running");
    for minute in 0..2 {
        let result = c.command(start(2 + minute, 1, &lease)).await;
        println!("W9 a new search: {result:?}");
        assert!(result.is_ok(), "W9 no search while one channel waits");
    }
}

pub(super) fn listed(peer: e::Peer, top_message: i32) -> e::Dialog {
    t::Dialog {
        peer,
        top_message,
        pinned: false,
        unread_mark: false,
        view_forum_as_messages: false,
        read_inbox_max_id: 0,
        read_outbox_max_id: 0,
        unread_count: 0,
        unread_mentions_count: 0,
        unread_reactions_count: 0,
        unread_poll_votes_count: 0,
        notify_settings: t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap().into(),
        pts: None,
        draft: None,
        folder_id: None,
        ttl_period: None,
    }
    .into()
}

/// W10. Ten chats of every kind, all of them in the loaded list, one opened.
#[tokio::test]
async fn w10_ten_loaded_chats_of_every_kind() {
    let names = [
        "private, opened", "private", "private", "bot", "supergroup", "channel",
        "forum", "protected channel", "protected group", "private",
    ];
    let with = |id: i64, change: fn(&mut t::Channel)| {
        let e::Chat::Channel(mut c) = channel(id) else { panic!() };
        change(&mut c);
        e::Chat::Channel(c)
    };
    let person = |id: i64| t::PeerUser { user_id: id }.into();
    let group = |id: i64| t::PeerChannel { channel_id: id }.into();
    let peers: Vec<e::Peer> = vec![
        person(6), person(7), person(8), person(9), group(71), group(72),
        group(73), group(74), group(75), person(10),
    ];
    let mut bot = user(9, false);
    if let e::User::User(u) = &mut bot {
        u.bot = true;
        u.bot_info_version = Some(1);
    }
    let users = vec![user(5, true), user(6, false), user(7, false), user(8, false), bot, user(10, false)];
    let chats = vec![
        with(71, |_| ()),
        with(72, |c| (c.megagroup, c.broadcast) = (false, true)),
        with(73, |c| c.forum = true),
        with(74, |c| (c.megagroup, c.broadcast, c.noforwards) = (false, true, true)),
        with(75, |c| c.noforwards = true),
    ];
    let rows: Vec<e::Message> = peers.iter().enumerate().map(|(i, peer)| {
        let mut row = text(100 + i as i32);
        row.peer_id = peer.clone();
        row.into()
    }).collect();
    let list = e::messages::Dialogs::Dialogs(t::messages::Dialogs {
        dialogs: peers.iter().enumerate().map(|(i, p)| listed(p.clone(), 100 + i as i32)).collect(),
        messages: rows.clone(),
        chats: chats.clone(),
        users: users.clone(),
    });
    let same = (rows.clone(), users.clone(), chats.clone());
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![
        (f::messages::GetDialogs::CONSTRUCTOR_ID, Ok(list.to_bytes())),
        (SEARCH, Ok(slice(rows, None, 10, users, chats))),
    ])).await;
    c.command(Command::Dialogs { archived: false }).await.unwrap();
    c.wire.sharing.full(&full(6));
    c.sharing().await.unwrap();
    while events.try_recv().is_ok() {}
    let lease = Arc::new(());
    c.command(start(1, 1, &lease)).await.unwrap();
    let Event::GlobalSearch { status, hits, .. } = events.try_recv().unwrap() else { panic!() };
    let found: Vec<_> = hits.iter().map(|(_, id)| names[(id.0 - 100) as usize]).collect();
    println!("W10 {status:?}, {} of 10: {found:?}", found.len());
    // W12. What the worker can make of the same answer with the functions
    // which the search in one chat uses.
    let mut learned = crate::authors::Names::default();
    learned.learn(&same.1, &same.2);
    let ready: Vec<_> = same.0.into_iter().filter_map(|raw| {
        crate::content::row(raw, None, &learned, 5).unwrap()
    }).collect();
    let shown = ready.iter().filter(|m| m.text == "test" && m.date > 0).count();
    println!("W12 content::row makes {} rows of 10, {shown} with words and a date, {} protected", ready.len(), ready.iter().filter(|m| m.extra.protected).count());
    assert_eq!(shown, 10);
    assert_eq!(found.len(), 10, "W10 addresses given to the window");
}

/// W11. What pressing «Следующая страница» costs: the account comes back after
/// five seconds, and the search has to begin again.
#[tokio::test]
async fn w11_the_account_comes_back_by_itself_later() {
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
        for expected in [Auth::Offline, Auth::Authorized] {
            assert!(matches!(events.recv().await, Some(Event::Auth(auth)) if auth == expected));
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
        let lease = Arc::new(());
        tx.send(sent(start(1, 1, &lease))).await.unwrap();
        tx.send(sent(next(1, 2, &lease))).await.unwrap();
        let began = Instant::now();
        let mut log = vec![];
        while let Ok(Some(event)) = tokio::time::timeout(Duration::from_secs(8), events.recv()).await {
            log.push(format!("{:.1}s {}", began.elapsed().as_secs_f32(), say(&event)));
        }
        log
    };
    let log = tokio::select! {
        result = run => panic!("actor stopped early: {result:?}"),
        log = ui => log,
    };
    println!("W11 {log:?}");
}

/// W13. The same second page as in W3, if the peers of the first answer enter
/// the session, as `chats::history` does for the search in one chat.
#[tokio::test]
async fn w13_the_peers_of_the_answer_are_enough_for_the_next_page() {
    let people = vec![user(5, true)];
    let first = slice(vec![private(5, 10), posted(77, 9)], Some(7), 3, people.clone(), vec![channel(77)]);
    let second = slice(vec![private(5, 8)], None, 3, people.clone(), vec![]);
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![(SEARCH, Ok(first)), (SEARCH, Ok(second))])).await;
    let lease = Arc::new(());
    c.command(start(1, 1, &lease)).await.unwrap();
    println!("W13 {}", say(&events.try_recv().unwrap()));
    assert!(chats::resolve(&c.wire, PeerId(-1_000_000_000_077)).await.is_err());
    chats::cache(&c.wire, &people, &[channel(77)]).await.unwrap();
    c.command(next(1, 2, &lease)).await.unwrap();
    let event = events.try_recv().unwrap();
    println!("W13 {}", say(&event));
    assert!(matches!(event, Event::GlobalSearch { hits, .. } if hits.len() == 2));
}
