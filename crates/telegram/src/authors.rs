// SPDX-License-Identifier: GPL-3.0-or-later
//! Who a history row belongs to and how its bubble ends. MawGram 005e8da8,
//! Element::computeIsAttachToPrevious, Message::hasFromName and
//! Message::countMessageRounding. For drawing only: nothing here can address
//! a request, and a forwarded message's hidden origin is never looked up.
use crate::{Author, Byline, MessageId, PeerId, RowEnd, chats::peer_id};
use grammers_client::tl::{enums as e, types as t};
use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
};

/// Service chats whose rows are forwards of someone else's message.
const REPLIES: i64 = 1_271_266_957;
const VERIFY_CODES: i64 = 489_000;
const LIMIT: usize = 4096;
const NAME: usize = 128;

/// Names from the latest replies of this account.
#[derive(Default)]
pub(crate) struct Names(HashMap<PeerId, Author>);

impl Names {
    pub(crate) fn learn(&mut self, users: &[e::User], chats: &[e::Chat]) {
        if self.0.len() + users.len() + chats.len() > LIMIT {
            self.0.clear();
        }
        for user in users {
            let e::User::User(user) = user else { continue };
            let id = PeerId(user.id);
            // A reduced record can lack the name this account sees.
            if user.min && self.0.contains_key(&id) {
                continue;
            }
            let full = [&user.first_name, &user.last_name]
                .map(|part| part.as_deref().unwrap_or_default().trim());
            let full = match full {
                [first, ""] => first.to_owned(),
                ["", last] => last.to_owned(),
                [first, last] => format!("{first} {last}"),
            };
            let name = if full.is_empty() {
                user.username.clone().unwrap_or_default()
            } else {
                full
            };
            self.add(id, &name, user.color.as_ref());
        }
        for chat in chats {
            let (id, title, color) = match chat {
                e::Chat::Chat(c) => (group(c.id), &c.title, None),
                e::Chat::Forbidden(c) => (group(c.id), &c.title, None),
                e::Chat::Channel(c) => (channel(c.id), &c.title, c.color.as_ref()),
                e::Chat::ChannelForbidden(c) => (channel(c.id), &c.title, None),
                _ => continue,
            };
            if let Ok(id) = id {
                self.add(id, title, color);
            }
        }
    }

    fn add(&mut self, id: PeerId, name: &str, color: Option<&e::PeerColor>) {
        if self.0.len() < LIMIT {
            let color = match color {
                Some(e::PeerColor::Color(c)) => c.color.and_then(|n| u8::try_from(n % 7).ok()),
                _ => None,
            };
            let color = color.unwrap_or_else(|| default_color(id));
            let name = limited(name);
            // Rows share one allocation until the name really changes.
            let known = self.0.get(&id);
            if known.is_none_or(|old| *old.name != *name || old.color != color) {
                let name = name.into();
                self.0.insert(id, Author { name, color });
            }
        }
    }

    fn author(&self, id: PeerId) -> Author {
        self.0.get(&id).cloned().unwrap_or_else(|| Author {
            name: "".into(),
            color: default_color(id),
        })
    }

    /// The server's date and the author of a message that this reply confirms.
    pub(crate) fn sent(
        &mut self,
        reply: &e::Updates,
        peer: PeerId,
        id: MessageId,
        owner: i64,
    ) -> Option<(i32, Byline)> {
        let (updates, users, chats) = match reply {
            // Only users and basic groups answer like this. Both name the
            // sender's own account as the author.
            e::Updates::UpdateShortSentMessage(m) if m.id == id.0 => {
                let own = key(&(false, Some(PeerId(owner)), None::<&str>, 1, None::<&str>));
                let byline = Byline {
                    group: own.max(1),
                    ..Default::default()
                };
                return (m.date > 0).then_some((m.date, byline));
            }
            e::Updates::Updates(u) => (&u.updates, &u.users, &u.chats),
            e::Updates::Combined(u) => (&u.updates, &u.users, &u.chats),
            _ => return None,
        };
        self.learn(users, chats);
        updates.iter().find_map(|update| {
            let raw = match update {
                e::Update::NewMessage(u) => &u.message,
                e::Update::NewChannelMessage(u) => &u.message,
                _ => return None,
            };
            match raw {
                e::Message::Message(m)
                    if m.id == id.0 && m.date > 0 && peer_id(&m.peer_id) == Ok(peer) =>
                {
                    Some((m.date, self.byline(raw, owner)))
                }
                _ => None,
            }
        })
    }

