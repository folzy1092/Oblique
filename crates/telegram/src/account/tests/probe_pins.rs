// Review probes for PR 92. Synthetic data only. Not for merging.
mod second;
use super::*;
use crate::{GroupInfo, GroupKind};
use std::cell::Cell;

const USER: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;
const SEARCH: u32 = f::messages::Search::CONSTRUCTOR_ID;
const GLOBAL: u32 = f::messages::SearchGlobal::CONSTRUCTOR_ID;
const HISTORY: u32 = f::messages::GetHistory::CONSTRUCTOR_ID;
const COMMON: u32 = f::updates::GetDifference::CONSTRUCTOR_ID;
const USERS: u32 = f::users::GetUsers::CONSTRUCTOR_ID;
const S: Scope = Scope {
    account: AccountId(2),
    generation: 1,
};

fn op(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}

fn read(peer: i64, request: u64, lease: &Arc<()>) -> Command {
    Command::ReadPins {
        scope: S,
        pane: 0,
        request,
        peer: PeerId(peer),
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

fn slice(rows: Vec<e::Message>, count: i32, users: Vec<e::User>) -> Vec<u8> {
    e::messages::Messages::Slice(t::messages::MessagesSlice {
        inexact: false,
        count,
        next_rate: None,
        offset_id_offset: None,
        search_flood: None,
        messages: rows,
        topics: vec![],
        chats: vec![],
        users,
    })
    .to_bytes()
}

fn rows(ids: impl IntoIterator<Item = i32>) -> Vec<e::Message> {
    ids.into_iter().map(|id| text(id).into()).collect()
}

fn say(event: &Event) -> String {
    match event {
        Event::Auth(auth) => format!("Auth({auth:?})"),
        Event::Pins {
            ids,
            complete,
            needs_refresh,
            ..
        } => format!(
            "Pins({:?}, complete={complete}, needs_refresh={needs_refresh})",
            ids.as_ref()
                .map(|ids| ids.iter().map(|id| id.0).collect::<Vec<_>>())
        ),
        Event::PinsFailed { error, .. } => format!("PinsFailed({error:?})"),
        Event::GlobalSearch { status, hits, .. } => {
            format!("GlobalSearch({status:?}, {} hits)", hits.len())
        }
        Event::Failed(error) => format!("Failed({error:?})"),
        Event::Sharing(_) => "Sharing".into(),
        Event::HistoryReset { .. } => "HistoryReset".into(),
        Event::Deleted { .. } => "Deleted".into(),
        Event::Message(row) => format!("Message({})", row.id.0),
        _ => "other".into(),
    }
}

fn drain(events: &mut mpsc::Receiver<Event>) -> Vec<String> {
    let mut log = vec![];
    while let Ok(event) = events.try_recv() {
        log.push(say(&event));
    }
    log
}

fn common(op: u32) -> Option<Vec<u8>> {
    match op {
        USERS => Some(vec![user(5, true)].to_bytes()),
        COMMON => Some(
            e::updates::Difference::Empty(t::updates::DifferenceEmpty { date: 6, seq: 3 })
                .to_bytes(),
        ),
        USER => Some(documents::full(false)),
        _ => None,
    }
}

/// The real account loop. `script` answers messages.search in its order and may
/// put packets into the socket. Returns what the window hears after each input.
async fn worker(
    script: impl Fn(usize, &mpsc::Sender<UpdatesLike>) -> Vec<u8> + Clone + 'static,
    steps: Vec<Step>,
) -> Vec<String> {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(8);
    let live: std::rc::Rc<RefCell<Option<mpsc::Sender<UpdatesLike>>>> = Default::default();
    let shared = live.clone();
    let run = a.run_with_transport(commands, move |session, _, _| {
        let (socket, updates) = mpsc::channel(8);
        *shared.borrow_mut() = Some(socket.clone());
        let script = script.clone();
        let asked = Cell::new(0);
        Wire::fixture_with(
            session,
            Box::new(move |bytes| {
                let op = op(&bytes);
                if let Some(answer) = common(op) {
                    return Ok(answer);
                }
                assert_eq!(op, SEARCH, "unexpected RPC");
                asked.set(asked.get() + 1);
                Ok(script(asked.get(), &socket))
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
        let mut log = vec![];
        for step in steps {
            match step {
                Step::Command(command) => tx.send(sent(command)).await.unwrap(),
                Step::Packet(packet) => {
                    let socket = live.borrow().clone().unwrap();
                    socket.try_send(packet).unwrap();
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
            log.extend(drain(&mut events));
        }
        log
    };
    tokio::select! {
        result = run => panic!("actor stopped early: {result:?}"),
        log = ui => log,
    }
}

enum Step {
    Command(Command),
    Packet(UpdatesLike),
}

fn short(update: impl Into<e::Update>) -> UpdatesLike {
    UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort {
        update: update.into(),
        date: 6,
    }))
}

fn status_of(user_id: i64) -> UpdatesLike {
    short(t::UpdateUserStatus {
        user_id,
        status: t::UserStatusOnline { expires: i32::MAX }.into(),
    })
}

fn offline(log: &[String]) -> bool {
    log.contains(&"Auth(Offline)".to_owned())
}

/// A1. 60 pinned messages. Between the first and the second page one of the
/// first page is unpinned elsewhere, so the count of the second page is 59.
#[tokio::test]
async fn a1_a_count_which_falls_between_two_pages() {
    let lease = Arc::new(());
    let log = worker(
        |n, _| match n {
            1 => slice(rows((11..=60).rev()), 60, vec![]),
            _ => slice(rows((1..=10).rev()), 59, vec![]),
        },
        vec![Step::Command(read(6, 1, &lease))],
    )
    .await;
    println!("A1 {log:?}");
    assert!(!offline(&log), "A1 the account went offline");
}

/// A2. A deleted message in the answer, as messageEmpty without a peer.
#[tokio::test]
async fn a2_an_empty_message_without_peer() {
    let lease = Arc::new(());
    let log = worker(
        |_, _| {
            let mut all = rows([9]);
            all.push(t::MessageEmpty { id: 7, peer_id: None }.into());
            slice(all, 2, vec![])
        },
        vec![Step::Command(read(6, 1, &lease))],
    )
    .await;
    println!("A2 {log:?}");
    assert!(!offline(&log), "A2 the account went offline");
}

/// A3. A pin update without numbers while the bar is open.
#[tokio::test]
async fn a3_a_pin_update_without_numbers() {
    for open in [false, true] {
        let lease = Arc::new(());
        let update = short(t::UpdatePinnedMessages {
            pinned: false,
            peer: peer(),
            messages: vec![],
            pts: 11,
            pts_count: 1,
        });
        let mut steps = vec![Step::Packet(update)];
        if open {
            steps.insert(0, Step::Command(read(6, 1, &lease)));
        }
        let log = worker(|_, _| slice(rows([9]), 1, vec![]), steps).await;
        println!("A3 open={open} {log:?}");
        assert!(!offline(&log), "A3 the account went offline (bar open: {open})");
    }
}

/// A4. A deletion which names one number twice, while the bar is open.
#[tokio::test]
async fn a4_a_deletion_which_names_a_number_twice() {
    for open in [false, true] {
        let lease = Arc::new(());
        let update = short(t::UpdateDeleteMessages {
            messages: vec![1000, 1000],
            pts: 12,
            pts_count: 2,
        });
        let mut steps = vec![Step::Packet(update)];
        if open {
            steps.insert(0, Step::Command(read(6, 1, &lease)));
        }
        let log = worker(|_, _| slice(rows([9]), 1, vec![]), steps).await;
        println!("A4 open={open} {log:?}");
        assert!(!offline(&log), "A4 the account went offline (bar open: {open})");
    }
}

/// B1. A stranger comes online while the pins are read.
#[tokio::test]
async fn b1_any_packet_during_the_request() {
    let lease = Arc::new(());
    let log = worker(
        |_, socket| {
            socket.try_send(status_of(900)).unwrap();
            slice(rows([9]), 1, vec![])
        },
        vec![Step::Command(read(6, 1, &lease))],
    )
    .await;
    println!("B1 {log:?}");
    assert!(log.iter().any(|l| l.contains("[9]")), "B1 the answer was thrown away");
}

/// B2. The bar is on the screen. A message of ANOTHER private chat is deleted.
#[tokio::test]
async fn b2_a_deletion_in_another_chat() {
    let lease = Arc::new(());
    let deletion = short(t::UpdateDeleteMessages {
        messages: vec![1000],
        pts: 11,
        pts_count: 1,
    });
    let log = worker(
        |_, _| slice(rows([9]), 1, vec![]),
        vec![Step::Command(read(6, 1, &lease)), Step::Packet(deletion)],
    )
    .await;
    println!("B2 {log:?}");
    assert!(!log.iter().any(|l| l.contains("needs_refresh=true")), "B2 the bar was thrown away");
}

/// B3. The bar is on the screen. Ordinary new rows of the same chat: a plain
/// text, a service line, a text with a timer, and a text with a spoiler.
#[tokio::test]
async fn b3_a_new_row_in_the_same_chat() {
    let mut lost = vec![];
    for kind in ["plain", "service", "timer", "spoiler"] {
        let lease = Arc::new(());
        let message: e::Message = match kind {
            "service" => {
                let mut bare = vec![0; 4];
                bare.extend_from_slice(&20_i32.to_le_bytes());
                bare.extend_from_slice(&peer().to_bytes());
                bare.extend_from_slice(&123_i32.to_le_bytes());
                bare.extend_from_slice(&e::MessageAction::PinMessage.to_bytes());
                t::MessageService::from_bytes(&bare).unwrap().into()
            }
            "timer" => {
                let mut row = text(20);
                row.ttl_period = Some(86_400);
                row.into()
            }
            "spoiler" => {
                let mut row = text(20);
                row.entities = Some(vec![
                    t::MessageEntitySpoiler {
                        offset: 0,
                        length: 4,
                    }
                    .into(),
                ]);
                row.into()
            }
            _ => text(20).into(),
        };
        let packet = UpdatesLike::Updates(e::Updates::Updates(t::Updates {
            updates: vec![
                t::UpdateNewMessage {
                    message,
                    pts: 11,
                    pts_count: 1,
                }
                .into(),
            ],
            users: vec![user(6, false), user(5, true)],
            chats: vec![],
            date: 6,
            seq: 0,
        }));
        let log = worker(
            |_, _| slice(rows([9]), 1, vec![]),
            vec![Step::Command(read(6, 1, &lease)), Step::Packet(packet)],
        )
        .await;
        println!("B3 {kind}: {log:?}");
        if log.iter().any(|l| l.contains("needs_refresh=true")) {
            lost.push(kind);
        }
    }
    assert!(lost.is_empty(), "B3 the bar was thrown away by {lost:?}");
}

/// B4. A new pin. The known list stays in the worker but the snapshot asks for
/// a press; nothing is read again.
#[tokio::test]
async fn b4_a_second_message_is_pinned() {
    let lease = Arc::new(());
    let pin = short(t::UpdatePinnedMessages {
        pinned: true,
        peer: peer(),
        messages: vec![12],
        pts: 11,
        pts_count: 1,
    });
    let log = worker(
        |_, _| slice(rows([9]), 1, vec![]),
        vec![Step::Command(read(6, 1, &lease)), Step::Packet(pin)],
    )
    .await;
    println!("B4 {log:?}");
    assert!(log.last().unwrap().contains("12"), "B4 the new pin is not in the bar");
}

fn full_with(change: impl Fn(&mut t::UserFull, &mut t::User)) -> Vec<u8> {
    let e::users::UserFull::Full(mut full) =
        e::users::UserFull::from_bytes(&documents::full(false)).unwrap();
    let e::UserFull::Full(info) = &mut full.full_user;
    let e::User::User(person) = &mut full.users[0] else {
        panic!()
    };
    change(info, person);
    e::users::UserFull::Full(full).to_bytes()
}

/// C1. Which private chats have pins at all, and what the refusal does to the
/// search over all chats. The search works before the press on the pin.
#[tokio::test]
async fn c1_refused_chats_and_the_search_over_all_chats() {
    let mut bad = vec![];
    for kind in ["ordinary", "auto-delete timer", "bot", "blocked by me"] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let full = full_with(|info, person| match kind {
            "auto-delete timer" => info.ttl_period = Some(2_592_000),
            "bot" => {
                person.bot = true;
                person.bot_info_version = Some(1);
            }
            "blocked by me" => info.blocked = true,
            _ => (),
        });
        let hit = || slice(rows([20]), 1, vec![user(6, false)]);
        let answers = Box::new(move |bytes: Vec<u8>| match op(&bytes) {
            USER => Ok(full.clone()),
            SEARCH => Ok(slice(rows([9]), 1, vec![])),
            GLOBAL => Ok(hit()),
            other => panic!("unexpected {other}"),
        });
        let mut c = authorized_fixture(&a, answers).await;
        // The chat has been opened, so its record is known.
        let e::users::UserFull::Full(known) =
            e::users::UserFull::from_bytes(&documents::full(false)).unwrap();
        let e::UserFull::Full(known) = known.full_user;
        c.wire.sharing.full(&known);
        c.sharing().await.unwrap();
        let lease = Arc::new(());
        let search = |search| Command::StartGlobalSearch {
            scope: S,
            search,
            request: 1,
            query: "fixture".into(),
            include_archive: false,
            ticket: Arc::downgrade(&lease),
        };
        c.command(search(1)).await.unwrap();
        let before = drain(&mut events);
        let pins = c.command(read(6, 1, &lease)).await;
        let told = drain(&mut events);
        c.command(search(2)).await.unwrap();
        let after = drain(&mut events);
        println!("C1 {kind}: search {before:?}; pins {pins:?} {told:?}; search {after:?}");
        if !after.iter().any(|l| l.contains("1 hits")) {
            bad.push(kind);
        }
    }
    assert!(bad.is_empty(), "C1 after a press on the pin the search has lost {bad:?}");
}

/// C2. The own chat.
#[tokio::test]
async fn c2_saved_messages() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let lease = Arc::new(());
    let result = c.command(read(5, 1, &lease)).await;
    println!("C2 {result:?} {:?}", drain(&mut events));
    assert!(result.is_ok(), "C2 no pins in the own chat");
}

fn channel(id: i64, change: impl Fn(&mut t::Channel)) -> e::Chat {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&id.to_le_bytes());
    bare.extend_from_slice(&"Local channel".to_owned().to_bytes());
    bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
    bare.extend_from_slice(&1_i32.to_le_bytes());
    let mut c = t::Channel::from_bytes(&bare).unwrap();
    c.access_hash = Some(17);
    change(&mut c);
    c.into()
}

/// C3. Which groups and channels are admitted before any request.
#[test]
fn c3_groups_and_channels() {
    let admitted = |chat: e::Chat| {
        let info = GroupInfo::project(&chat);
        // The condition of `allowed_group`, which is private.
        matches!(&info, GroupInfo::Active(g) if !g.protected && !g.community
            && matches!(g.kind, GroupKind::Group | GroupKind::Supergroup
                | GroupKind::Broadcast | GroupKind::Gigagroup))
    };
    let all: [(&str, fn(&mut t::Channel)); 4] = [
        ("ordinary channel", |c| c.broadcast = true),
        ("supergroup", |c| c.megagroup = true),
        ("channel closed for copying", |c| {
            c.broadcast = true;
            c.noforwards = true;
        }),
        ("group with topics", |c| {
            c.megagroup = true;
            c.forum = true;
        }),
    ];
    for (name, change) in all {
        println!("C3 {name}: pins admitted {}", admitted(channel(77, change)));
    }
}

/// D1. The reading takes three seconds. The person closes the bar and opens
/// another chat. How long does the history of that chat wait?
#[tokio::test]
async fn d1_a_slow_read_holds_the_commands_of_the_account() {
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
                if op != USER
                    && let Some(answer) = common(op)
                {
                    return Box::pin(std::future::ready(Ok(answer)));
                }
                seen.try_send((op, Instant::now())).unwrap();
                if op == USER {
                    Box::pin(async {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                        Ok(documents::full(false))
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
        let close = Command::ClosePins {
            scope: S,
            pane: 0,
            request: 2,
            peer: PeerId(6),
            ticket: Arc::downgrade(&lease),
        };
        tx.send(sent(read(6, 1, &lease))).await.unwrap();
        assert_eq!(calls.recv().await.unwrap().0, USER);
        drop(lease);
        let asked = Instant::now();
        tx.send(sent(close)).await.unwrap();
        let history = Command::History {
            peer: PeerId(6),
            request: 1,
            before: None,
        };
        tx.send(sent(history)).await.unwrap();
        loop {
            let (op, at) = calls.recv().await.unwrap();
            if op == HISTORY {
                break at.duration_since(asked);
            }
        }
    };
    let waited = tokio::select! {
        result = run => panic!("actor stopped early: {result:?}"),
        waited = ui => waited,
    };
    println!("D1 a history asked for after closing the bar left after {waited:?}");
    assert!(waited < Duration::from_secs(1), "D1 the closed bar held the account");
}

/// D2. How many requests one press costs, and which limits they share.
#[tokio::test]
async fn d2_requests_of_one_press() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let calls = std::rc::Rc::new(RefCell::new(vec![]));
    let log = calls.clone();
    let answers = Box::new(move |bytes: Vec<u8>| {
        let op = op(&bytes);
        log.borrow_mut().push(op);
        match op {
            USER => Ok(documents::full(false)),
            SEARCH => {
                let n = log.borrow().iter().filter(|o| **o == SEARCH).count() as i32;
                let top = 151 - 50 * (n - 1);
                Ok(slice(rows((top - 49..=top).rev()), 151, vec![]))
            }
            other => panic!("unexpected {other}"),
        }
    });
    let mut c = authorized_fixture(&a, answers).await;
    let lease = Arc::new(());
    let result = c.command(read(6, 1, &lease)).await;
    let calls = calls.borrow();
    let count = |op| calls.iter().filter(|o| **o == op).count();
    println!(
        "D2 151 pins: {result:?}, {} requests one after another, users.getFullUser {}, messages.search {}, {:?}",
        calls.len(),
        count(USER),
        count(SEARCH),
        drain(&mut events).iter().map(|l| l.chars().rev().take(45).collect::<String>().chars().rev().collect::<String>()).collect::<Vec<_>>()
    );
}

/// D3. One channel whose difference the server has refused.
#[tokio::test]
async fn d3_trouble_in_one_channel_closes_every_bar() {
    const CDIFF: u32 = f::updates::GetChannelDifference::CONSTRUCTOR_ID;
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let answers = Box::new(move |bytes: Vec<u8>| match op(&bytes) {
        USER => Ok(documents::full(false)),
        SEARCH => Ok(slice(rows([9]), 1, vec![])),
        CDIFF => Err(RpcFailure::Other(Failure::Server)),
        other => panic!("unexpected {other}"),
    });
    let mut c = authorized_fixture(&a, answers).await;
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
    c.command(read(6, 1, &lease)).await.unwrap();
    println!("D3 {:?}", drain(&mut events));
    let hint = short(t::UpdateChannelTooLong {
        channel_id: 42,
        pts: None,
    });
    c.process(Input::Update(Box::new(hint))).await.unwrap();
    println!("D3 after the packet: {:?}", drain(&mut events));
    c.sync().await.unwrap();
    let result = c.command(read(6, 2, &lease)).await;
    println!("D3 a new press: {result:?} {:?}", drain(&mut events));
    assert!(result.is_ok(), "D3 no pins in any chat while one channel waits");
}

/// S1. The size of the futures.
#[tokio::test]
async fn s1_sizes() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let command = std::mem::size_of_val(&c.execute(Command::Connect));
    let process = std::mem::size_of_val(&c.process(Input::Deadline));
    drop(c);
    let (_tx, commands) = mpsc::channel(8);
    let run = a.run_with_transport(commands, |_, _, _| unreachable!());
    println!(
        "S1 execute {command}, process {process}, the worker as its caller holds it {}",
        std::mem::size_of_val(&run)
    );
}

/// E1. What the thrown away part of the answer holds: with the functions which
/// the repository has already, every row of it becomes a row of the window.
#[tokio::test]
async fn e1_the_answer_holds_the_messages() {
    let body = slice(
        vec![text(9).into(), text(7).into()],
        2,
        vec![user(6, false), user(5, true)],
    );
    let e::messages::Messages::Slice(page) = e::messages::Messages::from_bytes(&body).unwrap()
    else {
        panic!()
    };
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let names = &mut c.targets.names;
    names.learn(&page.users, &page.chats);
    let rows: Vec<_> = page
        .messages
        .into_iter()
        .filter_map(|raw| crate::content::row(raw, None, names, 5).unwrap())
        .map(|row| (row.id.0, row.text.clone()))
        .collect();
    println!("E1 rows from the answer {rows:?}");
    assert_eq!(rows.len(), 2);
    // The event of this change has room for numbers only.
    drop(c);
    let answers = Box::new(move |bytes: Vec<u8>| match op(&bytes) {
        USER => Ok(documents::full(false)),
        _ => Ok(body.clone()),
    });
    let mut c = authorized_fixture(&a, answers).await;
    let lease = Arc::new(());
    c.command(read(6, 1, &lease)).await.unwrap();
    println!("E1 the window hears {:?}", drain(&mut events));
}

/// A5. Takes about eight minutes. A person who tries again each time when the
/// account has come back.
#[tokio::test]
#[ignore = "eight minutes"]
async fn a5_five_tries_leave_the_account_offline() {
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
                let mut all = rows([9]);
                all.push(t::MessageEmpty { id: 7, peer_id: None }.into());
                Ok(slice(all, 2, vec![]))
            }),
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        let lease = Arc::new(());
        let began = Instant::now();
        let mut returns = 0;
        while let Ok(Some(event)) =
            tokio::time::timeout(Duration::from_secs(200), events.recv()).await
        {
            println!("A5 {:.0}s {}", began.elapsed().as_secs_f32(), say(&event));
            if matches!(event, Event::Auth(Auth::Authorized)) {
                returns += 1;
                tokio::time::sleep(Duration::from_secs(1)).await;
                let mut command = read(6, 1, &lease);
                if let Command::ReadPins { scope, .. } = &mut command {
                    scope.generation = 1;
                }
                tx.send(Dispatch {
                    observed: returns,
                    history_seen: 0,
                    command,
                })
                .await
                .unwrap();
            }
        }
        println!("A5 {:.0}s nothing more has come for 200 s", began.elapsed().as_secs_f32());
        returns
    };
    let returns = tokio::select! {
        result = run => panic!("actor stopped early: {result:?}"),
        returns = ui => returns,
    };
    println!("A5 authorized {returns} times, then offline for good");
}
