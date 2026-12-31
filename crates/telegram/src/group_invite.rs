// SPDX-License-Identifier: GPL-3.0-or-later
//! One request of an explicitly confirmed addition to an existing group
//! (OB-GROUP-INVITE-01), after MawGram 0.7.0 api/api_chat_participants.cpp.
//!
//! An ordinary group takes one person per request, a supergroup a portion of
//! them. The desktop asks for every request separately. Other commands run in
//! between, and a revoked ticket stops everything that has not left yet.
//! Nothing is repeated here. As with a new group, the counters follow only the
//! copy of the answer which comes through the socket.
use std::collections::HashSet;
use std::fmt;
use std::sync::Weak;

use grammers_client::InvocationError;
use grammers_client::tl::{Identifiable, enums as e, functions as f};
use grammers_session::types::{PeerId as Id, PeerInfo, PeerKind, PeerRef};

use crate::contacts::References;
use crate::group_create::{MAX_UPDATES, after_sending, missing, reference};
use crate::wire::{RpcFailure, Wire};
use crate::{Failure, GroupAction, GroupInfo, GroupKind, GroupRole, PeerId, chats};

/// MawGram's kMaxUsersPerInvite.
const SUPERGROUP_PORTION: usize = 100;
/// MawGram's kForwardMessagesOnAdd: earlier messages a new member may see.
pub const SHOWN_MESSAGES: u16 = 100;

/// What became of one request.
pub enum GroupInvitation {
    /// Telegram has answered. Everyone from the request, once, in its order.
    Answered(Vec<(PeerId, Invited)>),
    /// Telegram has added nobody from this request, for a known reason.
    Declined(InviteRefusal),
    /// Nobody was added by this request.
    Refused(Failure),
    /// The request left, but there is no usable answer. All could be added.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invited {
    /// Telegram's own message in the group names this person.
    Added,
    /// Accepted without a word about this person, who may be a member already.
    Unmentioned,
    Missed(InviteRefusal),
}

/// The reasons which MawGram tells apart in ShowAddParticipantsError.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InviteRefusal {
    Privacy,
    /// Telegram Premium on this account would be enough.
    Premium,
    /// Someone who has left can return only as a mutual contact.
    NotMutual,
    AlreadyMember,
    /// Someone an administrator has removed.
    Removed,
    Blocked,
    TooManyChats,
    DeletedAccount,
    /// This connection cannot address the person.
    Unreachable,
    /// This account may not add people for now.
    Limited,
    NoRight,
    GroupFull,
    /// By the latest data the group is closed or takes nobody from this user.
    GroupChanged,
}

impl InviteRefusal {
    /// About one person. The next one may still be added.
    pub fn personal(self) -> bool {
        !matches!(
            self,
            Self::Limited | Self::NoRight | Self::GroupFull | Self::GroupChanged
        )
    }

    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "USER_PRIVACY_RESTRICTED" => Self::Privacy,
            "USER_NOT_MUTUAL_CONTACT" => Self::NotMutual,
            "USER_ALREADY_PARTICIPANT" => Self::AlreadyMember,
            "USER_KICKED" => Self::Removed,
            "YOU_BLOCKED_USER" | "USER_BLOCKED" => Self::Blocked,
            "USER_CHANNELS_TOO_MUCH" => Self::TooManyChats,
            "INPUT_USER_DEACTIVATED" => Self::DeletedAccount,
            "USER_ID_INVALID" => Self::Unreachable,
            "PEER_FLOOD" | "USER_BANNED_IN_CHANNEL" => Self::Limited,
            "CHAT_ADMIN_REQUIRED" | "CHAT_ADMIN_INVITE_REQUIRED" | "CHAT_WRITE_FORBIDDEN" => {
                Self::NoRight
            }
            "USERS_TOO_MUCH" => Self::GroupFull,
            "CHANNEL_PRIVATE" | "CHANNEL_INVALID" | "CHAT_ID_INVALID" => Self::GroupChanged,
            _ => return None,
        })
    }
}

/// The reason for a refusal of these two requests. Other requests keep their
/// general error, because recovery decides by it.
pub(crate) fn refusal(method: u32, error: &InvocationError) -> Option<InviteRefusal> {
    let own = [
        f::messages::AddChatUser::CONSTRUCTOR_ID,
        f::channels::InviteToChannel::CONSTRUCTOR_ID,
    ];
    match error {
        InvocationError::Rpc(error) if own.contains(&method) => InviteRefusal::named(&error.name),
        _ => None,
    }
}

