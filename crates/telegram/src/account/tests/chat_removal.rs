// SPDX-License-Identifier: GPL-3.0-or-later
//! Scripted answers. An unexpected request fails the test, so every script is
//! also the complete list of what one command may ask of the server.
use super::*;
use crate::dialog_mute::{DialogMute, MuteSetting};
use crate::{ChatRemoval, Dialog, GroupInfo, GroupRole};
use std::sync::Weak;

pub(super) type Answer = (u32, Result<Vec<u8>, RpcFailure>);
pub(super) type Bodies = Arc<Mutex<Vec<Vec<u8>>>>;

const PERSON: PeerId = PeerId(100_001);
pub(super) const GROUP: PeerId = PeerId(-34);
pub(super) const CHANNEL: PeerId = PeerId(-1_000_000_000_099);
const REQUEST: u64 = 7;

pub(super) fn recorded(script: Vec<Answer>, keep: usize) -> (Script, Bodies, Weak<()>) {
    watched(scripted(script), keep)
}

/// Records the requests. The ticket is dropped after `keep` of them.
pub(super) fn watched(reply: Script, keep: usize) -> (Script, Bodies, Weak<()>) {
    let bodies = Bodies::default();
    let seen = bodies.clone();
    let ticket = Arc::new(());
    let weak = Arc::downgrade(&ticket);
    let ticket = RefCell::new((keep > 0).then_some(ticket));
    let script: Script = Box::new(move |bytes| {
        let mut seen = seen.lock().unwrap();
        seen.push(bytes.clone());
        if seen.len() == keep {
            ticket.take();
        }
        reply(bytes)
    });
    (script, bodies, weak)
}

pub(super) fn group(change: impl FnOnce(&mut t::Chat)) -> e::Chat {
    let mut chat = t::Chat {
        creator: false,
        left: false,
        deactivated: false,
        call_active: false,
        call_not_empty: false,
        noforwards: false,
        id: 34,
        title: "Synthetic group".into(),
        photo: e::ChatPhoto::Empty,
        participants_count: 4,
        date: 1,
        version: 1,
        migrated_to: None,
        admin_rights: None,
        default_banned_rights: None,
    };
    change(&mut chat);
    chat.into()
}

pub(super) fn channel(change: impl FnOnce(&mut t::Channel)) -> e::Chat {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&99i64.to_le_bytes());
    bare.extend_from_slice(&"Synthetic channel".to_owned().to_bytes());
    bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
    bare.extend_from_slice(&1i32.to_le_bytes());
    let mut channel = t::Channel::from_bytes(&bare).unwrap();
    channel.megagroup = true;
    channel.access_hash = Some(9);
    change(&mut channel);
    channel.into()
}

/// The first page of the list with one chat of every kind.
fn list(group: e::Chat, channel: e::Chat) -> Answer {
    let mut page = paging::slice(1..=3);
    for (i, peer) in [
        (1, e::Peer::from(t::PeerChat { chat_id: 34 })),
        (2, t::PeerChannel { channel_id: 99 }.into()),
    ] {
        let e::Dialog::Dialog(row) = &mut page.dialogs[i] else {
            panic!("not a chat")
        };
        row.peer = peer.clone();
        row.pts = (i == 2).then_some(5);
        let e::Message::Message(message) = &mut page.messages[i] else {
            panic!("not a message")
        };
        message.peer_id = peer;
    }
    page.chats = vec![group, channel];
    let page = e::messages::Dialogs::Slice(page);
    (f::messages::GetDialogs::CONSTRUCTOR_ID, Ok(page.to_bytes()))
}

fn members() -> Answer {
    list(group(|_| {}), channel(|_| {}))
}

pub(super) fn found(peer: PeerId, chat: e::Chat) -> Answer {
    let chats = e::messages::Chats::Chats(t::messages::Chats { chats: vec![chat] });
    (read(peer), Ok(chats.to_bytes()))
}

fn read(peer: PeerId) -> u32 {
    if peer == GROUP {
        f::messages::GetChats::CONSTRUCTOR_ID
    } else {
        f::channels::GetChannels::CONSTRUCTOR_ID
    }
}

