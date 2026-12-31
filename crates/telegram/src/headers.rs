// SPDX-License-Identifier: GPL-3.0-or-later
//! What stands above the text of a message: which message it answers and from
//! whom it was forwarded. MawGram 005e8da8, ReplyFieldsFromMTP,
//! HistoryMessageReply::updateData and HistoryMessageForwarded::phrase
//! (history_item_components.cpp), HistoryItem::displayForwardedFrom
//! (history_item.cpp) and Element::countIsTopicRootReply
//! (history_view_element.cpp). For drawing only: of a message in another chat
//! the window learns what the header itself brings, and nothing to ask for it.
use crate::{
    Author, Extra, Kind, Message, MessageId,
    authors::{self, Names},
    chats::peer_id,
    content, entities,
};
use grammers_client::tl::{enums as e, types as t};
use std::sync::Arc;

/// Telegram allows 1024 for a quote. The window shows two lines of it.
const LINE: usize = 256;
const ELSEWHERE: &str = "Сообщение из другого чата";

/// Few messages have any, so a row holds one pointer to them.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Headers {
    pub reply: Option<Reply>,
    /// The name can end with the signature of a post. Empty if the server did
    /// not describe the origin.
    pub forward: Option<Author>,
    /// The message was forwarded, also if nothing says so above it.
    pub copied: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Reply {
    pub to: Target,
    /// The part which the sender has chosen. It stands instead of the line.
    pub quote: Option<Box<str>>,
    /// The sender has not chosen it. Telegram gives it for the case that the
    /// message itself cannot be shown.
    pub spare: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Target {
    /// In the same chat, where it can be shown.
    Here(MessageId),
    /// In another chat, or a story. The header brings all there is to show.
    Elsewhere(Answered),
}

/// One answered message, as the header of its answer shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct Answered {
    /// None for a service line, which names people itself. The name is empty
    /// if the server did not describe the author.
    pub author: Option<Author>,
    /// Who has written the words first, if the message is a copy itself.
    pub origin: Option<Author>,
    pub outgoing: bool,
    /// Never more than one line.
    pub line: Box<str>,
    /// `Kind::names_people`.
    pub people: bool,
    /// The date, by the server's clock, at which the line has to be gone.
    pub expires: Option<i32>,
}

impl Headers {
    /// For a message which has just been sent as a reply.
    pub fn answer(to: MessageId) -> Arc<Self> {
        let reply = Reply {
            to: Target::Here(to),
            quote: None,
            spare: false,
        };
        Arc::new(Self {
            reply: Some(reply),
            ..Self::default()
        })
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        let quote = self.reply.as_ref().and_then(|r| r.quote.as_deref());
        let elsewhere = match self.reply.as_ref().map(|r| &r.to) {
            Some(Target::Elsewhere(answered)) => answered.heap_bytes(),
            _ => 0,
        };
        let forward = self.forward.as_ref().map_or(0, |a| a.name.len());
        size_of::<Self>() + quote.map_or(0, str::len) + elsewhere + forward
    }
}

impl Answered {
    pub fn heap_bytes(&self) -> usize {
        let names = self.author.iter().chain(&self.origin);
        self.line.len() + names.map(|author| author.name.len()).sum::<usize>()
    }

    /// For an answer which is a copy as well: a forwarded conversation keeps
    /// the names of the people who had it. MawGram, Reply::sender.
    pub fn credit_origin(&mut self) {
        if let Some(origin) = self.origin.take() {
            self.author = Some(origin).filter(|author| !author.name.is_empty());
            self.outgoing = false;
        }
    }
}

impl Extra {
    /// The message of the same chat which this one answers.
    pub fn answers(&self) -> Option<MessageId> {
        match self.above.as_ref()?.reply.as_ref()?.to {
            Target::Here(id) => Some(id),
            Target::Elsewhere(_) => None,
        }
    }
}

impl Message {
    /// What an answer to this message shows of it.
    pub fn answered(&self) -> Answered {
        let kind = &self.extra.kind;
        let author = (!matches!(kind, Kind::Service(_))).then(|| {
            let unknown = || Author {
                name: "".into(),
                color: 0,
            };
            self.byline.speaker.clone().unwrap_or_else(unknown)
        });
        Answered {
            author,
            origin: self.extra.above.as_ref().and_then(|a| a.forward.clone()),
            outgoing: self.outgoing,
            line: line(&self.preview()),
            people: kind.names_people(),
            expires: self.extra.expires,
        }
    }
}

fn line(text: &str) -> Box<str> {
    authors::one_line(text, LINE).into()
}

