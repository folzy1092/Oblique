// SPDX-License-Identifier: GPL-3.0-or-later
//! Scripted replies only. An unexpected RPC fails the test.
use super::*;
use crate::{
    GroupAction, GroupDetails, GroupInfo, GroupInvitation, GroupKind, GroupRole, InviteRefusal,
    Invited, Limits, Scope, invite_portion,
};
use grammers_client::InvocationError;
use grammers_client::sender::RpcError;
use std::cell::Cell;

const ADD: u32 = f::messages::AddChatUser::CONSTRUCTOR_ID;
const INVITE: u32 = f::channels::InviteToChannel::CONSTRUCTOR_ID;
const REQUEST: u64 = 57;
const OWNER: i64 = 5;
/// Known from a loaded chat, and only from the contact list.
const NEAR: i64 = 6;
const LISTED: i64 = 100_300;
const CHAT: i64 = 34;
const CHANNEL: i64 = 71;
const ORDINARY: PeerId = PeerId(-CHAT);
const SUPER: PeerId = PeerId(-1_000_000_000_000 - CHANNEL);
type Reply = (u32, Result<Vec<u8>, RpcFailure>);

fn person(id: i64, hash: i64) -> e::User {
    let e::User::User(mut person) = user(id, false) else {
        unreachable!()
    };
    person.access_hash = Some(hash);
    person.first_name = Some("Личное Имя".into());
    person.into()
}

fn chat(members: i32) -> t::Chat {
    t::Chat {
        creator: false,
        left: false,
        deactivated: false,
        call_active: false,
        call_not_empty: false,
        noforwards: false,
        id: CHAT,
        title: "Синтетический поход".into(),
        photo: e::ChatPhoto::Empty,
        participants_count: members,
        date: 20,
        version: 1,
        migrated_to: None,
        admin_rights: None,
        default_banned_rights: None,
    }
}

fn channel(members: Option<i32>) -> t::Channel {
    // Without optional fields, like `user` in the common fixtures.
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&CHANNEL.to_le_bytes());
    bare.extend_from_slice(&"Синтетический поход".to_owned().to_bytes());
    bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
    bare.extend_from_slice(&20i32.to_le_bytes());
    let mut channel = t::Channel::from_bytes(&bare).unwrap();
    channel.access_hash = Some(710);
    channel.megagroup = true;
    channel.participants_count = members;
    channel
}

fn denied(rights: impl FnOnce(&mut t::ChatBannedRights)) -> Option<e::ChatBannedRights> {
    let mut limits = t::ChatBannedRights::from_bytes(&[0; 8]).unwrap();
    rights(&mut limits);
    Some(limits.into())
}

fn peer_of(group: PeerId) -> e::Peer {
    if group == ORDINARY {
        t::PeerChat { chat_id: CHAT }.into()
    } else {
        let channel_id = CHANNEL;
        t::PeerChannel { channel_id }.into()
    }
}

/// Telegram's own message about people who have joined.
fn joined(group: PeerId, users: &[i64], pts: i32) -> e::Update {
    let message = t::MessageService {
        out: true,
        mentioned: false,
        media_unread: false,
        reactions_are_possible: false,
        silent: false,
        post: false,
        legacy: false,
        id: 70,
        from_id: Some(t::PeerUser { user_id: OWNER }.into()),
        peer_id: peer_of(group),
        saved_peer_id: None,
        reply_to: None,
        date: 20,
        action: t::MessageActionChatAddUser {
            users: users.to_vec(),
        }
        .into(),
        reactions: None,
        ttl_period: None,
    };
    let (message, pts_count) = (message.into(), 1);
    if group == ORDINARY {
        t::UpdateNewMessage {
            message,
            pts,
            pts_count,
        }
        .into()
    } else {
        t::UpdateNewChannelMessage {
            message,
            pts,
            pts_count,
        }
        .into()
    }
}

/// The parts of the usual answer, for tests to spoil.
struct Answer {
    method: u32,
    updates: Vec<e::Update>,
    chats: Vec<e::Chat>,
    missing: Vec<e::MissingInvitee>,
}

fn ordinary(people: &[i64], members: i32) -> Answer {
    Answer {
        method: ADD,
        updates: vec![joined(ORDINARY, people, 11)],
        chats: vec![chat(members).into()],
        missing: Vec::new(),
    }
}

fn supergroup(people: &[i64]) -> Answer {
    Answer {
        method: INVITE,
        updates: vec![joined(SUPER, people, 41)],
        chats: vec![channel(None).into()],
        missing: Vec::new(),
    }
}