// Outcomes only. Neither the group nor its people.
impl fmt::Debug for GroupInvitation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Answered(people) => write!(f, "Answered({})", people.len()),
            Self::Declined(reason) => write!(f, "Declined({reason:?})"),
            Self::Refused(error) => write!(f, "Refused({error:?})"),
            Self::Unknown => f.write_str("Unknown"),
        }
    }
}

impl GroupInvitation {
    /// The outcome of a command that ended with an error.
    pub(crate) fn failed(error: Failure) -> Self {
        match error {
            Failure::Timeout | Failure::Unconfirmed => Self::Unknown,
            error => Self::Refused(error),
        }
    }
}

/// How many people one request may add to this group. `None` unless the known
/// rights allow it, after MawGram's PeerData::amRestricted. The server still
/// has the last word.
pub fn invite_portion(group: &GroupInfo) -> Option<usize> {
    let GroupInfo::Active(group) = group else {
        return None;
    };
    let portion = match group.kind {
        GroupKind::Group => 1,
        GroupKind::Supergroup | GroupKind::Forum => SUPERGROUP_PORTION,
        GroupKind::Gigagroup | GroupKind::Broadcast | GroupKind::Community => return None,
    };
    let invite = &GroupAction::InviteUsers;
    let allowed = match group.role? {
        GroupRole::Owner => true,
        GroupRole::Admin if group.admin.contains(invite) => true,
        GroupRole::Admin | GroupRole::Member => ![&group.defaults, &group.personal]
            .into_iter()
            .flatten()
            .any(|limits| limits.actions.contains(invite)),
    };
    allowed.then_some(portion)
}

fn ordinary(group: PeerId) -> Option<bool> {
    match Id::from_bot_api_dialog_id(group.0)?.kind() {
        PeerKind::User => None,
        PeerKind::Chat => Some(true),
        PeerKind::Channel => Some(false),
    }
}

/// Only a request in the form in which it will leave.
pub(crate) fn valid(group: PeerId, people: &[PeerId], history: bool) -> bool {
    let mut seen = HashSet::with_capacity(people.len().min(SUPERGROUP_PORTION));
    let limit = match ordinary(group) {
        Some(true) => 1,
        // A supergroup has its own setting for earlier messages.
        Some(false) if !history => SUPERGROUP_PORTION,
        _ => return false,
    };
    (1..=limit).contains(&people.len())
        && people.iter().all(|peer| peer.0 > 0 && seen.insert(*peer))
}

pub(crate) struct Order<'a> {
    pub(crate) group: PeerId,
    pub(crate) people: &'a [PeerId],
    pub(crate) history: bool,
    pub(crate) ticket: &'a Weak<()>,
}

/// What an answer says about the number of members.
#[derive(Default)]
pub(crate) struct Joined {
    pub(crate) total: Option<u32>,
    pub(crate) people: u32,
}

pub(crate) async fn send(
    wire: &Wire,
    contacts: &References,
    known: Option<&GroupInfo>,
    order: Order<'_>,
) -> Result<(GroupInvitation, Joined), Failure> {
    let Order {
        group,
        people,
        history,
        ticket,
    } = order;
    let only = |outcome| Ok((outcome, Joined::default()));
    // The rights may have changed while the command was waiting in the queue.
    let portion = known.and_then(invite_portion);
    if portion.is_none_or(|portion| people.len() > portion) {
        return only(GroupInvitation::Declined(InviteRefusal::GroupChanged));
    }
    let owner = wire.session.owner()?.ok_or(Failure::Identity)?;
    let target = chats::resolve(wire, group).await?;
    let mut reachable = Vec::with_capacity(people.len());
    let mut users = Vec::with_capacity(people.len());
    for &peer in people {
        if let Some(person) = reference(wire, contacts, peer).await?
            && peer.0 != owner
        {
            reachable.push(peer);
            users.push(person.into());
        }
    }
    let unreachable = |peer| (peer, Invited::Missed(InviteRefusal::Unreachable));
    if reachable.is_empty() {
        let people = people.iter().copied().map(unreachable).collect();
        return only(GroupInvitation::Answered(people));
    }
    // The checks may take a while. The person can stop, leave or lock meanwhile.
    tokio::task::yield_now().await;
    if ticket.strong_count() == 0 || wire.session.owner()? != Some(owner) {
        return Err(Failure::Stale);
    }
    let answer = match request(wire, target, users, history).await {
        Ok(answer) => answer,
        Err(RpcFailure::Invite(reason)) if reason.personal() && reachable.len() == 1 => {
            let told = |&peer| match reachable.contains(&peer) {
                true => (peer, Invited::Missed(reason)),
                false => unreachable(peer),
            };
            return only(GroupInvitation::Answered(people.iter().map(told).collect()));
        }
        Err(RpcFailure::Invite(reason)) => return only(GroupInvitation::Declined(reason)),
        // The server has answered, so the connection is fine. Only the result
        // is unknown, and no new connection would tell more about it.
        Err(RpcFailure::Other(Failure::Server)) => return Err(Failure::Unconfirmed),
        Err(error) => return Err(after_sending(error.into())),
    };
    let (told, joined) = read(group, &reachable, answer).ok_or(Failure::Unconfirmed)?;
    let of = |&peer| match told.iter().find(|(person, _)| *person == peer) {
        Some(told) => *told,
        None => unreachable(peer),
    };
    let people = people.iter().map(of).collect();
    Ok((GroupInvitation::Answered(people), joined))
}

