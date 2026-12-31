// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit `contacts.resolveUsername` request for one exact public name
//! (OB-CONTACT-04), after MawGram 0.7.0 window/window_session_controller.cpp.
//! `contacts.search` is not used: it also answers with similar names, which
//! would put strangers next to the person the user has asked for.
use grammers_client::tl::{enums as e, functions as f};
use grammers_session::types::{PeerInfo, PeerRef};
use std::sync::Weak;
use zeroize::Zeroizing;

use crate::contact_edit::{self, Card, Change, Outcome};
use crate::contact_projection::clean_name;
use crate::contacts::{self, References};
use crate::wire::Wire;
use crate::{Failure, PeerId, chats};

/// People and chats which one short answer may mention.
pub(crate) const MAX_RELATED: usize = 1000;

/// A public name in the only form which may be sent. Letters of other scripts
/// which look like Latin ones are refused, not replaced. Intentionally no Debug.
#[derive(Clone)]
pub struct Username(Zeroizing<String>);

impl Username {
    /// MawGram lets people choose five characters or more. Telegram itself also
    /// gives out shorter names, starting from four.
    pub const LENGTH: std::ops::RangeInclusive<usize> = 4..=32;

    /// `@name`, `name` or `t.me/name`. A link to a message, an invitation or
    /// anything with parameters is not a name.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let name = marked(text).unwrap_or(text);
        // The first letter also keeps typed phone numbers out.
        let valid = Self::LENGTH.contains(&name.len())
            && name.starts_with(|c: char| c.is_ascii_alphabetic())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        valid.then(|| Self(Zeroizing::new(name.to_owned())))
    }

    /// The text begins as a public name does, whether it is a valid one or not.
    pub fn intended(text: &str) -> bool {
        marked(text.trim()).is_some_and(|name| !name.is_empty())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Telegram does not distinguish the case of public names.
impl PartialEq for Username {
    fn eq(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }
}

fn strip<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let (head, rest) = text.split_at_checked(prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then_some(rest)
}

/// What follows `@` or the address of Telegram's site.
fn marked(text: &str) -> Option<&str> {
    if let Some(name) = text.strip_prefix('@') {
        return Some(name);
    }
    let site = ["https://", "http://"]
        .iter()
        .find_map(|scheme| strip(text, scheme))
        .unwrap_or(text);
    let site = strip(site, "www.").unwrap_or(site);
    let name = ["t.me/", "telegram.me/", "telegram.dog/"]
        .iter()
        .find_map(|address| strip(site, address))?;
    Some(name.strip_suffix('/').unwrap_or(name))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FoundKind {
    Person,
    Bot,
    Group,
    Channel,
    /// The owner of this account.
    Own,
}

/// Who has the public name now. An empty name denotes missing metadata.
/// Intentionally no Debug.
#[derive(Clone, PartialEq, Eq)]
pub struct Found {
    pub peer: PeerId,
    pub kind: FoundKind,
    pub name: String,
    pub username: String,
}

/// One request about one person. Only native actions create it, never typing.
/// Intentionally no Debug.
pub enum Ask {
    Find(Username),
    /// Read what the window with a new contact shows. Changes nothing.
    Card(PeerId),
    /// One change confirmed in the window which holds the only strong ticket.
    /// Dropping it prevents the submission, but cannot recall a sent request.
    Change {
        peer: PeerId,
        change: Change,
        ticket: Weak<()>,
    },
}

/// Intentionally no Debug.
pub enum Answer {
    /// None: nobody has this public name.
    Found(Option<Found>),
    Card(Card),
    Changed(Outcome),
}

impl Ask {
    pub(crate) fn valid(&self) -> bool {
        match self {
            Self::Find(_) => true,
            Self::Card(peer) => peer.0 > 0,
            Self::Change { peer, change, .. } => peer.0 > 0 && change.valid(),
        }
    }
}

pub(crate) async fn answer(
    wire: &Wire,
    people: &mut References,
    ask: &Ask,
) -> Result<Answer, Failure> {
    Ok(match ask {
        Ask::Find(name) => Answer::Found(find(wire, people, name).await?),
        Ask::Card(peer) => Answer::Card(contact_edit::card(wire, people, *peer).await?),
        Ask::Change {
            peer,
            change,
            ticket,
        } => Answer::Changed(contact_edit::change(wire, people, *peer, change, ticket).await?),
    })
}

/// An answer about these two features which cannot be read says nothing about
/// the connection. Real transport errors also end the update stream.
pub(crate) fn unreadable(error: impl Into<Failure>) -> Failure {
    match error.into() {
        Failure::Protocol => Failure::Unsupported,
        error => error,
    }
}

async fn find(
    wire: &Wire,
    people: &mut References,
    name: &Username,
) -> Result<Option<Found>, Failure> {
    let owner = wire.session.owner()?.ok_or(Failure::Identity)?;
    let request = f::contacts::ResolveUsername {
        username: name.as_str().to_owned(),
        referer: None,
    };
    let e::contacts::ResolvedPeer::Peer(reply) =
        match wire.invoke(&request).await.map_err(unreadable) {
            Err(Failure::UnknownPeer) => return Ok(None),
            reply => reply?,
        };
    if reply.users.len().saturating_add(reply.chats.len()) > MAX_RELATED {
        return Err(Failure::Unsupported);
    }
    wire.faces.learn(&reply.users, &reply.chats);
    wire.signed.learn(&reply.chats);
    let peer = chats::peer_id(&reply.peer).map_err(unreadable)?;
    // Exactly one record of the answered peer, which has the requested name.
    let found = match &reply.peer {
        e::Peer::User(id) => {
            let mut rows = reply.users.into_iter().filter(|u| u.id() == id.user_id);
            let (Some(e::User::User(mut user)), None) = (rows.next(), rows.next()) else {
                return Err(Failure::Unsupported);
            };
            let username = carried(&user.username, &user.usernames, name);
            // Unlike the list of contacts, this answer names the owner too.
            let own = std::mem::take(&mut user.is_self);
            if user.min || user.deleted || own != (user.id == owner) {
                return Err(Failure::Unsupported);
            }
            let kind = match (own, user.bot) {
                (true, _) => FoundKind::Own,
                (_, true) => FoundKind::Bot,
                _ => FoundKind::Person,
            };
            let username = username.ok_or(Failure::Unsupported)?;
            let user = e::User::User(user);
            if !own {
                let info = PeerInfo::from(&user);
                let auth = info.auth().ok_or(Failure::Unsupported)?;
                people.find(
                    peer,
                    PeerRef {
                        id: info.id(),
                        auth,
                    },
                );
            }
            let label = contacts::label(user).1.and_then(|name| clean_name(&name));
            Found {
                peer,
                kind,
                name: label.unwrap_or_else(|| username.clone()),
                username,
            }
        }
        e::Peer::Channel(id) => {
            let mut rows = reply.chats.into_iter().filter(|c| c.id() == id.channel_id);
            let (Some(e::Chat::Channel(chat)), None) = (rows.next(), rows.next()) else {
                return Err(Failure::Unsupported);
            };
            let username = carried(&chat.username, &chat.usernames, name);
            let username = username.ok_or(Failure::Unsupported)?;
            let kind = match (chat.broadcast, chat.megagroup || chat.gigagroup) {
                (true, false) => FoundKind::Channel,
                (false, true) if !chat.monoforum => FoundKind::Group,
                _ => return Err(Failure::Unsupported),
            };
            Found {
                peer,
                kind,
                name: clean_name(&chat.title).unwrap_or_else(|| username.clone()),
                username,
            }
        }
        // A basic group cannot have a public name.
        e::Peer::Chat(_) => return Err(Failure::Unsupported),
    };
    Ok(Some(found))
}

/// The requested name as its owner spells it.
fn carried(
    first: &Option<String>,
    others: &Option<Vec<e::Username>>,
    name: &Username,
) -> Option<String> {
    let others = others.iter().flatten().map(|other| {
        let e::Username::Username(other) = other;
        &other.username
    });
    first
        .iter()
        .chain(others)
        .find(|own| own.eq_ignore_ascii_case(name.as_str()))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> Option<String> {
        Username::parse(text).map(|name| name.as_str().to_owned())
    }

    #[test]
    fn three_ways_to_write_a_name_give_the_same_name() {
        for text in [
            "anna_test1",
            "@anna_test1",
            "  @anna_test1\n",
            "t.me/anna_test1",
            "T.ME/anna_test1/",
            "https://t.me/anna_test1",
            "HTTP://www.telegram.me/anna_test1",
            "https://telegram.dog/anna_test1/",
        ] {
            assert_eq!(parsed(text).as_deref(), Some("anna_test1"), "{text}");
        }
        // The user's spelling is kept, but is the same name.
        assert_eq!(parsed("@Anna_Test1").as_deref(), Some("Anna_Test1"));
        assert!(Username::parse("ANNA_test1") == Username::parse("@anna_test1"));
        assert!(Username::parse("anna_test2") != Username::parse("@anna_test1"));
    }

    #[test]
    fn only_a_complete_name_of_allowed_length_and_letters_is_one() {
        let longest = "a".repeat(32);
        assert_eq!(parsed(&longest), Some(longest.clone()));
        assert_eq!(parsed("t.me/durt").as_deref(), Some("durt"));
        for text in [
            "",
            "@",
            "@ann",
            "t.me/",
            "https://t.me",
            &format!("{longest}a"),
            &format!("@{}", "a".repeat(4096)),
            // Cyrillic letters, full-width signs and invisible marks.
            "@\u{430}nna_test",
            "ann\u{430}_test",
            "Анна",
            "\u{ff20}anna_test",
            "@anna\u{200b}_test",
            "@anna\u{202e}_test",
            "@anna\u{ff3f}test",
            // Not a name: words, numbers, other links and other addresses.
            "anna test",
            "@@anna_test",
            "+79990000000",
            "79990000000",
            "1anna_test",
            "_anna_test",
            "anna-test",
            "anna@example.org",
            "t.me/anna_test/123",
            "t.me/anna_test?start=1",
            "t.me/+AbCdEf123",
            "t.me/joinchat/AbCdEf",
            "tg://resolve?domain=anna_test",
            "example.org/anna_test",
            "https://t.me.example.org/anna_test",
            "https://t.me@example.org/anna_test",
        ] {
            assert_eq!(parsed(text), None, "{text}");
        }
    }

    #[test]
    fn only_marked_text_is_meant_as_a_name() {
        for text in ["@an", " @анна", "t.me/x", "https://t.me/anna/5"] {
            assert!(Username::intended(text), "{text}");
        }
        for text in ["", "@", "t.me/", "anna_test", "Анна", "example.org/anna"] {
            assert!(!Username::intended(text), "{text}");
        }
    }
}
