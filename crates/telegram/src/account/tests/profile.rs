// SPDX-License-Identifier: GPL-3.0-or-later
//! Scripted details and visits of synthetic peers only. The mock endpoint
//! rejects every request which a test did not expect.
use super::*;
use crate::profile::{Person, Presence, Profile, Room, Subject};
use Presence::{LastMonth, LastSeen, LastWeek, LongAgo, Online, Recently};
use tokio::sync::oneshot;

const REQUEST: u64 = 7;
const PERSON: PeerId = PeerId(6);
const GROUP: PeerId = PeerId(-73);
const CHANNEL: PeerId = PeerId(-1_000_000_000_074);
const NOW: i32 = 1_900_000_000;

type Reply = (u32, Result<Vec<u8>, RpcFailure>);
type Later = oneshot::Receiver<Result<Vec<u8>, RpcFailure>>;

fn person(id: i64) -> t::User {
    let e::User::User(user) = user(id, false) else {
        unreachable!()
    };
    user
}

fn settings() -> Vec<u8> {
    e::PeerNotifySettings::Settings(t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap()).to_bytes()
}

pub(super) fn about_person(id: i64) -> t::UserFull {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&id.to_le_bytes());
    bare.extend_from_slice(
        &e::PeerSettings::Settings(t::PeerSettings::from_bytes(&[0; 4]).unwrap()).to_bytes(),
    );
    bare.extend_from_slice(&settings());
    bare.extend_from_slice(&3_i32.to_le_bytes());
    t::UserFull::from_bytes(&bare).unwrap()
}

pub(super) fn user_reply(info: t::UserFull, users: Vec<e::User>) -> Reply {
    let reply = e::users::UserFull::Full(t::users::UserFull {
        full_user: info.into(),
        chats: vec![],
        users,
    });
    (f::users::GetFullUser::CONSTRUCTOR_ID, Ok(reply.to_bytes()))
}

fn group(id: i64) -> t::Chat {
    let mut bare = vec![0; 4];
    bare.extend_from_slice(&id.to_le_bytes());
    bare.extend_from_slice(&"Local group".to_owned().to_bytes());
    bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
    for value in [12_i32, 1, 1] {
        bare.extend_from_slice(&value.to_le_bytes());
    }
    t::Chat::from_bytes(&bare).unwrap()
}

pub(super) fn about_group(id: i64, participants: e::ChatParticipants) -> t::ChatFull {
    let mut bare = vec![0; 4];
    bare.extend_from_slice(&id.to_le_bytes());
    bare.extend_from_slice(&"Про поход".to_owned().to_bytes());
    bare.extend_from_slice(&participants.to_bytes());
    bare.extend_from_slice(&settings());
    t::ChatFull::from_bytes(&bare).unwrap()
}

pub(super) fn members(chat_id: i64, count: i64) -> e::ChatParticipants {
    let row = |user_id| {
        let mut bare = vec![0; 4];
        bare.extend_from_slice(&i64::to_le_bytes(user_id));
        bare.extend_from_slice(&5_i64.to_le_bytes());
        bare.extend_from_slice(&1_i32.to_le_bytes());
        e::ChatParticipant::Participant(t::ChatParticipant::from_bytes(&bare).unwrap())
    };
    t::ChatParticipants {
        chat_id,
        participants: (1..=count).map(row).collect(),
        version: 1,
    }
    .into()
}

fn channel(id: i64) -> t::Channel {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&id.to_le_bytes());
    bare.extend_from_slice(&"Local channel".to_owned().to_bytes());
    bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
    bare.extend_from_slice(&1_i32.to_le_bytes());
    let mut channel = t::Channel::from_bytes(&bare).unwrap();
    channel.access_hash = Some(0);
    channel.broadcast = true;
    channel
}

pub(super) fn about_channel(id: i64) -> t::ChannelFull {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&id.to_le_bytes());
    bare.extend_from_slice(&"Новости стенда".to_owned().to_bytes());
    bare.extend_from_slice(&[0; 12]);
    bare.extend_from_slice(&e::Photo::Empty(t::PhotoEmpty { id: 0 }).to_bytes());
    bare.extend_from_slice(&settings());
    bare.extend_from_slice(&Vec::<e::BotInfo>::new().to_bytes());
    bare.extend_from_slice(&1_i32.to_le_bytes());
    t::ChannelFull::from_bytes(&bare).unwrap()
}

fn chat_reply(method: u32, full_chat: e::ChatFull, chats: Vec<e::Chat>) -> Reply {
    let reply = e::messages::ChatFull::Full(t::messages::ChatFull {
        full_chat,
        chats,
        users: vec![],
    });
    (method, Ok(reply.to_bytes()))
}

pub(super) fn group_reply(info: e::ChatFull, chats: Vec<e::Chat>) -> Reply {
    chat_reply(f::messages::GetFullChat::CONSTRUCTOR_ID, info, chats)
}

pub(super) fn channel_reply(info: e::ChatFull, chats: Vec<e::Chat>) -> Reply {
    chat_reply(f::channels::GetFullChannel::CONSTRUCTOR_ID, info, chats)
}

async fn known(a: &Account, script: Vec<Reply>) -> Connected<'_> {
    let c = authorized_fixture(a, scripted(script)).await;
    let chats = [
        e::Chat::from(group(73)),
        channel(74).into(),
        channel(75).into(),
    ];
    c.wire
        .session
        .cache_peers(chats.iter().map(PeerInfo::from).collect())
        .await
        .unwrap();
    c
}

fn request(peer: PeerId, ticket: &Arc<()>) -> Command {
    Command::Profile {
        request: REQUEST,
        peer,
        ticket: Arc::downgrade(ticket),
    }
}

/// The outcome the UI would get, wherever the failure is reported.
async fn ask(peer: PeerId, reply: Reply) -> Result<Box<Profile>, Failure> {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = known(&a, vec![reply]).await;
    c.command(request(peer, &Arc::new(()))).await?;
    let Ok(Event::Profile {
        request: REQUEST,
        peer: answered,
        result,
    }) = rx.try_recv()
    else {
        panic!("expected the details")
    };
    assert_eq!(answered, peer);
    assert!(rx.try_recv().is_err());
    result
}

