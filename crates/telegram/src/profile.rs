// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only details about the open chat, and when its person was last seen
//! (OB-PROFILE-01).
//!
//! Details are read once per explicit request, and those of a person also once
//! when the chat is opened (`sharing.rs`). Presence comes only from people
//! Telegram has already sent and from live updates. Nothing here is persisted
//! or logged: phone numbers, descriptions and visits are personal data.
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Weak;
use std::time::{Duration, Instant};

use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::types::{PeerInfo, PeerKind, PeerRef};
use grammers_session::updates::{UpdateAndPeers, UpdatesLike};
use tokio::sync::watch;
use zeroize::Zeroizing;

use crate::groups::members;
use crate::session::checked_id;
use crate::wire::{RpcFailure, Wire};
use crate::{Dialog, Event, Failure, GroupInfo, PeerId, chats};

/// Telegram allows a few hundred characters. Longer text is cut visibly.
pub const MAX_ABOUT_CHARS: usize = 2048;
pub const MAX_USERNAMES: usize = 100;
const MAX_USERNAME: usize = 64;
// Matches the session's own bound on known peers.
pub(crate) const MAX_WATCHED: usize = 40_000;
/// The worker does nothing else meanwhile. Forwarding has the same limit.
const LIMIT: Duration = Duration::from_secs(12);
/// For a record which only the program wants.
pub(crate) const QUIET_LIMIT: Duration = Duration::from_secs(4);
/// The messages of an opened chat go first, and nobody stays in a chat which is
/// only passed on the way to another one.
const OPENED: Duration = Duration::from_millis(300);

/// The server's answer about one chat. `None` always means "not told".
pub struct Profile {
    pub peer: PeerId,
    /// Never contains invisible direction controls.
    pub about: Option<Zeroizing<String>>,
    /// Active public names without `@`, the main one first.
    pub usernames: Vec<String>,
    pub verified: bool,
    pub scam: bool,
    pub fake: bool,
    pub subject: Subject,
}

pub enum Subject {
    Person(Person),
    Room(Room),
}

pub struct Person {
    /// Digits only, in the international form.
    pub phone: Option<Zeroizing<String>>,
    pub contact: bool,
    pub bot: bool,
    pub deleted: bool,
    /// The signed-in account itself. Its phone number is never passed on.
    pub own: bool,
    pub common_groups: Option<u32>,
}

/// A basic group, a supergroup or a channel.
pub struct Room {
    pub broadcast: bool,
    pub members: Option<u32>,
    pub online: Option<u32>,
}

impl fmt::Debug for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.subject {
            Subject::Person(_) => "person",
            Subject::Room(_) => "room",
        };
        f.debug_struct("Profile")
            .field("kind", &kind)
            .finish_non_exhaustive()
    }
}

/// What Telegram tells about a visit. Whether an online person has already
/// left, and all rounding, depend on the clock of whoever displays it.
/// Intentionally no Debug.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    /// Online until this Unix second unless a newer status arrives.
    Online {
        expires: i32,
    },
    LastSeen {
        at: i32,
    },
    /// The person hides the time. Only the interval is known.
    Recently,
    LastWeek,
    LastMonth,
    LongAgo,
    /// Bots have no visits, at most a number of monthly users.
    Bot {
        users: Option<u32>,
    },
    Support,
    /// Telegram's own notifications.
    Service,
}

impl Presence {
    fn status(status: Option<&e::UserStatus>) -> Self {
        // Telegram was launched in August 2013. Anything earlier is not a time.
        const EPOCH: i32 = 1_375_315_200;
        match status {
            Some(e::UserStatus::Online(s)) if s.expires > EPOCH => {
                Self::Online { expires: s.expires }
            }
            Some(e::UserStatus::Offline(s)) if s.was_online > EPOCH => {
                Self::LastSeen { at: s.was_online }
            }
            Some(e::UserStatus::Recently(_)) => Self::Recently,
            Some(e::UserStatus::LastWeek(_)) => Self::LastWeek,
            Some(e::UserStatus::LastMonth(_)) => Self::LastMonth,
            _ => Self::LongAgo,
        }
    }

    fn of(user: &t::User) -> Self {
        match user.id {
            333_000 | 777_000 => Self::Service,
            _ if user.support => Self::Support,
            _ if user.bot => Self::Bot {
                users: user.bot_active_users.and_then(count).filter(|n| *n > 0),
            },
            id if id % 1000 == 0 => Self::Support,
            _ => Self::status(user.status.as_ref()),
        }
    }

    /// Fixed descriptions which a visit cannot replace.
    fn fixed(self) -> bool {
        matches!(self, Self::Bot { .. } | Self::Support | Self::Service)
    }
}

