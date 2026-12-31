// SPDX-License-Identifier: GPL-3.0-or-later
//! Who a history row belongs to and how its bubble ends. MawGram 005e8da8,
//! Element::computeIsAttachToPrevious, Message::hasFromName, hasFromPhoto and
//! Message::countMessageRounding. For drawing only: nothing here can address
//! a request, and a forwarded message's hidden origin is never looked up.
use crate::{Author, Brief, Byline, MessageId, PeerId, Portrait, RowEnd, chats::peer_id};
use grammers_client::tl::{enums as e, types as t};
use grammers_session::updates::UpdatesLike;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    sync::Arc,
};

/// Service chats whose rows are forwards of someone else's message.
const REPLIES: i64 = 1_271_266_957;
const VERIFY_CODES: i64 = 489_000;
const LIMIT: usize = 4096;
const NAME: usize = 128;
/// Messages, and people of one packet, whose names are kept while they wait.
const WAITING: usize = 256;
const CHANNELS: i64 = 1_000_000_000_000;
const DELETED: &str = "Удалённый аккаунт";

/// Names from the latest replies of this account, and the number of replies.
#[derive(Default)]
pub(crate) struct Names {
    known: HashMap<PeerId, Known>,
    reply: u64,
    /// The people of packets with a service message. It can wait in the message
    /// box until a later packet, which describes others.
    packets: HashMap<(PeerId, i32), Arc<[Named]>>,
    /// What the latest answers say about channels, until the account worker
    /// collects it: whether they show who writes.
    channels: HashMap<PeerId, bool>,
}

/// The channels which have shown who writes their posts. The window can hold
/// such posts longer than a connection, so this outlives the names.
#[derive(Default)]
pub(crate) struct Signed(RefCell<HashSet<PeerId>>);

impl Signed {
    /// Those which have stopped.
    pub(crate) fn answer(&self, names: &mut Names) -> Option<crate::Event> {
        let mut signed = self.0.borrow_mut();
        let mut stopped = vec![];
        for (channel, shows) in std::mem::take(&mut names.channels) {
            if shows {
                signed.insert(channel);
            } else if signed.remove(&channel) {
                stopped.push((channel, names.who(Some(channel), None)));
            }
        }
        (!stopped.is_empty()).then_some(crate::Event::Unsigned(stopped))
    }

    pub(crate) fn clear(&self) {
        self.0.take();
    }
}

/// A person and the name.
type Named = (i64, String);

struct Known {
    author: Author,
    /// The bytes of the first name.
    first: u16,
    /// The number of the last reply which described this author.
    reply: u64,
    /// A channel that shows who wrote each post.
    profiles: bool,
}

impl Names {
    pub(crate) fn learn(&mut self, users: &[e::User], chats: &[e::Chat]) {
        self.reply += 1;
        let people = users.iter().filter_map(|user| match user {
            e::User::User(user) => person(user.id),
            e::User::Empty(_) => None,
        });
        let new = people
            .chain(chats.iter().filter_map(chat_id))
            .filter(|id| !self.known.contains_key(id))
            .count();
        if self.known.len() + new > LIMIT {
            self.known.clear();
        }
        self.meet(users, chats);
    }

    /// Someone for whom there is no room is left out, and nobody else goes.
    pub(crate) fn meet(&mut self, users: &[e::User], chats: &[e::Chat]) {
        for user in users {
            let e::User::User(user) = user else { continue };
            // Any other number could take the place of a group or a channel.
            let Some(id) = person(user.id) else { continue };
            if user.deleted {
                self.add(id, DELETED, "", None, false);
                continue;
            }
            // A reduced record can lack the name this account sees.
            if user.min
                && let Some(known) = self.known.get_mut(&id)
            {
                known.reply = self.reply;
                continue;
            }
            let name = full_name(user);
            let first = clean(user.first_name.as_deref().unwrap_or_default());
            self.add(id, &name, &first, user.color.as_ref(), false);
        }
        for chat in chats {
            let (title, color, profiles) = match chat {
                e::Chat::Chat(c) => (&c.title, None, false),
                e::Chat::Forbidden(c) => (&c.title, None, false),
                // data_session.cpp takes this setting from reduced records too.
                e::Chat::Channel(c) => (&c.title, c.color.as_ref(), c.signature_profiles),
                e::Chat::ChannelForbidden(c) => (&c.title, None, false),
                _ => continue,
            };
            if let Some(id) = chat_id(chat) {
                self.add(id, title, "", color, profiles);
                let broadcast = match chat {
                    e::Chat::Channel(c) => c.broadcast,
                    e::Chat::ChannelForbidden(c) => c.broadcast,
                    _ => false,
                };
                if broadcast {
                    self.channels.insert(id, profiles);
                }
            }
        }
    }