fn about(profile: &Profile) -> Option<&str> {
    profile.about.as_ref().map(|text| text.as_str())
}

fn of_person(profile: &Profile) -> &Person {
    let Subject::Person(person) = &profile.subject else {
        panic!("expected a person")
    };
    person
}

fn of_room(profile: &Profile) -> &Room {
    let Subject::Room(room) = &profile.subject else {
        panic!("expected a group or a channel")
    };
    room
}

fn username(name: &str, active: bool) -> e::Username {
    t::Username {
        editable: false,
        active,
        deletable: false,
        expired: false,
        username: name.into(),
    }
    .into()
}

#[tokio::test]
async fn a_person_is_described_only_by_what_the_server_sent() {
    let mut info = about_person(6);
    info.about = Some(" Люблю\u{202e} горы\u{7}\nи море\u{2068}\u{2069}\u{61c} ".into());
    let mut row = person(6);
    row.phone = Some("79990001122".into());
    row.mutual_contact = true;
    row.verified = true;
    row.username = Some("ignored_when_a_list_exists".into());
    row.usernames = Some(vec![
        username("first_name", true),
        username("sleeping", false),
        username("second", true),
        username("second", true),
        username("не имя", true),
    ]);
    // Another person's record next to the right one must not be mixed in.
    let mut other = person(9);
    other.phone = Some("70000000000".into());
    let profile = ask(PERSON, user_reply(info, vec![other.into(), row.into()]))
        .await
        .unwrap();
    assert_eq!(profile.peer, PERSON);
    assert_eq!(about(&profile), Some("Люблю горы\nи море"));
    assert_eq!(profile.usernames, ["first_name", "second"]);
    assert!(profile.verified && !profile.scam && !profile.fake);
    let person = of_person(&profile);
    assert_eq!(
        person.phone.as_ref().map(|p| p.as_str()),
        Some("79990001122")
    );
    assert!(person.contact && !person.bot && !person.deleted && !person.own);
    assert_eq!(person.common_groups, Some(3));
}

#[tokio::test]
async fn missing_fields_stay_unknown_and_marks_are_kept_apart() {
    let mut info = about_person(6);
    info.common_chats_count = -1;
    let mut row = person(6);
    row.username = Some("single".into());
    row.bot = true;
    row.bot_info_version = Some(1);
    row.deleted = true;
    row.scam = true;
    row.fake = true;
    row.phone = Some("+7 (999) not a number".into());
    let profile = ask(PERSON, user_reply(info, vec![row.into()]))
        .await
        .unwrap();
    assert_eq!(about(&profile), None);
    assert_eq!(profile.usernames, ["single"]);
    assert!(!profile.verified && profile.scam && profile.fake);
    let row = of_person(&profile);
    assert!(row.phone.is_none());
    assert!(!row.contact && row.bot && row.deleted);
    assert_eq!(row.common_groups, None);

    let profile = ask(PERSON, user_reply(about_person(6), vec![person(6).into()]))
        .await
        .unwrap();
    assert!(profile.usernames.is_empty() && about(&profile).is_none());
    assert!(of_person(&profile).phone.is_none());
}

#[tokio::test]
async fn long_text_and_lists_are_bounded() {
    let mut info = about_person(6);
    info.about = Some("ж".repeat(crate::profile::MAX_ABOUT_CHARS + 1));
    let mut row = person(6);
    row.usernames = Some((0..300).map(|n| username(&format!("n{n}"), true)).collect());
    let profile = ask(PERSON, user_reply(info, vec![row.into()]))
        .await
        .unwrap();
    let text = about(&profile).unwrap();
    assert_eq!(text.chars().count(), crate::profile::MAX_ABOUT_CHARS + 1);
    assert!(text.ends_with("ж…"));
    assert_eq!(profile.usernames.len(), crate::profile::MAX_USERNAMES);
}

#[tokio::test]
async fn ones_own_phone_never_reaches_the_screen() {
    let e::User::User(mut me) = user(5, true) else {
        unreachable!()
    };
    me.phone = Some("79990001122".into());
    let profile = ask(PeerId(5), user_reply(about_person(5), vec![me.into()]))
        .await
        .unwrap();
    assert!(of_person(&profile).own && of_person(&profile).phone.is_none());
}

#[tokio::test]
async fn a_basic_group_counts_its_listed_members_or_repeats_the_servers_number() {
    let forbidden = e::ChatParticipants::Forbidden(t::ChatParticipantsForbidden {
        chat_id: 73,
        self_participant: None,
    });
    for (list, expected) in [
        (members(73, 4), 4),
        (members(73, 0), 12),
        (forbidden, 12),
        (members(99, 4), 12),
    ] {
        let info = about_group(73, list).into();
        let profile = ask(GROUP, group_reply(info, vec![group(73).into()]))
            .await
            .unwrap();
        assert_eq!(about(&profile), Some("Про поход"));
        assert!(profile.usernames.is_empty());
        let room = of_room(&profile);
        assert!(!room.broadcast);
        assert_eq!((room.members, room.online), (Some(expected), None));
    }
}

#[tokio::test]
async fn a_channel_tells_members_and_online_only_if_the_server_does() {
    for (members, own, online, expected) in [
        (Some(205), None, Some(7), (Some(205), Some(7))),
        (None, Some(31), None, (Some(31), None)),
        (None, None, None, (None, None)),
        (Some(-1), Some(31), Some(-1), (None, None)),
        (Some(0), None, Some(0), (None, Some(0))),
    ] {
        let mut info = about_channel(74);
        info.participants_count = members;
        info.online_count = online;
        let mut row = channel(74);
        row.username = Some("stand_news".into());
        row.participants_count = own;
        let profile = ask(CHANNEL, channel_reply(info.into(), vec![row.into()]))
            .await
            .unwrap();
        assert_eq!(about(&profile), Some("Новости стенда"));
        assert_eq!(profile.usernames, ["stand_news"]);
        let room = of_room(&profile);
        assert!(room.broadcast);
        assert_eq!((room.members, room.online), expected);
    }
}

