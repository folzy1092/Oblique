// SPDX-License-Identifier: GPL-3.0-or-later
//! Transient basic-group roster and deliberate owner-only removal. No live
//! roster persistence, access hashes in UI, optimistic updates or auto retry.
use crate::{Failure, PeerId, Scope, wire::Wire};
use grammers_client::tl::{enums as e, functions as f, types as t};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, OnceLock, Weak},
};

const MAX_MEMBERS: usize = 200;
const MAX_FENCES: usize = 128;
type Key = (i64, i64, i64); // owner, basic chat, target user
type Fences = HashMap<Key, Arc<()>>;
static FENCES: OnceLock<Mutex<Fences>> = OnceLock::new();
fn fences() -> &'static Mutex<Fences> {
    FENCES.get_or_init(|| Mutex::new(HashMap::new()))
}
fn blocked(key: Key) -> bool {
    fences()
        .lock()
        .map_or(true, |v| v.len() >= MAX_FENCES || v.contains_key(&key))
}
struct Lease {
    key: Key,
    token: Arc<()>,
}
impl Lease {
    fn reserve(key: Key) -> Result<Self, Failure> {
        let mut v = fences().lock().map_err(|_| Failure::State)?;
        if v.len() >= MAX_FENCES || v.contains_key(&key) {
            return Err(Failure::Unconfirmed);
        }
        let token = Arc::new(());
        v.insert(key, token.clone());
        Ok(Self { key, token })
    }
    fn terminal(self) {
        if let Ok(mut v) = fences().lock()
            && v.get(&self.key)
                .is_some_and(|p| Arc::ptr_eq(p, &self.token))
        {
            v.remove(&self.key);
        }
    }
    // Unknown transport outcome deliberately retains the fence in this process.
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MemberRole {
    Owner,
    Admin,
    Member,
}
#[derive(Clone, PartialEq, Eq)]
struct Member {
    id: i64,
    name: String,
    role: MemberRole,
    eligible: bool,
    joined: Option<i32>,
}
#[derive(Clone)]
pub struct ModerationView {
    scope: Scope,
    owner: i64,
    peer: PeerId,
    title: String,
    can_manage: bool,
    version: i32,
    members: Vec<Member>,
}
impl ModerationView {
    pub fn scope(&self) -> Scope {
        self.scope
    }
    pub fn peer(&self) -> PeerId {
        self.peer
    }
    pub fn title(&self) -> &str {
        &self.title
    }
    pub fn members(&self) -> impl Iterator<Item = (&str, MemberRole)> {
        self.members.iter().map(|m| (m.name.as_str(), m.role))
    }
    pub fn uncertain(&self, index: usize) -> bool {
        self.members.get(index).is_some_and(|m| {
            fences()
                .lock()
                .map_or(true, |v| v.contains_key(&(self.owner, self.peer.0, m.id)))
        })
    }
    pub fn can_remove(&self, index: usize) -> bool {
        self.can_manage
            && self.members.get(index).is_some_and(|m| {
                m.eligible
                    && m.role == MemberRole::Member
                    && m.id != self.owner
                    && m.joined.is_some_and(|date| date > 0)
                    && self
                        .members
                        .iter()
                        .filter(|other| other.name.to_lowercase() == m.name.to_lowercase())
                        .count()
                        == 1
                    && !blocked((self.owner, self.peer.0, m.id))
            })
    }
}
/// A successful mutation is terminal even if the subsequent read fails.
/// Never label a failed refresh as a failed removal or automatically retry it.
pub struct ModerationOutcome {
    pub view: Option<ModerationView>,
    pub confirmed_absent: bool,
    pub(crate) refresh_wait: Option<u32>,
}

fn chat_id(peer: PeerId) -> Result<i64, Failure> {
    if (-999_999_999_999..=-1).contains(&peer.0) {
        Ok(-peer.0)
    } else {
        Err(Failure::Unsupported)
    }
}
fn label(s: &str) -> Option<String> {
    if s.trim().is_empty()
        || s.len() > 256
        || s.chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return None;
    }
    Some(s.to_owned())
}
fn member_role(p: &e::ChatParticipant) -> (i64, MemberRole) {
    match p {
        e::ChatParticipant::Participant(p) => (p.user_id, MemberRole::Member),
        e::ChatParticipant::Creator(p) => (p.user_id, MemberRole::Owner),
        e::ChatParticipant::Admin(p) => (p.user_id, MemberRole::Admin),
    }
}
fn ordinary_user(u: &t::User, owner: i64) -> bool {
    u.id > 0
        && !u.min
        && !u.deleted
        && !u.restricted
        && !u.bot
        && u.restriction_reason.is_none()
        && u.is_self == (u.id == owner)
}
/// The second return value is worker-local only and never sent to the UI.
fn project(
    scope: Scope,
    owner: i64,
    peer: PeerId,
    response: e::messages::ChatFull,
) -> Result<(ModerationView, HashMap<i64, i64>), Failure> {
    let id = chat_id(peer)?;
    if owner <= 0 || scope.generation == 0 {
        return Err(Failure::Denied);
    }
    let e::messages::ChatFull::Full(full) = response;
    let e::ChatFull::Full(info) = full.full_chat else {
        return Err(Failure::Denied);
    };
    if info.id != id
        || info.ttl_period.is_some()
        || full.chats.len() > MAX_MEMBERS
        || full.users.len() > MAX_MEMBERS * 2
    {
        return Err(Failure::Denied);
    }
    let e::ChatParticipants::Participants(roster) = info.participants else {
        return Err(Failure::Denied);
    };
    if roster.chat_id != id
        || roster.participants.is_empty()
        || roster.participants.len() > MAX_MEMBERS
    {
        return Err(Failure::Denied);
    }
    let mut matching = full.chats.iter().filter(|c| c.id() == id);
    let Some(e::Chat::Chat(c)) = matching.next() else {
        return Err(Failure::Denied);
    };
    if matching.next().is_some()
        || c.left
        || c.deactivated
        || c.noforwards
        || c.migrated_to.is_some()
        || roster.version < 0
        || c.version != roster.version
        || usize::try_from(c.participants_count).ok() != Some(roster.participants.len())
        || c.default_banned_rights
            .as_ref()
            .is_some_and(|e::ChatBannedRights::Rights(r)| r.view_messages)
    {
        return Err(Failure::Denied);
    }
    let title = label(&c.title).ok_or(Failure::Denied)?;
    let mut seen = HashSet::new();
    let mut members = Vec::with_capacity(roster.participants.len());
    let mut hashes = HashMap::new();
    let mut own_role = None;
    let mut creators = 0;
    for p in &roster.participants {
        let (uid, role) = member_role(p);
        let joined = match p {
            e::ChatParticipant::Participant(p) => Some(p.date),
            _ => None,
        };
        if uid <= 0 || !seen.insert(uid) {
            return Err(Failure::Denied);
        }
        if role == MemberRole::Owner {
            creators += 1;
        }
        if uid == owner {
            own_role = Some(role);
        }
        let mut candidates = full.users.iter().filter(|u| match u {
            e::User::User(u) => u.id == uid,
            e::User::Empty(u) => u.id == uid,
        });
        let first = candidates.next();
        if candidates.next().is_some() {
            return Err(Failure::Denied);
        }
        let valid = match first {
            Some(e::User::User(u)) if ordinary_user(u, owner) => Some(u),
            _ => None,
        };
        if uid == owner && valid.is_none() {
            return Err(Failure::Denied);
        }
        let name = valid.and_then(|u| {
            let first = u.first_name.as_deref().unwrap_or("");
            let last = u.last_name.as_deref().unwrap_or("");
            label(format!("{first} {last}").trim())
        });
        let eligible = name.is_some() && valid.and_then(|u| u.access_hash).is_some_and(|h| h != 0);
        if eligible {
            hashes.insert(
                uid,
                valid.and_then(|u| u.access_hash).ok_or(Failure::Denied)?,
            );
        }
        members.push(Member {
            id: uid,
            name: name.unwrap_or_else(|| "Недоступный участник".into()),
            role,
            eligible,
            joined,
        });
    }
    if creators != 1 || own_role.is_none() || c.creator != (own_role == Some(MemberRole::Owner)) {
        return Err(Failure::Denied);
    }
    Ok((
        ModerationView {
            scope,
            owner,
            peer,
            title,
            can_manage: c.creator,
            version: roster.version,
            members,
        },
        hashes,
    ))
}
async fn active(wire: &Wire, owner: i64, ticket: &Weak<()>) -> Result<(), Failure> {
    tokio::task::yield_now().await;
    if ticket.strong_count() == 0 || wire.session.owner()? != Some(owner) {
        Err(Failure::Stale)
    } else {
        Ok(())
    }
}
async fn load(
    wire: &Wire,
    scope: Scope,
    peer: PeerId,
    owner: i64,
    ticket: &Weak<()>,
) -> Result<(ModerationView, HashMap<i64, i64>), Failure> {
    active(wire, owner, ticket).await?;
    let response = wire
        .checked(&f::messages::GetFullChat {
            chat_id: chat_id(peer)?,
        })
        .await?;
    let fresh = project(scope, owner, peer, response)?;
    active(wire, owner, ticket).await?;
    Ok(fresh)
}
pub(crate) async fn open(
    wire: &Wire,
    scope: Scope,
    peer: PeerId,
    ticket: &Weak<()>,
) -> Result<ModerationView, Failure> {
    let owner = wire.session.owner()?.ok_or(Failure::Denied)?;
    load(wire, scope, peer, owner, ticket).await.map(|(v, _)| v)
}
pub(crate) async fn remove(
    wire: &Wire,
    shown: &ModerationView,
    index: usize,
    ticket: &Weak<()>,
) -> Result<ModerationOutcome, Failure> {
    if !shown.can_remove(index) {
        return Err(Failure::Denied);
    }
    let wanted = &shown.members[index];
    let (fresh, hashes) = load(wire, shown.scope, shown.peer, shown.owner, ticket).await?;
    let Some(i) = fresh.members.iter().position(|m| m.id == wanted.id) else {
        return Err(Failure::Changed);
    };
    if fresh.title != shown.title
        || fresh.version != shown.version
        || fresh.members[i] != *wanted
        || !fresh.can_remove(i)
    {
        return Err(Failure::Changed);
    }
    let hash = *hashes.get(&wanted.id).ok_or(Failure::Denied)?;
    let lease = Lease::reserve((shown.owner, shown.peer.0, wanted.id))?;
    // No intervening await between final authenticated roster check and dispatch.
    let result = wire
        .checked(&f::messages::DeleteChatUser {
            revoke_history: false,
            chat_id: chat_id(shown.peer)?,
            user_id: t::InputUser {
                user_id: wanted.id,
                access_hash: hash,
            }
            .into(),
        })
        .await;
    match result {
        Ok(_) => lease.terminal(),
        Err(Failure::FloodWait(seconds)) => {
            // Explicit server rate-limit refusal is terminal, not an accepted mutation.
            lease.terminal();
            return Err(Failure::FloodWait(seconds));
        }
        Err(_) => return Err(Failure::Unconfirmed),
    }
    let (view, refresh_wait) = match load(wire, shown.scope, shown.peer, shown.owner, ticket).await
    {
        Ok((v, _)) => (Some(v), None),
        Err(Failure::FloodWait(seconds)) => (None, Some(seconds)),
        Err(_) => (None, None),
    };
    let confirmed_absent = view
        .as_ref()
        .is_some_and(|v| !v.members.iter().any(|m| m.id == wanted.id));
    Ok(ModerationOutcome {
        view,
        confirmed_absent,
        refresh_wait,
    })
}
