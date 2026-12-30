// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic people for the offline stand. No account and no network.
use crate::model::{Model, fixture};
use oblique_telegram::contact_edit::{Card, Change, Outcome, Standing};
use oblique_telegram::people_search::{Answer, Ask, Found, FoundKind};
use oblique_telegram::{Contact, Dialog, PeerId};

pub const PERSON: PeerId = PeerId(910_001);
const BOT: PeerId = PeerId(910_002);
const NAME: &str = "Вера Найденова";

/// The fixture list with the changes made on this stand.
pub fn contacts(m: &Model) -> Vec<Contact> {
    let changes = &m.contacts.people.stand;
    let mut list = fixture::contacts(m);
    list.retain(|contact| !changes.contains_key(&contact.peer.0));
    list.extend(changes.iter().filter_map(|(&peer, name)| {
        Some(Contact {
            peer: PeerId(peer),
            name: name.clone()?,
        })
    }));
    list
}

pub fn dialog(m: &Model, peer: PeerId) -> Dialog {
    let mut dialog = fixture::contact_dialog(peer);
    if [PERSON, BOT].contains(&peer) {
        dialog.title = name(m, peer);
    }
    dialog
}

fn name(m: &Model, peer: PeerId) -> String {
    let listed = contacts(m).into_iter().find(|contact| contact.peer == peer);
    match (listed, m.dialog(peer)) {
        (Some(contact), _) => contact.name,
        (_, Some(dialog)) => dialog.title.clone(),
        _ if peer == BOT => "Помощник".into(),
        _ => NAME.into(),
    }
}

/// The name decides what is found: `…bot`, `…group`, `…channel` or `nobody…`.
/// Any other name belongs to the same person.
pub fn answer(m: &mut Model, ask: &Ask) -> Answer {
    match *ask {
        Ask::Find(ref username) => {
            let username = username.as_str().to_owned();
            let lower = username.to_ascii_lowercase();
            let (kind, peer, name) = if lower.starts_with("nobody") {
                return Answer::Found(None);
            } else if lower.ends_with("bot") {
                (FoundKind::Bot, BOT, name(m, BOT))
            } else if lower.ends_with("group") {
                let peer = PeerId(-1_000_000_910_003);
                (FoundKind::Group, peer, "Синтетическая группа".into())
            } else if lower.ends_with("channel") {
                let peer = PeerId(-1_000_000_910_004);
                (FoundKind::Channel, peer, "Синтетический канал".into())
            } else {
                (FoundKind::Person, PERSON, name(m, PERSON))
            };
            Answer::Found(Some(Found {
                peer,
                kind,
                name,
                username,
                listed: contacts(m).iter().any(|contact| contact.peer == peer),
            }))
        }
        Ask::Card(peer) => {
            let name = name(m, peer);
            let (first, last) = name.split_once(' ').unwrap_or((&name, ""));
            let standing = match peer {
                BOT => Standing::Bot,
                _ if contacts(m).iter().any(|contact| contact.peer == peer) => Standing::Listed,
                _ => Standing::Stranger,
            };
            Answer::Card(Card {
                peer,
                standing,
                first: first.into(),
                last: last.into(),
                asks_phone: true,
            })
        }
        Ask::Change {
            peer, ref change, ..
        } => {
            let (name, listed) = match change {
                Change::Add { first, last, .. } => {
                    (format!("{} {}", **first, **last).trim().to_owned(), true)
                }
                Change::Remove => (name(m, peer), false),
            };
            let stand = &mut m.contacts.people.stand;
            stand.insert(peer.0, listed.then(|| name.clone()));
            Answer::Changed(Outcome::Done(Contact { peer, name }))
        }
    }
}