#[tokio::test]
async fn an_answer_about_somebody_else_is_never_shown() {
    let min = {
        let mut row = person(6);
        row.min = true;
        row
    };
    let empty = e::User::Empty(t::UserEmpty { id: 6 });
    for reply in [
        user_reply(about_person(9), vec![person(6).into()]),
        user_reply(about_person(6), vec![person(9).into()]),
        user_reply(about_person(6), vec![]),
        user_reply(about_person(6), vec![person(6).into(), person(6).into()]),
        user_reply(about_person(6), vec![min.into()]),
        user_reply(about_person(6), vec![empty]),
        // Not a reply to this method at all.
        (f::users::GetFullUser::CONSTRUCTOR_ID, Ok(true.to_bytes())),
        (f::users::GetFullUser::CONSTRUCTOR_ID, Ok(vec![1, 2, 3])),
    ] {
        assert_eq!(ask(PERSON, reply).await.err(), Some(Failure::Unsupported));
    }
    let group_info = || e::ChatFull::from(about_group(73, members(73, 1)));
    for reply in [
        group_reply(about_group(9, members(9, 1)).into(), vec![group(73).into()]),
        group_reply(group_info(), vec![group(9).into()]),
        group_reply(about_channel(73).into(), vec![group(73).into()]),
        // The same bare number in another kind of chat.
        group_reply(group_info(), vec![channel(73).into()]),
    ] {
        assert_eq!(ask(GROUP, reply).await.err(), Some(Failure::Unsupported));
    }
    for reply in [
        channel_reply(about_channel(75).into(), vec![channel(74).into()]),
        channel_reply(about_channel(74).into(), vec![channel(75).into()]),
        // Consistent, but entirely about another channel.
        channel_reply(about_channel(75).into(), vec![channel(75).into()]),
        channel_reply(group_info(), vec![channel(74).into()]),
    ] {
        assert_eq!(ask(CHANNEL, reply).await.err(), Some(Failure::Unsupported));
    }
}

#[tokio::test]
async fn a_linked_chat_in_the_answer_is_not_mistaken_for_the_channel() {
    let linked = || e::Chat::from(channel(75));
    for chats in [
        vec![channel(74).into(), linked()],
        vec![linked(), channel(74).into()],
    ] {
        let reply = channel_reply(about_channel(74).into(), chats);
        let profile = ask(CHANNEL, reply).await.unwrap();
        assert_eq!(about(&profile), Some("Новости стенда"));
    }
}

#[tokio::test]
async fn an_impossible_number_of_another_chat_does_no_harm() {
    for id in [0, -5, 998_000_000_000, i64::MAX, i64::MIN] {
        let chats = vec![channel(74).into(), channel(id).into()];
        let reply = channel_reply(about_channel(74).into(), chats);
        assert!(ask(CHANNEL, reply).await.is_ok());
        let chats = vec![group(73).into(), group(id).into(), channel(id).into()];
        let reply = group_reply(about_group(73, members(73, 1)).into(), chats);
        assert!(ask(GROUP, reply).await.is_ok());
    }
}

#[tokio::test]
async fn a_revoked_channel_is_not_asked_about() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut page = paging::slice(1..=1);
    let e::Dialog::Dialog(row) = &mut page.dialogs[0] else {
        unreachable!()
    };
    row.peer = t::PeerChannel { channel_id: 74 }.into();
    page.messages.clear();
    page.users.clear();
    page.chats = vec![channel(74).into()];
    let dialogs = e::messages::Dialogs::Slice(page).to_bytes();
    // Any request after the chat list panics.
    let script = vec![(f::messages::GetDialogs::CONSTRUCTOR_ID, Ok(dialogs))];
    let mut c = authorized_fixture(&a, scripted(script)).await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    let forbidden = t::ChannelForbidden {
        id: 74,
        access_hash: 0,
        title: "Local channel".into(),
        broadcast: true,
        megagroup: false,
        monoforum: false,
        until_date: None,
    };
    c.process(Input::Update(Box::new(UpdatesLike::Updates(
        e::Updates::Updates(t::Updates {
            updates: vec![t::UpdateChannel { channel_id: 74 }.into()],
            users: vec![],
            chats: vec![forbidden.into()],
            date: NOW,
            seq: 0,
        }),
    ))))
    .await
    .unwrap();
    while rx.try_recv().is_ok() {}
    assert_eq!(
        c.command(request(CHANNEL, &Arc::new(()))).await,
        Err(Failure::UnknownPeer)
    );
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn a_chat_without_access_is_refused_even_with_a_full_answer() {
    let mut row = channel(74);
    row.restricted = true;
    row.restriction_reason = Some(vec![]);
    let reply = channel_reply(about_channel(74).into(), vec![row.into()]);
    assert_eq!(ask(CHANNEL, reply).await.err(), Some(Failure::Denied));

    let forbidden = e::Chat::Forbidden(t::ChatForbidden {
        id: 73,
        title: "Local group".into(),
    });
    let reply = group_reply(about_group(73, members(73, 1)).into(), vec![forbidden]);
    assert_eq!(ask(GROUP, reply).await.err(), Some(Failure::Denied));
}

#[tokio::test]
async fn nobody_asks_for_a_closed_or_unknown_chat() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    // The empty script panics on any request.
    let mut c = known(&a, vec![]).await;
    let closed = Arc::new(());
    let command = request(PERSON, &closed);
    drop(closed);
    assert_eq!(c.command(command).await, Err(Failure::Stale));
    let open = Arc::new(());
    assert_eq!(
        c.command(request(PeerId(404), &open)).await,
        Err(Failure::UnknownPeer)
    );
    for command in [
        request(PeerId(0), &open),
        Command::Profile {
            request: 0,
            peer: PERSON,
            ticket: Arc::downgrade(&open),
        },
    ] {
        assert_eq!(c.command(command).await, Err(Failure::Input));
    }
    c.auth = Auth::Login;
    assert_eq!(c.command(request(PERSON, &open)).await, Err(Failure::State));
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn an_answer_for_details_closed_meanwhile_is_dropped() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let ticket = Rc::new(RefCell::new(Some(Arc::new(()))));
    let command = request(PERSON, ticket.borrow().as_ref().unwrap());
    let reply = scripted(vec![user_reply(about_person(6), vec![person(6).into()])]);
    let held = ticket.clone();
    let mut c = authorized_fixture(
        &a,
        Box::new(move |bytes| {
            held.borrow_mut().take();
            reply(bytes)
        }),
    )
    .await;
    assert_eq!(c.command(command).await, Err(Failure::Stale));
    assert!(rx.try_recv().is_err());
}