fn count(value: i32) -> Option<u32> {
    u32::try_from(value).ok()
}

/// A participant copied from another chat (`min`) says nothing about visits.
fn seen(user: &e::User) -> Option<(i64, Presence)> {
    match user {
        e::User::User(user) if !user.min && !user.is_self => Some((user.id, Presence::of(user))),
        _ => None,
    }
}

/// People from the latest answer, until the account worker collects them, and
/// the number of packets which were waiting when it came.
#[derive(Default)]
pub(crate) struct Statuses(RefCell<(Vec<(i64, Presence)>, usize)>);

impl Statuses {
    pub(crate) fn keep(&self, users: &[e::User], waiting: usize) {
        *self.0.borrow_mut() = (users.iter().filter_map(seen).collect(), waiting);
    }

    pub(crate) fn take(&self) -> (Vec<(i64, Presence)>, usize) {
        self.0.take()
    }
}

/// A live packet's place in this connection, and its server second.
#[derive(Clone, Copy)]
pub(crate) struct Packet {
    number: u64,
    date: i32,
}

#[derive(Default)]
struct Visit {
    presence: Option<Presence>,
    /// Packets up to this number were on the way before a newer answer.
    settled: u64,
    date: i32,
    told: Option<Presence>,
}

/// The chats on the screen. The window sets them without a command, so that
/// passing many chats cannot fill the queue.
pub(crate) type Shown = [Option<PeerId>; 2];

/// Presence of people in loaded private chats during one connection. Only the
/// shown ones are reported, so other people's visits never wake the UI.
pub(crate) struct Loaded {
    people: HashMap<i64, Visit>,
    pub(crate) shown: watch::Receiver<Shown>,
    /// When the window has last changed `shown`.
    since: Instant,
    /// Shown people whose records have been asked for.
    pub(crate) asked: HashSet<PeerId>,
    packets: u64,
    /// The packet the next batch was made from. A recovered one has none.
    pub(crate) live: Option<Packet>,
}

impl Loaded {
    pub(crate) fn new(shown: &watch::Sender<Shown>) -> Self {
        Self {
            people: HashMap::new(),
            shown: shown.subscribe(),
            since: Instant::now(),
            asked: HashSet::new(),
            packets: 0,
            live: None,
        }
    }

    pub(crate) fn arrived(&mut self, packet: &UpdatesLike) -> Option<Packet> {
        self.packets += 1;
        let date = match packet {
            UpdatesLike::Updates(e::Updates::UpdateShort(u)) => u.date,
            UpdatesLike::Updates(e::Updates::Updates(u)) => u.date,
            UpdatesLike::Updates(e::Updates::Combined(u)) => u.date,
            _ => return None,
        };
        (date > 0).then_some(Packet {
            number: self.packets,
            date,
        })
    }

    pub(crate) fn watch(&mut self, dialogs: &[Dialog], owner: Option<i64>) {
        for PeerId(id) in dialogs.iter().map(|dialog| dialog.peer) {
            if id > 0 && Some(id) != owner && self.people.len() < MAX_WATCHED {
                self.people.entry(id).or_default();
            }
        }
    }

    /// What the window does not know yet about the chats it shows now.
    pub(crate) fn unseen(&mut self) -> Option<Event> {
        let shown = *self.shown.borrow_and_update();
        self.since = Instant::now();
        self.asked.retain(|peer| shown.contains(&Some(*peer)));
        self.report(shown.into_iter().flatten().map(|peer| peer.0))
    }

    /// The next shown person of whom only a full record can tell more. The
    /// messages of the chat are asked for first.
    pub(crate) fn unread(&self, known: impl Fn(PeerId) -> bool) -> Option<(PeerId, Instant)> {
        // Such a change comes first, and its time begins with it.
        if self.shown.has_changed().unwrap_or(true) {
            return None;
        }
        let mut shown = self.shown.borrow().into_iter().flatten();
        let peer = shown.find(|peer| peer.0 > 0 && !self.asked.contains(peer) && !known(*peer))?;
        Some((peer, self.since + OPENED))
    }

    /// `waiting` is the number of packets received before this answer, but not
    /// processed yet. They are older than the answer.
    pub(crate) fn answer(&mut self, people: Vec<(i64, Presence)>, waiting: usize) -> Option<Event> {
        let settled = self.packets.saturating_add(waiting as u64);
        for &(id, presence) in &people {
            if let Some(visit) = self.people.get_mut(&id) {
                visit.settled = settled;
                visit.presence = Some(presence);
            }
        }
        self.report(people.into_iter().map(|(id, _)| id))
    }

