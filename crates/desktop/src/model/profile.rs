// SPDX-License-Identifier: GPL-3.0-or-later
//! Details of the one chat whose details are open, and for a moment of those
//! just closed, and presence of people in opened chats. Held in memory only,
//! for one connection of one account. All times are the window's own, in
//! seconds.
use super::Model;
use oblique_telegram::profile::{Presence, Profile, Room, Subject};
use oblique_telegram::{Auth, Command, Failure, GroupInfo, PeerId};
use std::collections::HashMap;
use std::sync::Arc;

#[cfg(test)]
mod tests;

/// Nobody is asked about a chat which is only passed by.
const PAUSE: f64 = 0.4;
/// A return to the chat shows the same answer. MawGram repeats a full request
/// no sooner either, see kUpdateFullPeerTimeout in data_peer.cpp.
const REUSE: f64 = 5.;

#[derive(Default)]
pub struct Profiles {
    presence: HashMap<PeerId, Presence>,
    /// Counts on across connections, so a late answer never fits a new request.
    issued: u64,
    /// Not answered by the worker yet, even if nobody needs it any more. The
    /// next request waits for that, so only one can ever be in the queue.
    unanswered: Option<u64>,
    shown: Option<Details>,
    recent: Vec<Details>,
    /// When each chat was last asked about on its own. A slow answer may come
    /// after the chat has been left, and must not be asked for on every return.
    asked: Vec<(PeerId, f64)>,
}

pub struct Details {
    peer: PeerId,
    data: Option<Box<Profile>>,
    error: Option<Failure>,
    pending: Option<Pending>,
    /// The end of `REUSE`, once this answer has been seen.
    until: Option<f64>,
}

enum Pending {
    Planned(f64),
    Sent {
        request: u64,
        /// Dropping it recalls the request.
        _ticket: Arc<()>,
    },
}

impl Details {
    fn new(peer: PeerId) -> Self {
        Self {
            peer,
            data: None,
            error: None,
            pending: None,
            until: None,
        }
    }

    pub fn data(&self) -> Option<&Profile> {
        self.data.as_deref()
    }

    pub fn error(&self) -> Option<Failure> {
        self.error
    }

    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }

    fn fresh(&self, now: f64) -> bool {
        self.until.is_some_and(|until| until > now)
    }
}

impl Profiles {
    pub fn presence(&self, peer: PeerId) -> Option<Presence> {
        self.presence.get(&peer).copied()
    }

    pub fn details(&self, peer: PeerId) -> Option<&Details> {
        self.shown.as_ref().filter(|details| details.peer == peer)
    }

    pub(super) fn told(&mut self, changes: Vec<(PeerId, Presence)>) {
        self.presence.extend(changes);
    }

    /// Recall the request and keep a recent answer for a quick return.
    pub fn close(&mut self) {
        if let Some(mut details) = self.shown.take() {
            details.pending = None;
            self.recent.push(details);
        }
    }

    pub fn forget(&mut self) {
        self.shown = None;
        self.recent = Vec::new();
    }

    /// Nobody is seen online without a connection. What was read stays.
    pub(super) fn pause(&mut self) {
        self.unanswered = None;
        self.asked = Vec::new();
        self.presence = HashMap::new();
        // Without an answer they are asked for as if they were opened then.
        self.shown.take_if(|details| details.data.is_none());
        if let Some(details) = &mut self.shown {
            details.pending = None;
        }
    }

    /// Anything can have changed during the break.
    pub(super) fn renew(&mut self) {
        self.recent = Vec::new();
        if let Some(details) = &mut self.shown {
            details.pending = Some(Pending::Planned(0.));
        }
    }

    pub(super) fn suspend(&mut self) {
        self.forget();
        self.unanswered = None;
        self.asked = Vec::new();
        self.presence = HashMap::new();
    }
}

impl Model {
    /// Call on every frame while this chat's details are drawn. Asks once,
    /// after the chat has stayed open for a moment. Returns the time to that.
    pub fn open_profile(&mut self, peer: PeerId, now: f64) -> Option<f64> {
        let unavailable = self.group_unavailable(peer);
        let profiles = &mut self.profile;
        if unavailable {
            // Do not keep showing what this account may no longer see.
            profiles.recent.retain(|details| details.peer != peer);
            profiles.shown = Some(Details {
                error: Some(Failure::UnknownPeer),
                ..Details::new(peer)
            });
            return None;
        }
        if self.auth != Auth::Authorized {
            return None;
        }
        if profiles.details(peer).is_none() {
            profiles.close();
            profiles.asked.retain(|(_, at)| at + REUSE > now);
            let asked = profiles.asked.iter().find(|(asked, _)| *asked == peer);
            let next = asked.map_or(now, |(_, at)| at + REUSE).max(now + PAUSE);
            let known = |details: &Details| details.peer == peer && details.fresh(now);
            profiles.shown = Some(match profiles.recent.iter().position(known) {
                Some(index) => profiles.recent.swap_remove(index),
                None => Details {
                    pending: Some(Pending::Planned(next)),
                    ..Details::new(peer)
                },
            });
        }
        let details = profiles.shown.as_mut()?;
        match details.pending {
            None => {
                details.until.get_or_insert(now + REUSE);
            }
            Some(Pending::Planned(at)) if at > now => return Some(at - now),
            Some(Pending::Planned(_)) => {
                if self.send_profile() {
                    self.profile.asked.push((peer, now));
                }
            }
            Some(Pending::Sent { .. }) => (),
        }
        None
    }

