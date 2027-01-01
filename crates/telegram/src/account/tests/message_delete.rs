// SPDX-License-Identifier: GPL-3.0-or-later
//! Scripted answers. An unexpected request fails the test, so every script is
//! also the complete list of what one question may ask of the server.
use super::chat_removal::{Answer, CHANNEL, GROUP, channel, fails, group, recorded};
use super::*;
use crate::folder_projection::{DialogMetadata, Kind};
use crate::{DeletionOffer, GroupInfo, Reach};
use std::sync::Weak;

mod confirmed;
mod late_edit;
mod reread;

const PERSON: PeerId = PeerId(6);
const REQUEST: u64 = 7;
/// Telegram's clock, far from the clock of any computer.
const SERVER: i32 = 1_000_000;
const DAY: i32 = 86_400;

const CONFIG: u32 = f::help::GetConfig::CONSTRUCTOR_ID;
const COMMON: u32 = f::messages::GetMessages::CONSTRUCTOR_ID;

fn channel_read() -> u32 {
    f::channels::GetMessages::CONSTRUCTOR_ID
}

/// A day for private chats, two for ordinary groups.
fn config() -> Answer {
    let (constructor, body) = qr_time::config(SERVER);
    let e::Config::Config(mut config) = e::Config::from_bytes(&body.unwrap()).unwrap();
    config.revoke_pm_time_limit = DAY;
    config.revoke_time_limit = 2 * DAY;
    config.revoke_pm_inbox = true;
    config.autologin_token = Some("synthetic".into());
    let config = e::Config::Config(config);
    (constructor, Ok(config.to_bytes()))
}

pub(super) fn peer_of(peer: PeerId) -> e::Peer {
    match peer {
        GROUP => t::PeerChat { chat_id: 34 }.into(),
        CHANNEL => t::PeerChannel { channel_id: 99 }.into(),
        PeerId(user_id) => t::PeerUser { user_id }.into(),
    }
}

/// An own message, one hour old.
pub(super) fn own(peer: PeerId, id: i32) -> t::Message {
    let mut message = text(id);
    message.peer_id = peer_of(peer);
    message.out = true;
    message.date = SERVER - 3600;
    message
}

fn all(peer: PeerId, ids: impl IntoIterator<Item = i32>) -> Vec<e::Message> {
    ids.into_iter().map(|id| own(peer, id).into()).collect()
}

fn empty(id: i32) -> e::Message {
    t::MessageEmpty { id, peer_id: None }.into()
}

/// The messages with one person, one ordinary group and one supergroup.
pub(super) fn found(peer: PeerId, messages: Vec<e::Message>) -> Answer {
    described(
        peer,
        messages,
        vec![user(6, false)],
        vec![group(|_| {}), channel(|_| {})],
    )
}

pub(super) fn described(
    peer: PeerId,
    messages: Vec<e::Message>,
    users: Vec<e::User>,
    chats: Vec<e::Chat>,
) -> Answer {
    let topics = vec![];
    if peer == CHANNEL {
        let page = t::messages::ChannelMessages {
            inexact: false,
            pts: 5,
            count: 1,
            offset_id_offset: None,
            messages,
            topics,
            chats,
            users,
        };
        let page = e::messages::Messages::ChannelMessages(page);
        (channel_read(), Ok(page.to_bytes()))
    } else {
        let page = t::messages::Messages {
            messages,
            topics,
            chats,
            users,
        };
        let page = e::messages::Messages::Messages(page);
        (COMMON, Ok(page.to_bytes()))
    }
}

fn check(peer: PeerId, ids: &[i32], ticket: &Weak<()>) -> Command {
    Command::CheckDeletion {
        request: REQUEST,
        peer,
        ids: ids.iter().copied().map(MessageId).collect(),
        ticket: ticket.clone(),
    }
}

async fn connected(a: &Account, script: Script) -> Connected<'_> {
    let mut c = authorized_fixture(a, script).await;
    let chats = [group(|_| {}), channel(|_| {})];
    chats::cache(&c.wire, &[], &chats).await.unwrap();
    c.mutes.observe_server(SERVER, Instant::now());
    c
}