    pub(crate) fn changes(&mut self, batch: &UpdateAndPeers, waiting: usize) -> Option<Event> {
        let (updates, users, _) = batch;
        let people: Vec<_> = users.iter().filter_map(seen).collect();
        let Some(packet) = self.live.take() else {
            // A recovered interval describes people as they are now, but its
            // separate status updates carry no date and assert nothing.
            return self.answer(people, waiting);
        };
        let mut touched = Vec::new();
        let statuses = updates.iter().filter_map(|(update, _)| match update {
            e::Update::UserStatus(u) => Some((u.user_id, Presence::status(Some(&u.status)))),
            _ => None,
        });
        for (whole, (id, presence)) in people
            .into_iter()
            .map(|person| (true, person))
            .chain(statuses.map(|status| (false, status)))
        {
            let Some(visit) = self.people.get_mut(&id) else {
                continue;
            };
            if packet.number <= visit.settled || packet.date < visit.date {
                continue;
            }
            visit.date = packet.date;
            if whole || !visit.presence.is_some_and(Presence::fixed) {
                visit.presence = Some(presence);
                touched.push(id);
            }
        }
        self.report(touched)
    }

    /// One event per packet or answer, without intermediate states.
    fn report(&mut self, touched: impl IntoIterator<Item = i64>) -> Option<Event> {
        let shown = *self.shown.borrow();
        let mut changes = Vec::new();
        for id in touched {
            if shown.contains(&Some(PeerId(id)))
                && let Some(visit) = self.people.get_mut(&id)
                && visit.told != visit.presence
                && let Some(presence) = visit.presence
            {
                visit.told = Some(presence);
                changes.push((PeerId(id), presence));
            }
        }
        (!changes.is_empty()).then_some(Event::Presence(changes))
    }
}

/// Visible text, without controls which could disguise what it says.
fn text(input: String) -> Option<Zeroizing<String>> {
    let input = Zeroizing::new(input);
    let mut clean = input.chars().filter(|c| {
        (!c.is_control() || *c == '\n')
            && !matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    });
    let mut out: Zeroizing<String> = Zeroizing::new(clean.by_ref().take(MAX_ABOUT_CHARS).collect());
    if clean.next().is_some() {
        out.push('…');
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| Zeroizing::new(trimmed.to_owned()))
}

fn usernames(main: Option<String>, all: Option<Vec<e::Username>>) -> Vec<String> {
    let active = all.map(|all| {
        all.into_iter()
            .filter_map(|e::Username::Username(name)| name.active.then_some(name.username))
            .collect::<Vec<_>>()
    });
    let mut names = Vec::new();
    // A separate list, if any, already contains the main name.
    for name in active.unwrap_or_else(|| main.into_iter().collect()) {
        if (1..=MAX_USERNAME).contains(&name.len())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && !names.contains(&name)
        {
            names.push(name);
        }
        if names.len() == MAX_USERNAMES {
            break;
        }
    }
    names
}

fn phone(value: Option<String>) -> Option<Zeroizing<String>> {
    let value = Zeroizing::new(value?);
    let digits = value.strip_prefix('+').unwrap_or(&value);
    ((5..=20).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| Zeroizing::new(digits.to_owned()))
}

fn person(peer: PeerId, owner: i64, info: t::UserFull, user: t::User) -> Profile {
    let own = user.is_self || peer.0 == owner;
    Profile {
        peer,
        about: info.about.and_then(text),
        usernames: usernames(user.username, user.usernames),
        verified: user.verified,
        scam: user.scam,
        fake: user.fake,
        subject: Subject::Person(Person {
            phone: phone(user.phone).filter(|_| !own),
            contact: user.contact || user.mutual_contact,
            bot: user.bot,
            deleted: user.deleted,
            own,
            common_groups: count(info.common_chats_count),
        }),
    }
}

/// A dropped ticket means nobody is looking any more: no request, no answer.
async fn active(ticket: &Weak<()>) -> Result<(), Failure> {
    tokio::task::yield_now().await;
    if ticket.strong_count() == 0 {
        return Err(Failure::Stale);
    }
    Ok(())
}

/// An answer this version cannot read says nothing bad about the connection.
fn readable<T>(reply: Result<T, RpcFailure>) -> Result<T, Failure> {
    reply.map_err(|error| match error.into() {
        Failure::Protocol => Failure::Unsupported,
        other => other,
    })
}

/// The only object about this chat. None or several prove nothing.
fn only<T>(mut matching: impl Iterator<Item = T>) -> Result<T, Failure> {
    match (matching.next(), matching.next()) {
        (Some(found), None) => Ok(found),
        _ => Err(Failure::Unsupported),
    }
}