#[tokio::test(start_paused = true)]
async fn closing_the_details_frees_the_worker_at_once() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = known(&a, vec![]).await;
    let (started, waiting) = oneshot::channel();
    c.wire = Wire::fixture_pending(c.wire.session.clone(), started);
    let open = Arc::new(());
    let work = c.command(request(PERSON, &open));
    tokio::pin!(work);
    tokio::select! {
        _ = &mut work => panic!("answered without an answer"),
        _ = waiting => (),
    }
    let long = tokio::time::timeout(Duration::from_secs(5), &mut work).await;
    assert!(long.is_err(), "open details do wait");
    drop(open);
    let closed = tokio::time::Instant::now();
    assert_eq!(work.await, Err(Failure::Stale));
    assert!(closed.elapsed() <= Duration::from_millis(100));
    assert!(rx.try_recv().is_err());
}

#[tokio::test(start_paused = true)]
async fn a_silent_server_costs_twelve_seconds_and_not_the_connection() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = known(&a, vec![]).await;
    let (started, _waiting) = oneshot::channel();
    c.wire = Wire::fixture_pending(c.wire.session.clone(), started);
    let asked = tokio::time::Instant::now();
    // An error here would end the connection.
    c.command(request(PERSON, &Arc::new(()))).await.unwrap();
    assert_eq!(asked.elapsed().as_secs(), 12);
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Profile {
            result: Err(Failure::Timeout),
            ..
        })
    ));
}

/// Every request waits for its own answer.
fn slow(session: Arc<AccountSession>, script: Vec<(u32, Later)>) -> Wire {
    let queue = RefCell::new(VecDeque::from(script));
    Wire::fixture_slow(
        session,
        Box::new(move |bytes| {
            let (method, answer) = queue.borrow_mut().pop_front().expect("unexpected RPC");
            assert_eq!(u32::from_le_bytes(bytes[..4].try_into().unwrap()), method);
            Box::pin(async move { answer.await.unwrap() })
        }),
    )
}

fn ready((method, answer): Reply) -> (u32, Later) {
    let (tx, rx) = oneshot::channel();
    tx.send(answer).unwrap();
    (method, rx)
}

#[tokio::test]
async fn an_answer_too_late_changes_nothing_and_the_worker_goes_on() {
    let late = [
        user_reply(about_person(6), vec![person(6).into()]).1,
        Ok(vec![1, 2, 3]),
        Err(RpcFailure::Other(Failure::Revoked)),
    ];
    let method = f::users::GetFullUser::CONSTRUCTOR_ID;
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(8);
    let (holders, held): (Vec<_>, Vec<_>) = late.iter().map(|_| oneshot::channel()).unzip();
    let mut held = Some(held);
    let worker = a.run_with_transport(commands, move |session, _, _| {
        let difference =
            e::updates::Difference::Empty(t::updates::DifferenceEmpty { date: 6, seq: 3 });
        let mut script = vec![
            ready((
                f::users::GetUsers::CONSTRUCTOR_ID,
                Ok(vec![user(5, true)].to_bytes()),
            )),
            ready((
                f::updates::GetDifference::CONSTRUCTOR_ID,
                Ok(difference.to_bytes()),
            )),
        ];
        for answer in held.take().expect("the connection was lost") {
            script.push((method, answer));
            script.push(ready(user_reply(about_person(6), vec![person(6).into()])));
        }
        slow(session, script)
    });
    let ui = async move {
        let submit = async |command| {
            tx.send(Dispatch {
                observed: 1,
                history_seen: 0,
                command,
            })
            .await
            .unwrap();
        };
        tx.send(disconnected(Command::Connect)).await.unwrap();
        for expected in [Auth::Offline, Auth::Authorized] {
            assert!(matches!(events.recv().await, Some(Event::Auth(auth)) if auth == expected));
        }
        tokio::time::sleep(Duration::from_millis(600)).await;
        for (holder, answer) in holders.into_iter().zip(late) {
            let ticket = Arc::new(());
            submit(request(PERSON, &ticket)).await;
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(events.try_recv().is_err());
            drop(ticket);
            let Some(Event::Profile { result, .. }) = events.recv().await else {
                panic!("expected the end of this request only")
            };
            assert_eq!(result.err(), Some(Failure::Stale));
            holder.send(answer).unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(events.try_recv().is_err());
            let ticket = Arc::new(());
            submit(request(PERSON, &ticket)).await;
            assert!(matches!(
                events.recv().await,
                Some(Event::Profile { result: Ok(_), .. })
            ));
        }
    };
    tokio::select! {
        result = worker => panic!("actor stopped early: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(8), ui) => result.unwrap()
    }
}

#[tokio::test]
async fn a_wait_demanded_in_a_late_answer_is_respected() {
    let (a, _rx) = account(Arc::new(TestVault::default()));
    let mut c = known(&a, vec![]).await;
    let (holder, answer) = oneshot::channel();
    // Any second request panics.
    c.wire = slow(
        c.wire.session.clone(),
        vec![(f::users::GetFullUser::CONSTRUCTOR_ID, answer)],
    );
    let open = Arc::new(());
    let work = c.command(request(PERSON, &open));
    let close = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(open);
    };
    assert_eq!(tokio::join!(work, close).0, Err(Failure::Stale));
    holder
        .send(Err(RpcFailure::Other(Failure::FloodWait(900))))
        .unwrap();
    tokio::task::yield_now().await;
    let open = Arc::new(());
    let again = Input::Command(request(PERSON, &open));
    let Err(Failure::FloodWait(left)) = c.process(again).await else {
        panic!("the server asked to wait")
    };
    assert!((890..=900).contains(&left));
    drop(c);
    let mut c = known(&a, vec![]).await;
    assert!(matches!(
        c.command(request(PERSON, &open)).await,
        Err(Failure::FloodWait(_))
    ));
}

