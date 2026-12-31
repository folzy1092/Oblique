// SPDX-License-Identifier: GPL-3.0-or-later
//! Adding one person to this account's contacts and removing one from them
//! (OB-CONTACT-04), after MawGram 0.7.0 boxes/peers/edit_contact_box.cpp and
//! window/window_peer_menu.cpp.
//!
//! Both change the account. Each is sent once, for exactly one person, after a
//! fresh read has shown that the confirmation still holds. A sent request whose
//! answer is missing or says something else is unknown, never a refusal.
use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::types::PeerRef;
use std::{sync::Weak, time::Duration};
use zeroize::Zeroizing;

use crate::contact_projection::clean_name;
use crate::contacts::{self, Contact, References};
use crate::people_search::{MAX_RELATED, unreadable};
use crate::wire::Wire;
use crate::{Failure, PeerId, chats};

/// As long as MawGram allows, for each of the two parts.
pub const MAX_NAME: usize = 64;

/// For the check before a change. The window and the next command wait for it.
const PATIENCE: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 12_000 });

/// Characters which draw nothing, or only an empty space.
fn blank(ch: char) -> bool {
    ch.is_whitespace()
        || ch.is_control()
        || matches!(ch,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}' | '\u{ffa0}' | '\u{e0000}'..='\u{e0fff}')
}

/// One line without control characters, as it will be sent and stored. Empty
/// when nothing of it could be seen. Emoji need the joiners inside a name.
pub fn name_part(text: &str) -> Zeroizing<String> {
    if text.chars().all(blank) {
        return Default::default();
    }
    let clean = Zeroizing::new(clean_name(text).unwrap_or_default());
    let short: String = clean.chars().take(MAX_NAME).collect();
    Zeroizing::new(short.trim_end().to_owned())
}

/// What Telegram says about a person now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Stranger,
    Listed,
    /// MawGram offers no way to add a bot, the owner or a deleted account.
    Bot,
    Own,
    Deleted,
}

/// What a new contact's window shows. Intentionally no Debug.
#[derive(Clone, PartialEq, Eq)]
pub struct Card {
    pub peer: PeerId,
    pub standing: Standing,
    pub first: String,
    pub last: String,
    /// The owner's privacy settings hide the phone number even from a contact
    /// like this one. Only then does MawGram offer to show it to this person.
    pub asks_phone: bool,
}

/// One change exactly as confirmed. Intentionally no Debug.
pub enum Change {
    Add {
        first: Zeroizing<String>,
        last: Zeroizing<String>,
        /// Whether the window has offered to show the phone number.
        asks_phone: bool,
        share_phone: bool,
    },
    Remove,
}

impl Change {
    /// Nothing but the text which the user has seen may be sent as a name.
    pub fn valid(&self) -> bool {
        match self {
            Self::Add {
                first,
                last,
                asks_phone,
                share_phone,
            } => {
                (*asks_phone || !share_phone)
                    && (!first.is_empty() || !last.is_empty())
                    && [first, last].iter().all(|part| name_part(part) == **part)
            }
            Self::Remove => true,
        }
    }
}

/// Intentionally no Debug.
#[derive(Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Telegram has confirmed the change and calls the person this from now on.
    Done(Contact),
    /// The check before the change got no answer, so nothing was sent.
    Unsent,
    /// The change was sent, but nothing confirms or refuses it.
    Unknown,
}

struct Person {
    reference: PeerRef,
    user: t::User,
    asks_phone: bool,
}

impl Person {
    fn standing(&self) -> Standing {
        match &self.user {
            user if user.deleted => Standing::Deleted,
            user if user.is_self => Standing::Own,
            user if user.bot => Standing::Bot,
            user if user.contact => Standing::Listed,
            _ => Standing::Stranger,
        }
    }
}

