// SPDX-License-Identifier: GPL-3.0-or-later
//! Scripted replies only. An unexpected RPC, such as one for an invite link or
//! a public name, fails the test.
use super::*;
use crate::{
    ChannelCreation, ChannelRefusal, Dialog, GroupInfo, GroupKind, GroupRole, MAX_CHANNEL_ABOUT,
    MAX_GROUP_TITLE, Scope, channel_about,
};
use std::cell::Cell;

const CREATE: u32 = f::channels::CreateChannel::CONSTRUCTOR_ID;
const REQUEST: u64 = 43;
const OWNER: i64 = 5;
const CHANNEL: i64 = 900;
const PEER: PeerId = PeerId(-1_000_000_000_900);
const TITLE: &str = "Синтетический канал";
const ABOUT: &str = "Первая строка\nи вторая";
/// Where the message about the creation stands in the channel.
const PTS: i32 = 2;
type Reply = (u32, Result<Vec<u8>, RpcFailure>);

fn channel(id: i64) -> t::Channel {
    // Without optional fields, like `user` in the common fixtures.
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&id.to_le_bytes());
    bare.extend_from_slice(&TITLE.to_owned().to_bytes());
    bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
    bare.extend_from_slice(&20i32.to_le_bytes());
    let mut channel = t::Channel::from_bytes(&bare).unwrap();
    channel.access_hash = Some(710);
    channel.creator = true;
    channel.broadcast = true;
    channel
}

fn service(channel_id: i64, id: i32) -> t::MessageService {
    t::MessageService {
        out: true,
        mentioned: false,
        media_unread: false,
        reactions_are_possible: false,
        silent: false,
        post: true,
        legacy: false,
        id,
        from_id: None,
        peer_id: t::PeerChannel { channel_id }.into(),
        saved_peer_id: None,
        reply_to: None,
        date: 20,
        action: t::MessageActionChannelCreate {
            title: TITLE.into(),
        }
        .into(),
        reactions: None,
        ttl_period: None,
    }
}

fn new_message(message: impl Into<e::Message>, pts: i32) -> e::Update {
    t::UpdateNewChannelMessage {
        message: message.into(),
        pts,
        pts_count: 1,
    }
    .into()
}

/// The parts of the expected answer, for tests to spoil.
struct Answer {
    updates: Vec<e::Update>,
    chats: Vec<e::Chat>,
}

fn answer() -> Answer {
    let read = t::UpdateReadChannelInbox {
        folder_id: None,
        channel_id: CHANNEL,
        max_id: 1,
        still_unread_count: 0,
        pts: PTS,
    };
    Answer {
        updates: vec![
            t::UpdateChannel {
                channel_id: CHANNEL,
            }
            .into(),
            read.into(),
            new_message(service(CHANNEL, 1), PTS),
        ],
        chats: vec![channel(CHANNEL).into()],
    }
}

impl Answer {
    fn build(self) -> e::Updates {
        t::Updates {
            updates: self.updates,
            users: vec![user(OWNER, true)],
            chats: self.chats,
            date: 20,
            seq: 0,
        }
        .into()
    }

    fn reply(self) -> Reply {
        (CREATE, Ok(self.build().to_bytes()))
    }

    /// The copy which the sender pushes to the socket queue.
    fn socket(self) -> Input {
        Input::Update(Box::new(UpdatesLike::Updates(self.build())))
    }
}

fn live(update: e::Update) -> Input {
    Input::Update(Box::new(UpdatesLike::Updates(e::Updates::UpdateShort(
        t::UpdateShort { update, date: 21 },
    ))))
}

fn scope() -> Scope {
    Scope {
        account: AccountId(2),
        generation: 1,
    }
}

fn create(ticket: &Arc<()>) -> Command {
    with(TITLE, ABOUT, ticket)
}

