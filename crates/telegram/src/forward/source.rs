// SPDX-License-Identifier: GPL-3.0-or-later
//! Which messages may be forwarded (OB-FORWARD-01). MawGram 005e8da8,
//! `HistoryItem::allowsForward` in history/history_item.cpp and
//! `Media::allowsForward` in data/data_media_types.cpp. Stricter than there for
//! messages with a timer, paid ones and stories. Only rules, no requests.
use std::hash::{BuildHasher, RandomState};
use std::sync::OnceLock;

use grammers_client::tl::{Serializable, enums as e, types as t};

use crate::{Extra, GroupInfo, Kind, MessageId, content};

/// One message as the window has shown it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub id: MessageId,
    /// `Extra::mark`.
    pub mark: u64,
}

/// Why a message or a whole chat may not be forwarded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceBar {
    /// It is gone, or no longer what the person has seen.
    Changed,
    /// Its author or one of the two people does not allow copies.
    Protected,
    /// It disappears by itself. A copy would stay.
    Timer,
    Once,
    Paid,
    Story,
    /// Telegram does not show it to this account.
    Unavailable,
    /// A line which says what has happened, or a call.
    Service,
    /// Nobody here can say what would go out.
    Unknown,
}

/// How a message was when the person confirmed its forward.
#[derive(Clone, Copy)]
pub(crate) enum Known {
    Mark(u64),
    /// A mark says nothing after a restart, but the visible date of an edit
    /// does.
    Edited(Option<i32>),
}

/// A fresh message which may be forwarded.
pub(crate) struct Fresh {
    pub(crate) raw: t::Message,
    pub(crate) extra: Extra,
}

/// None if nobody sees that the message was edited.
fn edited(m: &t::Message) -> Option<i32> {
    m.edit_date.filter(|_| !m.edit_hide)
}

impl Fresh {
    pub(crate) fn new(raw: e::Message, id: MessageId, known: Known) -> Result<Self, SourceBar> {
        let raw = match raw {
            e::Message::Message(raw) => raw,
            e::Message::Service(_) => return Err(SourceBar::Service),
            e::Message::Empty(_) => return Err(SourceBar::Changed),
        };
        let (extra, _) = content::extra(&raw);
        let same = match known {
            Known::Mark(mark) => extra.mark == mark,
            Known::Edited(date) => edited(&raw) == date,
        };
        if let Some(bar) = barred(&raw, &extra) {
            Err(bar)
        } else if raw.id != id.0 || !same {
            Err(SourceBar::Changed)
        } else {
            Ok(Self { raw, extra })
        }
    }

    pub(crate) fn edited(&self) -> Option<i32> {
        edited(&self.raw)
    }

    /// Whether the copy can leave out whose message it is. MawGram offers it for
    /// a rich page only with Premium.
    pub(crate) fn hides(&self) -> bool {
        self.raw.rich_message.is_none()
    }
}

/// Without a wildcard, so that a new kind needs a decision.
fn barred(m: &t::Message, extra: &Extra) -> Option<SourceBar> {
    match extra.kind {
        Kind::Once { .. } => return Some(SourceBar::Once),
        Kind::Paid => return Some(SourceBar::Paid),
        // A live video belongs to a story.
        Kind::Story | Kind::Stream => return Some(SourceBar::Story),
        Kind::Unavailable => return Some(SourceBar::Unavailable),
        Kind::Call(_) | Kind::Service(_) => return Some(SourceBar::Service),
        Kind::Empty | Kind::Unsupported => return Some(SourceBar::Unknown),
        Kind::Text
        | Kind::Photo
        | Kind::Video { .. }
        | Kind::Gif
        | Kind::Voice { .. }
        | Kind::Round { .. }
        | Kind::Audio { .. }
        | Kind::Sticker { .. }
        | Kind::File { .. }
        | Kind::Link { .. }
        | Kind::Location
        | Kind::LiveLocation
        | Kind::Venue { .. }
        | Kind::Contact { .. }
        | Kind::Poll { .. }
        | Kind::Checklist { .. }
        | Kind::Dice { .. }
        | Kind::Game { .. }
        | Kind::Invoice { .. }
        | Kind::Giveaway
        | Kind::GiveawayResults => (),
    }
    if extra.protected {
        Some(SourceBar::Protected)
    } else if m.ttl_period.is_some() {
        Some(SourceBar::Timer)
    } else {
        let paid = m.paid_message_stars.is_some()
            || m.paid_suggested_post_stars
            || m.paid_suggested_post_ton;
        paid.then_some(SourceBar::Paid)
    }
}

/// What the full record of a person says about everything in the private chat.
pub(crate) fn private(info: &t::UserFull, user: &t::User) -> Result<(), SourceBar> {
    if info.noforwards_my_enabled || info.noforwards_peer_enabled {
        Err(SourceBar::Protected)
    } else if info.ttl_period.is_some() {
        Err(SourceBar::Timer)
    } else if user.restricted {
        Err(SourceBar::Unavailable)
    } else {
        Ok(())
    }
}

pub(crate) fn group(info: &GroupInfo) -> Result<(), SourceBar> {
    match info {
        info if info.may_copy() => Ok(()),
        GroupInfo::Active(_) => Err(SourceBar::Protected),
        GroupInfo::Partial => Err(SourceBar::Unknown),
        _ => Err(SourceBar::Unavailable),
    }
}

/// One number for what a row shows of its message, and for the picture or file
/// behind it. A changed message has another number. Views, reactions, votes and
/// a page which has finished loading do not count.
pub(crate) fn mark(m: &t::Message, extra: &Extra) -> u64 {
    // One key for as long as the program runs. After a new connection the rows
    // on the screen still have their numbers, and outside nobody can look for
    // two messages with the same one.
    static KEY: OnceLock<RandomState> = OnceLock::new();
    let file = match &m.media {
        Some(e::MessageMedia::Photo(media)) => media.photo.as_ref().map(e::Photo::id),
        Some(e::MessageMedia::Document(media)) => media.document.as_ref().map(e::Document::id),
        _ => None,
    };
    let kind = match &extra.kind {
        Kind::Link { .. } => &Kind::Link { page: "".into() },
        kind => kind,
    };
    let look = m.entities.as_ref().filter(|list| !list.is_empty());
    let look = look.map(|list| list.to_bytes());
    let shown = (&m.message, look, kind, extra.more, extra.album);
    KEY.get_or_init(RandomState::new)
        .hash_one((shown, file, edited(m)))
}