fn missed(user_id: i64, premium: bool) -> e::MissingInvitee {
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
        let method = self.method;
        let answer = e::messages::InvitedUsers::Users(self.build());
        (method, Ok(answer.to_bytes()))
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

fn invite(group: PeerId, people: &[i64], ticket: &Arc<()>) -> Command {
    Command::InviteToGroup {
        request: REQUEST,
        scope: scope(),
        group,
        people: people.iter().copied().map(PeerId).collect(),
        history: false,
        ticket: Arc::downgrade(ticket),
    }
}

fn row(peer: PeerId, group: &e::Chat) -> crate::Dialog {
    crate::Dialog {
        peer,
        title: "Синтетический поход".into(),
        preview: String::new(),
        top_message: MessageId(1),
        read_inbox_max_id: MessageId(1),
        unread: 0,
        head: Default::default(),
        unread_mark: None,
        pinned: false,
        mute: crate::dialog_mute::DialogMute::Unknown,
        archived: false,
        group: Some(Arc::new(GroupInfo::project(group))),
    }
}

/// Both groups come from loaded pages, and one person only from the contacts.
async fn live_with<'a>(
    a: &'a Account,
    rpc: Script,
    ordinary: t::Chat,
    supergroup: t::Channel,
) -> Connected<'a> {
    let contacts = Cell::new(true);
    let mut c = authorized_fixture(
        a,
        Box::new(move |bytes| {
            if !contacts.replace(false) {
                return rpc(bytes);
            }
            let list: e::contacts::Contacts = t::contacts::Contacts {
                contacts: [NEAR, LISTED]
                    .map(|user_id| {
                        let mutual = true;
                        t::Contact { user_id, mutual }.into()
                    })
                    .into(),
                saved_count: 2,
                users: vec![person(NEAR, NEAR + 7), person(LISTED, LISTED + 7)],
            }
            .into();
            Ok(list.to_bytes())
        }),
    )
    .await;
    let groups = [e::Chat::from(ordinary), e::Chat::from(supergroup)];
    chats::cache(&c.wire, &[], &groups).await.unwrap();
    let rows = [row(ORDINARY, &groups[0]), row(SUPER, &groups[1])];
    assert!(c.groups.watch(&rows).is_none());
    c.command(Command::Contacts { request: 1 }).await.unwrap();
    c
}

async fn live<'a>(a: &'a Account, rx: &mut mpsc::Receiver<Event>, rpc: Script) -> Connected<'a> {
    let c = live_with(a, rpc, chat(3), channel(Some(40))).await;
    assert!(matches!(rx.try_recv(), Ok(Event::Contacts { .. })));
    c
}

fn outcome(rx: &mut mpsc::Receiver<Event>) -> GroupInvitation {
    let Ok(Event::GroupInvitation { request, outcome }) = rx.try_recv() else {
        panic!("expected the outcome of one request");
    };
    assert_eq!(request, REQUEST);
    assert!(rx.try_recv().is_err());
    outcome
}

fn answered(rx: &mut mpsc::Receiver<Event>) -> Vec<(i64, Invited)> {
    match outcome(rx) {
        GroupInvitation::Answered(people) => people.iter().map(|(p, i)| (p.0, *i)).collect(),
        other => panic!("{other:?}"),
    }
}

fn members(rx: &mut mpsc::Receiver<Event>, group: PeerId) -> Option<u32> {
    let Ok(Event::Groups(changes)) = rx.try_recv() else {
        panic!("expected the new number of members");
    };
    let [(peer, info)] = &changes[..] else {
        panic!("another group has changed")
    };
    assert_eq!(*peer, group);
    let GroupInfo::Active(details) = info.as_ref() else {
        panic!("not an active group")
    };
    details.members
}

/// What the run loop reports for an error of this command.
fn reported(error: Failure) -> GroupInvitation {
    let ticket = Arc::new(());
    let command = invite(ORDINARY, &[NEAR], &ticket);
    let event = command.failure_scope().failed(error);
    let Event::GroupInvitation {
        request: REQUEST,
        outcome,
    } = event
    else {
        panic!("another event");
    };
    outcome
}

const ADDED: Invited = Invited::Added;
const UNREACHABLE: Invited = Invited::Missed(InviteRefusal::Unreachable);