    /// The person wants to read the open details again, without any pause.
    pub fn request_profile(&mut self, peer: PeerId) {
        if self.auth == Auth::Authorized
            && let Some(details) = &mut self.profile.shown
            && details.peer == peer
            && !details.loading()
        {
            details.error = None;
            details.pending = Some(Pending::Planned(0.));
            self.send_profile();
        }
    }

    /// False if the worker still has an earlier request.
    fn send_profile(&mut self) -> bool {
        let profiles = &mut self.profile;
        let Some(details) = &mut profiles.shown else {
            return false;
        };
        // A chat must have been described by this connection first.
        if profiles.unanswered.is_some() || self.untold.contains(&details.peer) {
            return false;
        }
        profiles.issued += 1;
        profiles.unanswered = Some(profiles.issued);
        let ticket = Arc::new(());
        self.commands.push(Command::Profile {
            request: profiles.issued,
            peer: details.peer,
            ticket: Arc::downgrade(&ticket),
        });
        details.pending = Some(Pending::Sent {
            request: profiles.issued,
            _ticket: ticket,
        });
        true
    }

    pub(super) fn profile_answered(
        &mut self,
        peer: PeerId,
        request: u64,
        result: Result<Box<Profile>, Failure>,
    ) {
        let profiles = &mut self.profile;
        profiles.unanswered.take_if(|issued| *issued == request);
        let Some(details) = profiles.shown.as_mut().filter(|details| {
            details.peer == peer
                && matches!(&details.pending, Some(Pending::Sent { request: sent, .. }) if *sent == request)
        }) else {
            return;
        };
        details.pending = None;
        details.until = None;
        // Older details may be exactly what a refusal has just withdrawn.
        (details.data, details.error) = match result {
            Ok(profile) if profile.peer == peer => (Some(profile), None),
            Ok(_) => (None, Some(Failure::Unsupported)),
            Err(error) => (None, Some(error)),
        };
        // From here on a live update can be newer than this answer.
        if let Some(Subject::Room(Room { members, .. })) = details.data().map(|data| &data.subject)
            && members.is_some()
            && let Some(&index) = self.indices.get(&peer)
            && let Some(group) = &mut self.dialogs[index].group
            && let GroupInfo::Active(info) = Arc::make_mut(group)
        {
            info.members = *members;
        }
    }

    /// Call before drawing. Forgets the details which the person has closed or
    /// left some time ago, and returns the time to the next such moment.
    /// `docked` tells whether the side panel is on, even if the window has no
    /// room for it.
    pub fn settle_profile(&mut self, docked: bool, now: f64) -> Option<f64> {
        let open = |peer| match self.details {
            Some((shown, _)) => shown == peer,
            None => docked && self.primary == Some(peer),
        };
        let profiles = &mut self.profile;
        if profiles.shown.as_ref().is_some_and(|d| !open(d.peer)) {
            profiles.close();
        }
        profiles.recent.retain(|details| details.fresh(now));
        let ends = profiles.recent.iter().filter_map(|d| d.until);
        ends.reduce(f64::min).map(|end| end - now)
    }
}

/// A live update may leave out the size. The last known one is still right.
pub(super) fn keep_size(old: Option<&GroupInfo>, mut new: Arc<GroupInfo>) -> Arc<GroupInfo> {
    if let Some(GroupInfo::Active(old)) = old
        && old.members.is_some()
        && matches!(&*new, GroupInfo::Active(info) if info.members.is_none())
        && let GroupInfo::Active(info) = Arc::make_mut(&mut new)
    {
        info.members = old.members;
    }
    new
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
    use oblique_telegram::Event;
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
    pub fn load(model: &mut Model) {
        // The stand's own clock is up to a second behind the computer's.
        let local = || jiff::Timestamp::now().as_second();
        let now = model.clock.now();
        let now = now.map_or_else(local, |now| now.as_secs() as i64);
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
