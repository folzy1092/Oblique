// SPDX-License-Identifier: GPL-3.0-or-later
//! Which messages may be deleted, and for whom (OB-DELETE-BOTH-01). MawGram
//! 005e8da8, `canDelete` and `canDeleteForEveryone` in history/history_item.cpp
//! and `paidPostType` in boxes/delete_messages_box.cpp. Only rules, no requests.
use grammers_client::tl::{enums as e, types as t};

use crate::{Failure, GroupAction, GroupInfo, GroupKind, GroupRole};

const DAY: i64 = 86_400;

/// What a question about these messages can say. Nothing is deleted yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeletionOffer {
    /// Without those which were gone already.
    pub total: u16,
    /// This is one message of an album. The others stay.
    pub album: bool,
    pub reach: Reach,
}

/// What a confirmed deletion has done, as far as Telegram tells. It never tells
/// whether the other side has really lost its copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deletion {
    pub gone: u16,
    /// Telegram has not deleted these.
    pub left: u16,
    /// The other side was chosen too, but Telegram has not counted all of them.
    /// Some may have been gone here before, and then it still has its copy.
    pub others_unknown: bool,
}

/// Who loses the messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// A private chat or an ordinary group. `others` is the total if every one
    /// of them can also go at the other side. If only one cannot, it is zero,
    /// and all of them only leave the own history.
    Choice {
        others: u16,
        /// It has read them already, and has no copy which could go.
        bot: bool,
    },
    /// A supergroup or a channel, where a deletion is always for everyone.
    Everyone,
    /// Saved Messages, perhaps the only copy.
    Saved,
    /// Deleting a paid post so early would cost its payment. Not offered.
    Unpaid,
    /// At least one of them may not be deleted by this account. Not offered.
    Refused,
}

/// How long Telegram also takes messages away from the others, in seconds.
#[derive(Clone, Copy)]
pub(crate) struct Revocation {
    pub(crate) private: i32,
    pub(crate) group: i32,
    /// In a private chat, also messages of the other person.
    pub(crate) inbox: bool,
}

/// What the chat itself says about its messages.
#[derive(Clone, Copy)]
pub(crate) enum Place {
    Saved,
    Private {
        bot: bool,
        deleted: bool,
    },
    /// An ordinary group.
    Group {
        moderator: bool,
    },
    /// A supergroup or a channel.
    Channel {
        moderator: bool,
        author: bool,
    },
}

/// The only and complete record of this person in an answer.
pub(crate) fn person(id: i64, users: &[e::User]) -> Option<&t::User> {
    let mut found = users.iter().filter_map(|user| match user {
        e::User::User(user) if user.id == id => Some(user),
        _ => None,
    });
    let user = found.next().filter(|user| !user.min)?;
    found.next().is_none().then_some(user)
}

impl Place {
    /// None if the answer does not fully describe this person. A missing flag
    /// must never be read as "not a bot".
    pub(crate) fn private(id: i64, users: &[e::User]) -> Option<Self> {
        person(id, users).map(|user| Self::Private {
            // MawGram treats the support of Telegram as a person.
            bot: user.bot && !user.support,
            deleted: user.deleted,
        })
    }

    pub(crate) fn group(info: &GroupInfo, channel: bool) -> Result<Self, Failure> {
        let details = match info {
            GroupInfo::Active(details) if details.kind != GroupKind::Community => details,
            GroupInfo::Unavailable => return Err(Failure::UnknownPeer),
            // The history of an ordinary group stays in the list. Nobody knows
            // what role the account has had there.
            GroupInfo::Left | GroupInfo::Inactive | GroupInfo::Migrated if !channel => {
                return Ok(Self::Group { moderator: false });
            }
            _ => return Err(Failure::Unsupported),
        };
        let may =
            |action| details.role == Some(GroupRole::Owner) || details.admin.contains(&action);
        let moderator = may(GroupAction::DeleteMessages);
        Ok(if channel {
            let author = may(GroupAction::PostMessages);
            Self::Channel { moderator, author }
        } else {
            Self::Group { moderator }
        })
    }
}

