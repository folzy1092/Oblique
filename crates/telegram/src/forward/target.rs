// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether a chat takes the chosen messages (OB-FORWARD-01). MawGram 005e8da8,
//! `CanSendAnyOf` in data/data_chat_participant_status.cpp, `errorTextForForward`
//! in history/history_item.cpp and `GetErrorForSending` in
//! history/history_item_helpers.cpp. Only rules, no requests. They are a
//! courtesy: the server has the last word.
use grammers_client::tl::{enums as e, types as t};

use super::source::Fresh;
use crate::{GroupAction, GroupDetails, GroupInfo, GroupKind, GroupRole, Kind};

/// Why nothing goes to the chosen chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetBar {
    /// Nobody can write there, or this account is no member.
    Closed,
    /// This account has blocked the person.
    Blocked,
    /// Only accounts with Premium may write to this person.
    Premium,
    /// Nothing here ever pays.
    Paid,
    /// The group or channel does not let this account do that.
    Right(GroupAction),
    /// The person takes neither voice nor video messages.
    Voice,
    /// A channel takes no poll with visible votes and no checklist.
    Channel,
    /// Slow mode: only one message or one album.
    OneByOne,
    /// Slow mode: not for so many seconds.
    Wait(u32),
    /// Without a chosen topic the message would land in the general one. A bot
    /// can have topics too.
    Topics,
    /// Nobody here can say what would happen.
    Unknown,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// Saved Messages take everything.
    Saved,
    Person {
        voice: bool,
    },
    Group {
        barred: Vec<GroupAction>,
        slow: bool,
    },
    Channel,
}

/// Somebody who takes money from others can let this account write for nothing.
fn priced(stars: Option<i64>) -> bool {
    stars.is_some_and(|stars| stars != 0)
}

pub(crate) fn person(
    info: &t::UserFull,
    user: &t::User,
    premium: bool,
) -> Result<Target, TargetBar> {
    if user.deleted || user.restricted {
        Err(TargetBar::Closed)
    } else if info.blocked {
        Err(TargetBar::Blocked)
    } else if info.contact_require_premium && !premium {
        Err(TargetBar::Premium)
    } else if priced(info.send_paid_messages_stars) {
        Err(TargetBar::Paid)
    } else if user.bot_forum_view {
        Err(TargetBar::Topics)
    } else {
        Ok(Target::Person {
            voice: !info.voice_messages_forbidden,
        })
    }
}

impl GroupInfo {
    /// Why this chat surely takes no messages of these kinds, as far as the
    /// chat list knows. Partial information stops nothing here, because the
    /// worker reads everything again.
    #[must_use]
    pub fn refuses<'a>(&self, kinds: impl IntoIterator<Item = &'a Kind>) -> Option<TargetBar> {
        let details = match self {
            Self::Active(details) => details,
            Self::Partial => return None,
            _ => return Some(TargetBar::Closed),
        };
        match withheld(details) {
            Err(bar) => Some(bar),
            Ok(barred) => {
                let missing = kinds.into_iter().map(needed).find(|n| barred.contains(n));
                missing.map(TargetBar::Right)
            }
        }
    }
}

/// What this account may not send there.
fn withheld(details: &GroupDetails) -> Result<Vec<GroupAction>, TargetBar> {
    let owner = details.role == Some(GroupRole::Owner);
    match details.kind {
        GroupKind::Forum => Err(TargetBar::Topics),
        GroupKind::Community => Err(TargetBar::Unknown),
        GroupKind::Broadcast => {
            let post = GroupAction::PostMessages;
            if owner || details.admin.contains(&post) {
                Ok(vec![])
            } else {
                Err(TargetBar::Right(post))
            }
        }
        GroupKind::Group | GroupKind::Supergroup | GroupKind::Gigagroup => {
            if owner || details.role == Some(GroupRole::Admin) {
                return Ok(vec![]);
            }
            let limits = [&details.personal, &details.defaults];
            let actions = limits.into_iter().flatten().flat_map(|l| &l.actions);
            Ok(actions.copied().collect())
        }
    }
}