    /// `first` is empty if the whole name is short.
    fn add(
        &mut self,
        id: PeerId,
        name: &str,
        first: &str,
        color: Option<&e::PeerColor>,
        profiles: bool,
    ) {
        if self.known.len() < LIMIT || self.known.contains_key(&id) {
            let color = match color {
                Some(e::PeerColor::Color(c)) => c.color.and_then(|n| u8::try_from(n % 7).ok()),
                _ => None,
            };
            let color = color.unwrap_or_else(|| default_color(id));
            let name = clean(name);
            let first = if name.starts_with(first) { first } else { "" };
            let first = bytes(if first.is_empty() { &name } else { first });
            // Rows share one allocation until the name really changes.
            if let Some(known) = self.known.get_mut(&id)
                && *known.author.name == *name
                && known.author.color == color
            {
                known.first = first;
                known.profiles = profiles;
                known.reply = self.reply;
                return;
            }
            let author = Author {
                name: name.into(),
                color,
            };
            let known = Known {
                author,
                first,
                reply: self.reply,
                profiles,
            };
            self.known.insert(id, known);
        }
    }

    /// A short packet describes nobody. If it is from a stranger, or forwards
    /// something of one, only the difference tells the name (api_updates.cpp).
    pub(crate) fn strange(&self, packet: &UpdatesLike) -> bool {
        let UpdatesLike::Updates(packet) = packet else {
            return false;
        };
        let (from, forward) = match packet {
            e::Updates::UpdateShortChatMessage(m) => {
                (person(m.from_id).filter(|_| !m.out), &m.fwd_from)
            }
            e::Updates::UpdateShortMessage(m) => (None, &m.fwd_from),
            _ => return false,
        };
        let origin = forward.as_ref().and_then(|header| {
            let e::MessageFwdHeader::Header(header) = header;
            header.from_id.as_ref().and_then(|id| peer_id(id).ok())
        });
        let mut people = from.into_iter().chain(origin);
        people.any(|id| !self.known.contains_key(&id))
    }

    /// Before the message box, which can hold the packet back.
    pub(crate) fn arrived(&mut self, packet: &UpdatesLike) {
        let (updates, users) = match packet {
            UpdatesLike::Updates(e::Updates::Updates(u)) => (&u.updates, &u.users),
            UpdatesLike::Updates(e::Updates::Combined(u)) => (&u.updates, &u.users),
            _ => return,
        };
        let lines = updates.iter().filter_map(|update| {
            let raw = match update {
                e::Update::NewMessage(u) => &u.message,
                e::Update::NewChannelMessage(u) => &u.message,
                _ => return None,
            };
            let e::Message::Service(m) = raw else {
                return None;
            };
            Some((peer_id(&m.peer_id).ok()?, m.id))
        });
        let mut lines = lines.take(WAITING).peekable();
        if lines.peek().is_none() {
            return;
        }
        let people = users.iter().take(WAITING).filter_map(|user| {
            let e::User::User(user) = user else {
                return None;
            };
            let name = match self.known.get(&person(user.id)?) {
                _ if user.deleted => DELETED.to_owned(),
                Some(known) if user.min => known.author.name.to_string(),
                _ => clean(&full_name(user)),
            };
            (!name.is_empty()).then_some((user.id, name))
        });
        let people: Arc<[Named]> = people.collect();
        for line in lines {
            if self.packets.len() >= WAITING {
                self.packets.clear();
            }
            self.packets.insert(line, people.clone());
        }
    }

    /// The name which this person had in the packet of this service message.
    pub(crate) fn waited(&self, line: (PeerId, i32), user_id: i64) -> Option<&str> {
        let people = self.packets.get(&line)?;
        let found = people.iter().find(|(id, _)| *id == user_id);
        found.map(|(_, name)| name.as_str())
    }

    /// The name of a person whom the latest reply describes. A service line
    /// stays as it is, so it must not take an old name.
    pub(crate) fn person(&self, user_id: i64) -> Option<&str> {
        let known = self.known.get(&person(user_id)?)?;
        let name = &*known.author.name;
        (known.reply == self.reply && !name.is_empty()).then_some(name)
    }

    pub(crate) fn author(&self, id: PeerId) -> Author {
        match self.known.get(&id) {
            Some(known) => known.author.clone(),
            None => Author {
                name: "".into(),
                color: default_color(id),
            },
        }
    }

