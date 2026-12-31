// SPDX-License-Identifier: GPL-3.0-or-later
//! Scripted replies only. An unexpected RPC fails the test.
use super::*;
use crate::{
    GroupCreation, GroupInfo, GroupKind, GroupRole, MAX_GROUP_PEOPLE, MAX_GROUP_TITLE, NewGroup,
    Scope, group_title,
};
use std::cell::Cell;

const CREATE: u32 = f::messages::CreateChat::CONSTRUCTOR_ID;
const REQUEST: u64 = 41;
const OWNER: i64 = 5;
/// Known from a loaded chat, and only from the contact list.
const NEAR: i64 = 6;
const LISTED: i64 = 100_300;
const CHAT: i64 = 34;
const TITLE: &str = "Синтетический поход";
type Reply = (u32, Result<Vec<u8>, RpcFailure>);

fn person(id: i64, hash: i64) -> e::User {
    let e::User::User(mut person) = user(id, false) else {
        unreachable!()
    };
    person.access_hash = Some(hash);
    person.first_name = Some("Личное Имя".into());
    person.into()
}

fn contacts(ids: &[i64]) -> Reply {
    let list: e::contacts::Contacts = t::contacts::Contacts {
        contacts: ids
            .iter()
            .map(|&user_id| {
                t::Contact {
                    user_id,
                    mutual: true,
                }
                .into()
            })
            .collect(),
        saved_count: ids.len() as i32,
        users: ids.iter().map(|id| person(*id, *id + 7)).collect(),
    }
    .into();
    (
        f::contacts::GetContacts::CONSTRUCTOR_ID,
        Ok(list.to_bytes()),
    )
}

fn chat(id: i64) -> t::Chat {
    t::Chat {
        creator: true,
        left: false,
        deactivated: false,
        call_active: false,
        call_not_empty: false,
        noforwards: false,
        id,
        title: TITLE.into(),
        photo: e::ChatPhoto::Empty,
        participants_count: 3,
        date: 20,
        version: 1,
        migrated_to: None,
        admin_rights: None,
        default_banned_rights: None,
    }
}

fn service(chat: i64, id: i32) -> t::MessageService {
    t::MessageService {
        out: true,
        mentioned: false,
        media_unread: false,
        reactions_are_possible: false,
        silent: false,
        post: false,
        legacy: false,
        id,
        from_id: Some(t::PeerUser { user_id: OWNER }.into()),
        peer_id: t::PeerChat { chat_id: chat }.into(),
        saved_peer_id: None,
        reply_to: None,
        date: 20,
        action: t::MessageActionChatCreate {
            title: TITLE.into(),
            users: vec![OWNER, NEAR, LISTED],
        }
        .into(),
        reactions: None,
        ttl_period: None,
    }
}

fn new_message(message: t::MessageService, pts: i32) -> e::Update {
    t::UpdateNewMessage {
        message: message.into(),
        pts,
        pts_count: 1,
    }
    .into()
}

/// The parts of the usual answer, for tests to spoil.
struct Answer {
    updates: Vec<e::Update>,
    chats: Vec<e::Chat>,
    missing: Vec<e::MissingInvitee>,
}

fn answer() -> Answer {
    Answer {
        updates: vec![new_message(service(CHAT, 70), 11)],
        chats: vec![chat(CHAT).into()],
        missing: Vec::new(),
    }
}

fn not_added(user_id: i64, premium: bool) -> e::MissingInvitee {
    t::MissingInvitee {
        premium_would_allow_invite: premium,
        premium_required_for_pm: false,
        user_id,
    }
    .into()
}

impl Answer {
    fn build(self) -> t::messages::InvitedUsers {
        t::messages::InvitedUsers {
            updates: t::Updates {
                updates: self.updates,
                users: vec![user(OWNER, true), person(NEAR, 0), person(LISTED, 0)],
                chats: self.chats,
                date: 20,
                seq: 0,
            }
            .into(),
            missing_invitees: self.missing,
        }
    }

    fn reply(self) -> Reply {
        (
            CREATE,
            Ok(e::messages::InvitedUsers::Users(self.build()).to_bytes()),
        )
    }