#[tokio::test]
async fn an_ordinary_group_gets_one_exact_request_for_one_person() {
    for history in [true, false] {
        let vault = Arc::new(TestVault::default());
        let (a, mut rx) = account(vault.clone());
        let sent = Rc::new(Cell::new(0));
        let trace = sent.clone();
        let rpc = Box::new(move |bytes: Vec<u8>| {
            trace.set(trace.get() + 1);
            let request = f::messages::AddChatUser::from_boxed_bytes(&bytes).unwrap();
            assert_eq!(request.chat_id, CHAT);
            let e::InputUser::User(person) = request.user_id else {
                panic!("an unusable reference")
            };
            assert_eq!((person.user_id, person.access_hash), (LISTED, LISTED + 7));
            // Only the ticked box shows earlier messages, as many as MawGram.
            assert_eq!(request.fwd_limit, if history { 100 } else { 0 });
            ordinary(&[LISTED], 4).reply().1
        });
        let mut c = live(&a, &mut rx, rpc).await;
        let ticket = Arc::new(());
        let mut command = invite(ORDINARY, &[LISTED], &ticket);
        if let Command::InviteToGroup { history: shown, .. } = &mut command {
            *shown = history;
        }
        c.command(command).await.unwrap();
        assert_eq!(sent.get(), 1);
        assert_eq!(members(&mut rx, ORDINARY), Some(4));
        assert_eq!(answered(&mut rx), [(LISTED, ADDED)]);
        // A name which has only passed through does not reach the disk.
        c.dirty = true;
        c.flush().await.unwrap();
        for record in vault.records.lock().unwrap().values() {
            assert!(!String::from_utf8_lossy(record).contains("Личное"));
        }
    }
}

#[tokio::test]
async fn a_supergroup_gets_the_whole_portion_and_an_answer_for_everyone() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let rpc = Box::new(move |bytes: Vec<u8>| {
        let request = f::channels::InviteToChannel::from_boxed_bytes(&bytes).unwrap();
        let e::InputChannel::Channel(group) = request.channel else {
            panic!("an unusable reference")
        };
        assert_eq!((group.channel_id, group.access_hash), (CHANNEL, 710));
        let people = request.users.iter().map(|user| match user {
            e::InputUser::User(user) => (user.user_id, user.access_hash),
            _ => panic!("an unusable reference"),
        });
        // Neither the stranger nor the owner of this account is sent.
        assert_eq!(
            people.collect::<Vec<_>>(),
            [(LISTED, LISTED + 7), (NEAR, 0)]
        );
        // The stranger and an unasked person do not appear anywhere.
        let mut answer = supergroup(&[LISTED, 777]);
        answer.missing = vec![missed(777, false), missed(900, true)];
        answer.reply().1
    });
    let mut c = live(&a, &mut rx, rpc).await;
    let ticket = Arc::new(());
    let command = invite(SUPER, &[900, LISTED, OWNER, NEAR], &ticket);
    c.command(command).await.unwrap();
    // The answer has no total, so the one named person joins the last one.
    assert_eq!(members(&mut rx, SUPER), Some(41));
    assert_eq!(
        answered(&mut rx),
        [
            (900, UNREACHABLE),
            (LISTED, ADDED),
            (OWNER, UNREACHABLE),
            (NEAR, Invited::Unmentioned)
        ]
    );
}

#[tokio::test]
async fn the_reasons_for_missing_people_are_passed_on() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut odd = supergroup(&[LISTED, NEAR]);
    odd.missing = vec![
        missed(NEAR, false),
        missed(LISTED, true),
        missed(NEAR, true),
    ];
    let mut c = live(&a, &mut rx, scripted(vec![odd.reply()])).await;
    let ticket = Arc::new(());
    c.command(invite(SUPER, &[LISTED, NEAR], &ticket))
        .await
        .unwrap();
    // A person listed as missing is not a new member, whatever else is said.
    assert_eq!(
        answered(&mut rx),
        [
            (LISTED, Invited::Missed(InviteRefusal::Premium)),
            (NEAR, Invited::Missed(InviteRefusal::Privacy))
        ]
    );
}

#[tokio::test]
async fn an_incomplete_or_oversized_order_never_leaves() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = live(&a, &mut rx, scripted(vec![])).await;
    let ticket = Arc::new(());
    let many = |count: usize| (1000..1000 + count as i64).collect::<Vec<_>>();
    let mut history = invite(SUPER, &[NEAR], &ticket);
    if let Command::InviteToGroup { history, .. } = &mut history {
        *history = true;
    }
    let mut zero = invite(ORDINARY, &[NEAR], &ticket);
    if let Command::InviteToGroup { request, .. } = &mut zero {
        *request = 0;
    }
    for command in [
        invite(ORDINARY, &[], &ticket),
        invite(ORDINARY, &[NEAR, LISTED], &ticket),
        invite(ORDINARY, &[0], &ticket),
        invite(ORDINARY, &[-CHAT], &ticket),
        invite(SUPER, &[], &ticket),
        invite(SUPER, &[NEAR, NEAR], &ticket),
        invite(SUPER, &many(101), &ticket),
        invite(PeerId(NEAR), &[LISTED], &ticket),
        invite(PeerId(0), &[LISTED], &ticket),
        history,
        zero,
    ] {
        assert_eq!(command.validate(), Err(Failure::Input));
        assert_eq!(c.command(command).await, Err(Failure::Input));
    }
    assert_eq!(invite(SUPER, &many(100), &ticket).validate(), Ok(()));
    assert!(rx.try_recv().is_err());
}