fn write(peer: PeerId) -> u32 {
    match peer {
        GROUP => f::messages::DeleteChatUser::CONSTRUCTOR_ID,
        CHANNEL => f::channels::LeaveChannel::CONSTRUCTOR_ID,
        _ => f::messages::DeleteHistory::CONSTRUCTOR_ID,
    }
}

/// The answer to leaving, with one event of the account's own counter.
fn updates(pts: i32, chats: Vec<e::Chat>) -> e::Updates {
    t::Updates {
        updates: vec![
            t::UpdateDeleteMessages {
                messages: vec![],
                pts,
                pts_count: 1,
            }
            .into(),
        ],
        date: 6,
        seq: 0,
        users: vec![],
        chats,
    }
    .into()
}

fn history(pts: i32, pts_count: i32, offset: i32) -> Answer {
    let ack = e::messages::AffectedHistory::History(t::messages::AffectedHistory {
        pts,
        pts_count,
        offset,
    });
    (write(PERSON), Ok(ack.to_bytes()))
}

pub(super) fn fails(constructor: u32, error: Failure) -> Answer {
    (constructor, Err(RpcFailure::Other(error)))
}

fn remove(peer: PeerId, ticket: &Weak<()>) -> Command {
    Command::RemoveChat {
        request: REQUEST,
        peer,
        removal: if peer.0 > 0 {
            ChatRemoval::Delete
        } else {
            ChatRemoval::Leave
        },
        ticket: ticket.clone(),
    }
}

async fn listed<'a>(
    a: &'a Account,
    script: Script,
    events: &mut mpsc::Receiver<Event>,
) -> Connected<'a> {
    let mut c = authorized_fixture(a, script).await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
    c
}

fn removed(events: &mut mpsc::Receiver<Event>, chat: PeerId) -> bool {
    let Ok(Event::ChatRemoved {
        request: REQUEST,
        peer,
        result: Ok(gone),
    }) = events.try_recv()
    else {
        panic!("expected the end of the chat")
    };
    assert_eq!(peer, chat);
    assert!(events.try_recv().is_err());
    gone
}

fn state_of(events: &mut mpsc::Receiver<Event>) -> (PeerId, Arc<GroupInfo>) {
    let Ok(Event::Groups(mut groups)) = events.try_recv() else {
        panic!("expected the state of a group")
    };
    assert_eq!(groups.len(), 1);
    groups.remove(0)
}

/// Whether the window has been told to load the chat again, and nothing else.
fn reloaded(events: &mut mpsc::Receiver<Event>, chat: PeerId) -> bool {
    let Ok(event) = events.try_recv() else {
        return false;
    };
    assert!(matches!(event, Event::HistoryReset { peer: Some(peer) } if peer == chat));
    assert!(events.try_recv().is_err());
    true
}

fn pts(c: &Connected<'_>) -> i32 {
    c.boxes.session_state().pts
}

#[tokio::test]
async fn an_ordinary_group_is_left_with_the_own_id_and_stays_in_the_list() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let reply = updates(11, vec![group(|c| c.left = true)]);
    let (script, bodies, ticket) = recorded(
        vec![
            members(),
            found(GROUP, group(|_| {})),
            (write(GROUP), Ok(reply.to_bytes())),
        ],
        9,
    );
    let mut c = listed(&a, script, &mut events).await;
    c.command(remove(GROUP, &ticket)).await.unwrap();
    let (peer, info) = state_of(&mut events);
    assert!(peer == GROUP && matches!(info.as_ref(), GroupInfo::Left));
    assert!(!removed(&mut events, GROUP));

    let sent = f::messages::DeleteChatUser::from_boxed_bytes(&bodies.lock().unwrap()[2]).unwrap();
    assert_eq!((sent.chat_id, sent.revoke_history), (34, false));
    assert_eq!(sent.user_id, e::InputUser::UserSelf);

    // Grammers hands the same answer to the queue of the socket. Only that
    // copy counts, and it does not announce the known state once more.
    assert_eq!(pts(&c), 10);
    for _ in 0..2 {
        c.process(Input::Update(Box::new(UpdatesLike::Updates(reply.clone()))))
            .await
            .unwrap();
        assert_eq!(pts(&c), 11);
    }
    assert!(!matches!(events.try_recv(), Ok(Event::Groups(_))));
}