    /// The copy which the sender pushes to the socket queue.
    fn socket(self) -> Input {
        Input::Update(Box::new(UpdatesLike::InvitedUsers(self.build())))
    }
}

fn scope() -> Scope {
    Scope {
        account: AccountId(2),
        generation: 1,
    }
}

fn create(people: &[i64], ticket: &Arc<()>) -> Command {
    titled(people, TITLE, ticket)
}

fn titled(people: &[i64], title: &str, ticket: &Arc<()>) -> Command {
    Command::CreateGroup {
        request: REQUEST,
        scope: scope(),
        people: people.iter().copied().map(PeerId).collect(),
        title: title.into(),
        ticket: Arc::downgrade(ticket),
    }
}

/// The contact list is loaded first, as on the contact page.
async fn live<'a>(a: &'a Account, rx: &mut mpsc::Receiver<Event>, rpc: Script) -> Connected<'a> {
    let list = Cell::new(true);
    let mut c = authorized_fixture(
        a,
        Box::new(move |bytes| {
            if list.replace(false) {
                return scripted(vec![contacts(&[NEAR, LISTED])])(bytes);
            }
            rpc(bytes)
        }),
    )
    .await;
    c.command(Command::Contacts { request: 1 }).await.unwrap();
    assert!(matches!(rx.try_recv(), Ok(Event::Contacts { .. })));
    c
}

fn outcome(rx: &mut mpsc::Receiver<Event>) -> GroupCreation {
    let Ok(Event::GroupCreation { request, outcome }) = rx.try_recv() else {
        panic!("expected the outcome of one creation");
    };
    assert_eq!(request, REQUEST);
    assert!(rx.try_recv().is_err());
    outcome
}

fn created(rx: &mut mpsc::Receiver<Event>) -> NewGroup {
    match outcome(rx) {
        GroupCreation::Created(group) => *group,
        other => panic!("{other:?}"),
    }
}

/// What the run loop reports for an error of this command.
fn reported(error: Failure) -> GroupCreation {
    let ticket = Arc::new(());
    let event = create(&[NEAR], &ticket).failure_scope().failed(error);
    let Event::GroupCreation {
        request: REQUEST,
        outcome,
    } = event
    else {
        panic!("another event");
    };
    outcome
}

#[test]
fn the_name_is_cleaned_trimmed_and_limited() {
    let long = "я".repeat(MAX_GROUP_TITLE);
    for (typed, sent) in [
        ("Поход", Some("Поход")),
        (
            "  Поход  на\u{00a0}озеро \n",
            Some("Поход  на\u{00a0}озеро"),
        ),
        ("Поход\r\nна\tозеро\u{2028}!", Some("Поход на озеро !")),
        ("\u{200e}\u{feff}Поход\u{202c}\u{200b}", Some("Поход")),
        ("👩‍🚀", Some("👩‍🚀")),
        ("", None),
        (" \t\r\n", None),
        ("\u{200b}\u{200e}\u{2060}", None),
        (&long, Some(&long)),
        (&format!("  {long} "), Some(&long)),
        (&format!("{long}я"), None),
    ] {
        assert_eq!(group_title(typed).as_deref(), sent, "{typed:?}");
        if let Some(sent) = sent {
            assert_eq!(group_title(sent).as_deref(), Some(sent));
        }
    }
}