fn with(title: &str, about: &str, ticket: &Arc<()>) -> Command {
    Command::CreateChannel {
        request: REQUEST,
        scope: scope(),
        title: title.into(),
        about: about.into(),
        ticket: Arc::downgrade(ticket),
    }
}

fn outcome(rx: &mut mpsc::Receiver<Event>) -> ChannelCreation {
    let Ok(Event::ChannelCreation { request, outcome }) = rx.try_recv() else {
        panic!("expected the outcome of one creation");
    };
    assert_eq!(request, REQUEST);
    assert!(rx.try_recv().is_err());
    outcome
}

fn created(rx: &mut mpsc::Receiver<Event>) -> Dialog {
    match outcome(rx) {
        ChannelCreation::Created(dialog) => *dialog,
        other => panic!("{other:?}"),
    }
}

/// What the run loop reports for an error of this command.
fn reported(error: Failure) -> ChannelCreation {
    let event = create(&Arc::new(())).failure_scope().failed(error);
    let Event::ChannelCreation {
        request: REQUEST,
        outcome,
    } = event
    else {
        panic!("another event");
    };
    outcome
}

fn position(c: &Connected<'_>) -> Option<i32> {
    let channels = c.boxes.session_state().channels;
    assert!(channels.len() <= 1);
    channels.iter().find(|c| c.id == CHANNEL).map(|c| c.pts)
}

#[test]
fn the_description_keeps_its_lines_and_may_be_empty() {
    for (typed, sent) in [
        (ABOUT, ABOUT),
        (
            "  Строка\r\n\n Другая\tс отступом \n",
            "Строка\n\n Другая с отступом",
        ),
        ("Одна\u{2028}строка\u{0007}", "Одна строка"),
        ("\n\u{200b}\u{feff} \n", ""),
        ("", ""),
        ("👩‍🚀", "👩‍🚀"),
    ] {
        assert_eq!(channel_about(typed), sent, "{typed:?}");
        assert_eq!(channel_about(sent), sent);
    }
}

#[tokio::test]
async fn an_incomplete_or_oversized_order_never_leaves() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let ticket = Arc::new(());
    let long = |count: usize| "я".repeat(count);
    for command in [
        with("", ABOUT, &ticket),
        with(" Канал", ABOUT, &ticket),
        with("Ка\nнал", ABOUT, &ticket),
        with(&long(MAX_GROUP_TITLE + 1), ABOUT, &ticket),
        with(TITLE, " ", &ticket),
        with(TITLE, "Описание\n", &ticket),
        with(TITLE, "Опи\tсание", &ticket),
        with(TITLE, &long(MAX_CHANNEL_ABOUT + 1), &ticket),
    ] {
        assert_eq!(command.validate(), Err(Failure::Input));
        assert_eq!(c.command(command).await, Err(Failure::Input));
    }
    let mut zero = create(&ticket);
    if let Command::CreateChannel { request, .. } = &mut zero {
        *request = 0;
    }
    assert_eq!(zero.validate(), Err(Failure::Input));
    let longest = with(&long(MAX_GROUP_TITLE), &long(MAX_CHANNEL_ABOUT), &ticket);
    assert_eq!(longest.validate(), Ok(()));
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn one_exact_request_creates_a_private_channel_and_its_row() {
    for about in [ABOUT, ""] {
        let vault = Arc::new(TestVault::default());
        let (a, mut rx) = account(vault.clone());
        let sent = Rc::new(Cell::new(0));
        let trace = sent.clone();
        let rpc = Box::new(move |bytes: Vec<u8>| {
            trace.set(trace.get() + 1);
            // Any other request does not decode here.
            let request = f::channels::CreateChannel::from_boxed_bytes(&bytes).unwrap();
            let expected = f::channels::CreateChannel {
                broadcast: true,
                megagroup: false,
                for_import: false,
                forum: false,
                title: TITLE.into(),
                about: about.into(),
                geo_point: None,
                address: None,
                ttl_period: None,
            };
            assert_eq!(request.to_bytes(), expected.to_bytes());
            answer().reply().1
        });
        let mut c = authorized_fixture(&a, rpc).await;
        let ticket = Arc::new(());
        c.dirty = false;
        c.command(with(TITLE, about, &ticket)).await.unwrap();
        assert_eq!(sent.get(), 1);
        // The next flush saves what the answer has taught.
        assert!(c.dirty);
        let row = created(&mut rx);
        assert_eq!((row.peer, row.title.as_str()), (PEER, TITLE));
        assert_eq!(row.top_message, MessageId(1));
        assert_eq!(row.read_inbox_max_id, MessageId(1));
        assert_eq!((row.unread, row.unread_mark), (0, Some(false)));
        assert_eq!(row.preview, format!("Канал «{TITLE}» создан"));
        assert!(!row.pinned && !row.archived);
        assert!(row.mute == crate::dialog_mute::DialogMute::Inherit);
        let Some(GroupInfo::Active(details)) = row.group.as_deref() else {
            panic!("expected an active channel");
        };
        assert!(details.kind == GroupKind::Broadcast && details.role == Some(GroupRole::Owner));
        // The next request can address the channel, its position is saved with
        // the session, and neither of its texts reaches the disk.
        assert!(chats::resolve(&c.wire, row.peer).await.is_ok());
        c.flush().await.unwrap();
        let saved = c.wire.session.updates_state().await.unwrap().channels;
        assert!(saved.len() == 1 && (saved[0].id, saved[0].pts) == (CHANNEL, PTS));
        for record in vault.records.lock().unwrap().values() {
            let record = String::from_utf8_lossy(record);
            assert!(!record.contains("канал") && !record.contains("строка"));
        }
    }
}