/// All the messages together: one which may not go stops the others as well.
pub(crate) fn offer(
    rows: &[e::Message],
    place: Place,
    limits: Revocation,
    now: i32,
) -> DeletionOffer {
    let others = until(rows, place, limits, now).map_or(0, |_| rows.len() as u16);
    let reach = if !rows.iter().all(|row| may_delete(row, place)) {
        Reach::Refused
    } else if rows.iter().any(|row| unpaid(row, now)) {
        Reach::Unpaid
    } else {
        match place {
            Place::Saved => Reach::Saved,
            Place::Private { bot, .. } => Reach::Choice { others, bot },
            Place::Group { .. } => Reach::Choice { others, bot: false },
            Place::Channel { .. } => Reach::Everyone,
        }
    };
    DeletionOffer {
        total: rows.len() as u16,
        album: matches!(rows, [e::Message::Message(m)] if m.grouped_id.is_some()),
        reach,
    }
}

/// From this second of Telegram on they cannot all go at the other side. None if
/// they cannot now: one request has one choice for all its messages, and for a
/// message which was not offered only the server would decide.
pub(crate) fn until(
    rows: &[e::Message],
    place: Place,
    limits: Revocation,
    now: i32,
) -> Option<i64> {
    let ends = rows.iter().map(|row| revocable(row, place, limits, now));
    ends.collect::<Option<Vec<_>>>()?.into_iter().min()
}

fn may_delete(row: &e::Message, place: Place) -> bool {
    let (id, out, post, service) = match row {
        e::Message::Message(m) => (m.id, m.out, m.post, false),
        // A topic and the way to the supergroup hang on these lines.
        e::Message::Service(m)
            if matches!(
                m.action,
                e::MessageAction::TopicCreate(_) | e::MessageAction::ChatMigrateTo(_)
            ) =>
        {
            return false;
        }
        e::Message::Service(m) => (m.id, m.out, m.post, true),
        e::Message::Empty(_) => return false,
    };
    id != 1
        && match place {
            Place::Channel { moderator, author } => {
                moderator || out && !service && (!post || author)
            }
            _ => true,
        }
}

/// When it ends that this message can also go at the other side, by Telegram's
/// clock. None if it cannot now.
fn revocable(row: &e::Message, place: Place, limits: Revocation, now: i32) -> Option<i64> {
    let (out, date, dice) = match row {
        e::Message::Message(m) => {
            let dice = matches!(m.media, Some(e::MessageMedia::Dice(_)));
            (m.out, m.date, dice)
        }
        e::Message::Service(m) => (m.out, m.date, false),
        e::Message::Empty(_) => return None,
    };
    let (allowed, limit, private) = match place {
        Place::Private { bot, deleted } => {
            let allowed = !bot && !deleted && (out || limits.inbox);
            (allowed, limits.private, true)
        }
        Place::Group { moderator } => (out || moderator, limits.group, false),
        Place::Saved | Place::Channel { .. } => return None,
    };
    // The limit can be the largest number there is, so not in 32 bits.
    let (now, date) = (i64::from(now), i64::from(date));
    let end = date + i64::from(limit);
    // A throw which was not lucky must not be taken back at once.
    let fresh = dice && private && now - date < DAY;
    (allowed && limit > 0 && now < end && !fresh).then_some(end)
}

/// Telegram can set another time than a day. This is the one of MawGram until
/// it has learnt that.
fn unpaid(row: &e::Message, now: i32) -> bool {
    matches!(row, e::Message::Message(m)
        if (m.paid_suggested_post_stars || m.paid_suggested_post_ton)
            && i64::from(now) - i64::from(m.date) <= DAY)
}

#[cfg(test)]
mod tests;