/// Nobody waits for that answer, so neither a full disk nor the end of the
/// connection may turn it into trouble.
#[tokio::test]
async fn a_late_wait_outlives_the_connection_and_a_full_disk() {
    for full_disk in [false, true] {
        let vault = Arc::new(TestVault::default());
        let (a, _rx) = account(vault.clone());
        let mut c = known(&a, vec![]).await;
        let (holder, answer) = oneshot::channel();
        c.wire = slow(
            c.wire.session.clone(),
            vec![(f::users::GetFullUser::CONSTRUCTOR_ID, answer)],
        );
        let open = Arc::new(());
        let work = c.command(request(PERSON, &open));
        let close = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            drop(open);
        };
        assert_eq!(tokio::join!(work, close).0, Err(Failure::Stale));
        let wait = Err(RpcFailure::Other(Failure::FloodWait(900)));
        holder.send(wait).unwrap();
        tokio::task::yield_now().await;
        let open = Arc::new(());
        if full_disk {
            vault.reject.store(true, Ordering::Relaxed);
            // Any later input, here only a chat which has been closed.
            let other = Input::Command(request(PERSON, &Arc::new(())));
            assert_eq!(c.process(other).await, Err(Failure::Stale));
        } else {
            drop(c);
            c = known(&a, vec![]).await;
        }
        assert!(matches!(
            c.command(request(PERSON, &open)).await,
            Err(Failure::FloodWait(_))
        ));
    }
}

/// The size of the chat list is news again after the details said another.
#[tokio::test]
async fn a_member_count_which_returns_to_the_listed_one_is_reported() {
    let (a, _rx) = account(Arc::new(TestVault::default()));
    let sized = |count| {
        let mut chat = channel(74);
        chat.participants_count = Some(count);
        e::Chat::from(chat)
    };
    let mut full = about_channel(74);
    full.participants_count = Some(125);
    let mut c = known(&a, vec![channel_reply(full.into(), vec![sized(120)])]).await;
    let mut dialog = row(CHANNEL.0);
    dialog.group = Some(Arc::new(crate::GroupInfo::project(&sized(120))));
    assert!(c.groups.watch(&[dialog]).is_none());
    let live = |chats| {
        let state = grammers_session::updates::State {
            date: NOW,
            seq: 0,
            message_box: None,
        };
        let update = t::UpdateChannel { channel_id: 74 }.into();
        (vec![(update, state)], vec![], chats)
    };
    // The number of another chat may be impossible.
    let mut strange = channel(74);
    strange.id = -1;
    let same = live(vec![strange.into(), sized(120)]);
    assert!(c.groups.changes(&same, 5).is_none());
    c.command(request(CHANNEL, &Arc::new(()))).await.unwrap();
    assert!(c.groups.changes(&same, 5).is_some());
}

/// Details and the checks before forwarding use the same method, so a wait
/// after the one holds back the other, also after a restart.
#[tokio::test]
async fn a_wait_for_details_holds_for_the_whole_method() {
    let (a, _rx) = account(Arc::new(TestVault::default()));
    let method = f::users::GetFullUser::CONSTRUCTOR_ID;
    let refusal = (method, Err(RpcFailure::Other(Failure::FloodWait(900))));
    let mut c = known(&a, vec![refusal]).await;
    let open = Arc::new(());
    let check = || Command::CheckShot {
        request: 1,
        rows: vec![chats::project(text(12).into(), None).unwrap().unwrap()],
        ticket: Arc::downgrade(&open),
    };
    assert_eq!(
        c.command(request(PERSON, &open)).await,
        Err(Failure::FloodWait(900))
    );
    for _ in 0..2 {
        assert!(matches!(
            c.command(check()).await,
            Err(Failure::FloodWait(_))
        ));
        drop(c);
        c = authorized_fixture(&a, scripted(vec![])).await;
    }
}

#[tokio::test]
async fn an_answer_for_another_owner_is_dropped() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = known(&a, vec![]).await;
    let session = c.wire.session.clone();
    let reply = scripted(vec![user_reply(about_person(6), vec![person(6).into()])]);
    c.wire = Wire::fixture(
        session.clone(),
        Box::new(move |bytes| {
            session.replace_owner(9);
            reply(bytes)
        }),
    );
    assert_eq!(
        c.command(request(PERSON, &Arc::new(()))).await,
        Err(Failure::Stale)
    );
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn a_request_cut_off_by_a_reconnect_gets_its_own_answer() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = known(&a, vec![]).await;
    let scope = request(PERSON, &Arc::new(())).failure_scope();
    c.process(Input::Stale(scope)).await.unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Profile {
            request: REQUEST,
            peer: PERSON,
            result: Err(Failure::Stale)
        })
    ));
}

#[tokio::test]
async fn details_leave_no_trace_in_the_saved_session() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut row = person(6);
    row.phone = Some("79990001122".into());
    let mut info = about_person(6);
    info.about = Some("synthetic secret".into());
    let mut c = known(
        &a,
        vec![user_reply(info, vec![row.into(), person(9).into()])],
    )
    .await;
    c.command(request(PERSON, &Arc::new(()))).await.unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Profile { result: Ok(_), .. })
    ));
    assert!(!c.dirty);
    let stranger = c.wire.session.peer(Id::user(9).unwrap()).await.unwrap();
    assert!(stranger.is_none());
    c.dirty = true;
    c.flush().await.unwrap();
    let saved = a.vault.load(a.id, Record::Session).unwrap().unwrap();
    let saved = String::from_utf8_lossy(&saved);
    assert!(!saved.contains("79990001122") && !saved.contains("synthetic secret"));
}

#[tokio::test]
async fn debug_output_has_no_personal_data() {
    let mut info = about_person(6);
    info.about = Some("synthetic secret".into());
    let mut row = person(6);
    row.phone = Some("79990001122".into());
    row.username = Some("secret_name".into());
    let profile = ask(PERSON, user_reply(info, vec![row.into()]))
        .await
        .unwrap();
    let printed = format!("{profile:?} {profile:#?}");
    assert!(printed.contains("person"));
    for secret in ["secret", "7999", "name"] {
        assert!(!printed.contains(secret), "{printed}");
    }
}