struct Asked {
    result: Result<DeletionOffer, Failure>,
    /// What the window has been told before the answer.
    told: Vec<Event>,
    requests: Vec<Vec<u8>>,
}

fn drain(events: &mut mpsc::Receiver<Event>) -> Vec<Event> {
    std::iter::from_fn(|| events.try_recv().ok()).collect()
}

fn offered(told: &mut Vec<Event>, peer: PeerId) -> DeletionOffer {
    let Some(Event::DeletionOffer {
        request: REQUEST,
        peer: asked,
        result: Ok(offer),
    }) = told.pop()
    else {
        panic!("expected an offer")
    };
    assert_eq!(asked, peer);
    offer
}

/// One question on a connection which has nothing asked yet.
async fn ask(script: Vec<Answer>, peer: PeerId, ids: &[i32]) -> Asked {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let (script, bodies, ticket) = recorded(script, usize::MAX);
    let mut c = connected(&a, script).await;
    let result = c.command(check(peer, ids, &ticket)).await;
    let mut told = drain(&mut events);
    Asked {
        result: result.map(|()| offered(&mut told, peer)),
        told,
        requests: std::mem::take(&mut *bodies.lock().unwrap()),
    }
}

fn choice(others: u16) -> Reach {
    Reach::Choice { others, bot: false }
}

fn deleted(event: &Event) -> Option<(PeerId, Vec<i32>)> {
    match event {
        Event::Deleted { peer, ids } => Some((peer.unwrap(), ids.iter().map(|id| id.0).collect())),
        _ => None,
    }
}

#[tokio::test]
async fn every_kind_of_chat_gets_its_own_offer() {
    let bot = |support| {
        let e::User::User(mut user) = user(6, false) else {
            panic!()
        };
        user.bot = true;
        user.bot_info_version = Some(1);
        user.support = support;
        vec![user.into()]
    };
    let foreign = |peer| {
        let mut message = own(peer, 43);
        message.out = false;
        vec![message.into()]
    };
    let admin = |c: &mut t::Channel| {
        let mut rights = t::ChatAdminRights::from_bytes(&[0; 4]).unwrap();
        rights.delete_messages = true;
        c.admin_rights = Some(rights.into());
    };
    let mine = |peer| all(peer, [43]);
    let none = Vec::new;
    let me = PeerId(5);
    for (peer, messages, users, chats, reach) in [
        (
            PERSON,
            mine(PERSON),
            vec![user(6, false)],
            none(),
            choice(1),
        ),
        (PERSON, mine(PERSON), bot(true), none(), choice(1)),
        (
            PERSON,
            mine(PERSON),
            bot(false),
            none(),
            Reach::Choice {
                others: 0,
                bot: true,
            },
        ),
        // Nobody has to describe the own account.
        (me, mine(me), vec![], none(), Reach::Saved),
        (GROUP, mine(GROUP), vec![], vec![group(|_| {})], choice(1)),
        (
            GROUP,
            foreign(GROUP),
            vec![],
            vec![group(|_| {})],
            choice(0),
        ),
        (
            GROUP,
            foreign(GROUP),
            vec![],
            vec![group(|c| c.creator = true)],
            choice(1),
        ),
        // The role of a former member is not known any more.
        (
            GROUP,
            foreign(GROUP),
            vec![],
            vec![group(|c| {
                c.creator = true;
                c.left = true;
            })],
            choice(0),
        ),
        (
            CHANNEL,
            mine(CHANNEL),
            vec![],
            vec![channel(|_| {})],
            Reach::Everyone,
        ),
        (
            CHANNEL,
            foreign(CHANNEL),
            vec![],
            vec![channel(|_| {})],
            Reach::Refused,
        ),
        (
            CHANNEL,
            foreign(CHANNEL),
            vec![],
            vec![channel(admin)],
            Reach::Everyone,
        ),
    ] {
        let script = vec![config(), described(peer, messages, users, chats)];
        let asked = ask(script, peer, &[43]).await;
        let expected = DeletionOffer {
            total: 1,
            album: false,
            reach,
        };
        assert_eq!(asked.result, Ok(expected), "{peer:?}");
        assert!(asked.told.is_empty());
        // The two requests name exactly what was asked for.
        let [_, read] = &asked.requests[..] else {
            panic!("expected two requests")
        };
        let ids = if peer == CHANNEL {
            let read = f::channels::GetMessages::from_boxed_bytes(read).unwrap();
            let e::InputChannel::Channel(target) = read.channel else {
                panic!("not a channel")
            };
            assert_eq!((target.channel_id, target.access_hash), (99, 9));
            read.id
        } else {
            f::messages::GetMessages::from_boxed_bytes(read).unwrap().id
        };
        assert!(matches!(ids[..], [e::InputMessage::Id(ref id)] if id.id == 43));
    }
}