#[test]
fn only_known_rights_allow_adding_people() {
    use GroupAction::{BanUsers, InviteUsers, SendPolls};
    use GroupKind::{Broadcast, Community, Forum, Gigagroup, Group, Supergroup};
    use GroupRole::{Admin, Member, Owner};
    let limits = |action| {
        Some(Limits {
            actions: Box::new([action]),
            until_date: 0,
        })
    };
    let group = |kind, role| GroupDetails {
        kind,
        members: None,
        role,
        protected: false,
        admin: Box::new([]),
        personal: None,
        defaults: None,
        community: false,
    };
    let portion = |details: &GroupDetails| invite_portion(&GroupInfo::Active(details.clone()));
    for (kind, expected) in [
        (Group, Some(1)),
        (Supergroup, Some(100)),
        (Forum, Some(100)),
        (Gigagroup, None),
        (Broadcast, None),
        (Community, None),
    ] {
        for role in [Owner, Admin, Member] {
            assert_eq!(portion(&group(kind, Some(role))), expected);
        }
        // An unknown role allows nothing.
        assert_eq!(portion(&group(kind, None)), None);
    }
    for (role, allowed) in [(Owner, true), (Admin, false), (Member, false)] {
        let mut closed = group(Supergroup, Some(role));
        closed.admin = Box::new([BanUsers]);
        closed.defaults = limits(InviteUsers);
        assert_eq!(portion(&closed).is_some(), allowed);
        closed.defaults = limits(SendPolls);
        assert!(portion(&closed).is_some());
        closed.personal = limits(InviteUsers);
        assert_eq!(portion(&closed).is_some(), allowed);
    }
    let mut own = group(Supergroup, Some(Admin));
    own.admin = Box::new([InviteUsers]);
    own.defaults = limits(InviteUsers);
    assert!(portion(&own).is_some());
    for closed in [
        GroupInfo::Partial,
        GroupInfo::Unavailable,
        GroupInfo::Inactive,
        GroupInfo::Migrated,
        GroupInfo::Left,
    ] {
        assert_eq!(invite_portion(&closed), None);
    }
}

#[tokio::test]
async fn rights_lost_in_the_queue_stop_the_request() {
    let closed = |spoil: &dyn Fn(&mut t::Chat)| {
        let mut chat = chat(3);
        spoil(&mut chat);
        chat
    };
    for next in [
        closed(&|c| c.left = true),
        closed(&|c| c.deactivated = true),
        closed(&|c| c.default_banned_rights = denied(|r| r.invite_users = true)),
        closed(&|c| {
            let channel_id = CHANNEL;
            let access_hash = 710;
            let channel = t::InputChannel {
                channel_id,
                access_hash,
            };
            c.migrated_to = Some(channel.into())
        }),
    ] {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, &mut rx, scripted(vec![])).await;
        let mut change = ordinary(&[], 3);
        change.updates = vec![t::UpdateChat { chat_id: CHAT }.into()];
        change.chats = vec![next.into()];
        c.process(change.socket()).await.unwrap();
        assert!(matches!(rx.try_recv(), Ok(Event::Groups(_))));
        let ticket = Arc::new(());
        let command = invite(ORDINARY, &[NEAR], &ticket);
        c.command(command).await.unwrap();
        assert!(matches!(
            outcome(&mut rx),
            GroupInvitation::Declined(InviteRefusal::GroupChanged)
        ));
    }
    // Nothing is known about a group that no page has brought.
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = live(&a, &mut rx, scripted(vec![])).await;
    let ticket = Arc::new(());
    let command = invite(PeerId(-35), &[NEAR], &ticket);
    c.command(command).await.unwrap();
    assert!(matches!(
        outcome(&mut rx),
        GroupInvitation::Declined(InviteRefusal::GroupChanged)
    ));
}

#[tokio::test]
async fn nobody_reachable_means_no_request() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = live(&a, &mut rx, scripted(vec![])).await;
    let ticket = Arc::new(());
    for group in [ORDINARY, SUPER] {
        for stranger in [900, OWNER] {
            let command = invite(group, &[stranger], &ticket);
            c.command(command).await.unwrap();
            assert_eq!(answered(&mut rx), [(stranger, UNREACHABLE)]);
        }
    }
}