#[tokio::test]
async fn a_channel_is_left_and_nothing_known_about_it_survives() {
    for change in [
        (|c| c.megagroup = true) as fn(&mut t::Channel),
        |c| {
            c.megagroup = false;
            c.broadcast = true;
        },
        |c| c.forum = true,
        |c| c.gigagroup = true,
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let (script, bodies, ticket) = recorded(
            vec![
                list(group(|_| {}), channel(change)),
                found(CHANNEL, channel(change)),
                (write(CHANNEL), Ok(updates(11, vec![]).to_bytes())),
            ],
            9,
        );
        let mut c = listed(&a, script, &mut events).await;
        c.command(remove(CHANNEL, &ticket)).await.unwrap();
        assert!(removed(&mut events, CHANNEL));
        let facts = c.folder_metadata.snapshot();
        assert!(facts.iter().any(|row| row.peer == GROUP));
        assert!(!facts.iter().any(|row| row.peer == CHANNEL));
        // Only a chat which is still watched can have a new state.
        assert!(c.groups.settle(CHANNEL, GroupInfo::Left).is_none());
        assert!(c.groups.settle(GROUP, GroupInfo::Left).is_some());
        // A later page tells about it as about a new chat.
        let mut rows = [CHANNEL, GROUP].map(|peer| Dialog {
            group: None,
            peer,
            title: String::new(),
            preview: String::new(),
            top_message: MessageId(1),
            read_inbox_max_id: MessageId(0),
            unread: 0,
            head: Default::default(),
            unread_mark: Some(true),
            pinned: false,
            mute: DialogMute::Explicit(MuteSetting::Forever),
            archived: false,
        });
        let stamp = c.mutes.stamp(SystemTime::now(), Instant::now());
        c.mutes.watch(&mut rows, stamp);
        c.unread_marks.watch(&mut rows, stamp);
        let [returned, known] = rows;
        assert_eq!(returned.unread_mark, Some(true));
        assert_eq!(returned.mute, DialogMute::Explicit(MuteSetting::Forever));
        assert_ne!(known.unread_mark, Some(true));
        assert_ne!(known.mute, DialogMute::Explicit(MuteSetting::Forever));

        let bodies = bodies.lock().unwrap();
        let sent = f::channels::LeaveChannel::from_boxed_bytes(&bodies[2]).unwrap();
        let e::InputChannel::Channel(target) = sent.channel else {
            panic!("not a channel")
        };
        assert_eq!((target.channel_id, target.access_hash), (99, 9));
    }
}