    /// An account, or else the bare name of someone who hides the account.
    pub(crate) fn who(&self, id: Option<PeerId>, hidden: Option<&str>) -> Author {
        id.map(|id| self.author(id)).unwrap_or_else(|| {
            let name = hidden.unwrap_or_default();
            Author {
                name: clean(name).into(),
                color: hidden_color(name),
            }
        })
    }

    /// The server's date and the author of a message that this reply confirms.
    /// Nothing when copies of the message disagree. The send stays confirmed.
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
                let group = peer.0 < 0;
                let byline = Byline {
                    group: own.max(1),
                    speaker: Some(self.author(PeerId(owner))),
                    brief: if group { Brief::You } else { Brief::Nobody },
                    ..Default::default()
                };
                return (m.date > 0).then_some((m.date, byline));
            }
            e::Updates::Updates(u) => (&u.updates, &u.users, &u.chats),
            e::Updates::Combined(u) => (&u.updates, &u.users, &u.chats),
            _ => return None,
        };
        self.learn(users, chats);
        let mut copies = updates.iter().filter_map(|update| {
            let raw = match update {
                e::Update::NewMessage(u) => &u.message,
                e::Update::NewChannelMessage(u) => &u.message,
                _ => return None,
            };
            match raw {
                e::Message::Message(m) if m.id == id.0 && peer_id(&m.peer_id) == Ok(peer) => {
                    Some((m.date, self.byline(raw, owner)))
                }
                _ => None,
            }
        });
        let sent = copies.next()?;
        (sent.0 > 0 && copies.all(|copy| copy == sent)).then_some(sent)
    }

    pub(crate) fn byline(&self, raw: &e::Message, owner: i64) -> Byline {
        let e::Message::Message(m) = raw else {
            return Byline::default();
        };
        let Ok(peer) = peer_id(&m.peer_id) else {
            return Byline::default();
        };
        let direct = peer.0 > 0;
        let is = |id: Option<PeerId>, other: i64| id == Some(PeerId(other));
        // Unknown settings hide the administrator, like a channel without
        // profiles does. The server may still have sent the account.
        let hiding = m.post && !self.known.get(&peer).is_some_and(|known| known.profiles);
        let from = match &m.from_id {
            Some(id) if !hiding => peer_id(id).ok(),
            // The transport rebuilds a short reply to our own message without
            // the sender. Basic groups have no anonymous administrators.
            None if m.out && !m.post && !channel_id(peer) => Some(PeerId(owner)),
            // An anonymous administrator or a channel speaks as the chat.
            _ => Some(peer),
        };
        let guest = m.guestchat_via_from.is_some();
        let forwarded = m.fwd_from.as_ref().map(|e::MessageFwdHeader::Header(f)| f);
        let foreign = forwarded.filter(|f| foreign(f, peer, owner));
        let known = |id: &Option<e::Peer>| id.as_ref().and_then(|id| peer_id(id).ok());
        // A header that names nobody leaves the message to its own sender.
        let origin = foreign.and_then(|f| match (&f.from_id, f.from_name.as_deref()) {
            (None, None | Some("")) => from,
            (id, _) => known(id),
        });
        let saved = foreign.and_then(|f| known(&f.saved_from_id));
        let again =
            foreign.is_some_and(|f| f.saved_from_id.is_some() || f.saved_from_name.is_some());
        let (sender, hidden) = match foreign {
            Some(f) if again => (saved, f.saved_from_name.as_deref()),
            Some(f) => (origin, f.from_name.as_deref()),
            None => (from, None),
        };
        // Message::hasOutLayout. Only such a row can stay without a name in a
        // group: a post, or a message that someone else imported, cannot.
        let outgoing = match foreign {
            Some(f) if peer.0 == owner && again => is(saved, owner) || f.saved_out,
            Some(_) if peer.0 == owner => is(origin, owner),
            None if peer.0 == owner => true,
            Some(f) if !f.imported || !is(origin, owner) => false,
            _ => m.out && !m.post && !guest,
        };
        let shown = if outgoing && !from.is_some_and(channel_id) {
            peer.0 == owner && saved.is_some_and(channel_id)
        } else if !direct || guest {
            true
        } else {
            foreign.is_some_and(|f| !(f.imported && origin == Some(peer)))
        };
        let speaker = self.who(sender, hidden);
        // Message::hasFromPhoto.
        let beside = if m.post {
            !hiding
        } else if peer.0 == VERIFY_CODES || foreign.is_some() && [owner, REPLIES].contains(&peer.0)
        {
            !outgoing
        } else {
            guest || !m.out && !direct
        };
        let portrait = match sender {
            _ if !beside => Portrait::None,
            Some(id) => Portrait::Of(id),
            None => Portrait::Hidden,
        };
        // HistoryItem::toPreview. A chat with one person needs no name.
        let mixed = [owner, VERIFY_CODES].contains(&peer.0) && foreign.is_some();
        let brief = if hiding || direct && !guest && !mixed {
            Brief::Nobody
        } else if is(sender, owner) {
            Brief::You
        } else {
            let first = sender.and_then(|id| self.known.get(&id));
            Brief::Speaker(first.map_or_else(|| bytes(&speaker.name), |known| known.first))
        };
        // A post that hides its author never joins its neighbours, nor does a
        // reply through a guest bot or a message sent as a channel.
        let alone = hiding
            || guest
            || (channel_id(peer) && outgoing && from.is_some_and(channel_id))
            || (sender.is_none() && hidden.is_none());
        // Anonymous administrators differ only by the title they show.
        let title = (from == Some(peer) && !direct && !m.post && foreign.is_none())
            .then_some(m.post_author.as_deref())
            .flatten();
        let group = if alone {
            0
        } else {
            key(&(foreign.is_some(), sender, hidden, topic(m), title)).max(1)
        };
        Byline {
            group,
            author: shown.then(|| speaker.clone()),
            speaker: Some(speaker),
            portrait,
            own: (m.out != outgoing).then_some(outgoing),
            brief,
            end: end(m),
        }
    }
}

