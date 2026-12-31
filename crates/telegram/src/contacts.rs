//! One explicit, read-only `contacts.getContacts` request (OB-CONTACT-02).
//!
//! The reply is the authoritative membership list. Nothing here is persisted
//! or logged, and a row authorizes neither opening nor sending.
use grammers_client::tl::{enums as e, functions as f};
use grammers_session::types::{PeerId as Id, PeerInfo, PeerRef};
use std::collections::HashMap;

use crate::contact_projection::{MAX_CONTACTS, clean_name};
use crate::wire::Wire;
use crate::{Failure, PeerId};

/// A confirmed contact and its raw display name. An empty name denotes missing
/// metadata, not a missing contact. Intentionally no Debug.
#[derive(Clone, PartialEq, Eq)]
pub struct Contact {
    pub peer: PeerId,
    pub name: String,
}

/// How to address the listed people. Most have never appeared in a loaded chat,
/// so the saved session does not know them. Lives as long as the login and never
/// reaches the session file as a whole: only a person whose chat was requested
/// is saved there, like everyone in a loaded chat. Intentionally no Debug.
#[derive(Default)]
pub(crate) struct References {
    listed: HashMap<i64, PeerRef>,
    /// Only the last person found by a public name, who need not be a contact.
    found: Option<(PeerId, PeerRef)>,
}

impl References {
    pub(crate) fn get(&self, peer: PeerId) -> Option<PeerRef> {
        let listed = self.listed.get(&peer.0).copied();
        listed.or_else(|| self.found.filter(|(id, _)| *id == peer).map(|(_, r)| r))
    }

    /// A newer list replaces the older one, but not the person found meanwhile.
    pub(crate) fn refresh(&mut self, newer: Self) {
        self.listed = newer.listed;
    }

    pub(crate) fn find(&mut self, peer: PeerId, reference: PeerRef) {
        self.found = Some((peer, reference));
    }

    pub(crate) fn add(&mut self, peer: PeerId, reference: PeerRef) {
        self.listed.insert(peer.0, reference);
    }
}

/// `None` hides an account Telegram reports as deleted. MawGram still lists it
/// under a stub name, but nothing can be done with such a contact here.
pub(crate) fn label(user: e::User) -> (i64, Option<String>) {
    match user {
        e::User::Empty(user) => (user.id, None),
        e::User::User(user) => {
            let name = [user.first_name, user.last_name]
                .into_iter()
                .flatten()
                .map(|part| part.trim().to_owned())
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            // Direction marks alone are no more of a name than spaces are.
            let name = if clean_name(&name).is_none() {
                user.username.unwrap_or_default()
            } else {
                name
            };
            (user.id, (!user.deleted && !user.is_self).then_some(name))
        }
    }
}

pub(crate) async fn load(wire: &Wire) -> Result<(Vec<Contact>, References), Failure> {
    let reply = match wire.invoke(&f::contacts::GetContacts { hash: 0 }).await? {
        e::contacts::Contacts::Contacts(reply) => reply,
        // No hash was offered, so there is no earlier list to keep. This must
        // never look like a confirmed empty one, nor cost the connection.
        e::contacts::Contacts::NotModified => return Err(Failure::Unsupported),
    };
    // One record per contact, and the owner's own.
    if reply.contacts.len() > MAX_CONTACTS || reply.users.len() > MAX_CONTACTS + 1 {
        return Err(Failure::Unsupported);
    }
    let owner = wire.session.owner()?;
    wire.faces.learn(&reply.users, &[]);
    let people = reply.users.iter().map(|user| PeerId(user.id()));
    wire.faces.list(people);
    let mut known: HashMap<i64, PeerRef> = reply
        .users
        .iter()
        .filter_map(|user| {
            // Grammers panics on an ID outside its range. Such a person stays
            // in the list, but cannot be addressed.
            let id = Id::user(user.id())?;
            let auth = PeerInfo::from(user).auth()?;
            Some((user.id(), PeerRef { id, auth }))
        })
        .collect();
    let mut names: HashMap<i64, Option<String>> = reply.users.into_iter().map(label).collect();
    let mut references = References::default();
    let contacts = reply
        .contacts
        .into_iter()
        .filter_map(|contact| {
            let e::Contact::Contact(contact) = contact;
            if Some(contact.user_id) == owner {
                return None;
            }
            // Removing keeps the first copy of a repeated contact.
            let name = names
                .insert(contact.user_id, None)
                .unwrap_or_else(|| Some(String::new()))?;
            if let Some(reference) = known.remove(&contact.user_id) {
                references.listed.insert(contact.user_id, reference);
            }
            Some(Contact {
                peer: PeerId(contact.user_id),
                name,
            })
        })
        .collect();
    Ok((contacts, references))
}