#[tokio::test]
async fn an_incomplete_or_oversized_order_never_leaves() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = live(&a, &mut rx, scripted(vec![])).await;
    let ticket = Arc::new(());
    let many = |count: usize| (1000..1000 + count as i64).collect::<Vec<_>>();
    for command in [
        create(&[], &ticket),
        create(&many(MAX_GROUP_PEOPLE + 1), &ticket),
        create(&[NEAR, NEAR], &ticket),
        create(&[0], &ticket),
        create(&[-CHAT], &ticket),
        titled(&[NEAR], "", &ticket),
        titled(&[NEAR], " Поход", &ticket),
        titled(&[NEAR], "По\nход", &ticket),
        titled(&[NEAR], &"я".repeat(MAX_GROUP_TITLE + 1), &ticket),
    ] {
        assert_eq!(command.validate(), Err(Failure::Input));
        assert_eq!(c.command(command).await, Err(Failure::Input));
    }
    let mut zero = create(&[NEAR], &ticket);
    if let Command::CreateGroup { request, .. } = &mut zero {
        *request = 0;
    }
    assert_eq!(zero.validate(), Err(Failure::Input));
    assert_eq!(create(&many(MAX_GROUP_PEOPLE), &ticket).validate(), Ok(()));
    assert_eq!(
        titled(&[NEAR], &"я".repeat(MAX_GROUP_TITLE), &ticket).validate(),
        Ok(())
    );
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn one_exact_request_creates_the_group_and_its_row() {
    let vault = Arc::new(TestVault::default());
    let (a, mut rx) = account(vault.clone());
    let sent = Rc::new(Cell::new(0));
    let trace = sent.clone();
    let rpc = Box::new(move |bytes: Vec<u8>| {
        trace.set(trace.get() + 1);
        let request = f::messages::CreateChat::from_boxed_bytes(&bytes).unwrap();
        assert_eq!(request.title, TITLE);
        assert!(request.ttl_period.is_none());
        let people: Vec<_> = request
            .users
            .iter()
            .map(|user| match user {
                e::InputUser::User(user) => (user.user_id, user.access_hash),
                _ => panic!("an unusable reference"),
            })
            .collect();
        // In the order of the choice, and each with the known access hash.
        assert_eq!(people, [(LISTED, LISTED + 7), (NEAR, 0)]);
        answer().reply().1
    });
    let mut c = live(&a, &mut rx, rpc).await;
    let ticket = Arc::new(());
    c.dirty = false;
    c.command(create(&[LISTED, NEAR], &ticket)).await.unwrap();
    assert_eq!(sent.get(), 1);
    // The next flush saves what the answer has taught.
    assert!(c.dirty);
    let group = created(&mut rx);
    assert!(group.missing.is_empty());
    let row = group.dialog;
    assert_eq!(row.peer, PeerId(-CHAT));
    assert_eq!(row.title, TITLE);
    assert_eq!(row.top_message, MessageId(70));
    assert_eq!(row.read_inbox_max_id, MessageId(70));
    assert_eq!((row.unread, row.unread_mark), (0, Some(false)));
    assert_eq!(row.preview, format!("Группа «{TITLE}» создана"));
    assert!(!row.pinned && !row.archived);
    assert!(row.mute == crate::dialog_mute::DialogMute::Inherit);
    let Some(GroupInfo::Active(details)) = row.group.as_deref() else {
        panic!("expected an active group");
    };
    assert!(details.kind == GroupKind::Group && details.role == Some(GroupRole::Owner));
    // The next request can address the group, and neither its name nor the
    // names of its people reach the disk.
    assert!(chats::resolve(&c.wire, row.peer).await.is_ok());
    c.flush().await.unwrap();
    for record in vault.records.lock().unwrap().values() {
        let record = String::from_utf8_lossy(record);
        assert!(!record.contains("поход") && !record.contains("Личное"));
    }
}

#[tokio::test]
async fn a_person_without_a_reference_stops_the_whole_order() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = live(&a, &mut rx, scripted(vec![])).await;
    let ticket = Arc::new(());
    // Neither a stranger nor the owner can be added.
    c.command(create(&[NEAR, 900, LISTED, OWNER, 901], &ticket))
        .await
        .unwrap();
    let GroupCreation::Unreachable(people) = outcome(&mut rx) else {
        panic!("nobody may be left out silently");
    };
    assert_eq!(people, [PeerId(900), PeerId(OWNER), PeerId(901)]);
}

#[tokio::test]
async fn people_who_were_not_added_are_named_once() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut odd = answer();
    odd.missing = vec![
        not_added(LISTED, true),
        not_added(777, false),
        not_added(NEAR, false),
        not_added(LISTED, false),
    ];
    let mut c = live(&a, &mut rx, scripted(vec![odd.reply()])).await;
    let ticket = Arc::new(());
    c.command(create(&[NEAR, LISTED], &ticket)).await.unwrap();
    let missing: Vec<_> = created(&mut rx)
        .missing
        .iter()
        .map(|person| (person.peer.0, person.premium))
        .collect();
    assert_eq!(missing, [(NEAR, false), (LISTED, true)]);
}