#[test]
fn only_these_requests_learn_the_reason_of_a_refusal() {
    use InviteRefusal::*;
    let error = |code, name: &str| {
        InvocationError::Rpc(RpcError {
            code,
            name: name.into(),
            value: None,
            caused_by: None,
        })
    };
    let refusal = crate::group_invite::refusal;
    for (name, reason, personal) in [
        ("USER_PRIVACY_RESTRICTED", Privacy, true),
        ("USER_NOT_MUTUAL_CONTACT", NotMutual, true),
        ("USER_ALREADY_PARTICIPANT", AlreadyMember, true),
        ("USER_KICKED", Removed, true),
        ("YOU_BLOCKED_USER", Blocked, true),
        ("USER_CHANNELS_TOO_MUCH", TooManyChats, true),
        ("INPUT_USER_DEACTIVATED", DeletedAccount, true),
        ("USER_ID_INVALID", Unreachable, true),
        ("PEER_FLOOD", Limited, false),
        ("CHAT_ADMIN_REQUIRED", NoRight, false),
        ("CHAT_WRITE_FORBIDDEN", NoRight, false),
        ("USERS_TOO_MUCH", GroupFull, false),
        ("CHANNEL_PRIVATE", GroupChanged, false),
    ] {
        for method in [ADD, INVITE] {
            assert_eq!(refusal(method, &error(400, name)), Some(reason), "{name}");
        }
        assert_eq!(reason.personal(), personal, "{name}");
        // Recovery of a channel depends on the general error.
        let other = f::updates::GetChannelDifference::CONSTRUCTOR_ID;
        assert_eq!(refusal(other, &error(400, name)), None);
    }
    for error in [
        error(400, "SOMETHING_NEW"),
        error(420, "FLOOD_WAIT"),
        InvocationError::InvalidDc,
    ] {
        assert_eq!(refusal(ADD, &error), None);
    }
    assert!(Failure::from(RpcFailure::Invite(Privacy)) == Failure::Denied);
}

#[tokio::test]
async fn a_refusal_about_one_person_is_told_apart_from_one_about_the_request() {
    let refused = |method, reason| scripted(vec![(method, Err(RpcFailure::Invite(reason)))]);
    let ticket = Arc::new(());
    for group in [ORDINARY, SUPER] {
        let method = if group == ORDINARY { ADD } else { INVITE };
        let reason = InviteRefusal::AlreadyMember;
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, &mut rx, refused(method, reason)).await;
        c.command(invite(group, &[NEAR], &ticket)).await.unwrap();
        assert_eq!(answered(&mut rx), [(NEAR, Invited::Missed(reason))]);

        let reason = InviteRefusal::Limited;
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, &mut rx, refused(method, reason)).await;
        c.command(invite(group, &[NEAR], &ticket)).await.unwrap();
        assert!(matches!(outcome(&mut rx), GroupInvitation::Declined(r) if r == reason));
    }
    // Telegram does not say which of several people it means.
    let reason = InviteRefusal::Removed;
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = live(&a, &mut rx, refused(INVITE, reason)).await;
    c.command(invite(SUPER, &[NEAR, LISTED], &ticket))
        .await
        .unwrap();
    assert!(matches!(outcome(&mut rx), GroupInvitation::Declined(r) if r == reason));
}

#[tokio::test]
async fn only_a_definite_refusal_says_that_nobody_was_added() {
    for (error, expected) in [
        (Failure::Denied, Failure::Denied),
        (Failure::FloodWait(30), Failure::FloodWait(30)),
        (Failure::Revoked, Failure::Revoked),
        (Failure::Timeout, Failure::Timeout),
        (Failure::Offline, Failure::Timeout),
        (Failure::Proxy, Failure::Timeout),
        (Failure::Server, Failure::Unconfirmed),
        (Failure::Protocol, Failure::Unconfirmed),
    ] {
        for group in [ORDINARY, SUPER] {
            let method = if group == ORDINARY { ADD } else { INVITE };
            let (a, mut rx) = account(Arc::new(TestVault::default()));
            let script = scripted(vec![(method, Err(RpcFailure::Other(error)))]);
            let mut c = live(&a, &mut rx, script).await;
            let ticket = Arc::new(());
            let result = c.command(invite(group, &[NEAR], &ticket)).await;
            assert_eq!(result, Err(expected), "{error:?}");
            match (reported(expected), expected) {
                (GroupInvitation::Unknown, Failure::Timeout | Failure::Unconfirmed) => (),
                (GroupInvitation::Refused(shown), _) => assert_eq!(shown, error),
                (other, _) => panic!("{error:?}: {other:?}"),
            }
            if error == Failure::FloodWait(30) {
                // The next person of a series stays here until the deadline.
                assert!(matches!(
                    c.command(invite(group, &[LISTED], &ticket)).await,
                    Err(Failure::FloodWait(1..=30))
                ));
            }
            assert!(rx.try_recv().is_err());
        }
    }
}