/// Refusals and odd answers through the real worker loop.
#[tokio::test]
async fn no_refusal_costs_the_connection() {
    let failures = [
        Failure::Denied,
        Failure::Timeout,
        Failure::Server,
        Failure::Offline,
        Failure::Proxy,
        Failure::FloodWait(30),
        // Still waiting: the server is not asked again.
        Failure::FloodWait(30),
    ];
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(8);
    let worker = a.run_with_transport(commands, move |session, _, _| {
        let difference =
            e::updates::Difference::Empty(t::updates::DifferenceEmpty { date: 6, seq: 3 });
        let mut script = vec![
            (
                f::users::GetUsers::CONSTRUCTOR_ID,
                Ok(vec![user(5, true)].to_bytes()),
            ),
            (
                f::updates::GetDifference::CONSTRUCTOR_ID,
                Ok(difference.to_bytes()),
            ),
            (f::users::GetFullUser::CONSTRUCTOR_ID, Ok(true.to_bytes())),
        ];
        script.extend(failures[..6].iter().map(|&failure| {
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Err(RpcFailure::Other(failure)),
            )
        }));
        Wire::fixture_active(session, scripted(script))
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        for expected in [Auth::Offline, Auth::Authorized] {
            assert!(matches!(events.recv().await, Some(Event::Auth(auth)) if auth == expected));
        }
        // Let the restored session finish its own difference first.
        tokio::time::sleep(Duration::from_millis(600)).await;
        let ticket = Arc::new(());
        for expected in [Failure::Unsupported].into_iter().chain(failures) {
            tx.send(Dispatch {
                observed: 1,
                history_seen: 0,
                command: request(PERSON, &ticket),
            })
            .await
            .unwrap();
            let Some(Event::Profile {
                request: REQUEST,
                peer: PERSON,
                result: Err(error),
            }) = events.recv().await
            else {
                panic!("expected only this chat's failure instead of {expected:?}")
            };
            match (error, expected) {
                (Failure::FloodWait(left), Failure::FloodWait(all)) => {
                    assert!(left <= all && left + 5 > all);
                }
                _ => assert_eq!(error, expected),
            }
        }
        assert!(events.try_recv().is_err());
    };
    tokio::select! {
        result = worker => panic!("actor stopped early: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(8), ui) => result.unwrap()
    }
}

fn online(expires: i32) -> e::UserStatus {
    t::UserStatusOnline { expires }.into()
}

fn offline(was_online: i32) -> e::UserStatus {
    t::UserStatusOffline { was_online }.into()
}

fn page(user: t::User) -> Reply {
    let mut page = paging::slice(1..=1);
    let e::Dialog::Dialog(row) = &mut page.dialogs[0] else {
        unreachable!()
    };
    row.peer = t::PeerUser { user_id: user.id }.into();
    page.messages.clear();
    page.users = vec![user.into()];
    (
        f::messages::GetDialogs::CONSTRUCTOR_ID,
        Ok(e::messages::Dialogs::Slice(page).to_bytes()),
    )
}

fn history(users: Vec<e::User>) -> Reply {
    let rows = e::messages::Messages::Messages(t::messages::Messages {
        messages: vec![],
        users,
        chats: vec![],
        topics: vec![],
    });
    (f::messages::GetHistory::CONSTRUCTOR_ID, Ok(rows.to_bytes()))
}

fn packet(date: i32, updates: Vec<e::Update>, users: Vec<e::User>) -> Input {
    Input::Update(Box::new(UpdatesLike::Updates(e::Updates::Updates(
        t::Updates {
            updates,
            users,
            chats: vec![],
            date,
            seq: 0,
        },
    ))))
}

fn status(id: i64, status: e::UserStatus) -> e::Update {
    t::UpdateUserStatus {
        user_id: id,
        status,
    }
    .into()
}

fn with_status(id: i64, status: e::UserStatus) -> t::User {
    let mut user = person(id);
    user.status = Some(status);
    user
}

async fn open(c: &mut Connected<'_>, peer: PeerId) {
    c.account.shown.send_replace([Some(peer), None]);
    c.command(Command::History {
        peer,
        request: 1,
        before: None,
    })
    .await
    .unwrap();
}

/// Every change of presence so far, skipping unrelated events.
fn told(rx: &mut mpsc::Receiver<Event>) -> Vec<(i64, Presence)> {
    let mut result = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let Event::Presence(changes) = event {
            assert!(!changes.is_empty());
            result.extend(
                changes
                    .into_iter()
                    .map(|(peer, presence)| (peer.0, presence)),
            );
        }
    }
    result
}

/// One loaded and opened private chat with this person.
async fn opened<'a>(
    a: &'a Account,
    rx: &mut mpsc::Receiver<Event>,
    user: t::User,
    more: Vec<Reply>,
) -> (Connected<'a>, Vec<(i64, Presence)>) {
    let peer = PeerId(user.id);
    let mut script = vec![page(user), history(vec![])];
    script.extend(more);
    let mut c = authorized_fixture(a, scripted(script)).await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert!(told(rx).is_empty(), "a closed chat needs no presence");
    open(&mut c, peer).await;
    let first = told(rx);
    (c, first)
}

