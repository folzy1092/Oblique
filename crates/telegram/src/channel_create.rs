// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit `channels.createChannel` for a private broadcast channel
//! (OB-CHANNEL-CREATE-01), after MawGram 0.7.0 boxes/add_contact_box.cpp.
//!
//! As with a new group, nothing makes a repeat harmless, so the request leaves
//! once, and only a definite refusal may be called "not created". No other
//! request follows: MawGram exports an invite link and asks about a public name
//! here. A channel counts its own updates. They start with the confirmed answer,
//! because the copy that comes through the socket can be lost.
use std::fmt;
use std::sync::Weak;

use grammers_client::InvocationError;
use grammers_client::tl::{Identifiable, enums as e, functions as f, types as t};
use grammers_session::updates::MessageBoxes;
use zeroize::Zeroize;

use crate::folder_projection::DialogMetadata;
use crate::group_create::{MAX_UPDATES, after_sending, cleaned, row};
use crate::wire::{RpcFailure, Wire};
use crate::{Dialog, Failure, GroupInfo, GroupKind, GroupRole, group_title};

/// The length of MawGram's description field.
pub const MAX_CHANNEL_ABOUT: usize = 255;

/// What became of one request.
pub enum ChannelCreation {
    Created(Box<Dialog>),
    /// There is no new channel, for a known reason.
    Declined(ChannelRefusal),
    /// There is no new channel.
    Refused(Failure),
    /// The request left, but there is no usable answer. The channel may exist.
    Unknown,
}

/// The reasons which MawGram tells apart in GroupInfoBox::createChannel, and a
/// description which only the server has found too long.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelRefusal {
    /// This account is in too many groups and channels.
    TooMany,
    /// This account may not create channels for now.
    Restricted,
    Title,
    About,
}

// Outcomes only. Not the name of the channel.
impl fmt::Debug for ChannelCreation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Created(_) => f.write_str("Created"),
            Self::Declined(reason) => write!(f, "Declined({reason:?})"),
            Self::Refused(error) => write!(f, "Refused({error:?})"),
            Self::Unknown => f.write_str("Unknown"),
        }
    }
}

impl ChannelCreation {
    /// The outcome of a command that ended with an error.
    pub(crate) fn failed(error: Failure) -> Self {
        match error {
            Failure::Timeout | Failure::Unconfirmed => Self::Unknown,
            error => Self::Refused(error),
        }
    }
}

/// The reason for a refusal of this one request. Other requests keep their
/// general error, because recovery decides by it. An inner server error is no
/// refusal, whatever it is called.
pub(crate) fn refusal(method: u32, error: &InvocationError) -> Option<ChannelRefusal> {
    let InvocationError::Rpc(error) = error else {
        return None;
    };
    if method != f::channels::CreateChannel::CONSTRUCTOR_ID
        || !matches!(error.code, 400 | 403 | 406)
    {
        return None;
    }
    Some(match error.name.as_str() {
        "CHANNELS_TOO_MUCH" => ChannelRefusal::TooMany,
        "USER_RESTRICTED" => ChannelRefusal::Restricted,
        "NO_CHAT_TITLE" | "CHAT_TITLE_EMPTY" => ChannelRefusal::Title,
        "CHAT_ABOUT_TOO_LONG" => ChannelRefusal::About,
        _ => return None,
    })
}

/// The description as it is sent. It is optional, so it may be empty. Unlike a
/// name, it keeps its lines.
pub fn channel_about(typed: &str) -> String {
    cleaned(typed, true)
}

/// Only cleaned texts. Nothing is corrected silently.
pub(crate) fn valid(title: &str, about: &str) -> bool {
    group_title(title).as_deref() == Some(title)
        && about.chars().count() <= MAX_CHANNEL_ABOUT
        && channel_about(about) == about
}

struct Request(f::channels::CreateChannel);

impl Drop for Request {
    fn drop(&mut self) {
        self.0.title.zeroize();
        self.0.about.zeroize();
    }
}

pub(crate) async fn send(
    wire: &Wire,
    boxes: &mut MessageBoxes,
    title: String,
    about: String,
    ticket: &Weak<()>,
    facts: &mut Vec<DialogMetadata>,
) -> Result<ChannelCreation, Failure> {
    let request = Request(f::channels::CreateChannel {
        broadcast: true,
        megagroup: false,
        for_import: false,
        forum: false,
        title,
        about,
        geo_point: None,
        address: None,
        // As in MawGram, which sets a timer only for a supergroup.
        ttl_period: None,
    });
    if ticket.strong_count() == 0 {
        return Err(Failure::Stale);
    }
    let answer = match wire.invoke(&request.0).await {
        Ok(answer) => answer,
        Err(RpcFailure::Channel(reason)) => return Ok(ChannelCreation::Declined(reason)),
        Err(error) => return Err(after_sending(error.into())),
    };
    // From here on the channel exists or may exist. An odd answer neither proves
    // the opposite nor says anything about the connection.
    accept(wire, boxes, &request.0.title, answer, facts)
        .map(|dialog| ChannelCreation::Created(Box::new(dialog)))
        .ok_or(Failure::Unconfirmed)
}

/// Exactly one channel of this account and the message about its creation.
fn accept(
    wire: &Wire,
    boxes: &mut MessageBoxes,
    title: &str,
    answer: e::Updates,
    facts: &mut Vec<DialogMetadata>,
) -> Option<Dialog> {
    let (updates, mut chats) = match answer {
        e::Updates::Updates(batch) => (batch.updates, batch.chats),
        e::Updates::Combined(batch) => (batch.updates, batch.chats),
        _ => return None,
    };
    if updates.len() > MAX_UPDATES {
        return None;
    }
    let [e::Chat::Channel(channel)] = &mut chats[..] else {
        return None;
    };
    // No later request could name a channel without its key.
    channel.access_hash?;
    channel.title = group_title(&channel.title).unwrap_or_else(|| title.to_owned());
    let GroupInfo::Active(details) = GroupInfo::project(&chats[0]) else {
        return None;
    };
    if details.kind != GroupKind::Broadcast || details.role != Some(GroupRole::Owner) {
        return None;
    }
    // A post has no author of its own, so there is none to compare.
    let mut first = updates.into_iter().filter_map(created);
    let (Some((message, pts)), None) = (first.next(), first.next()) else {
        return None;
    };
    if message.id <= 0 || pts <= 0 {
        return None;
    }
    // A message in any other chat finds no name for its row.
    row(wire, chats, message, Some(pts), boxes, facts)
}

fn created(update: e::Update) -> Option<(t::MessageService, i32)> {
    let e::Update::NewChannelMessage(update) = update else {
        return None;
    };
    match update.message {
        e::Message::Service(message)
            if matches!(message.action, e::MessageAction::ChannelCreate(_)) =>
        {
            Some((message, update.pts))
        }
        _ => None,
    }
}