#[tokio::test]
async fn an_answer_without_the_people_confirms_nobody() {
    let odd = |spoil: &dyn Fn(&mut Answer)| {
        let mut odd = ordinary(&[NEAR], 3);
        spoil(&mut odd);
        odd
    };
    for answer in [
        odd(&|a| a.updates.clear()),
        odd(&|a| a.updates = vec![joined(ORDINARY, &[LISTED], 11)]),
        // Another chat's message says nothing about this one.
        odd(&|a| a.updates = vec![joined(SUPER, &[NEAR], 11)]),
    ] {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, &mut rx, scripted(vec![answer.reply()])).await;
        let ticket = Arc::new(());
        c.command(invite(ORDINARY, &[NEAR], &ticket)).await.unwrap();
        assert_eq!(answered(&mut rx), [(NEAR, Invited::Unmentioned)]);
    }
    let flood = odd(&|a| a.updates.extend((0..1000).map(|_| e::Update::Config)));
    let people = odd(&|a| a.missing = vec![missed(NEAR, false); 1001]);
    for body in [
        flood.reply().1,
        people.reply().1,
        Ok(vec![]),
        Ok(vec![1, 2, 3, 4]),
    ] {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, &mut rx, scripted(vec![(ADD, body)])).await;
        let ticket = Arc::new(());
        let result = c.command(invite(ORDINARY, &[NEAR], &ticket)).await;
        assert_eq!(result, Err(Failure::Unconfirmed));
        assert_eq!(c.boxes.session_state().pts, 10);
        assert!(rx.try_recv().is_err());
    }
}

#[tokio::test]
async fn a_revoked_ticket_or_another_account_stops_the_request() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = live(&a, &mut rx, scripted(vec![])).await;
    for group in [ORDINARY, SUPER] {
        let ticket = Arc::new(());
        let mut foreign = invite(group, &[NEAR], &ticket);
        if let Command::InviteToGroup { scope, .. } = &mut foreign {
            scope.account = AccountId(3);
        }
        assert_eq!(c.command(foreign).await, Err(Failure::Stale));
        // The press was valid, but it was stopped before the last check.
        let order = invite(group, &[NEAR], &ticket);
        let (result, ()) = tokio::join!(c.command(order), async { drop(ticket) });
        assert_eq!(result, Err(Failure::Stale));
    }
    c.process(Input::Stale(crate::FailureScope::GroupInvitation(REQUEST)))
        .await
        .unwrap();
    assert!(matches!(
        outcome(&mut rx),
        GroupInvitation::Refused(Failure::Stale)
    ));
}

#[tokio::test]
async fn the_handle_refuses_an_order_of_another_generation() {
    let (a, events) = account(Arc::new(TestVault::default()));
    let (client, mut commands) = cancel::handle(&a, events);
    let ticket = Arc::new(());
    let order = invite(ORDINARY, &[NEAR], &ticket);
    assert_eq!(client.submit(client.scope(), order), Err(Failure::Stale));
    assert!(commands.try_recv().is_err());
    let mut order = invite(ORDINARY, &[NEAR], &ticket);
    if let Command::InviteToGroup { scope, .. } = &mut order {
        *scope = client.scope();
    }
    client.submit(client.scope(), order).unwrap();
    assert!(commands.try_recv().is_ok());
}