#[tokio::test]
async fn every_kind_of_status_is_projected_without_inventing_a_time() {
    let mut support = with_status(8, online(NOW));
    support.support = true;
    let mut bot = with_status(8, online(NOW));
    bot.bot = true;
    bot.bot_info_version = Some(1);
    let mut busy = bot.clone();
    busy.bot_active_users = Some(1_204);
    let hidden = |raw: &[u8]| with_status(8, e::UserStatus::from_bytes(raw).unwrap());
    let bare = |id: u32| [id.to_le_bytes(), [0; 4]].concat();
    for (user, expected) in [
        (with_status(8, online(NOW)), Online { expires: NOW }),
        (with_status(8, offline(NOW)), LastSeen { at: NOW }),
        (with_status(8, online(0)), LongAgo),
        (with_status(8, offline(1_000_000_000)), LongAgo),
        (with_status(8, e::UserStatus::Empty), LongAgo),
        (person(8), LongAgo),
        (
            hidden(&bare(t::UserStatusRecently::CONSTRUCTOR_ID)),
            Recently,
        ),
        (
            hidden(&bare(t::UserStatusLastWeek::CONSTRUCTOR_ID)),
            LastWeek,
        ),
        (
            hidden(&bare(t::UserStatusLastMonth::CONSTRUCTOR_ID)),
            LastMonth,
        ),
        (support, Presence::Support),
        (bot, Presence::Bot { users: None }),
        (busy, Presence::Bot { users: Some(1_204) }),
        (with_status(777_000, online(NOW)), Presence::Service),
        (with_status(93_000, online(NOW)), Presence::Support),
    ] {
        let id = user.id;
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let (_c, first) = opened(&a, &mut rx, user, vec![]).await;
        assert!(first == [(id, expected)]);
    }
}

#[tokio::test]
async fn an_older_packet_never_replaces_a_newer_status() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let (mut c, first) = opened(&a, &mut rx, with_status(8, offline(NOW - 500)), vec![]).await;
    assert!(first == [(8, LastSeen { at: NOW - 500 })]);
    let up = |date| packet(date, vec![status(8, online(date + 300))], vec![]);
    let down = |date| packet(date, vec![status(8, offline(date))], vec![]);
    c.process(up(NOW)).await.unwrap();
    assert!(told(&mut rx) == [(8, Online { expires: NOW + 300 })]);
    c.process(down(NOW - 1)).await.unwrap();
    assert!(told(&mut rx).is_empty());
    // Within one second the order of arrival decides.
    c.process(down(NOW)).await.unwrap();
    assert!(told(&mut rx) == [(8, LastSeen { at: NOW })]);
    // An unchanged status is not worth waking the window.
    c.process(down(NOW)).await.unwrap();
    assert!(told(&mut rx).is_empty());
    // Only the last word of one packet is told.
    let both = vec![
        status(8, online(NOW + 400)),
        status(8, offline(NOW + 5)),
        status(8, online(NOW + 900)),
    ];
    c.process(packet(NOW + 9, both, vec![])).await.unwrap();
    assert!(told(&mut rx) == [(8, Online { expires: NOW + 900 })]);
}

#[tokio::test]
async fn packets_waiting_during_an_answer_are_older_than_it() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let (mut c, _) = opened(
        &a,
        &mut rx,
        person(8),
        vec![history(vec![with_status(8, offline(NOW + 60)).into()])],
    )
    .await;
    let (tx, updates) = mpsc::channel(4);
    let session = c.wire.session.clone();
    let reply = scripted(vec![history(vec![
        with_status(8, offline(NOW + 60)).into(),
    ])]);
    c.wire = Wire::fixture_with(session, reply, updates);
    let Input::Update(early) = packet(NOW, vec![status(8, online(NOW + 300))], vec![]) else {
        unreachable!()
    };
    tx.try_send(*early).unwrap();
    open(&mut c, PeerId(8)).await;
    assert!(told(&mut rx) == [(8, LastSeen { at: NOW + 60 })]);
    let waiting = c.wire.next().await.unwrap();
    c.process(Input::Update(Box::new(waiting))).await.unwrap();
    assert!(told(&mut rx).is_empty(), "the answer already knew better");
    c.process(packet(NOW + 70, vec![status(8, online(NOW + 370))], vec![]))
        .await
        .unwrap();
    assert!(told(&mut rx) == [(8, Online { expires: NOW + 370 })]);
}

#[tokio::test]
async fn only_people_with_an_open_chat_are_reported() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let (mut c, _) = opened(&a, &mut rx, person(8), vec![]).await;
    let strangers = vec![status(6, online(NOW)), status(99, online(NOW))];
    c.process(packet(
        NOW - 9,
        strangers,
        vec![with_status(6, online(NOW)).into()],
    ))
    .await
    .unwrap();
    assert!(told(&mut rx).is_empty());
    // A copy from somebody else's chat knows nothing about visits.
    let mut min = with_status(8, e::UserStatus::Empty);
    min.min = true;
    min.status = Some(online(NOW));
    c.process(packet(NOW, vec![], vec![min.into()]))
        .await
        .unwrap();
    assert!(told(&mut rx).is_empty());
    c.process(packet(
        NOW,
        vec![],
        vec![with_status(8, offline(NOW)).into()],
    ))
    .await
    .unwrap();
    assert!(told(&mut rx) == [(8, LastSeen { at: NOW })]);
}

#[tokio::test]
async fn a_chat_left_by_the_person_wakes_nobody_and_is_brought_up_to_date_on_return() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let (mut c, _) = opened(&a, &mut rx, person(8), vec![]).await;
    c.wire = Wire::fixture_active(c.wire.session.clone(), scripted(vec![]));
    let (_commands, mut commands) = mpsc::channel(1);
    let client = super::cancel::handle(&a, mpsc::channel(1).1).0;
    let scope = client.scope();
    for (shown, expected) in [
        ([Some(PeerId(9)), None], vec![]),
        ([None, None], vec![]),
        // Beside another chat.
        (
            [Some(PeerId(9)), Some(PeerId(8))],
            vec![(8, LastSeen { at: NOW + 3 })],
        ),
        ([Some(PeerId(8)), None], vec![]),
    ] {
        client.show(scope, shown);
        let next = c.next(&mut commands, 0);
        let input = tokio::time::timeout(Duration::from_secs(1), next).await;
        let input = input.expect("nobody was woken").unwrap();
        assert!(matches!(input, Input::Shown));
        c.process(input).await.unwrap();
        assert!(told(&mut rx) == expected);
        if !shown.contains(&Some(PeerId(8))) {
            for step in 1..=3 {
                let up = status(8, online(NOW + step + 300));
                c.process(packet(NOW + step, vec![up], vec![]))
                    .await
                    .unwrap();
                let down = status(8, offline(NOW + step));
                c.process(packet(NOW + step, vec![down], vec![]))
                    .await
                    .unwrap();
            }
            assert!(told(&mut rx).is_empty());
        }
    }
    // Neither the same chats nor those of another account wake the worker.
    client.show(scope, [Some(PeerId(8)), None]);
    let other = Scope {
        generation: scope.generation + 1,
        ..scope
    };
    client.show(other, [None, None]);
    assert!(!c.presence.shown.has_changed().unwrap());
}