/// `withheld` closes the content of the message, and a quote belongs to it.
pub(crate) fn of(
    m: &t::Message,
    names: &Names,
    owner: i64,
    speaker: Option<&Author>,
    withheld: bool,
) -> Option<Arc<Headers>> {
    let mut reply = reply(m, names);
    if withheld && let Some(reply) = &mut reply {
        reply.quote = None;
    }
    let forward = forward(m, names, owner, speaker);
    let headers = Headers {
        copied: m.fwd_from.is_some(),
        reply,
        forward,
    };
    (headers.reply.is_some() || headers.forward.is_some()).then(|| Arc::new(headers))
}

fn reply(m: &t::Message, names: &Names) -> Option<Reply> {
    let header = match m.reply_to.as_ref()? {
        e::MessageReplyHeader::Header(header) => header,
        e::MessageReplyHeader::MessageReplyStoryHeader(story) => {
            let author = peer_id(&story.peer).ok().map(|id| names.author(id));
            return Some(Reply {
                to: elsewhere(author, Kind::Story),
                quote: None,
                spare: false,
            });
        }
    };
    let id = header.reply_to_msg_id.filter(|id| *id > 0);
    // Every message of a topic points to its beginning. Only a quote of it
    // means an answer.
    let root = header.reply_to_top_id.or(header.reply_to_msg_id);
    if header.forum_topic && !header.quote && root == header.reply_to_msg_id {
        return None;
    }
    let from = header.reply_from.as_ref();
    let from = from.map(|e::MessageFwdHeader::Header(from)| from);
    let named = from.is_some_and(|f| {
        f.from_id.is_some() || f.from_name.as_deref().is_some_and(|name| !name.is_empty())
    });
    let other = |peer: &e::Peer| *peer != m.peer_id;
    let away = header.reply_to_peer_id.as_ref().is_some_and(other);
    // An answer across topics names the author, but its number still belongs
    // to this chat.
    let external = named || away;
    if id.is_none() && !external {
        return None;
    }
    let to = match id {
        Some(id) if !away && !header.reply_to_scheduled && !header.reply_to_ephemeral => {
            Target::Here(MessageId(id))
        }
        // Nobody can ask for these two by such a number.
        Some(_) if !external => elsewhere(None, Kind::Unavailable),
        _ => {
            let author = from.filter(|_| named).map(|from| {
                let id = from.from_id.as_ref().and_then(|id| peer_id(id).ok());
                names.who(id, from.from_name.as_deref())
            });
            elsewhere(
                author,
                header
                    .reply_media
                    .as_ref()
                    .map_or(Kind::Text, content::attached),
            )
        }
    };
    // Telegram fills in the text of an external answer also if the sender has
    // not chosen a part.
    let quote = header.quote_text.as_deref();
    let quote = quote.filter(|_| header.quote || external).map(|text| {
        let marks = entities::marks(text, header.quote_entities.as_ref());
        line(&marks.covered(text))
    });
    Some(Reply {
        to,
        quote: quote.filter(|text| !text.is_empty()),
        spare: !header.quote,
    })
}

fn elsewhere(author: Option<Author>, kind: Kind) -> Target {
    let text = match &kind {
        Kind::Text | Kind::Empty => ELSEWHERE.into(),
        kind => line(&kind.line()),
    };
    Target::Elsewhere(Answered {
        author,
        origin: None,
        outgoing: false,
        line: text,
        people: kind.names_people(),
        expires: None,
    })
}

/// None also where the byline names the origin already.
fn forward(m: &t::Message, names: &Names, owner: i64, speaker: Option<&Author>) -> Option<Author> {
    let e::MessageFwdHeader::Header(f) = m.fwd_from.as_ref()?;
    let peer = peer_id(&m.peer_id).ok()?;
    let id = |id: &Option<e::Peer>| id.as_ref().and_then(|id| peer_id(id).ok());
    let origin = id(&f.from_id);
    let hidden = f.from_name.as_deref().filter(|name| !name.is_empty());
    if authors::foreign(f, peer, owner) {
        let again = match (&f.saved_from_id, f.saved_from_name.as_deref()) {
            (None, name) => name.is_some_and(|name| !name.is_empty()),
            (saved, _) => *saved != f.from_id,
        };
        if !again || (origin, hidden) == (None, None) {
            return None;
        }
    } else if !m.post && authors::channel_id(peer) && origin.is_some() {
        // A post of the channel in its own discussion group.
        if id(&f.saved_from_peer).filter(|id| authors::channel_id(*id)) == origin {
            return None;
        }
    }
    // MediaGame::dropForwardedInfo. A story is not opened here at all.
    if matches!(
        m.media,
        Some(e::MessageMedia::Game(_) | e::MessageMedia::Story(_))
    ) {
        return None;
    }
    let mut author = match (origin, hidden) {
        (None, None) => speaker?.clone(),
        (id, name) => names.who(id, name),
    };
    let signature = authors::clean(f.post_author.as_deref().unwrap_or_default());
    if !signature.is_empty() && !author.name.is_empty() {
        author.name = format!("{} ({signature})", author.name).into();
    }
    Some(author)
}

#[cfg(test)]
mod tests;