/// Telegram hands the group of an owner who leaves to somebody else.
#[tokio::test]
async fn an_owner_is_refused_after_a_fresh_look_even_if_the_list_is_older() {
    for (peer, chat) in [
        (GROUP, group(|c| c.creator = true)),
        (CHANNEL, channel(|c| c.creator = true)),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let (script, _, ticket) = recorded(vec![members(), found(peer, chat)], 9);
        let mut c = listed(&a, script, &mut events).await;
        assert_eq!(
            c.command(remove(peer, &ticket)).await,
            Err(Failure::Unsupported)
        );
        // The menu learns it too.
        let (shown, info) = state_of(&mut events);
        let GroupInfo::Active(info) = info.as_ref() else {
            panic!("still a member")
        };
        assert!(shown == peer && info.role == Some(GroupRole::Owner));
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn an_unclear_or_changed_group_is_never_left() {
    let forbidden = e::Chat::Forbidden(t::ChatForbidden {
        id: 34,
        title: "Synthetic group".into(),
    });
    // Rights without a single one in them do not name a role.
    let nameless = channel(|c| {
        c.admin_rights = Some(t::ChatAdminRights::from_bytes(&[0; 4]).unwrap().into());
    });
    let community = e::Chat::Community(t::Community {
        creator: false,
        left: false,
        min: false,
        collapsed_in_dialogs: false,
        id: 99,
        access_hash: Some(9),
        title: "Synthetic community".into(),
        photo: e::ChatPhoto::Empty,
        date: 1,
        admin_rights: None,
        default_banned_rights: None,
    });
    let twice = e::messages::Chats::Chats(t::messages::Chats {
        chats: vec![group(|_| {}), group(|_| {})],
    });
    for (peer, answer, expected, told) in [
        (
            GROUP,
            found(GROUP, group(|c| c.left = true)),
            Failure::Changed,
            true,
        ),
        (
            GROUP,
            found(GROUP, group(|c| c.deactivated = true)),
            Failure::Changed,
            true,
        ),
        (GROUP, found(GROUP, forbidden), Failure::Changed, true),
        (
            CHANNEL,
            found(CHANNEL, channel(|c| c.left = true)),
            Failure::Changed,
            true,
        ),
        (
            CHANNEL,
            found(CHANNEL, channel(|c| c.min = true)),
            Failure::Changed,
            false,
        ),
        (
            CHANNEL,
            found(CHANNEL, channel(|c| c.monoforum = true)),
            Failure::Changed,
            false,
        ),
        (
            CHANNEL,
            found(CHANNEL, nameless),
            Failure::Unsupported,
            false,
        ),
        (
            CHANNEL,
            found(CHANNEL, community),
            Failure::Unsupported,
            false,
        ),
        // Another chat, and two answers about the same one.
        (
            GROUP,
            found(GROUP, group(|c| c.id = 35)),
            Failure::Server,
            false,
        ),
        (
            GROUP,
            (read(GROUP), Ok(twice.to_bytes())),
            Failure::Server,
            false,
        ),
        // Nothing was sent to change, so the connection need not be dropped.
        (
            GROUP,
            fails(read(GROUP), Failure::Timeout),
            Failure::Server,
            false,
        ),
        (
            CHANNEL,
            fails(read(CHANNEL), Failure::Denied),
            Failure::Denied,
            false,
        ),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let (script, _, ticket) = recorded(vec![members(), answer], 9);
        let mut c = listed(&a, script, &mut events).await;
        assert_eq!(c.command(remove(peer, &ticket)).await, Err(expected));
        assert_eq!(events.try_recv().is_ok(), told);
        assert!(events.try_recv().is_err());
        assert_eq!(pts(&c), 10);
    }
}

#[tokio::test]
async fn leaving_is_only_reported_when_telegram_has_confirmed_it() {
    for (peer, answer, expected) in [
        (GROUP, Err(Failure::Server), Failure::Unconfirmed),
        (CHANNEL, Err(Failure::Server), Failure::Unconfirmed),
        (GROUP, Err(Failure::Timeout), Failure::Timeout),
        (GROUP, Err(Failure::Denied), Failure::Denied),
        (CHANNEL, Err(Failure::FloodWait(60)), Failure::FloodWait(60)),
        (GROUP, Ok(e::Updates::TooLong), Failure::Unconfirmed),
        // The answer itself says that the account is still a member.
        (
            GROUP,
            Ok(updates(11, vec![group(|_| {})])),
            Failure::Unconfirmed,
        ),
        (
            CHANNEL,
            Ok(updates(11, vec![channel(|_| {})])),
            Failure::Unconfirmed,
        ),
    ] {
        let chat = if peer == GROUP {
            group(|_| {})
        } else {
            channel(|_| {})
        };
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let answer = answer.map(|u| u.to_bytes()).map_err(RpcFailure::Other);
        let script = vec![members(), found(peer, chat), (write(peer), answer)];
        let (script, bodies, ticket) = recorded(script, 9);
        let mut c = listed(&a, script, &mut events).await;
        assert_eq!(c.command(remove(peer, &ticket)).await, Err(expected));
        assert!(events.try_recv().is_err());
        assert!(c.groups.can_mute(peer));
        if matches!(expected, Failure::FloodWait(_)) {
            // Honoured before anything is asked again.
            let again = c.command(remove(peer, &ticket)).await;
            assert!(matches!(again, Err(Failure::FloodWait(1..=60))));
        }
        assert_eq!(bodies.lock().unwrap().len(), 3);
    }
}

/// The user locks the screen, cancels or switches the account.
#[tokio::test]
async fn a_withdrawn_confirmation_stops_before_the_next_write() {
    let none = || recorded(vec![members()], 1);
    for (peer, (script, bodies, ticket), requests, expected) in [
        (GROUP, none(), 1, Failure::Stale),
        (CHANNEL, none(), 1, Failure::Stale),
        (PERSON, none(), 1, Failure::Stale),
        (
            GROUP,
            recorded(vec![members(), found(GROUP, group(|_| {}))], 2),
            2,
            Failure::Stale,
        ),
        (
            CHANNEL,
            recorded(vec![members(), found(CHANNEL, channel(|_| {}))], 2),
            2,
            Failure::Stale,
        ),
        // The first part is already gone.
        (
            PERSON,
            recorded(vec![members(), history(12, 2, 40)], 2),
            2,
            Failure::Partly(true),
        ),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = listed(&a, script, &mut events).await;
        assert_eq!(c.command(remove(peer, &ticket)).await, Err(expected));
        let partly = matches!(expected, Failure::Partly(_));
        assert_eq!(reloaded(&mut events, peer), partly);
        assert_eq!(bodies.lock().unwrap().len(), requests);
    }
}

#[tokio::test]
async fn a_long_history_is_deleted_in_parts_for_this_account_only() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let (script, bodies, ticket) = recorded(
        vec![
            members(),
            history(110, 100, 350),
            history(210, 100, 250),
            history(215, 5, 0),
        ],
        9,
    );
    let mut c = listed(&a, script, &mut events).await;
    c.command(remove(PERSON, &ticket)).await.unwrap();
    assert!(removed(&mut events, PERSON));
    let bodies = std::mem::take(&mut *bodies.lock().unwrap());
    assert_eq!(bodies.len(), 4);
    for body in &bodies[1..] {
        let sent = f::messages::DeleteHistory::from_boxed_bytes(body).unwrap();
        assert!(!sent.revoke && !sent.just_clear);
        assert_eq!((sent.max_id, sent.min_date, sent.max_date), (0, None, None));
        let e::InputPeer::User(user) = sent.peer else {
            panic!("not a person")
        };
        assert_eq!(user.user_id, PERSON.0);
    }
    // Every part is counted, and a copy of the last one changes nothing.
    assert_eq!(pts(&c), 215);
    let copy = t::messages::AffectedMessages {
        pts: 215,
        pts_count: 5,
    };
    c.process(Input::Update(Box::new(UpdatesLike::AffectedMessages(copy))))
        .await
        .unwrap();
    assert_eq!(pts(&c), 215);
    assert!(events.try_recv().is_err());
}

/// Something else happened in between, and its update is still on the way.
#[tokio::test]
async fn a_deletion_ahead_of_a_missing_update_does_not_skip_it() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let (script, _, ticket) = recorded(vec![members(), history(13, 2, 0)], 9);
    let mut c = listed(&a, script, &mut events).await;
    c.command(remove(PERSON, &ticket)).await.unwrap();
    assert!(removed(&mut events, PERSON));
    assert_eq!(pts(&c), 10);
    let missing = updates(11, vec![]);
    c.process(Input::Update(Box::new(UpdatesLike::Updates(missing))))
        .await
        .unwrap();
    assert_eq!(pts(&c), 13);
}

