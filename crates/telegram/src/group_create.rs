// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit `messages.createChat` for an ordinary group of chosen people
//! (OB-GROUP-CREATE-01), after MawGram 0.7.0 boxes/add_contact_box.cpp.
//!
//! The request has no key that would make a repeat harmless. It is therefore
//! sent once and never again from here. After it has left, only a definite
//! refusal may be called "not created". The group itself, its first message and
//! its people also arrive through the socket, because the sender hands over a
//! copy of every answer with updates. The counters follow that copy alone.
use std::collections::HashSet;
use std::fmt;
use std::sync::Weak;

use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::types::PeerRef;
use grammers_session::updates::MessageBoxes;
use zeroize::Zeroize;

use crate::contacts::References;
use crate::folder_projection::DialogMetadata;
use crate::wire::Wire;
use crate::{Dialog, Failure, GroupInfo, GroupKind, GroupRole, PeerId, chats};

/// MawGram stops at the server's `chat_size_max`, 200 by default, and counts
/// the owner. The server still has the last word.
pub const MAX_GROUP_PEOPLE: usize = 199;
/// The length of MawGram's name field.
pub const MAX_GROUP_TITLE: usize = 128;

/// Creating a chat brings a few service updates and the chosen people.
pub(crate) const MAX_UPDATES: usize = 1000;

/// What became of one request.
pub enum GroupCreation {
    Created(Box<NewGroup>),
    /// These people cannot be addressed by this connection. Nothing was sent.
    Unreachable(Vec<PeerId>),
    /// There is no new group.
    Refused(Failure),
    /// The request left, but there is no usable answer. The group may exist.
    Unknown,
}

/// Intentionally no Debug, like the chat list row inside.
pub struct NewGroup {
    pub dialog: Dialog,
    /// Chosen people whom the server did not add, each once.
    pub missing: Vec<NotAdded>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct NotAdded {
    pub peer: PeerId,
    /// Telegram Premium on this account would be enough to add the person.
    pub premium: bool,
}

// Outcomes only. Neither the name of the group nor its people.
impl fmt::Debug for GroupCreation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Created(group) => write!(f, "Created({} not added)", group.missing.len()),
            Self::Unreachable(people) => write!(f, "Unreachable({})", people.len()),
            Self::Refused(error) => write!(f, "Refused({error:?})"),
            Self::Unknown => f.write_str("Unknown"),
        }
    }
}

impl GroupCreation {
    /// The outcome of a command that ended with an error.
    pub(crate) fn failed(error: Failure) -> Self {
        match error {
            Failure::Timeout | Failure::Unconfirmed => Self::Unknown,
            error => Self::Refused(error),
        }
    }
}

/// The name as it is sent, or `None` if there is nothing to send. An invisible
/// name is no name.
pub fn group_title(typed: &str) -> Option<String> {
    let mut title = cleaned(typed, false);
    if (1..=MAX_GROUP_TITLE).contains(&title.chars().count()) {
        return Some(title);
    }
    title.zeroize();
    None
}

