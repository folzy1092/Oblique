// SPDX-License-Identifier: GPL-3.0-or-later
//! How a message has come to this program, for a notification (OB-NOTIFY-01).
//! MawGram 005e8da8, history/history_item.cpp (specialNotificationPeer,
//! skipNotification) and api/api_updates.cpp (updateUserStatus).
use crate::{Message, PeerId, chats};
use grammers_client::tl::{enums as e, types as t};

/// A message which has just been delivered and may call the person. An edit, a
/// row of a history and a message of the person themself are no news.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct News {
    /// Sent while this program was not connected, or found missing later.
    pub missed: bool,
    /// Its author wants no sound.
    pub silent: bool,
    /// Who mentions the person here or answers them. That can call even from a
    /// muted group.
    pub mention: Option<PeerId>,
}

/// Belongs to the delivery and not to the message: two copies stay equal.
#[derive(Clone, Default)]
pub struct Delivery(Option<Box<News>>);

impl PartialEq for Delivery {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Delivery {}

impl Delivery {
    pub fn new(news: News) -> Self {
        Self(Some(Box::new(news)))
    }

    /// Once told, a row in memory need not carry it any more.
    pub fn take(&mut self) -> Option<News> {
        self.0.take().map(|news| *news)
    }
}

/// What the raw message says about it. Absent if nobody has just written it.
pub(crate) fn news(raw: &e::Message) -> Option<News> {
    let (silent, mentioned, from, peer) = match raw {
        e::Message::Message(m) => {
            let imported = |e::MessageFwdHeader::Header(f): &e::MessageFwdHeader| f.imported;
            if m.fwd_from.as_ref().is_some_and(imported) {
                return None;
            }
            (m.silent, m.mentioned, &m.from_id, &m.peer_id)
        }
        e::Message::Service(m) => {
            // The person can switch off these lines alone.
            if m.silent && matches!(m.action, e::MessageAction::ContactSignUp) {
                return None;
            }
            (m.silent, m.mentioned, &m.from_id, &m.peer_id)
        }
        e::Message::Empty(_) => return None,
    };
    let group = !matches!(peer, e::Peer::User(_));
    let from = from.as_ref().filter(|_| mentioned && group);
    Some(News {
        missed: false,
        silent,
        mention: from.and_then(|from| chats::peer_id(from).ok()),
    })
}

/// An own message calls only if the server has sent it at a chosen time. It
/// does not mark the notes in the own chat as own ones.
pub(crate) fn calls(message: &Message, owner: i64) -> bool {
    message.extra.scheduled || !message.outgoing && message.peer.0 != owner
}

/// Until when the person is active in another program of this account, or was.
/// Oblique never reports its own activity, so every report is about another.
pub(crate) fn elsewhere<'a>(
    updates: impl Iterator<Item = &'a e::Update>,
    owner: i64,
) -> Option<i32> {
    let own = |update: &'a e::Update| match update {
        e::Update::UserStatus(t::UpdateUserStatus { user_id, status }) if *user_id == owner => {
            match status {
                e::UserStatus::Online(s) => Some(s.expires),
                e::UserStatus::Offline(s) => Some(s.was_online),
                _ => None,
            }
        }
        _ => None,
    };
    updates.filter_map(own).last().filter(|date| *date > 0)
}