/// The request to delete names no chat, so this is what protects the others.
#[tokio::test]
async fn a_message_of_another_chat_stops_the_whole_question() {
    let stranger = |id| {
        let mut message = own(PERSON, id);
        message.peer_id = peer_of(PeerId(7));
        e::Message::from(message)
    };
    let elsewhere = t::MessageEmpty {
        id: 43,
        peer_id: Some(peer_of(PeerId(7))),
    };
    let impossible = {
        let mut message = own(PERSON, 43);
        message.peer_id = t::PeerUser { user_id: -1 }.into();
        e::Message::from(message)
    };
    let mut many = all(PERSON, 1001..=1100);
    many[57] = stranger(1058);
    for (messages, ids) in [
        (vec![stranger(43)], vec![43]),
        (vec![elsewhere.into()], vec![43]),
        (vec![impossible], vec![43]),
        (many, (1001..=1100).collect()),
        // The others are neither offered nor told as deleted.
        (vec![stranger(43), empty(44)], vec![43, 44]),
        (vec![empty(44), own(GROUP, 43).into()], vec![44, 43]),
    ] {
        let script = vec![config(), found(PERSON, messages)];
        let asked = ask(script, PERSON, &ids).await;
        assert_eq!(asked.result, Err(Failure::Changed));
        assert!(asked.told.is_empty());
    }
}

#[tokio::test]
async fn an_answer_has_to_name_every_message_exactly_once() {
    let mut twice = all(PERSON, [43, 44]);
    twice.push(own(PERSON, 43).into());
    for messages in [
        vec![],
        all(PERSON, [43]),
        all(PERSON, [43, 43]),
        all(PERSON, [43, 45]),
        all(PERSON, [43, 44, 45]),
        twice,
    ] {
        let script = vec![config(), found(PERSON, messages)];
        let asked = ask(script, PERSON, &[43, 44]).await;
        assert_eq!(asked.result, Err(Failure::Changed));
        assert!(asked.told.is_empty());
    }
    // The order does not matter.
    let script = vec![config(), found(PERSON, all(PERSON, [44, 43]))];
    let asked = ask(script, PERSON, &[43, 44]).await;
    assert_eq!(asked.result.unwrap().total, 2);
    // Such a page belongs to channels only.
    let (_, page) = described(CHANNEL, all(PERSON, [43]), vec![], vec![]);
    let asked = ask(vec![config(), (COMMON, page)], PERSON, &[43]).await;
    assert_eq!(asked.result, Err(Failure::Changed));
}

#[tokio::test]
async fn a_message_which_was_gone_before_is_told_and_the_rest_is_offered() {
    for peer in [PERSON, GROUP, CHANNEL] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut messages = all(peer, [43]);
        messages.insert(0, empty(44));
        let script = vec![
            config(),
            found(peer, messages),
            found(peer, vec![empty(43)]),
        ];
        let (script, _, ticket) = recorded(script, usize::MAX);
        let mut c = connected(&a, script).await;
        c.folders_requested = true;
        c.folder_metadata.page(vec![DialogMetadata {
            peer,
            kind: Kind::Unknown,
            has_unread_mention: Some(false),
            activity: Some((44, 123)),
        }]);
        c.command(check(peer, &[43, 44], &ticket)).await.unwrap();
        let mut told = drain(&mut events);
        assert_eq!(offered(&mut told, peer).total, 1);
        // The list learns that its last message is not the last one any more.
        let [Event::FolderMetadata(rows), gone] = &told[..] else {
            panic!("expected the list and the message")
        };
        assert!(rows[0].peer == peer && rows[0].activity.is_none());
        assert_eq!(deleted(gone), Some((peer, vec![44])));

        // Nothing is left to ask about.
        let result = c.command(check(peer, &[43], &ticket)).await;
        assert_eq!(result, Err(Failure::Changed));
        let told = drain(&mut events);
        assert_eq!(told.len(), 1);
        assert_eq!(deleted(&told[0]), Some((peer, vec![43])));
    }
}