async fn load(wire: &Wire, peer: PeerId, ticket: &Weak<()>) -> Result<Profile, Failure> {
    active(ticket).await?;
    let owner = wire.session.owner()?.ok_or(Failure::State)?;
    let target = chats::resolve(wire, peer).await?;
    let profile = match target.id.kind() {
        PeerKind::User => {
            let request = f::users::GetFullUser { id: target.into() };
            let e::users::UserFull::Full(full) = readable(wire.invoke(&request).await)?;
            let e::UserFull::Full(info) = full.full_user;
            let user = only(full.users.into_iter().filter(|user| user.id() == peer.0))?;
            if info.id != peer.0 {
                return Err(Failure::Unsupported);
            }
            wire.keep_statuses(std::slice::from_ref(&user));
            wire.faces.learn(std::slice::from_ref(&user), &[]);
            wire.sharing.full(&info);
            match user {
                e::User::User(user) if !user.min => person(peer, owner, info, user),
                _ => return Err(Failure::Unsupported),
            }
        }
        kind => room(wire, peer, target, kind).await?,
    };
    active(ticket).await?;
    if wire.session.owner()? != Some(owner) {
        return Err(Failure::Stale);
    }
    Ok(profile)
}

async fn room(
    wire: &Wire,
    peer: PeerId,
    target: PeerRef,
    kind: PeerKind,
) -> Result<Profile, Failure> {
    let e::messages::ChatFull::Full(full) = if kind == PeerKind::Channel {
        let channel = target.into();
        readable(wire.invoke(&f::channels::GetFullChannel { channel }).await)?
    } else {
        let chat_id = target.id.bare_id().ok_or(Failure::UnknownPeer)?;
        readable(wire.invoke(&f::messages::GetFullChat { chat_id }).await)?
    };
    // The answer may also describe other chats, even with impossible numbers.
    let same = |chat: &e::Chat| checked_id(&PeerInfo::from(chat)) == Some(target.id);
    let chat = only(full.chats.into_iter().filter(same))?;
    wire.faces.learn(&[], std::slice::from_ref(&chat));
    wire.signed.learn(std::slice::from_ref(&chat));
    if matches!(GroupInfo::project(&chat), GroupInfo::Unavailable) {
        return Err(Failure::Denied);
    }
    match (full.full_chat, chat) {
        (e::ChatFull::Full(info), e::Chat::Chat(chat)) if info.id == chat.id => {
            let listed = match info.participants {
                e::ChatParticipants::Participants(list) if list.chat_id == chat.id => {
                    i32::try_from(list.participants.len())
                        .ok()
                        .and_then(members)
                }
                _ => None,
            };
            Ok(Profile {
                peer,
                about: text(info.about),
                usernames: Vec::new(),
                verified: false,
                scam: false,
                fake: false,
                subject: Subject::Room(Room {
                    broadcast: false,
                    members: listed.or_else(|| members(chat.participants_count)),
                    online: None,
                }),
            })
        }
        (e::ChatFull::ChannelFull(info), e::Chat::Channel(chat)) if info.id == chat.id => {
            Ok(Profile {
                peer,
                about: text(info.about),
                usernames: usernames(chat.username, chat.usernames),
                verified: chat.verified,
                scam: chat.scam,
                fake: chat.fake,
                subject: Subject::Room(Room {
                    broadcast: chat.broadcast,
                    members: info
                        .participants_count
                        .or(chat.participants_count)
                        .and_then(members),
                    online: info.online_count.and_then(count),
                }),
            })
        }
        _ => Err(Failure::Unsupported),
    }
}

/// Until the details are closed. A weak pointer wakes nobody by itself.
pub(crate) async fn closed(ticket: &Weak<()>) {
    while ticket.strong_count() > 0 {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Failures stay inside the answer, except for the end of the session. A wait
/// limit is recorded by the account worker. The details ask on their own, so
/// their trouble must not take the account offline: a later command finds a
/// dead connection. Closing them frees the worker without the answer.
pub(crate) async fn read(
    wire: &Wire,
    peer: PeerId,
    request: u64,
    ticket: &Weak<()>,
) -> Result<Event, Failure> {
    let result = tokio::select! {
        biased;
        result = tokio::time::timeout(LIMIT, load(wire, peer, ticket)) => {
            result.unwrap_or(Err(Failure::Timeout))
        }
        _ = closed(ticket) => Err(Failure::Stale),
    };
    let result = match result {
        Err(error @ (Failure::Timeout | Failure::Server | Failure::Offline | Failure::Proxy)) => {
            Err(error)
        }
        other => Ok(other?),
    };
    Ok(Event::Profile {
        request,
        peer,
        result: result.map(Box::new),
    })
}