/// Whatever is or may be gone has to disappear from the window as well. A lost
/// connection takes everything that is loaded with it.
#[tokio::test]
async fn a_deletion_is_only_reported_when_all_of_it_is_confirmed() {
    let error = |error| fails(write(PERSON), error);
    for (answers, expected) in [
        (vec![error(Failure::Denied)], Failure::Denied),
        (vec![error(Failure::FloodWait(60))], Failure::FloodWait(60)),
        (vec![error(Failure::Timeout)], Failure::Timeout),
        (vec![error(Failure::Server)], Failure::Unconfirmed),
        // The beginning is gone by now, so none of these means "nothing".
        (
            vec![history(12, 2, 40), error(Failure::Denied)],
            Failure::Partly(true),
        ),
        (
            vec![history(12, 2, 40), error(Failure::FloodWait(60))],
            Failure::Partly(true),
        ),
        // The last request may have deleted the rest as well.
        (
            vec![history(12, 2, 40), error(Failure::Server)],
            Failure::Partly(false),
        ),
        (
            vec![history(12, 2, 40), history(14, 2, -1)],
            Failure::Partly(false),
        ),
        (
            vec![history(12, 2, 40), error(Failure::Timeout)],
            Failure::Timeout,
        ),
        // Counters which cannot be true.
        (vec![history(0, 0, 0)], Failure::Unconfirmed),
        (vec![history(12, -1, 0)], Failure::Unconfirmed),
        (vec![history(12, 13, 0)], Failure::Unconfirmed),
        (vec![history(12, 2, -1)], Failure::Unconfirmed),
    ] {
        let count = answers.len();
        let limited = matches!(
            answers.last(),
            Some((_, Err(RpcFailure::Other(Failure::FloodWait(_)))))
        );
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let script = std::iter::once(members()).chain(answers).collect();
        let (script, bodies, ticket) = recorded(script, 9);
        let mut c = listed(&a, script, &mut events).await;
        assert_eq!(c.command(remove(PERSON, &ticket)).await, Err(expected));
        let gone = matches!(expected, Failure::Partly(_) | Failure::Unconfirmed);
        assert_eq!(reloaded(&mut events, PERSON), gone, "{expected:?}");
        assert_eq!(bodies.lock().unwrap().len(), 1 + count);
        if limited {
            let again = c.command(remove(PERSON, &ticket)).await;
            assert!(matches!(again, Err(Failure::FloodWait(1..=60))));
        }
    }
}