/// Like MawGram, breaks and control characters become spaces and the ends are
/// trimmed. Only a text of several `lines` keeps its line feeds.
pub(crate) fn cleaned(typed: &str, lines: bool) -> String {
    let blank = |ch: char| {
        ch.is_whitespace()
            || matches!(ch, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    let mut text: String = typed
        .chars()
        .filter(|ch| *ch != '\r')
        .map(|ch| match ch {
            '\n' if lines => ch,
            '\u{2028}' | '\u{2029}' => ' ',
            ch if ch.is_control() => ' ',
            ch => ch,
        })
        .collect();
    let result = text.trim_matches(blank).to_owned();
    text.zeroize();
    result
}

/// Only a complete, already cleaned order. Nothing is corrected silently.
pub(crate) fn valid(people: &[PeerId], title: &str) -> bool {
    let mut seen = HashSet::with_capacity(people.len().min(MAX_GROUP_PEOPLE));
    (1..=MAX_GROUP_PEOPLE).contains(&people.len())
        && people.iter().all(|peer| peer.0 > 0 && seen.insert(*peer))
        && title.len() <= MAX_GROUP_TITLE * 4
        && group_title(title).as_deref() == Some(title)
}

struct Request(f::messages::CreateChat);

impl Drop for Request {
    fn drop(&mut self) {
        self.0.title.zeroize();
    }
}

pub(crate) async fn send(
    wire: &Wire,
    contacts: &References,
    people: &[PeerId],
    title: String,
    ticket: &Weak<()>,
    facts: &mut Vec<DialogMetadata>,
) -> Result<GroupCreation, Failure> {
    let mut request = Request(f::messages::CreateChat {
        users: Vec::with_capacity(people.len()),
        title,
        ttl_period: None,
    });
    let owner = wire.session.owner()?.ok_or(Failure::Identity)?;
    let mut unreachable = Vec::new();
    for peer in people {
        match reference(wire, contacts, *peer).await? {
            Some(person) if peer.0 != owner => request.0.users.push(person.into()),
            _ => unreachable.push(*peer),
        }
    }
    if !unreachable.is_empty() {
        return Ok(GroupCreation::Unreachable(unreachable));
    }
    // The checks may take a while. The person can leave or lock meanwhile.
    tokio::task::yield_now().await;
    if ticket.strong_count() == 0 || wire.session.owner()? != Some(owner) {
        return Err(Failure::Stale);
    }
    let answer = match wire.invoke(&request.0).await {
        Ok(answer) => answer,
        Err(error) => return Err(after_sending(error.into())),
    };
    // From here on the group exists or may exist. An odd answer neither proves
    // the opposite nor says anything about the connection.
    accept(wire, owner, people, &request.0.title, answer, facts)
        .map(|group| GroupCreation::Created(Box::new(group)))
        .ok_or(Failure::Unconfirmed)
}

pub(crate) async fn reference(
    wire: &Wire,
    contacts: &References,
    peer: PeerId,
) -> Result<Option<PeerRef>, Failure> {
    match chats::resolve(wire, peer).await {
        Err(Failure::UnknownPeer) => Ok(contacts.get(peer)),
        known => known.map(Some),
    }
}

/// A lost connection or an inner server error does not tell whether the group
/// was created. `Timeout` renews the connection, and with it the chat list.
pub(crate) fn after_sending(error: Failure) -> Failure {
    match error {
        Failure::Protocol => Failure::Unconfirmed,
        Failure::Offline | Failure::Proxy | Failure::Server | Failure::Vault(_) => Failure::Timeout,
        known => known,
    }
}

/// Exactly one ordinary group of this owner and the message about its creation.
fn accept(
    wire: &Wire,
    owner: i64,
    people: &[PeerId],
    title: &str,
    answer: e::messages::InvitedUsers,
    facts: &mut Vec<DialogMetadata>,
) -> Option<NewGroup> {
    let e::messages::InvitedUsers::Users(answer) = answer;
    let (updates, mut chats) = match answer.updates {
        e::Updates::Updates(batch) => (batch.updates, batch.chats),
        e::Updates::Combined(batch) => (batch.updates, batch.chats),
        _ => return None,
    };
    if updates.len() > MAX_UPDATES || answer.missing_invitees.len() > MAX_UPDATES {
        return None;
    }
    let [e::Chat::Chat(chat)] = &mut chats[..] else {
        return None;
    };
    let peer: e::Peer = t::PeerChat { chat_id: chat.id }.into();
    chat.title = match group_title(&chat.title) {
        Some(confirmed) => confirmed,
        None => title.to_owned(),
    };
    let GroupInfo::Active(details) = GroupInfo::project(&chats[0]) else {
        return None;
    };
    if details.kind != GroupKind::Group || details.role != Some(GroupRole::Owner) {
        return None;
    }
    let mut first = updates.into_iter().filter_map(|update| match update {
        e::Update::NewMessage(update) => created(update.message),
        _ => None,
    });
    let (Some(message), None) = (first.next(), first.next()) else {
        return None;
    };
    let author = message.from_id.as_ref().map(chats::peer_id);
    if message.id <= 0
        || message.peer_id != peer
        || !author.map_or(message.out, |author| author == Ok(PeerId(owner)))
    {
        return None;
    }
    // The socket copy brings the people. A row of a group has no use for them.
    // An ordinary group has no update box of its own, so none is passed on.
    Some(NewGroup {
        dialog: row(wire, chats, message, None, &mut MessageBoxes::new(), facts)?,
        missing: missing(people, answer.missing_invitees),
    })
}

/// The chat list row of a chat which this account has just created, with the
/// message about it. `pts` is the position of this message in a channel. The
/// folders and the order of the list go by the `facts`, as for any other row.
pub(crate) fn row(
    wire: &Wire,
    chats: Vec<e::Chat>,
    message: t::MessageService,
    pts: Option<i32>,
    boxes: &mut MessageBoxes,
    facts: &mut Vec<DialogMetadata>,
) -> Option<Dialog> {
    let row = chats::peer_id(&message.peer_id).ok()?;
    let page = t::messages::Dialogs {
        dialogs: vec![
            t::Dialog {
                pinned: false,
                unread_mark: false,
                view_forum_as_messages: false,
                peer: message.peer_id.clone(),
                top_message: message.id,
                read_inbox_max_id: message.id,
                read_outbox_max_id: message.id,
                unread_count: 0,
                unread_mentions_count: 0,
                unread_reactions_count: 0,
                unread_poll_votes_count: 0,
                notify_settings: defaults().into(),
                pts,
                draft: None,
                folder_id: None,
                ttl_period: None,
            }
            .into(),
        ],
        messages: vec![message.into()],
        chats,
        users: Vec::new(),
    };
    let mut rows = chats::project_dialogs(wire, Some(false), true, page, boxes).ok()?;
    let dialog = rows.dialogs.pop().filter(|dialog| dialog.peer == row)?;
    facts.append(&mut rows.metadata);
    Some(dialog)
}

fn created(message: e::Message) -> Option<t::MessageService> {
    match message {
        e::Message::Service(message)
            if matches!(message.action, e::MessageAction::ChatCreate(_)) =>
        {
            Some(message)
        }
        _ => None,
    }
}

/// A new chat follows the common notification settings.
fn defaults() -> t::PeerNotifySettings {
    t::PeerNotifySettings {
        show_previews: None,
        silent: None,
        mute_until: None,
        ios_sound: None,
        android_sound: None,
        other_sound: None,
        stories_muted: None,
        stories_hide_sender: None,
        stories_ios_sound: None,
        stories_android_sound: None,
        stories_other_sound: None,
    }
}

/// In the order of the choice. People nobody has chosen are not mentioned.
pub(crate) fn missing(people: &[PeerId], invitees: Vec<e::MissingInvitee>) -> Vec<NotAdded> {
    people
        .iter()
        .filter_map(|peer| {
            invitees.iter().find_map(|invitee| {
                let e::MissingInvitee::Invitee(invitee) = invitee;
                (invitee.user_id == peer.0).then_some(NotAdded {
                    peer: *peer,
                    premium: invitee.premium_would_allow_invite,
                })
            })
        })
        .collect()
}