#[tokio::test]
async fn the_socket_copy_changes_nothing_before_after_or_without_the_answer() {
    for copies in [(0, 0), (1, 0), (0, 1), (1, 2)] {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![answer().reply()])).await;
        let ticket = Arc::new(());
        // The copy reads the channel up to its first message, whose line it
        // brings, and shows nothing else.
        let mut lines = 0;
        let mut read = |rx: &mut mpsc::Receiver<Event>| {
            while let Ok(event) = rx.try_recv() {
                match event {
                    Event::Inbox {
                        peer: PEER,
                        through: MessageId(1),
                        unread: 0,
                    } => {}
                    Event::Message(m) if (m.peer, m.id) == (PEER, MessageId(1)) => lines += 1,
                    _ => panic!("the copy says something else"),
                }
            }
        };
        for _ in 0..copies.0 {
            c.process(answer().socket()).await.unwrap();
            read(&mut rx);
        }
        c.command(create(&ticket)).await.unwrap();
        assert_eq!(created(&mut rx).peer, PEER);
        assert_eq!(position(&c), Some(PTS));
        for _ in 0..copies.1 {
            c.process(answer().socket()).await.unwrap();
            read(&mut rx);
        }
        // After the answer the position already includes that message. The row
        // of the new channel shows it, and the history will bring it.
        assert_eq!(lines, copies.0);
        // The common counter does not take part, and the first post is next.
        assert_eq!((position(&c), c.boxes.session_state().pts), (Some(PTS), 10));
        let mut post = text(2);
        post.peer_id = service(CHANNEL, 2).peer_id;
        c.process(live(new_message(post, PTS + 1))).await.unwrap();
        assert!(
            matches!(rx.try_recv(), Ok(Event::Message(m)) if (m.peer, m.id) == (PEER, MessageId(2)))
        );
        assert!(rx.try_recv().is_err() && c.boxes.get_channel_difference().is_none());
        assert_eq!(position(&c), Some(PTS + 1));
    }
}