/// `now` is Telegram's clock. While it is not known, only the server can tell
/// how long the slow mode lasts.
pub(crate) fn room(
    chat: &e::Chat,
    full: &e::ChatFull,
    now: Option<i32>,
) -> Result<Target, TargetBar> {
    // An ordinary group has neither a slow mode nor a price.
    let channel = match (chat, full) {
        (e::Chat::Channel(chat), e::ChatFull::ChannelFull(full)) if chat.id == full.id => {
            Some((chat, full))
        }
        (e::Chat::Chat(chat), e::ChatFull::Full(full)) if chat.id == full.id => None,
        _ => return Err(TargetBar::Unknown),
    };
    let details = match GroupInfo::project(chat) {
        GroupInfo::Active(details) => details,
        GroupInfo::Partial => return Err(TargetBar::Unknown),
        _ => return Err(TargetBar::Closed),
    };
    let barred = withheld(&details)?;
    if details.kind == GroupKind::Broadcast {
        return Ok(Target::Channel);
    }
    if matches!(details.role, Some(GroupRole::Owner | GroupRole::Admin)) {
        return Ok(Target::Group {
            barred,
            slow: false,
        });
    }
    let mut slow = false;
    if let Some((chat, full)) = channel {
        // The full record names the price for this account, if there is one.
        let price = full.send_paid_messages_stars;
        if priced(price.or(chat.send_paid_messages_stars)) {
            return Err(TargetBar::Paid);
        }
        slow = chat.slowmode_enabled;
        let next = full.slowmode_next_send_date.zip(now);
        let left = next.map_or(0, |(next, now)| i64::from(next) - i64::from(now));
        if slow && left > 0 {
            return Err(TargetBar::Wait(left as u32));
        }
    }
    Ok(Target::Group { barred, slow })
}

impl Target {
    pub(crate) fn takes(&self, rows: &[Fresh]) -> Result<(), TargetBar> {
        match self {
            Self::Saved => Ok(()),
            Self::Person { voice } => {
                let spoken =
                    |row: &Fresh| matches!(row.extra.kind, Kind::Voice { .. } | Kind::Round { .. });
                if !voice && rows.iter().any(spoken) {
                    return Err(TargetBar::Voice);
                }
                Ok(())
            }
            Self::Group { barred, slow } => {
                let mut needed = rows.iter().flat_map(|row| {
                    let inline = row.raw.via_bot_id.map(|_| GroupAction::SendInline);
                    [Some(needed(&row.extra.kind)), inline]
                });
                let missing = needed.find_map(|n| n.filter(|n| barred.contains(n)));
                if let Some(action) = missing {
                    return Err(TargetBar::Right(action));
                }
                let album = rows.first().and_then(|row| row.extra.album);
                let one = rows.len() == 1
                    || album.is_some() && rows.iter().all(|row| row.extra.album == album);
                if *slow && !one {
                    return Err(TargetBar::OneByOne);
                }
                Ok(())
            }
            Self::Channel => {
                let shut = |row: &Fresh| match &row.raw.media {
                    Some(e::MessageMedia::Poll(media)) => {
                        let e::Poll::Poll(poll) = &media.poll;
                        poll.public_voters
                    }
                    Some(e::MessageMedia::ToDo(_)) => true,
                    _ => false,
                };
                if rows.iter().any(shut) {
                    return Err(TargetBar::Channel);
                }
                Ok(())
            }
        }
    }
}

/// The right which a group has to give for a message of this kind. `SendMessages`
/// and `SendMedia` are not among them, because MawGram does not read them either.
/// Without a wildcard, so that a new kind needs a decision.
fn needed(kind: &Kind) -> GroupAction {
    match kind {
        Kind::Photo => GroupAction::SendPhotos,
        Kind::Video { .. } => GroupAction::SendVideos,
        Kind::Gif => GroupAction::SendGifs,
        Kind::Voice { .. } => GroupAction::SendVoices,
        Kind::Round { .. } => GroupAction::SendRoundVideos,
        Kind::Audio { .. } => GroupAction::SendAudios,
        Kind::Sticker { .. } => GroupAction::SendStickers,
        Kind::File { .. } => GroupAction::SendDocs,
        Kind::Poll { .. } => GroupAction::SendPolls,
        Kind::Game { .. } => GroupAction::SendGames,
        Kind::Text
        | Kind::Link { .. }
        | Kind::Location
        | Kind::LiveLocation
        | Kind::Venue { .. }
        | Kind::Contact { .. }
        | Kind::Checklist { .. }
        | Kind::Dice { .. }
        | Kind::Invoice { .. }
        | Kind::Giveaway
        | Kind::GiveawayResults
        | Kind::Once { .. }
        | Kind::Stream
        | Kind::Paid
        | Kind::Story
        | Kind::Unavailable
        | Kind::Empty
        | Kind::Unsupported
        | Kind::Call(_)
        | Kind::Service(_) => GroupAction::SendPlain,
    }
}