#[tokio::test]
async fn the_socket_copy_is_counted_once_before_and_after_the_answer() {
    for first in [true, false] {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, &mut rx, scripted(vec![answer().reply()])).await;
        let ticket = Arc::new(());
        if first {
            c.process(answer().socket()).await.unwrap();
            assert_eq!(c.boxes.session_state().pts, 11);
            // The service line of the new group, and nothing else.
            assert!(matches!(rx.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(70)));
            assert!(rx.try_recv().is_err());
        }
        c.command(create(&[NEAR, LISTED], &ticket)).await.unwrap();
        // The answer alone never moves the counters.
        assert_eq!(c.boxes.session_state().pts, if first { 11 } else { 10 });
        assert_eq!(created(&mut rx).dialog.peer, PeerId(-CHAT));
        c.process(answer().socket()).await.unwrap();
        c.process(answer().socket()).await.unwrap();
        assert_eq!(c.boxes.session_state().pts, 11);
        if !first {
            assert!(matches!(rx.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(70)));
        }
        assert!(rx.try_recv().is_err());
        // Nothing was skipped either: the next message is in sequence.
        let next = t::UpdateNewMessage {
            message: text(71).into(),
            pts: 12,
            pts_count: 1,
        };
        c.process(Input::Update(Box::new(UpdatesLike::Updates(
            e::Updates::UpdateShort(t::UpdateShort {
                update: next.into(),
                date: 21,
            }),
        ))))
        .await
        .unwrap();
        assert_eq!(c.boxes.session_state().pts, 12);
        assert!(matches!(rx.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(71)));
    }
}

#[tokio::test]
async fn later_changes_of_the_new_group_reach_its_row() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = live(&a, &mut rx, scripted(vec![answer().reply()])).await;
    let ticket = Arc::new(());
    c.command(create(&[NEAR], &ticket)).await.unwrap();
    created(&mut rx);
    // Its own notification settings and the unread mark, set on another device.
    let peer: e::Peer = t::PeerChat { chat_id: CHAT }.into();
    let mut settings = t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap();
    settings.mute_until = Some(i32::MAX);
    let now = c.mutes.stamp(SystemTime::now(), Instant::now());
    let elsewhere = e::Updates::Updates(t::Updates {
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
        ],
        users: vec![],
        chats: vec![],
        date: now.date + 1,
        seq: 0,
    });
    let elsewhere = UpdatesLike::from_bytes(&elsewhere.to_bytes()).unwrap();
    c.process(Input::Update(Box::new(elsewhere))).await.unwrap();
    use crate::dialog_mute::{DialogMute, MuteSetting};
    let muted = DialogMute::Explicit(MuteSetting::Forever);
    assert!(
        matches!(rx.try_recv(), Ok(Event::DialogMute { peer: PeerId(p), mute })
            if p == -CHAT && mute == muted)
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::DialogUnreadMark { peer: PeerId(p), marked: Some(true) }) if p == -CHAT
    ));
    let mut left = chat(CHAT);
    left.left = true;
    let mut change = answer();
    change.updates = vec![t::UpdateChat { chat_id: CHAT }.into()];
    change.chats = vec![left.into()];
    c.process(change.socket()).await.unwrap();
    let Ok(Event::Groups(changes)) = rx.try_recv() else {
        panic!("expected a change of membership");
    };
    assert!(changes.len() == 1 && changes[0].0 == PeerId(-CHAT));
    assert!(matches!(*changes[0].1, GroupInfo::Left));
}