#[tokio::test]
async fn an_incomplete_person_is_read_once_more() {
    let people = f::users::GetUsers::CONSTRUCTOR_ID;
    let part = |bot| {
        let e::User::User(mut user) = user(6, false) else {
            panic!()
        };
        user.min = true;
        user.bot = bot;
        user.bot_info_version = bot.then_some(1);
        e::User::from(user)
    };
    let full = || (people, Ok(vec![user(6, false)].to_bytes()));
    for (users, answer, expected) in [
        (vec![], full(), Ok(choice(1))),
        (vec![part(false)], full(), Ok(choice(1))),
        (vec![user(7, false)], full(), Ok(choice(1))),
        // A missing flag is no statement about a bot, now or later.
        (
            vec![part(true)],
            (people, Ok(vec![part(true)].to_bytes())),
            Err(Failure::Unsupported),
        ),
        (
            vec![],
            (people, Ok(Vec::<e::User>::new().to_bytes())),
            Err(Failure::Unsupported),
        ),
        (
            vec![],
            fails(people, Failure::Timeout),
            Err(Failure::Server),
        ),
    ] {
        let messages = described(PERSON, all(PERSON, [43]), users, vec![]);
        let asked = ask(vec![config(), messages, answer], PERSON, &[43]).await;
        assert_eq!(asked.result.map(|offer| offer.reach), expected);
        let read = f::users::GetUsers::from_boxed_bytes(&asked.requests[2]).unwrap();
        assert!(matches!(&read.id[..], [e::InputUser::User(user)] if user.user_id == 6));
    }
}

#[tokio::test]
async fn an_incomplete_group_is_read_once_more() {
    let read = |peer, chat: e::Chat| {
        let constructor = if peer == GROUP {
            f::messages::GetChats::CONSTRUCTOR_ID
        } else {
            f::channels::GetChannels::CONSTRUCTOR_ID
        };
        let chats = t::messages::Chats { chats: vec![chat] };
        let chats = e::messages::Chats::Chats(chats);
        (constructor, Ok(chats.to_bytes()))
    };
    let part = || channel(|c| c.min = true);
    let inbox = || channel(|c| c.monoforum = true);
    for (peer, chats, answer, expected) in [
        (GROUP, vec![], group(|_| {}), Ok(choice(1))),
        (CHANNEL, vec![], channel(|_| {}), Ok(Reach::Everyone)),
        (CHANNEL, vec![part()], channel(|_| {}), Ok(Reach::Everyone)),
        // The object of another chat says nothing.
        (GROUP, vec![channel(|_| {})], group(|_| {}), Ok(choice(1))),
        (
            GROUP,
            vec![group(|_| {}), group(|_| {})],
            group(|_| {}),
            Ok(choice(1)),
        ),
        (CHANNEL, vec![part()], part(), Err(Failure::Unsupported)),
        // The direct messages of a channel are no ordinary group.
        (CHANNEL, vec![inbox()], inbox(), Err(Failure::Unsupported)),
        (
            GROUP,
            vec![],
            group(|c| c.id = 35),
            Err(Failure::Unsupported),
        ),
    ] {
        let messages = described(peer, all(peer, [43]), vec![], chats);
        let script = vec![config(), messages, read(peer, answer)];
        let asked = ask(script, peer, &[43]).await;
        assert_eq!(asked.result.map(|offer| offer.reach), expected);
        assert_eq!(asked.requests.len(), 3);
    }
}