#[tokio::test]
async fn the_socket_copy_is_counted_once_before_and_after_the_answer() {
    let line = |rx: &mut mpsc::Receiver<Event>| matches!(rx.try_recv(), Ok(Event::Message(m)) if matches!(m.extra.kind, crate::Kind::Service(_)));
    let channel_pts = |c: &Connected<'_>| {
        let state = c.boxes.session_state();
        let found = state.channels.iter().find(|box_| box_.id == CHANNEL);
        (state.pts, found.map(|found| found.pts))
    };
    for (group, first) in [
        (ORDINARY, true),
        (ORDINARY, false),
        (SUPER, true),
        (SUPER, false),
    ] {
        let answer = || {
            if group == ORDINARY {
                ordinary(&[NEAR], 4)
            } else {
                supergroup(&[NEAR])
            }
        };
        let (before, after) = if group == ORDINARY {
            ((10, None), (11, None))
        } else {
            ((10, None), (10, Some(41)))
        };
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, &mut rx, scripted(vec![answer().reply()])).await;
        let ticket = Arc::new(());
        if first {
            c.process(answer().socket()).await.unwrap();
            assert_eq!(channel_pts(&c), after);
            // The service line of the group, and nothing else.
            assert!(line(&mut rx) && rx.try_recv().is_err());
        }
        c.command(invite(group, &[NEAR], &ticket)).await.unwrap();
        // The answer alone never moves the counters.
        assert_eq!(channel_pts(&c), if first { after } else { before });
        let count = if group == ORDINARY { 4 } else { 41 };
        assert_eq!(members(&mut rx, group), Some(count));
        assert_eq!(answered(&mut rx), [(NEAR, ADDED)]);
        for _ in 0..2 {
            c.process(answer().socket()).await.unwrap();
        }
        assert_eq!(channel_pts(&c), after);
        assert!(first || line(&mut rx));
        // Neither a second count nor a repeated person or line.
        assert!(rx.try_recv().is_err());
    }
}

#[tokio::test]
async fn a_change_without_a_number_keeps_the_last_one() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = live(&a, &mut rx, scripted(vec![])).await;
    let channel_id = CHANNEL;
    let change = |next: t::Channel| {
        let mut change = supergroup(&[]);
        change.updates = vec![t::UpdateChannel { channel_id }.into()];
        change.chats = vec![next.into()];
        change.socket()
    };
    c.process(change(channel(None))).await.unwrap();
    assert!(rx.try_recv().is_err());
    let mut protected = channel(None);
    protected.noforwards = true;
    c.process(change(protected)).await.unwrap();
    assert_eq!(members(&mut rx, SUPER), Some(40));
    c.process(change(channel(Some(38)))).await.unwrap();
    assert_eq!(members(&mut rx, SUPER), Some(38));
}

/// The complete loop. The first request is running while the rest of the queue
/// waits, among them a message. Stopping lets the message through and nobody
/// else into the group.
#[tokio::test]
async fn stopping_leaves_the_queued_requests_unsent() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault);
    let sent = Rc::new(RefCell::new(Vec::new()));
    let trace = sent.clone();
    let ticket = Rc::new(RefCell::new(Some(Arc::new(()))));
    let stop = ticket.clone();
    let rpc = Box::new(move |bytes: Vec<u8>| {
        let method = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        trace.borrow_mut().push(method);
        match method {
            // The person presses «Остановить» while the first answer travels.
            ADD => {
                stop.borrow_mut().take();
                ordinary(&[NEAR], 4).reply().1
            }
            f::messages::SetTyping::CONSTRUCTOR_ID => Ok(true.to_bytes()),
            other => panic!("unexpected RPC {other:#x}"),
        }
    });
    let mut c = live(&a, &mut events, rpc).await;
    let permission = ticket.borrow().clone().unwrap();
    let queue = [
        invite(ORDINARY, &[NEAR], &permission),
        invite(ORDINARY, &[LISTED], &permission),
        Command::Typing(PeerId(NEAR)),
        invite(ORDINARY, &[LISTED], &permission),
    ];
    drop(permission);
    let results = {
        let mut results = Vec::new();
        for command in queue {
            results.push(c.command(command).await);
        }
        results
    };
    let stale = Err(Failure::Stale);
    assert_eq!(results, [Ok(()), stale, Ok(()), stale]);
    let typing = f::messages::SetTyping::CONSTRUCTOR_ID;
    assert_eq!(*sent.borrow(), [ADD, typing]);
}

