// SPDX-License-Identifier: GPL-3.0-or-later
//! Details of the one chat whose details are open, and presence of people in
//! opened chats. Held in memory only, for one connection of one account.
use super::Model;
use oblique_telegram::profile::{Presence, Profile, Room, Subject};
use oblique_telegram::{Auth, Command, Failure, PeerId};
use std::collections::HashMap;
use std::sync::Arc;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub struct Profiles {
    presence: HashMap<PeerId, Presence>,
    /// Counts on across connections, so a late answer never fits a new request.
    issued: u64,
    shown: Option<Details>,
}

pub struct Details {
    peer: PeerId,
    data: Option<Box<Profile>>,
    error: Option<Failure>,
    /// Dropping the ticket recalls a request which was not sent yet.
    pending: Option<(u64, Arc<()>)>,
}

impl Details {
    pub fn data(&self) -> Option<&Profile> {
        self.data.as_deref()
    }

    pub fn error(&self) -> Option<Failure> {
        self.error
    }

    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }
}

impl Profiles {
    pub fn presence(&self, peer: PeerId) -> Option<Presence> {
        self.presence.get(&peer).copied()
    }

    pub fn details(&self, peer: PeerId) -> Option<&Details> {
        self.shown.as_ref().filter(|details| details.peer == peer)
    }

    pub fn room(&self, peer: PeerId) -> Option<&Room> {
        match &self.details(peer)?.data()?.subject {
            Subject::Room(room) => Some(room),
            Subject::Person(_) => None,
        }
    }

    pub(super) fn told(&mut self, changes: Vec<(PeerId, Presence)>) {
        self.presence.extend(changes);
    }

    pub(super) fn answered(
        &mut self,
        peer: PeerId,
        request: u64,
        result: Result<Box<Profile>, Failure>,
    ) {
        let Some(details) = self.shown.as_mut().filter(|details| {
            details.peer == peer
                && matches!(&details.pending, Some((pending, _)) if *pending == request)
        }) else {
            return;
        };
        details.pending = None;
        // Older details may be exactly what a refusal has just withdrawn.
        (details.data, details.error) = match result {
            Ok(profile) if profile.peer == peer => (Some(profile), None),
            Ok(_) => (None, Some(Failure::Unsupported)),
            Err(error) => (None, Some(error)),
        };
    }

    pub fn close(&mut self) {
        self.shown = None;
    }

    pub(super) fn suspend(&mut self) {
        self.close();
        self.presence = HashMap::new();
    }
}

impl Model {
    /// Call on every frame while this chat's details are drawn. Asks once.
    pub fn open_profile(&mut self, peer: PeerId) {
        if self.group_unavailable(peer) {
            // Do not keep showing what this account may no longer see.
            self.profile.shown = Some(Details {
                peer,
                data: None,
                error: Some(Failure::UnknownPeer),
                pending: None,
            });
        } else if self.profile.details(peer).is_none() {
            self.request_profile(peer);
        }
    }

    /// Another chat's details are dropped together with their request.
    pub fn request_profile(&mut self, peer: PeerId) {
        let previous = self.profile.shown.take_if(|details| details.peer == peer);
        if previous.as_ref().is_some_and(Details::loading) || self.auth != Auth::Authorized {
            self.profile.shown = previous;
            return;
        }
        self.profile.issued += 1;
        let ticket = Arc::new(());
        self.commands.push(Command::Profile {
            request: self.profile.issued,
            peer,
            ticket: Arc::downgrade(&ticket),
        });
        self.profile.shown = Some(Details {
            peer,
            data: previous.and_then(|details| details.data),
            error: None,
            pending: Some((self.profile.issued, ticket)),
        });
    }

    /// Forget details which the person has closed or left. `docked` tells
    /// whether the side panel is on, even if the window has no room for it.
    pub fn settle_profile(&mut self, docked: bool) {
        let open = |peer| match self.details {
            Some((shown, _)) => shown == peer,
            None => docked && self.primary == Some(peer),
        };
        if self
            .profile
            .shown
            .as_ref()
            .is_some_and(|details| !open(details.peer))
        {
            self.profile.close();
        }
    }
}

/// Answers about invented chats which tell nothing yet.
#[cfg(any(test, feature = "lab"))]
pub mod fixture {
    use super::*;
    use oblique_telegram::profile::Person;