#[tokio::test]
async fn changes_lost_together_with_the_socket_copy_are_asked_for() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![answer().reply()])).await;
    let ticket = Arc::new(());
    c.command(create(&ticket)).await.unwrap();
    created(&mut rx);
    let hint = t::UpdateChannelTooLong {
        channel_id: CHANNEL,
        pts: Some(9),
    };
    c.process(live(hint.into())).await.unwrap();
    // From the creation on, not from wherever the server is by now.
    assert_eq!(c.boxes.get_channel_difference().unwrap().pts, PTS);
}

#[tokio::test]
async fn a_late_answer_does_not_move_a_known_position_back() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![answer().reply()])).await;
    c.boxes.try_set_channel_state(CHANNEL, PTS + 5);
    let ticket = Arc::new(());
    c.command(create(&ticket)).await.unwrap();
    created(&mut rx);
    assert_eq!(position(&c), Some(PTS + 5));
}

#[tokio::test]
async fn later_changes_of_the_new_channel_reach_its_row() {
    use crate::dialog_mute::{DialogMute, MuteSetting};
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![answer().reply()])).await;
    let ticket = Arc::new(());
    c.command(create(&ticket)).await.unwrap();
    created(&mut rx);
    // Its own notification settings and the unread mark, set on another device.
    let peer = service(CHANNEL, 1).peer_id;
    let mut settings = t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap();
    settings.mute_until = Some(i32::MAX);
    let mut left = channel(CHANNEL);
    left.left = true;
    let now = c.mutes.stamp(SystemTime::now(), Instant::now());
    let elsewhere = t::Updates {
        updates: vec![
            t::UpdateNotifySettings {
                peer: t::NotifyPeer { peer: peer.clone() }.into(),
                notify_settings: settings.into(),
            }
            .into(),
            t::UpdateDialogUnreadMark {
                peer: t::DialogPeer { peer }.into(),
                saved_peer_id: None,
                unread: true,
            }
            .into(),
            t::UpdateChannel {
                channel_id: CHANNEL,
            }
            .into(),
        ],
        users: vec![],
        chats: vec![left.into()],
        date: now.date + 1,
        seq: 0,
    };
    c.process(Input::Update(Box::new(UpdatesLike::Updates(
        elsewhere.into(),
    ))))
    .await
    .unwrap();
    let Ok(Event::Groups(changes)) = rx.try_recv() else {
        panic!("expected a change of membership");
    };
    assert!(changes.len() == 1 && changes[0].0 == PEER);
    assert!(matches!(*changes[0].1, GroupInfo::Left));
    let muted = DialogMute::Explicit(MuteSetting::Forever);
    assert!(matches!(rx.try_recv(), Ok(Event::DialogMute { peer: PEER, mute }) if mute == muted));
    let marked = Some(true);
    assert!(
        matches!(rx.try_recv(), Ok(Event::DialogUnreadMark { peer: PEER, marked: m }) if m == marked)
    );
}