    pub(crate) fn byline(&self, raw: &e::Message, owner: i64) -> Byline {
        let e::Message::Message(m) = raw else {
            return Byline::default();
        };
        let Ok(peer) = peer_id(&m.peer_id) else {
            return Byline::default();
        };
        let direct = peer.0 > 0;
        let from = match &m.from_id {
            Some(id) => peer_id(id).ok(),
            None if direct && m.out => Some(PeerId(owner)),
            // An anonymous administrator or a channel speaks as the chat.
            None => Some(peer),
        };
        let forwarded = m.fwd_from.as_ref().map(|e::MessageFwdHeader::Header(f)| f);
        let foreign =
            forwarded.filter(|f| f.imported || [owner, REPLIES, VERIFY_CODES].contains(&peer.0));
        let (sender, hidden) = match foreign {
            Some(f) if f.saved_from_id.is_some() || f.saved_from_name.is_some() => {
                (f.saved_from_id.as_ref(), f.saved_from_name.as_deref())
            }
            Some(f) => (f.from_id.as_ref(), f.from_name.as_deref()),
            None => (None, None),
        };
        let sender = match foreign {
            Some(_) => sender.and_then(|id| peer_id(id).ok()),
            None => from,
        };
        let own = sender == Some(PeerId(owner)) || foreign.is_some_and(|f| f.saved_out);
        let shown = if foreign.is_some() {
            !own && sender != Some(peer)
        } else {
            !direct && !(m.out && from.is_some_and(|id| id.0 > 0))
        };
        let author = shown.then(|| match (sender, hidden) {
            (Some(id), _) => self.author(id),
            (None, name) => {
                let name = name.unwrap_or_default();
                Author {
                    name: limited(name).into(),
                    color: (key(&name) % 7) as u8,
                }
            }
        });
        // A post without a profile never joins its neighbours, nor does a
        // reply through a guest bot or a message sent as a channel.
        let alone = (m.post && m.from_id.is_none())
            || m.guestchat_via_from.is_some()
            || (foreign.is_none() && !direct && m.out && from.is_some_and(|id| id.0 < 0))
            || (sender.is_none() && hidden.is_none());
        // Anonymous administrators differ only by the title they show.
        let title = (from == Some(peer) && !direct)
            .then_some(m.post_author.as_deref())
            .flatten();
        let group = if alone {
            0
        } else {
            key(&(foreign.is_some(), sender, hidden, topic(m), title)).max(1)
        };
        Byline {
            group,
            author,
            end: end(m),
        }
    }
}

fn key(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn limited(name: &str) -> &str {
    match name.char_indices().nth(NAME) {
        Some((end, _)) => &name[..end],
        None => name,
    }
}

fn group(id: i64) -> Result<PeerId, crate::Failure> {
    peer_id(&t::PeerChat { chat_id: id }.into())
}

fn channel(id: i64) -> Result<PeerId, crate::Failure> {
    peer_id(&t::PeerChannel { channel_id: id }.into())
}

/// Data::DecideColorIndex works on the ID without the chat type.
fn default_color(id: PeerId) -> u8 {
    const CHANNELS: i64 = 1_000_000_000_000;
    let bare = match id.0 {
        id if id >= 0 => id,
        id if id > -CHANNELS => -id,
        id => -id - CHANNELS,
    };
    (bare % 7) as u8
}

fn topic(m: &t::Message) -> i32 {
    match &m.reply_to {
        Some(e::MessageReplyHeader::Header(r)) if r.forum_topic => {
            r.reply_to_top_id.or(r.reply_to_msg_id).unwrap_or(1)
        }
        _ => 1,
    }
}

fn end(m: &t::Message) -> RowEnd {
    if matches!(&m.reply_markup, Some(e::ReplyMarkup::ReplyInlineMarkup(k)) if !k.rows.is_empty()) {
        return RowEnd::Buttons;
    }
    let picture = match &m.media {
        Some(e::MessageMedia::Photo(_)) => true,
        Some(e::MessageMedia::Document(file)) => {
            file.video
                || matches!(&file.document, Some(e::Document::Document(d))
                    if d.attributes.iter().any(|a| matches!(a, e::DocumentAttribute::Animated)))
        }
        _ => false,
    };
    if m.invert_media && picture {
        RowEnd::Media
    } else {
        RowEnd::Text
    }
}

#[cfg(test)]
mod tests;