/// The whole loop of the worker. Every connection works, but each addition ends
/// with this error. Returns how many additions and connections there were.
async fn failing(
    error: Failure,
    ui: impl AsyncFnOnce(mpsc::Sender<Dispatch>, mpsc::Receiver<Event>),
) -> (u32, u32) {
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
                    f::messages::GetDialogs::CONSTRUCTOR_ID => Ok(page().to_bytes()),
                    ADD => {
                        trace.set(trace.get() + 1);
                        Err(RpcFailure::Other(error))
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
    let ui = async {
        assert!(matches!(
            next(&mut events).await,
            Event::Auth(Auth::Offline)
        ));
        commands.send(dispatch(0, Command::Connect)).await.unwrap();
        while !matches!(next(&mut events).await, Event::Auth(Auth::Authorized)) {}
        let load = Command::Dialogs { archived: false };
        commands.send(dispatch(1, load)).await.unwrap();
        ui(commands, events).await;
    };
    tokio::time::timeout(Duration::from_secs(20), async {
        let (result, ()) = tokio::join!(run, ui);
        result.unwrap();
    })
    .await
    .unwrap();
    (sent.get(), starts.get())
}

fn dispatch(observed: u64, command: Command) -> Dispatch {
    Dispatch {
        observed,
        history_seen: 0,
        command,
    }
}

async fn next(events: &mut mpsc::Receiver<Event>) -> Event {
    loop {
        match events.recv().await.unwrap() {
            Event::Dialogs { .. } | Event::Seen(_) => (),
            event => return event,
        }
    }
}

/// The first connection loses the answer, the second one is restored by itself.
/// The request is not repeated, and a queued one is void.
#[tokio::test]
async fn a_lost_answer_reconnects_without_a_repeat() {
    let ticket = Arc::new(());
    let ui = async |commands: mpsc::Sender<Dispatch>, mut events| {
        for _ in 0..2 {
            let command = invite(ORDINARY, &[NEAR], &ticket);
            commands.send(dispatch(1, command)).await.unwrap();
        }
        assert!(matches!(
            next(&mut events).await,
            Event::Auth(Auth::Offline)
        ));
        assert!(matches!(
            next(&mut events).await,
            Event::GroupInvitation {
                request: REQUEST,
                outcome: GroupInvitation::Unknown
            }
        ));
        assert!(matches!(
            next(&mut events).await,
            Event::GroupInvitation {
                request: REQUEST,
                outcome: GroupInvitation::Refused(Failure::Offline | Failure::Stale)
            }
        ));
        while !matches!(next(&mut events).await, Event::Auth(Auth::Authorized)) {}
        // One more from before the loss, delivered late.
        let command = invite(ORDINARY, &[NEAR], &ticket);
        commands.send(dispatch(1, command)).await.unwrap();
        loop {
            match next(&mut events).await {
                Event::GroupInvitation { outcome, .. } => {
                    assert!(matches!(outcome, GroupInvitation::Refused(Failure::Stale)));
                    break;
                }
                Event::Auth(_) => panic!("the new connection must stay"),
                _ => (),
            }
        }
    };
    assert_eq!(failing(Failure::Offline, ui).await, (1, 2));
}

/// An error of the server itself has come through the connection, which stays
/// for everything else. Only this result is unknown.
#[tokio::test]
async fn a_server_error_leaves_the_result_unknown_and_the_connection_alone() {
    let ticket = Arc::new(());
    let ui = async |commands: mpsc::Sender<Dispatch>, mut events| {
        for _ in 0..2 {
            let command = invite(ORDINARY, &[NEAR], &ticket);
            commands.send(dispatch(1, command)).await.unwrap();
        }
        let mut answers = 0;
        while answers < 2 {
            match next(&mut events).await {
                Event::GroupInvitation { outcome, .. } => {
                    assert!(matches!(outcome, GroupInvitation::Unknown), "{outcome:?}");
                    answers += 1;
                }
                Event::Auth(auth) => panic!("the connection must stay: {auth:?}"),
                _ => (),
            }
        }
    };
    assert_eq!(failing(Failure::Server, ui).await, (2, 1));
}

/// One page of the chat list with the ordinary group.
fn page() -> e::messages::Dialogs {
    let mut message = text(1);
    message.peer_id = peer_of(ORDINARY);
    let mut bare = vec![0; 4];
    bare.extend_from_slice(&peer_of(ORDINARY).to_bytes());
    for value in [1, 1, 1, 0, 0, 0, 0] {
        bare.extend_from_slice(&i32::to_le_bytes(value));
    }
    let settings = t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap();
    bare.extend_from_slice(&e::PeerNotifySettings::Settings(settings).to_bytes());
    t::messages::Dialogs {
        dialogs: vec![t::Dialog::from_bytes(&bare).unwrap().into()],
        messages: vec![message.into()],
        chats: vec![chat(3).into()],
        users: vec![user(OWNER, true), user(NEAR, false)],
    }
    .into()
}

#[test]
fn debug_output_names_nobody() {
    let people = vec![(PeerId(LISTED), ADDED)];
    let shown = [
        format!("{:?}", GroupInvitation::Answered(people)),
        format!("{:?}", GroupInvitation::Declined(InviteRefusal::Limited)),
        format!("{:?}", GroupInvitation::Refused(Failure::Denied)),
        format!("{:?}", GroupInvitation::Unknown),
    ];
    assert_eq!(
        shown,
        [
            "Answered(1)",
            "Declined(Limited)",
            "Refused(Denied)",
            "Unknown"
        ]
    );
}