#[tokio::test]
async fn an_odd_answer_is_unknown_and_keeps_the_connection() {
    let mut answers: Vec<(&str, Answer)> = Vec::new();
    let mut add = |name, spoil: &dyn Fn(&mut Answer)| {
        let mut odd = answer();
        spoil(&mut odd);
        answers.push((name, odd));
    };
    let one = |spoil: &dyn Fn(&mut t::Channel)| {
        let mut channel = channel(CHANNEL);
        spoil(&mut channel);
        vec![channel.into()]
    };
    let message = |spoil: &dyn Fn(&mut t::MessageService)| {
        let mut message = service(CHANNEL, 1);
        spoil(&mut message);
        vec![new_message(message, PTS)]
    };
    let group: e::Chat = t::Chat {
        creator: true,
        left: false,
        deactivated: false,
        call_active: false,
        call_not_empty: false,
        noforwards: false,
        id: 34,
        title: TITLE.into(),
        photo: e::ChatPhoto::Empty,
        participants_count: 1,
        date: 20,
        version: 1,
        migrated_to: None,
        admin_rights: None,
        default_banned_rights: None,
    }
    .into();
    let closed: e::Chat = t::ChannelForbidden {
        broadcast: true,
        megagroup: false,
        monoforum: false,
        id: CHANNEL,
        access_hash: 710,
        title: TITLE.into(),
        until_date: None,
    }
    .into();
    add("no chat", &|a| a.chats.clear());
    add("two channels", &|a| a.chats.push(channel(901).into()));
    add("a basic group", &|a| a.chats = vec![group.clone()]);
    add("a channel and a group", &|a| a.chats.push(group.clone()));
    add("a closed channel", &|a| a.chats = vec![closed.clone()]);
    add("a supergroup", &|a| {
        a.chats = one(&|c| (c.broadcast, c.megagroup) = (false, true))
    });
    add("a min object", &|a| a.chats = one(&|c| c.min = true));
    add("someone else's", &|a| a.chats = one(&|c| c.creator = false));
    add("already left", &|a| a.chats = one(&|c| c.left = true));
    add("no key", &|a| a.chats = one(&|c| c.access_hash = None));
    for id in [0, -1, i64::MAX] {
        add("an impossible ID", &move |a| {
            a.chats = vec![channel(id).into()];
            a.updates = vec![new_message(service(id, 1), PTS)];
        });
    }
    add("no message", &|a| a.updates.clear());
    add("two messages", &|a| {
        a.updates.push(new_message(service(CHANNEL, 2), PTS + 1))
    });
    add("a message in another channel", &|a| {
        a.updates = vec![new_message(service(901, 1), PTS)]
    });
    add("a message without an ID", &|a| {
        a.updates = message(&|m| m.id = 0)
    });
    add("another action", &|a| {
        a.updates = message(&|m| m.action = e::MessageAction::HistoryClear)
    });
    add("a message without a position", &|a| {
        a.updates = vec![new_message(service(CHANNEL, 1), 0)]
    });
    add("a flood of updates", &|a| {
        a.updates.extend((0..1000).map(|_| e::Update::Config))
    });
    for (name, odd) in answers {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![odd.reply()])).await;
        let ticket = Arc::new(());
        let result = c.command(create(&ticket)).await;
        assert_eq!(result, Err(Failure::Unconfirmed), "{name}");
        assert_eq!(position(&c), None, "{name}");
        assert!(rx.try_recv().is_err(), "{name}");
    }
    for body in [vec![], vec![1, 2, 3, 4], e::Updates::TooLong.to_bytes()] {
        let (a, _rx) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![(CREATE, Ok(body))])).await;
        let ticket = Arc::new(());
        let result = c.command(create(&ticket)).await;
        assert_eq!(result, Err(Failure::Unconfirmed));
    }
}

#[tokio::test]
async fn a_server_name_is_cleaned_or_replaced_with_the_sent_one() {
    for (server, shown) in [(" Канал\n", "Канал"), ("", TITLE), ("\u{200b}", TITLE)] {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut odd = answer();
        let mut renamed = channel(CHANNEL);
        renamed.title = server.into();
        odd.chats = vec![renamed.into()];
        let mut c = authorized_fixture(&a, scripted(vec![odd.reply()])).await;
        let ticket = Arc::new(());
        c.command(create(&ticket)).await.unwrap();
        assert_eq!(created(&mut rx).title, shown);
    }
}