#[tokio::test]
async fn a_packet_right_after_an_answer_is_newer_than_it() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let (mut c, _) = opened(&a, &mut rx, person(8), vec![]).await;
    let (tx, updates) = mpsc::channel(4);
    let reply = scripted(vec![user_reply(
        about_person(8),
        vec![with_status(8, offline(NOW)).into()],
    )]);
    let script = Box::new(move |bytes| {
        let Input::Update(up) = packet(NOW, vec![status(8, online(NOW + 300))], vec![]) else {
            unreachable!()
        };
        // Received as soon as the worker lets the connection run again.
        let tx = tx.clone();
        tokio::spawn(async move { tx.try_send(*up).unwrap() });
        reply(bytes)
    });
    c.wire = Wire::fixture_with(c.wire.session.clone(), script, updates);
    c.command(request(PeerId(8), &Arc::new(()))).await.unwrap();
    assert!(told(&mut rx) == [(8, LastSeen { at: NOW })]);
    let up = c.wire.next().await.unwrap();
    c.process(Input::Update(Box::new(up))).await.unwrap();
    assert!(told(&mut rx) == [(8, Online { expires: NOW + 300 })]);
}

#[test]
fn the_number_of_watched_people_is_bounded() {
    let shown = tokio::sync::watch::channel([None; 2]).0;
    let mut loaded = crate::profile::Loaded::new(&shown);
    let last = i64::try_from(crate::profile::MAX_WATCHED).unwrap();
    let rows: Vec<_> = (1..=last + 1).map(row).collect();
    loaded.watch(&rows, None);
    for (id, known) in [(last, true), (last + 1, false)] {
        shown.send_replace([Some(PeerId(id)), None]);
        assert_eq!(loaded.answer(vec![(id, Recently)], 0).is_some(), known);
    }
}

fn row(id: i64) -> crate::Dialog {
    crate::Dialog {
        group: None,
        peer: PeerId(id),
        title: String::new(),
        preview: String::new(),
        top_message: MessageId(0),
        read_inbox_max_id: MessageId(0),
        unread: 0,
        head: Default::default(),
        unread_mark: None,
        pinned: false,
        mute: crate::dialog_mute::DialogMute::Unknown,
        archived: false,
    }
}

#[tokio::test]
async fn a_bot_never_comes_online_and_ones_own_chat_has_no_visits() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut bot = person(8);
    bot.bot = true;
    bot.bot_info_version = Some(1);
    let (mut c, first) = opened(&a, &mut rx, bot, vec![]).await;
    assert!(first == [(8, Presence::Bot { users: None })]);
    c.process(packet(NOW, vec![status(8, online(NOW + 300))], vec![]))
        .await
        .unwrap();
    assert!(told(&mut rx).is_empty());

    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let e::User::User(mut me) = user(5, true) else {
        unreachable!()
    };
    me.status = Some(online(NOW));
    let (mut c, first) = opened(&a, &mut rx, me, vec![]).await;
    assert!(first.is_empty());
    c.process(packet(NOW, vec![status(5, online(NOW + 300))], vec![]))
        .await
        .unwrap();
    assert!(told(&mut rx).is_empty());
}

#[tokio::test]
async fn a_recovered_interval_asserts_people_but_not_undated_statuses() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let difference = |users| {
        let difference = e::updates::Difference::Difference(t::updates::Difference {
            new_messages: vec![],
            new_encrypted_messages: vec![],
            other_updates: vec![status(8, online(NOW + 300))],
            chats: vec![],
            users,
            state: t::updates::State {
                // Never earlier than the packet before it.
                date: NOW + 8,
                ..state()
            }
            .into(),
        });
        (
            f::updates::GetDifference::CONSTRUCTOR_ID,
            Ok(difference.to_bytes()),
        )
    };
    let (mut c, first) = opened(
        &a,
        &mut rx,
        with_status(8, offline(NOW)),
        vec![
            difference(vec![]),
            difference(vec![with_status(8, offline(NOW + 7)).into()]),
        ],
    )
    .await;
    assert!(first == [(8, LastSeen { at: NOW })]);
    // The date of an ordinary packet does not extend to a later recovery.
    c.process(packet(NOW + 1, vec![status(8, offline(NOW + 1))], vec![]))
        .await
        .unwrap();
    assert!(told(&mut rx) == [(8, LastSeen { at: NOW + 1 })]);
    for expected in [vec![], vec![(8, LastSeen { at: NOW + 7 })]] {
        c.next_difference = Instant::now();
        c.process(Input::Update(Box::new(UpdatesLike::Updates(
            e::Updates::TooLong,
        ))))
        .await
        .unwrap();
        c.process(Input::Deadline).await.unwrap();
        assert!(told(&mut rx) == expected);
    }
}

#[tokio::test]
async fn opening_details_also_refreshes_presence() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let reply = user_reply(about_person(8), vec![with_status(8, offline(NOW)).into()]);
    let (mut c, first) = opened(&a, &mut rx, person(8), vec![reply]).await;
    assert!(first == [(8, LongAgo)]);
    c.command(request(PeerId(8), &Arc::new(()))).await.unwrap();
    assert!(told(&mut rx) == [(8, LastSeen { at: NOW })]);
}

#[tokio::test]
async fn signing_out_forgets_everybody() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let (mut c, _) = opened(&a, &mut rx, with_status(8, offline(NOW)), vec![]).await;
    c.transition(Auth::Login).await.unwrap();
    c.transition(Auth::Authorized).await.unwrap();
    c.process(packet(NOW + 9, vec![status(8, online(NOW + 300))], vec![]))
        .await
        .unwrap();
    assert!(told(&mut rx).is_empty());
}