#[tokio::test]
async fn an_answer_without_an_end_stops_after_a_fixed_number_of_parts() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let parts = (0..100).map(|_| history(10, 0, 40));
    let script = std::iter::once(members()).chain(parts).collect();
    let (script, bodies, ticket) = recorded(script, 999);
    let mut c = listed(&a, script, &mut events).await;
    assert_eq!(
        c.command(remove(PERSON, &ticket)).await,
        Err(Failure::Partly(true))
    );
    assert!(reloaded(&mut events, PERSON));
    assert_eq!(bodies.lock().unwrap().len(), 101);
}

#[tokio::test]
async fn the_wrong_kind_of_chat_and_saved_messages_are_refused_without_a_request() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let ticket = Arc::new(());
    for (request, peer, removal, expected) in [
        (1, PeerId(5), ChatRemoval::Delete, Failure::Unsupported),
        (1, PeerId(77), ChatRemoval::Delete, Failure::UnknownPeer),
        (1, GROUP, ChatRemoval::Delete, Failure::Input),
        (1, CHANNEL, ChatRemoval::Delete, Failure::Input),
        (1, PeerId(6), ChatRemoval::Leave, Failure::Input),
        (1, PeerId(0), ChatRemoval::Leave, Failure::Input),
        (1, PeerId(0), ChatRemoval::Delete, Failure::Input),
        (0, PeerId(6), ChatRemoval::Delete, Failure::Input),
    ] {
        let command = Command::RemoveChat {
            request,
            peer,
            removal,
            ticket: Arc::downgrade(&ticket),
        };
        assert_eq!(c.command(command).await, Err(expected), "{peer:?}");
    }
    assert!(events.try_recv().is_err());
}

/// A retry of the message after the deletion would open the chat again.
#[tokio::test]
async fn an_unsent_message_keeps_its_chat() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let (script, _, ticket) = recorded(
        vec![fails(
            f::messages::SendMessage::CONSTRUCTOR_ID,
            Failure::Server,
        )],
        9,
    );
    let mut c = authorized_fixture(&a, script).await;
    let send = Command::Send {
        request: 1,
        peer: PeerId(6),
        text: "fixture".into(),
        reply_to: None,
        options: SendOptions::default(),
        draft: None,
    };
    assert!(c.command(send).await.is_err());
    assert_eq!(c.outbox.pending().len(), 1);
    while events.try_recv().is_ok() {}
    assert_eq!(
        c.command(remove(PeerId(6), &ticket)).await,
        Err(Failure::Pending)
    );
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn a_confirmation_of_an_earlier_connection_is_answered_and_not_carried_out() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let ticket = Arc::new(());
    let command = remove(PeerId(6), &Arc::downgrade(&ticket));
    c.process(Input::Stale(command.failure_scope()))
        .await
        .unwrap();
    let Ok(Event::ChatRemoved {
        request: REQUEST,
        peer: PeerId(6),
        result: Err(Failure::Stale),
    }) = events.try_recv()
    else {
        panic!("the window waits for this answer")
    };
    let mark = Command::MarkUnread {
        request: REQUEST,
        peer: PeerId(6),
        unread: true,
    };
    c.process(Input::Stale(mark.failure_scope())).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::UnreadMarked {
            request: REQUEST,
            peer: PeerId(6),
            result: Err(Failure::Stale),
        })
    ));
}

mod unread;