#[tokio::test]
async fn a_chat_in_another_state_is_offered_only_at_the_own_side() {
    let forbidden = || {
        e::Chat::Forbidden(t::ChatForbidden {
            id: 34,
            title: "Synthetic group".into(),
        })
    };
    let closed = || {
        channel(|c| {
            c.restricted = true;
            c.restriction_reason = Some(vec![]);
        })
    };
    for (peer, chat, expected) in [
        (GROUP, group(|c| c.left = true), Ok(choice(1))),
        (GROUP, group(|c| c.deactivated = true), Ok(choice(1))),
        (
            GROUP,
            group(|c| c.migrated_to = Some(e::InputChannel::Empty)),
            Ok(choice(1)),
        ),
        (GROUP, forbidden(), Err(Failure::UnknownPeer)),
        (
            CHANNEL,
            channel(|c| c.left = true),
            Err(Failure::Unsupported),
        ),
        (CHANNEL, closed(), Err(Failure::UnknownPeer)),
    ] {
        let messages = described(peer, all(peer, [43]), vec![], vec![chat]);
        let asked = ask(vec![config(), messages], peer, &[43]).await;
        assert_eq!(asked.result.map(|offer| offer.reach), expected);
    }
    // The list knows already that this one is closed.
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = connected(&a, scripted(vec![])).await;
    let ticket = Arc::new(());
    let mut row = watched(GROUP);
    row.group = Some(Arc::new(GroupInfo::Unavailable));
    c.groups.watch(&[row]);
    let command = check(GROUP, &[43], &Arc::downgrade(&ticket));
    assert_eq!(c.command(command).await, Err(Failure::UnknownPeer));
}

fn watched(peer: PeerId) -> crate::Dialog {
    crate::Dialog {
        group: None,
        peer,
        title: String::new(),
        preview: String::new(),
        head: Default::default(),
        top_message: MessageId(43),
        read_inbox_max_id: MessageId(0),
        unread: 0,
        unread_mark: Some(false),
        pinned: false,
        mute: crate::dialog_mute::DialogMute::Unknown,
        archived: false,
    }
}

#[tokio::test]
async fn the_limits_are_asked_once_for_each_connection() {
    let script = |questions: usize| {
        let messages = (0..questions).map(|_| found(PERSON, all(PERSON, [43])));
        std::iter::once(config()).chain(messages).collect()
    };
    let (a, mut events) = account(Arc::new(TestVault::default()));
    for questions in [3, 1] {
        let (script, bodies, ticket) = recorded(script(questions), usize::MAX);
        let mut c = connected(&a, script).await;
        for _ in 0..questions {
            c.command(check(PERSON, &[43], &ticket)).await.unwrap();
            assert_eq!(offered(&mut drain(&mut events), PERSON).reach, choice(1));
        }
        assert_eq!(bodies.lock().unwrap().len(), 1 + questions);
    }
}

#[tokio::test]
async fn nothing_is_offered_without_the_limits_or_the_messages() {
    for (error, expected) in [
        (Failure::Server, Failure::Server),
        // Nothing has been changed, so the connection need not be dropped.
        (Failure::Timeout, Failure::Server),
        (Failure::Protocol, Failure::Server),
        (Failure::Denied, Failure::Denied),
        (Failure::FloodWait(60), Failure::FloodWait(60)),
        (Failure::Offline, Failure::Offline),
    ] {
        for script in [
            vec![fails(CONFIG, error)],
            vec![config(), fails(COMMON, error)],
        ] {
            let asked = ask(script, PERSON, &[43]).await;
            assert_eq!(asked.result, Err(expected));
            assert!(asked.told.is_empty());
        }
    }
}