/// The complete current record of exactly this person.
async fn read(wire: &Wire, people: &References, peer: PeerId) -> Result<Person, Failure> {
    let owner = wire.session.owner()?.ok_or(Failure::Identity)?;
    let reference = match chats::resolve(wire, peer).await {
        Err(Failure::UnknownPeer) => people.get(peer).ok_or(Failure::UnknownPeer)?,
        known => known?,
    };
    let request = f::users::GetFullUser {
        id: reference.into(),
    };
    let e::users::UserFull::Full(reply) = wire.invoke(&request).await.map_err(unreadable)?;
    let e::UserFull::Full(info) = reply.full_user;
    let e::PeerSettings::Settings(settings) = info.settings;
    let user = only(reply.users, peer).ok_or(Failure::Unsupported)?;
    if info.id != peer.0 || user.is_self != (peer.0 == owner) {
        return Err(Failure::Unsupported);
    }
    Ok(Person {
        reference,
        user,
        asks_phone: settings.need_contacts_exception,
    })
}

/// The one full record of this person, whoever else is mentioned.
fn only(users: Vec<e::User>, peer: PeerId) -> Option<t::User> {
    if users.len() > MAX_RELATED {
        return None;
    }
    let mut rows = users.into_iter().filter(|user| user.id() == peer.0);
    match (rows.next(), rows.next()) {
        (Some(e::User::User(user)), None) if !user.min => Some(user),
        _ => None,
    }
}

pub(crate) async fn card(wire: &Wire, people: &References, peer: PeerId) -> Result<Card, Failure> {
    let person = read(wire, people, peer).await?;
    let part = |name: &Option<String>| {
        let name = name.as_deref().unwrap_or_default();
        std::mem::take(&mut *name_part(name))
    };
    Ok(Card {
        peer,
        standing: person.standing(),
        first: part(&person.user.first_name),
        last: part(&person.user.last_name),
        asks_phone: person.asks_phone,
    })
}

pub(crate) async fn change(
    wire: &Wire,
    people: &mut References,
    peer: PeerId,
    change: &Change,
    ticket: &Weak<()>,
) -> Result<Outcome, Failure> {
    let active = || match ticket.strong_count() {
        0 => Err(Failure::Stale),
        _ => Ok(()),
    };
    active()?;
    let person = match tokio::time::timeout(PATIENCE, read(wire, people, peer)).await {
        Err(_) | Ok(Err(Failure::Timeout | Failure::Server)) => return Ok(Outcome::Unsent),
        Ok(person) => person?,
    };
    // Another device may have changed the list or the privacy settings since
    // the window was opened. Then the user has confirmed something else. Where
    // the choice was offered and is gone, contacts see the number by now, even
    // though the user may have decided against it.
    let holds = match change {
        Change::Add { asks_phone, .. } => {
            person.standing() == Standing::Stranger && (person.asks_phone || !asks_phone)
        }
        Change::Remove => person.user.contact,
    };
    if !holds {
        return Err(Failure::Changed);
    }
    // Yield to pending shutdown before the single write.
    tokio::task::yield_now().await;
    active()?;
    let reply = match change {
        Change::Add {
            first,
            last,
            share_phone,
            ..
        } => {
            wire.invoke(&f::contacts::AddContact {
                add_phone_privacy_exception: *share_phone,
                id: person.reference.into(),
                first_name: first.to_string(),
                last_name: last.to_string(),
                // The window shows no number, so none is saved on its behalf.
                phone: String::new(),
                note: None,
            })
            .await
        }
        Change::Remove => {
            wire.invoke(&f::contacts::DeleteContacts {
                id: vec![person.reference.into()],
            })
            .await
        }
    };
    let listed = matches!(change, Change::Add { .. });
    let users = match reply.map_err(Failure::from) {
        Ok(e::Updates::Updates(reply)) => reply.users,
        Ok(e::Updates::Combined(reply)) => reply.users,
        Ok(_) | Err(Failure::Timeout | Failure::Server | Failure::Protocol) => {
            return Ok(Outcome::Unknown);
        }
        Err(refused) => return Err(refused),
    };
    let Some(user) = only(users, peer).filter(|user| user.contact == listed) else {
        return Ok(Outcome::Unknown);
    };
    if listed {
        people.add(peer, person.reference);
    }
    let name = contacts::label(user.into()).1;
    let name = name.and_then(|name| clean_name(&name)).unwrap_or_default();
    Ok(Outcome::Done(Contact { peer, name }))
}