fn full_name(user: &t::User) -> String {
    let full =
        [&user.first_name, &user.last_name].map(|part| clean(part.as_deref().unwrap_or_default()));
    match full.each_ref().map(String::as_str) {
        ["", ""] => user.username.clone().unwrap_or_default(),
        [first, ""] => first.to_owned(),
        ["", last] => last.to_owned(),
        [first, last] => format!("{first} {last}"),
    }
}

fn bytes(name: &str) -> u16 {
    u16::try_from(name.len()).unwrap_or(u16::MAX)
}

fn person(user_id: i64) -> Option<PeerId> {
    peer_id(&t::PeerUser { user_id }.into()).ok()
}

fn chat_id(chat: &e::Chat) -> Option<PeerId> {
    match chat {
        e::Chat::Chat(c) => group(c.id).ok(),
        e::Chat::Forbidden(c) => group(c.id).ok(),
        e::Chat::Channel(c) => channel(c.id).ok(),
        e::Chat::ChannelForbidden(c) => channel(c.id).ok(),
        _ => None,
    }
}

fn key(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// The name of a person or a chat.
pub(crate) fn clean(name: &str) -> String {
    one_line(name, NAME)
}

/// One line without direction controls. Empty if nothing would be visible.
pub(crate) fn one_line(text: &str, limit: usize) -> String {
    let line: String = text
        .chars()
        .filter(|c| {
            !matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}')
        })
        .map(|c| match c {
            '\u{2028}' | '\u{2029}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .take(limit)
        .collect();
    let blank = |c: char| {
        c.is_whitespace()
            || matches!(c, '\u{ad}' | '\u{34f}' | '\u{115f}' | '\u{1160}' | '\u{200b}'..='\u{200d}'
                | '\u{2060}'..='\u{2064}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
                | '\u{feff}' | '\u{ffa0}')
    };
    if line.chars().all(blank) {
        return String::new();
    }
    line.trim().to_owned()
}

/// Whether the byline names the origin of the forward instead of who sent it.
pub(crate) fn foreign(f: &t::MessageFwdHeader, peer: PeerId, owner: i64) -> bool {
    f.imported || [owner, REPLIES, VERIFY_CODES].contains(&peer.0)
}

pub(crate) fn channel_id(id: PeerId) -> bool {
    id.0 <= -CHANNELS
}

fn group(id: i64) -> Result<PeerId, crate::Failure> {
    peer_id(&t::PeerChat { chat_id: id }.into())
}

fn channel(id: i64) -> Result<PeerId, crate::Failure> {
    peer_id(&t::PeerChannel { channel_id: id }.into())
}

/// Data::DecideColorIndex works on the ID without the chat type.
fn default_color(id: PeerId) -> u8 {
    let bare = match id.0 {
        id if id >= 0 => id,
        id if id > -CHANNELS => -id,
        id => -id - CHANNELS,
    };
    (bare % 7) as u8
}

/// Data::FakePeerIdForJustName. The hash is CRC-32 of the UTF-16 name.
fn hidden_color(name: &str) -> u8 {
    let mut crc = u32::MAX;
    for byte in name.encode_utf16().flat_map(u16::to_le_bytes) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    let base = if name.is_empty() {
        777
    } else {
        i64::from((!crc as i32).unsigned_abs())
    };
    default_color(PeerId((0xfe << 32) + base))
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
pub(crate) mod tests;