#[tokio::test]
async fn only_a_definite_refusal_says_that_there_is_no_channel() {
    for (error, expected) in [
        (Failure::Denied, Failure::Denied),
        (Failure::FloodWait(30), Failure::FloodWait(30)),
        (Failure::Revoked, Failure::Revoked),
        (Failure::Timeout, Failure::Timeout),
        (Failure::Offline, Failure::Timeout),
        (Failure::Proxy, Failure::Timeout),
        (Failure::Server, Failure::Timeout),
        (Failure::Vault(VaultError::Unavailable), Failure::Timeout),
        (Failure::Protocol, Failure::Unconfirmed),
    ] {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let script = scripted(vec![(CREATE, Err(RpcFailure::Other(error)))]);
        let mut c = authorized_fixture(&a, script).await;
        let ticket = Arc::new(());
        assert_eq!(c.command(create(&ticket)).await, Err(expected), "{error:?}");
        match (reported(expected), expected) {
            (ChannelCreation::Unknown, Failure::Timeout | Failure::Unconfirmed) => (),
            (ChannelCreation::Refused(shown), _) => assert_eq!(shown, error),
            (other, _) => panic!("{error:?}: {other:?}"),
        }
        if error == Failure::FloodWait(30) {
            // Another press before the deadline stays here.
            assert!(matches!(
                c.command(create(&ticket)).await,
                Err(Failure::FloodWait(1..=30))
            ));
        }
        assert!(rx.try_recv().is_err());
    }
}

#[tokio::test]
async fn a_known_reason_is_told_and_leaves_the_connection_alone() {
    use ChannelRefusal::*;
    for reason in [TooMany, Restricted, Title] {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let script = scripted(vec![(CREATE, Err(RpcFailure::Channel(reason)))]);
        let mut c = authorized_fixture(&a, script).await;
        let ticket = Arc::new(());
        c.command(create(&ticket)).await.unwrap();
        assert!(matches!(outcome(&mut rx), ChannelCreation::Declined(told) if told == reason));
        assert_eq!(position(&c), None);
    }
}

#[tokio::test]
async fn a_revoked_ticket_or_another_account_stops_the_request() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let ticket = Arc::new(());
    let mut foreign = create(&ticket);
    if let Command::CreateChannel { scope, .. } = &mut foreign {
        scope.account = AccountId(3);
    }
    assert_eq!(c.command(foreign).await, Err(Failure::Stale));
    // The press was valid, but the window has locked since.
    let order = create(&ticket);
    drop(ticket);
    assert_eq!(c.command(order).await, Err(Failure::Stale));
    c.process(Input::Stale(crate::FailureScope::ChannelCreation(REQUEST)))
        .await
        .unwrap();
    assert!(matches!(
        outcome(&mut rx),
        ChannelCreation::Refused(Failure::Stale)
    ));
}

#[tokio::test]
async fn the_handle_refuses_an_order_of_another_generation() {
    let (a, events) = account(Arc::new(TestVault::default()));
    let (client, mut commands) = cancel::handle(&a, events);
    let ticket = Arc::new(());
    let order = create(&ticket);
    assert_eq!(client.submit(client.scope(), order), Err(Failure::Stale));
    assert!(commands.try_recv().is_err());
    let mut order = create(&ticket);
    if let Command::CreateChannel { scope, .. } = &mut order {
        *scope = client.scope();
    }
    client.submit(client.scope(), order).unwrap();
    assert!(commands.try_recv().is_ok());
}