#[tokio::test]
async fn an_odd_answer_is_unknown_and_keeps_the_connection() {
    let mut answers: Vec<(&str, Answer)> = Vec::new();
    let mut add = |name, spoil: &dyn Fn(&mut Answer)| {
        let mut odd = answer();
        spoil(&mut odd);
        answers.push((name, odd));
    };
    let one = |spoil: &dyn Fn(&mut t::Chat)| {
        let mut chat = chat(CHAT);
        spoil(&mut chat);
        vec![chat.into()]
    };
    let message = |spoil: &dyn Fn(&mut t::MessageService)| {
        let mut message = service(CHAT, 70);
        spoil(&mut message);
        vec![new_message(message, 11)]
    };
    let channel = {
        // Without optional fields, like `user` in the common fixtures.
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&900i64.to_le_bytes());
        bare.extend_from_slice(&TITLE.to_owned().to_bytes());
        bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
        bare.extend_from_slice(&20i32.to_le_bytes());
        t::Channel::from_bytes(&bare).unwrap()
    };
    let forbidden = t::ChatForbidden {
        id: CHAT,
        title: TITLE.into(),
    };
    add("no chat", &|a| a.chats.clear());
    add("two chats", &|a| a.chats.push(chat(35).into()));
    add("a channel", &|a| a.chats = vec![channel.clone().into()]);
    add("a chat and a channel", &|a| {
        a.chats.push(channel.clone().into())
    });
    add("a closed chat", &|a| {
        a.chats = vec![forbidden.clone().into()]
    });
    add("someone else's", &|a| a.chats = one(&|c| c.creator = false));
    add("already left", &|a| a.chats = one(&|c| c.left = true));
    add("inactive", &|a| a.chats = one(&|c| c.deactivated = true));
    for id in [0, -1, i64::MAX] {
        add("an impossible ID", &move |a| {
            a.chats = vec![chat(id).into()];
            a.updates = vec![new_message(service(id, 70), 11)];
        });
    }
    add("no message", &|a| a.updates.clear());
    add("two messages", &|a| {
        a.updates.push(new_message(service(CHAT, 71), 12))
    });
    add("a message in another chat", &|a| {
        a.updates = vec![new_message(service(35, 70), 11)]
    });
    add("a message by another person", &|a| {
        a.updates = message(&|m| m.from_id = Some(peer()))
    });
    add("an incoming message without an author", &|a| {
        a.updates = message(&|m| (m.from_id, m.out) = (None, false))
    });
    add("a message without an ID", &|a| {
        a.updates = message(&|m| m.id = 0)
    });
    add("another action", &|a| {
        a.updates = message(&|m| m.action = e::MessageAction::HistoryClear)
    });
    add("a flood of updates", &|a| {
        a.updates.extend((0..1000).map(|_| e::Update::Config))
    });
    add("a flood of people", &|a| {
        a.missing = vec![not_added(NEAR, false); 1001]
    });
    for (name, odd) in answers {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, &mut rx, scripted(vec![odd.reply()])).await;
        let ticket = Arc::new(());
        let result = c.command(create(&[NEAR], &ticket)).await;
        assert_eq!(result, Err(Failure::Unconfirmed), "{name}");
        assert_eq!(c.boxes.session_state().pts, 10, "{name}");
        assert!(rx.try_recv().is_err(), "{name}");
    }
    assert!(matches!(
        reported(Failure::Unconfirmed),
        GroupCreation::Unknown
    ));
    for body in [vec![], vec![1, 2, 3, 4], answer().build().to_bytes()] {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, &mut rx, scripted(vec![(CREATE, Ok(body))])).await;
        let ticket = Arc::new(());
        let result = c.command(create(&[NEAR], &ticket)).await;
        assert_eq!(result, Err(Failure::Unconfirmed));
    }
}

#[tokio::test]
async fn a_server_name_is_cleaned_or_replaced_with_the_sent_one() {
    let long = "б".repeat(MAX_GROUP_TITLE + 1);
    for (server, shown) in [
        (" Поход\n", "Поход"),
        ("", TITLE),
        ("\u{200b}", TITLE),
        (long.as_str(), TITLE),
    ] {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut odd = answer();
        let mut group = chat(CHAT);
        group.title = server.into();
        odd.chats = vec![group.into()];
        let mut c = live(&a, &mut rx, scripted(vec![odd.reply()])).await;
        let ticket = Arc::new(());
        c.command(create(&[NEAR], &ticket)).await.unwrap();
        assert_eq!(created(&mut rx).dialog.title, shown);
    }
}