async fn request(
    wire: &Wire,
    group: PeerRef,
    mut users: Vec<e::InputUser>,
    history: bool,
) -> Result<e::messages::InvitedUsers, RpcFailure> {
    if group.id.kind() == PeerKind::Channel {
        let channel = group.into();
        return wire
            .invoke(&f::channels::InviteToChannel { channel, users })
            .await;
    }
    wire.invoke(&f::messages::AddChatUser {
        chat_id: group.into(),
        user_id: users.pop().unwrap_or(e::InputUser::Empty),
        fwd_limit: if history { SHOWN_MESSAGES.into() } else { 0 },
    })
    .await
}

/// Only what Telegram itself says about these people. Anyone it passes over in
/// silence is not called a new member. `None` for an answer beyond any measure.
fn read(
    group: PeerId,
    people: &[PeerId],
    answer: e::messages::InvitedUsers,
) -> Option<(Vec<(PeerId, Invited)>, Joined)> {
    let e::messages::InvitedUsers::Users(answer) = answer;
    let (updates, chats) = match answer.updates {
        e::Updates::Updates(batch) => (batch.updates, batch.chats),
        e::Updates::Combined(batch) => (batch.updates, batch.chats),
        e::Updates::UpdateShort(short) => (vec![short.update], Vec::new()),
        _ => (Vec::new(), Vec::new()),
    };
    if updates.len() > MAX_UPDATES || answer.missing_invitees.len() > MAX_UPDATES {
        return None;
    }
    let missed = missing(people, answer.missing_invitees);
    let named: HashSet<i64> = updates
        .into_iter()
        .filter_map(|update| added(update, group))
        .flatten()
        .collect();
    let of = |&peer| {
        let missed = missed.iter().find(|person| person.peer == peer);
        let state = match missed {
            Some(person) if person.premium => Invited::Missed(InviteRefusal::Premium),
            Some(_) => Invited::Missed(InviteRefusal::Privacy),
            None if named.contains(&peer.0) => Invited::Added,
            None => Invited::Unmentioned,
        };
        (peer, state)
    };
    let told: Vec<_> = people.iter().map(of).collect();
    let joined = told.iter().filter(|(_, state)| *state == Invited::Added);
    let joined = u32::try_from(joined.count()).ok()?;
    let total = chats.iter().find_map(|chat| {
        let id = PeerInfo::from(chat).id();
        match GroupInfo::project(chat) {
            GroupInfo::Active(details) if id.bot_api_dialog_id() == Some(group.0) => {
                details.members
            }
            _ => None,
        }
    });
    let people = joined;
    Some((told, Joined { total, people }))
}

/// The people named by a service message about an addition to this group. An
/// anonymous administrator is not its author, so the author does not matter.
fn added(update: e::Update, group: PeerId) -> Option<Vec<i64>> {
    let message = match update {
        e::Update::NewMessage(update) => update.message,
        e::Update::NewChannelMessage(update) => update.message,
        _ => return None,
    };
    let e::Message::Service(message) = message else {
        return None;
    };
    match message.action {
        e::MessageAction::ChatAddUser(action) if chats::peer_id(&message.peer_id) == Ok(group) => {
            Some(action.users)
        }
        _ => None,
    }
}