/// The complete loop: the first connection loses the answer, the second one is
/// restored by itself. The request is not repeated, and a queued one is void.
#[tokio::test]
async fn a_lost_answer_reconnects_without_a_repeat() {
    let vault = Arc::new(TestVault::default());
    {
        let (a, _) = account(vault.clone());
        let mut c = authorized_fixture(&a, scripted(vec![])).await;
        c.dirty = true;
        c.flush().await.unwrap();
    }
    let (a, mut events) = account(vault);
    let sent = Rc::new(Cell::new(0));
    let starts = Rc::new(Cell::new(0));
    let (trace, opened) = (sent.clone(), starts.clone());
    let (commands, rx) = mpsc::channel(8);
    let run = a.run_with_transport(rx, move |session, _, _| {
        opened.set(opened.get() + 1);
        let trace = trace.clone();
        Wire::fixture_active(
            session,
            Box::new(
                move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                    CREATE => {
                        trace.set(trace.get() + 1);
                        Err(RpcFailure::Other(Failure::Offline))
                    }
                    f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(OWNER, true)].to_bytes()),
                    f::updates::GetState::CONSTRUCTOR_ID => {
                        Ok(e::updates::State::State(state()).to_bytes())
                    }
                    f::updates::GetDifference::CONSTRUCTOR_ID => {
                        Ok(e::updates::Difference::Empty(t::updates::DifferenceEmpty {
                            date: 5,
                            seq: 3,
                        })
                        .to_bytes())
                    }
                    other => panic!("unexpected RPC {other:#x}"),
                },
            ),
        )
    });
    let ticket = Arc::new(());
    let ui = async {
        let dispatch = |observed, command| Dispatch {
            observed,
            history_seen: 0,
            command,
        };
        let mut next = async || events.recv().await.unwrap();
        assert!(matches!(next().await, Event::Auth(Auth::Offline)));
        commands.send(dispatch(0, Command::Connect)).await.unwrap();
        while !matches!(next().await, Event::Auth(Auth::Authorized)) {}
        // Two presses reach the queue before the connection is lost.
        for _ in 0..2 {
            commands.send(dispatch(1, create(&ticket))).await.unwrap();
        }
        assert!(matches!(next().await, Event::Auth(Auth::Offline)));
        assert!(matches!(
            next().await,
            Event::ChannelCreation {
                request: REQUEST,
                outcome: ChannelCreation::Unknown
            }
        ));
        assert!(matches!(
            next().await,
            Event::ChannelCreation {
                request: REQUEST,
                outcome: ChannelCreation::Refused(Failure::Offline | Failure::Stale)
            }
        ));
        while !matches!(next().await, Event::Auth(Auth::Authorized)) {}
        // One more from before the loss, delivered late.
        commands.send(dispatch(1, create(&ticket))).await.unwrap();
        loop {
            match next().await {
                Event::ChannelCreation { outcome, .. } => {
                    assert!(matches!(outcome, ChannelCreation::Refused(Failure::Stale)));
                    break;
                }
                Event::Auth(_) => panic!("the new connection must stay"),
                _ => (),
            }
        }
        drop(commands);
    };
    tokio::time::timeout(Duration::from_secs(20), async {
        let (result, ()) = tokio::join!(run, ui);
        result.unwrap();
    })
    .await
    .unwrap();
    assert_eq!((sent.get(), starts.get()), (1, 2));
}

#[tokio::test]
async fn debug_output_names_nothing() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![answer().reply()])).await;
    let ticket = Arc::new(());
    c.command(create(&ticket)).await.unwrap();
    let shown = [
        format!("{:?}", outcome(&mut rx)),
        format!("{:?}", ChannelCreation::Declined(ChannelRefusal::TooMany)),
        format!("{:?}", ChannelCreation::Refused(Failure::Denied)),
        format!("{:?}", ChannelCreation::Unknown),
    ];
    assert_eq!(
        shown,
        ["Created", "Declined(TooMany)", "Refused(Denied)", "Unknown"]
    );
}

/// The order of the chat list and an open folder go by this.
#[tokio::test]
async fn the_date_and_the_kind_of_the_new_channel_come_before_its_row() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![answer().reply()])).await;
    c.folders_requested = true;
    let ticket = Arc::new(());
    c.command(create(&ticket)).await.unwrap();
    let Ok(Event::FolderMetadata(facts)) = rx.try_recv() else {
        panic!("expected the facts first");
    };
    let row = created(&mut rx);
    let [facts] = facts[..] else {
        panic!("one channel");
    };
    assert_eq!((facts.peer, row.peer), (PEER, PEER));
    assert_eq!(facts.activity, Some((row.top_message.0, 20)));
    assert_eq!(facts.has_unread_mention, Some(false));
    assert!(c.folder_metadata.snapshot() == [facts]);
}