#[tokio::test]
async fn only_a_definite_refusal_says_that_there_is_no_group() {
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
        let mut c = live(&a, &mut rx, script).await;
        let ticket = Arc::new(());
        let result = c.command(create(&[NEAR], &ticket)).await;
        assert_eq!(result, Err(expected), "{error:?}");
        match (reported(expected), expected) {
            (GroupCreation::Unknown, Failure::Timeout | Failure::Unconfirmed) => (),
            (GroupCreation::Refused(shown), _) => assert_eq!(shown, error),
            (other, _) => panic!("{error:?}: {other:?}"),
        }
        if error == Failure::FloodWait(30) {
            // Another press before the deadline stays here.
            assert!(matches!(
                c.command(create(&[NEAR], &ticket)).await,
                Err(Failure::FloodWait(1..=30))
            ));
        }
        assert!(rx.try_recv().is_err());
    }
}

#[tokio::test]
async fn a_revoked_ticket_or_another_account_stops_the_request() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = live(&a, &mut rx, scripted(vec![])).await;
    let ticket = Arc::new(());
    let mut foreign = create(&[NEAR], &ticket);
    if let Command::CreateGroup { scope, .. } = &mut foreign {
        scope.account = AccountId(3);
    }
    assert_eq!(c.command(foreign).await, Err(Failure::Stale));
    // The press was valid, but the window locked before the last check.
    let order = create(&[NEAR], &ticket);
    let (result, ()) = tokio::join!(c.command(order), async { drop(ticket) });
    assert_eq!(result, Err(Failure::Stale));
    c.process(Input::Stale(crate::FailureScope::GroupCreation(REQUEST)))
        .await
        .unwrap();
    assert!(matches!(
        outcome(&mut rx),
        GroupCreation::Refused(Failure::Stale)
    ));
}

#[tokio::test]
async fn the_handle_refuses_an_order_of_another_generation() {
    let (a, events) = account(Arc::new(TestVault::default()));
    let (client, mut commands) = cancel::handle(&a, events);
    let ticket = Arc::new(());
    let order = create(&[NEAR], &ticket);
    assert_eq!(client.submit(client.scope(), order), Err(Failure::Stale));
    assert!(commands.try_recv().is_err());
    let mut order = create(&[NEAR], &ticket);
    if let Command::CreateGroup { scope, .. } = &mut order {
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
            commands
                .send(dispatch(1, create(&[NEAR], &ticket)))
                .await
                .unwrap();
        }
        assert!(matches!(next().await, Event::Auth(Auth::Offline)));
        assert!(matches!(
            next().await,
            Event::GroupCreation {
                request: REQUEST,
                outcome: GroupCreation::Unknown
            }
        ));
        assert!(matches!(
            next().await,
            Event::GroupCreation {
                request: REQUEST,
                outcome: GroupCreation::Refused(Failure::Offline | Failure::Stale)
            }
        ));
        while !matches!(next().await, Event::Auth(Auth::Authorized)) {}
        // One more from before the loss, delivered late.
        commands
            .send(dispatch(1, create(&[NEAR], &ticket)))
            .await
            .unwrap();
        loop {
            match next().await {
                Event::GroupCreation { outcome, .. } => {
                    assert!(matches!(outcome, GroupCreation::Refused(Failure::Stale)));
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

#[test]
fn debug_output_names_nobody() {
    let missing = crate::NotAdded {
        peer: PeerId(LISTED),
        premium: true,
    };
    let dialog = crate::Dialog {
        peer: PeerId(-CHAT),
        title: TITLE.into(),
        preview: String::new(),
        top_message: MessageId(70),
        read_inbox_max_id: MessageId(70),
        unread: 0,
        head: Default::default(),
        unread_mark: None,
        pinned: false,
        mute: crate::dialog_mute::DialogMute::Unknown,
        archived: false,
        group: None,
    };
    let group = Box::new(NewGroup {
        dialog,
        missing: vec![missing],
    });
    let shown = [
        format!("{:?}", GroupCreation::Created(group)),
        format!("{:?}", GroupCreation::Unreachable(vec![PeerId(LISTED)])),
        format!("{:?}", GroupCreation::Refused(Failure::Denied)),
        format!("{:?}", GroupCreation::Unknown),
    ];
    assert_eq!(
        shown,
        [
            "Created(1 not added)",
            "Unreachable(1)",
            "Refused(Denied)",
            "Unknown"
        ]
    );
}