/// The restored connection can learn the time only from the server.
#[tokio::test]
async fn the_age_is_counted_with_the_clock_of_telegram() {
    let clock = f::updates::GetState::CONSTRUCTOR_ID;
    let read = |date| {
        let state = t::updates::State { date, ..state() };
        (clock, Ok(e::updates::State::State(state).to_bytes()))
    };
    let question = || found(PERSON, all(PERSON, [43]));
    for (answers, expected) in [
        (vec![read(SERVER), config(), question()], Ok(choice(1))),
        (
            vec![read(SERVER + DAY), config(), question()],
            Ok(choice(0)),
        ),
        (vec![fails(clock, Failure::Server)], Err(Failure::Server)),
        // No date at all.
        (vec![read(0), config(), question()], Err(Failure::Server)),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let (script, bodies, ticket) = recorded(answers, usize::MAX);
        let mut c = authorized_fixture(&a, script).await;
        let result = c.command(check(PERSON, &[43], &ticket)).await;
        let result = result.map(|()| offered(&mut drain(&mut events), PERSON).reach);
        assert_eq!(result, expected);
        drop(bodies);
    }
}

#[tokio::test]
async fn a_flag_which_is_new_to_this_version_does_not_refuse_a_message() {
    let (constructor, body) = found(PERSON, all(PERSON, [43]));
    let mut body = body.unwrap();
    let mine = own(PERSON, 43);
    let bytes = e::Message::from(mine).to_bytes();
    let at = body.windows(bytes.len()).position(|part| part == bytes);
    // The second word of flags follows the constructor and the first one.
    body[at.unwrap() + 11] |= 0x40;
    let script = vec![config(), (constructor, Ok(body))];
    let asked = ask(script, PERSON, &[43]).await;
    assert_eq!(asked.result.unwrap().reach, choice(1));
}

#[tokio::test]
async fn an_impossible_question_never_reaches_the_server() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = connected(&a, scripted(vec![])).await;
    let ticket = Arc::new(());
    let weak = Arc::downgrade(&ticket);
    let many: Vec<_> = (1..=101).collect();
    for ids in [&[][..], &many, &[43, 43], &[0], &[43, -1]] {
        let result = c.command(check(PERSON, ids, &weak)).await;
        assert_eq!(result, Err(Failure::Input));
    }
    for (request, peer) in [(0, PERSON), (REQUEST, PeerId(0))] {
        let command = Command::CheckDeletion {
            request,
            peer,
            ids: [MessageId(43)].into(),
            ticket: weak.clone(),
        };
        assert_eq!(c.command(command).await, Err(Failure::Input));
    }
    let result = c.command(check(PeerId(77), &[43], &weak)).await;
    assert_eq!(result, Err(Failure::UnknownPeer));
    // The window has closed the question in the meantime.
    drop(ticket);
    let result = c.command(check(PERSON, &[43], &weak)).await;
    assert_eq!(result, Err(Failure::Stale));
    assert!(events.try_recv().is_err());
}

/// The person hears about the wait before the question, not after the answer.
#[tokio::test]
async fn a_known_wait_for_the_deletion_is_told_at_once() {
    for (peer, write) in [
        (PERSON, f::messages::DeleteMessages::CONSTRUCTOR_ID),
        (CHANNEL, f::channels::DeleteMessages::CONSTRUCTOR_ID),
    ] {
        let (a, _events) = account(Arc::new(TestVault::default()));
        let mut c = connected(&a, scripted(vec![])).await;
        c.defer_rpc(write, None, 60).unwrap();
        let ticket = Arc::new(());
        let command = check(peer, &[43], &Arc::downgrade(&ticket));
        let result = c.command(command).await;
        assert!(matches!(result, Err(Failure::FloodWait(1..=60))));
    }
}

#[tokio::test]
async fn a_question_of_an_earlier_connection_is_answered() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = connected(&a, scripted(vec![])).await;
    let scope = check(PERSON, &[43], &Weak::new()).failure_scope();
    c.process(Input::Stale(scope)).await.unwrap();
    let told = drain(&mut events);
    let [event] = &told[..] else {
        panic!("the window waits for this answer")
    };
    assert_eq!(event.failure(), Some(Failure::Stale));
    assert!(matches!(
        event,
        Event::DeletionOffer {
            request: REQUEST,
            peer: PERSON,
            result: Err(Failure::Stale),
        }
    ));
}