    pub fn person(peer: PeerId) -> Profile {
        Profile {
            peer,
            about: None,
            usernames: Vec::new(),
            verified: false,
            scam: false,
            fake: false,
            subject: Subject::Person(Person {
                phone: None,
                contact: false,
                bot: false,
                deleted: false,
                own: false,
                common_groups: None,
            }),
        }
    }

    pub fn room(peer: PeerId, room: Room) -> Profile {
        Profile {
            subject: Subject::Room(room),
            ..person(peer)
        }
    }
}

/// Invented people, a group and a channel for the offline stand.
#[cfg(feature = "lab")]
pub mod stand {
    use super::fixture::{person, room};
    use super::*;
    use oblique_telegram::{Event, GroupInfo};
    use zeroize::Zeroizing;

    /// The groups of `fixture::demo`: number in the list, members, online.
    const ROOMS: [(i64, u32, Option<u32>); 4] = [
        (3, 24, None),
        (5, 310, Some(12)),
        (7, 1_204, Some(37)),
        (9, 86, None),
    ];
    const CHANNEL: i64 = 7;
    const BOT: PeerId = PeerId(6);

    /// The last named chat shows a refusal.
    pub fn answer(peer: PeerId) -> Result<Box<Profile>, Failure> {
        let text = |text: &str| Some(Zeroizing::new(text.to_owned()));
        let number = peer.0.abs() % 1_000_000_000_000;
        let known = ROOMS.iter().find(|room| peer.0 < 0 && room.0 == number);
        let mut profile = match known {
            Some(&(_, members, online)) => room(
                peer,
                Room {
                    broadcast: number == CHANNEL,
                    members: Some(members),
                    online,
                },
            ),
            None if peer == PeerId(10) => return Err(Failure::Denied),
            None => person(peer),
        };
        match peer.0 {
            1 => {
                profile.verified = true;
                profile.usernames = vec!["stand_studio".into(), "stand_studio_news".into()];
                profile.about = text("Синтетическая студия. Пишем о прогулках и маршрутах.");
            }
            2 => {
                profile.usernames = vec!["stand_elena".into()];
                profile.about = text("Люблю горы, чай с чабрецом и длинные прогулки у воды.");
            }
            6 => {
                profile.usernames = vec!["stand_workshop_bot".into()];
                profile.about = text("Напоминает о занятиях в мастерской.");
            }
            _ if known.is_some() && number == CHANNEL => {
                profile.usernames = vec!["stand_design".into()];
                profile.about = text("Новости вымышленной дизайн-системы.");
            }
            _ if known.is_some() && number == 9 => {
                profile.about = text("Читаем по одной книге в месяц.");
            }
            _ => (),
        }
        if let Subject::Person(person) = &mut profile.subject {
            person.bot = peer == BOT;
            person.contact = matches!(peer.0, 2 | 4 | 8);
            person.common_groups = (peer.0 <= 4).then_some(peer.0 as u32 - 1);
            person.phone = (peer.0 == 2).then(|| text("70000000002")).flatten();
        }
        Ok(Box::new(profile))
    }

    /// Every kind of visit, and the size of each group.
    pub fn load(model: &mut Model, now: i64) {
        let at = |ago: i64| i32::try_from(now - ago).unwrap_or(i32::MAX);
        let presence = [
            (1, Presence::Online { expires: at(-120) }),
            (2, Presence::LastSeen { at: at(5 * 60) }),
            (11, Presence::Recently),
            (4, Presence::LastSeen { at: at(26 * 3600) }),
            (12, Presence::LastWeek),
            (6, Presence::Bot { users: Some(1_204) }),
            (8, Presence::LastMonth),
            (10, Presence::Support),
        ];
        for (number, members, _) in ROOMS {
            // The row itself does not tell how many people there are.
            for peer in [PeerId(-number), PeerId(-1_000_000_000_000 - number)] {
                if let Some(&index) = model.indices.get(&peer)
                    && let Some(GroupInfo::Active(info)) = model.dialogs[index].group.as_deref()
                {
                    let mut info = info.clone();
                    info.members = Some(members);
                    model.dialogs[index].group = Some(GroupInfo::Active(info).into());
                }
            }
        }
        let presence = presence.map(|(id, p)| (PeerId(id), p)).to_vec();
        model.ingest(model.scope, Event::Presence(presence));
    }
}
