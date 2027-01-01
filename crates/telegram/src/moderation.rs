// SPDX-License-Identifier: GPL-3.0-or-later
//! Transient basic-group roster and deliberate owner-only removal. No live
//! roster persistence, access hashes in UI, optimistic updates or auto retry.
use crate::{
    Failure, PeerId, Scope,
    wire::{CheckedReadError, Wire},
};
use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::types::PeerId as TelegramPeer;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

/// The UI owns consent; a queued command holds only a clone of its ticket.
/// Cancellation and mutation dispatch have a single linearization point.
#[derive(Clone)]
pub struct ModerationTicket(Arc<AtomicU8>);
pub struct ModerationConsent(ModerationTicket);
impl Default for ModerationConsent {
    fn default() -> Self {
        Self(ModerationTicket(Arc::new(AtomicU8::new(0))))
    }
}
impl ModerationConsent {
    pub fn ticket(&self) -> ModerationTicket {
        self.0.clone()
    }
    /// Match the exact still-pending UI lease, not merely a request number.
    pub fn owns_pending(&self, ticket: &ModerationTicket) -> bool {
        Arc::ptr_eq(&self.0.0, &ticket.0) && ticket.pending()
    }
    pub fn cancel(&self) {
        self.0.0.store(2, Ordering::SeqCst);
    }
}
impl Drop for ModerationConsent {
    fn drop(&mut self) {
        self.cancel();
    }
}
impl ModerationTicket {
    #[cfg(feature = "lab")]
    pub fn canceled(&self) -> bool {
        !self.active()
    }
    fn active(&self) -> bool {
        self.0.load(Ordering::SeqCst) != 2
    }
    fn pending(&self) -> bool {
        self.0.load(Ordering::SeqCst) == 0
    }
    fn claimed(&self) -> bool {
        self.0.load(Ordering::SeqCst) == 1
    }
    fn claim(&self) -> bool {
        self.0
            .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }
}
/// The actual visible chat pane, scoped to one owner UI lifetime.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Target {
    pub scope: Scope,
    pub peer: PeerId,
    pub secondary: bool,
    pub epoch: u64,
}
impl Target {
    pub(crate) fn valid(self) -> bool {
        self.scope.account.0 > 0
            && self.scope.generation > 0
            && self.epoch > 0
            && chat_id(self.peer).is_ok()
    }
}
/// Independent modal visibility; owning a foreground roster never publishes
/// a chat as visible to unrelated message, picture, typing or read paths.
#[derive(Clone)]
pub struct Foreground {
    target: Target,
    pending: Option<(u64, ModerationTicket)>,
    seal: Option<RemovalSeal<Target>>,
}
impl Foreground {
    pub fn visible(target: Target) -> Self {
        Self {
            target,
            pending: None,
            seal: None,
        }
    }
    pub fn pending(target: Target, request: u64, consent: &ModerationConsent) -> Self {
        Self {
            target,
            pending: Some((request, consent.ticket())),
            seal: None,
        }
    }
    pub fn removing(
        target: Target,
        request: u64,
        consent: &ModerationConsent,
        seal: &RemovalSeal<Target>,
    ) -> Self {
        Self {
            target,
            pending: Some((request, consent.ticket())),
            seal: Some(seal.clone()),
        }
    }
    pub fn target(&self) -> Target {
        self.target
    }
    fn matches_ticket(&self, target: Target, request: u64, ticket: &ModerationTicket) -> bool {
        self.target == target
            && self
                .pending
                .as_ref()
                .is_some_and(|(own, owned)| *own == request && Arc::ptr_eq(&owned.0, &ticket.0))
    }
    fn matches_pending(&self, target: Target, request: u64, ticket: &ModerationTicket) -> bool {
        ticket.pending() && self.matches_ticket(target, request, ticket)
    }
    pub(crate) fn admits_open(
        &self,
        target: Target,
        request: u64,
        ticket: &ModerationTicket,
    ) -> bool {
        self.seal.is_none() && self.matches_pending(target, request, ticket)
    }
    fn matches_removal(&self, intent: &RemovalIntent<Target>) -> bool {
        self.matches_ticket(*intent.target(), intent.request(), &intent.0.ticket)
            && self
                .seal
                .as_ref()
                .is_some_and(|s| std::ptr::eq(s.0.as_ptr(), Arc::as_ptr(&intent.0)))
    }
    pub(crate) fn admits_remove(&self, intent: &RemovalIntent<Target>) -> bool {
        intent.0.ticket.pending() && self.matches_removal(intent)
    }
    // The mutation already happened: its claimed ticket may admit the fresh
    // roster receipt, but must never authorize a second mutation dispatch.
    pub(crate) fn admits_removal_receipt(&self, intent: &RemovalIntent<Target>) -> bool {
        intent.0.ticket.claimed() && self.matches_removal(intent)
    }
}
/// The UI creates this immutable packet at confirmation. It is the only
/// production input for a removal: a dispatcher cannot substitute a roster,
/// member index, or ticket after final panel admission.
pub struct RemovalIntent<T, V = ModerationView>(Arc<Selection<T, V>>);

struct Selection<T, V> {
    request: u64,
    target: T,
    view: V,
    index: usize,
    ticket: ModerationTicket,
}

/// Pending panel state keeps identity, not a second copy of the roster.
/// Even a packet with the same live ticket and request is not this selection.
pub struct RemovalSeal<T, V = ModerationView>(Weak<Selection<T, V>>);

impl<T, V> Clone for RemovalSeal<T, V> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl ModerationConsent {
    pub fn select_removal<T, V>(
        &self,
        request: u64,
        target: T,
        view: V,
        index: usize,
    ) -> (RemovalSeal<T, V>, RemovalIntent<T, V>) {
        RemovalIntent::issue(request, target, view, index, self.ticket())
    }
}

impl<T, V> RemovalIntent<T, V> {
    fn issue(
        request: u64,
        target: T,
        view: V,
        index: usize,
        ticket: ModerationTicket,
    ) -> (RemovalSeal<T, V>, Self) {
        let selection = Arc::new(Selection {
            request,
            target,
            view,
            index,
            ticket,
        });
        (RemovalSeal(Arc::downgrade(&selection)), Self(selection))
    }

    pub fn request(&self) -> u64 {
        self.0.request
    }
    pub fn target(&self) -> &T {
        &self.0.target
    }

    // Fixtures may reuse an existing ticket to test one-shot and revocation.
    #[cfg(test)]
    pub(crate) fn for_test(
        request: u64,
        target: T,
        view: V,
        index: usize,
        ticket: &ModerationTicket,
    ) -> Self {
        Self::issue(request, target, view, index, ticket.clone()).1
    }
}

impl RemovalIntent<Target> {
    pub(crate) fn valid(&self) -> bool {
        self.request() > 0
            && self.target().valid()
            && self.0.view.scope() == self.target().scope
            && self.0.view.peer() == self.target().peer
            && self.0.ticket.pending()
            && self.0.view.can_remove(self.0.index)
    }
}
impl<T, V> RemovalIntent<T, V> {
    #[cfg(feature = "lab")]
    pub fn canceled(&self) -> bool {
        self.0.ticket.canceled()
    }
}
impl<T, V> RemovalSeal<T, V> {
    pub fn admits(&self, intent: &RemovalIntent<T, V>, consent: &ModerationConsent) -> bool {
        std::ptr::eq(self.0.as_ptr(), Arc::as_ptr(&intent.0))
            && consent.owns_pending(&intent.0.ticket)
    }
}
/// The ordered worker supplies the actual current view/account and group
/// admission. A cached roster alone is never permission to read or mutate.
#[derive(Clone, Copy)]
pub(crate) struct Admission {
    pub scope: Scope,
    pub peer: PeerId,
    pub allowed: bool,
    pub ordered: bool,
}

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
    // Reserve may block on another owner's fence. Revalidate after it and
    // make cancellation-versus-dispatch a one-shot atomic claim.
    fn reserve_dispatch(
        key: Key,
        ticket: &ModerationTicket,
        current: impl FnOnce() -> Result<bool, Failure>,
    ) -> Result<Self, Failure> {
        let lease = Self::reserve(key)?;
        match current() {
            Ok(true) if ticket.claim() => Ok(lease),
            result => {
                lease.terminal();
                Err(result.err().unwrap_or(Failure::Stale))
            }
        }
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
    username: Option<String>,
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
    /// Synthetic-only fixture for native paint/AX privacy tests. Never a real roster.
    #[cfg(feature = "lab")]
    pub fn lab_fixture(scope: Scope, peer: PeerId) -> Self {
        Self {
            scope,
            owner: 5,
            peer,
            title: "Тестовая группа".into(),
            can_manage: true,
            version: 1,
            members: vec![
                Member {
                    id: 5,
                    name: "Owner".into(),
                    username: None,
                    role: MemberRole::Owner,
                    eligible: false,
                    joined: None,
                },
                Member {
                    id: 6,
                    name: "Метка-секрет".into(),
                    username: Some("fixture_member".into()),
                    role: MemberRole::Member,
                    eligible: true,
                    joined: Some(1),
                },
            ],
        }
    }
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
    /// A public handle is a separate verified identity, never an access hash.
    pub fn username(&self, index: usize) -> Option<&str> {
        self.members.get(index)?.username.as_deref()
    }
    /// Confirm only a unique public username or a conservative unambiguous
    /// ASCII name. Unicode display names remain readable, but cannot establish
    /// the target without a verified handle until a full spoof policy exists.
    pub fn action_identity(&self, index: usize) -> Option<String> {
        let member = self.members.get(index)?;
        if let Some(username) = &member.username {
            return (self
                .members
                .iter()
                .filter(|other| other.username.as_ref() == Some(username))
                .count()
                == 1)
                .then(|| format!("@{username}"));
        }
        let key = canonical_name(&member.name)?;
        let mut matches = 0;
        for other in &self.members {
            // A noncanonical label can visually impersonate an ASCII name.
            // This does not block a different verified public handle.
            if canonical_name(&other.name)? == key {
                matches += 1;
            }
        }
        (matches == 1).then(|| member.name.clone())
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
                    && self.action_identity(index).is_some()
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
    if !(-999_999_999_999..=-1).contains(&peer.0) {
        return Err(Failure::Unsupported);
    }
    let id = peer.0.checked_neg().ok_or(Failure::Unsupported)?;
    if crate::session::chat_id(id).and_then(TelegramPeer::bot_api_dialog_id) != Some(peer.0) {
        return Err(Failure::Unsupported);
    }
    Ok(id)
}
fn label(s: &str) -> Option<String> {
    if s.trim().is_empty()
        || s.len() > 256
        || s.chars()
            .any(|c| c.is_control() || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return None;
    }
    Some(s.to_owned())
}
fn canonical_name(s: &str) -> Option<String> {
    if !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b' ') {
        return None;
    }
    let key = s
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    (!key.is_empty()).then_some(key)
}
fn public_username(s: &str) -> Option<String> {
    if !(1..=32).contains(&s.len())
        || !s.as_bytes()[0].is_ascii_alphabetic()
        || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    Some(s.to_ascii_lowercase())
}
fn member_role(p: &e::ChatParticipant) -> (i64, MemberRole) {
    match p {
        e::ChatParticipant::Participant(p) => (p.user_id, MemberRole::Member),
        e::ChatParticipant::Creator(p) => (p.user_id, MemberRole::Owner),
        e::ChatParticipant::Admin(p) => (p.user_id, MemberRole::Admin),
    }
}
fn ordinary_user(u: &t::User, owner: i64) -> bool {
    TelegramPeer::user(u.id).is_some()
        && !u.min
        && !u.deleted
        && !u.restricted
        && !u.bot
        && !u.contact_require_premium
        && u.send_paid_messages_stars.is_none()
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
    if TelegramPeer::user(owner).is_none() || scope.account.0 == 0 || scope.generation == 0 {
        return Err(Failure::Denied);
    }
    let e::messages::ChatFull::Full(full) = response;
    let e::ChatFull::Full(info) = full.full_chat else {
        return Err(Failure::Unconfirmed);
    };
    if info.id != id || full.chats.len() > MAX_MEMBERS || full.users.len() > MAX_MEMBERS * 2 {
        return Err(Failure::Unconfirmed);
    }
    if info.ttl_period.is_some() {
        return Err(Failure::Denied);
    }
    let e::ChatParticipants::Participants(roster) = info.participants else {
        return Err(Failure::Denied);
    };
    if roster.chat_id != id
        || roster.participants.is_empty()
        || roster.participants.len() > MAX_MEMBERS
    {
        return Err(Failure::Unconfirmed);
    }
    let mut matching = full.chats.iter().filter(|c| c.id() == id);
    let Some(e::Chat::Chat(c)) = matching.next() else {
        return Err(Failure::Unconfirmed);
    };
    if matching.next().is_some()
        || roster.version <= 0
        || c.version != roster.version
        || usize::try_from(c.participants_count).ok() != Some(roster.participants.len())
    {
        return Err(Failure::Unconfirmed);
    }
    if c.left
        || c.deactivated
        || c.noforwards
        || c.migrated_to.is_some()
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
        if TelegramPeer::user(uid).is_none() || !seen.insert(uid) {
            return Err(Failure::Unconfirmed);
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
            return Err(Failure::Unconfirmed);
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
        let username = valid
            .and_then(|u| u.username.as_deref())
            .and_then(public_username);
        let eligible = (name.is_some() || username.is_some())
            && valid.and_then(|u| u.access_hash).is_some_and(|h| h != 0);
        if eligible {
            hashes.insert(
                uid,
                valid.and_then(|u| u.access_hash).ok_or(Failure::Denied)?,
            );
        }
        members.push(Member {
            id: uid,
            name: name.unwrap_or_else(|| "Недоступный участник".into()),
            username,
            role,
            eligible,
            joined,
        });
    }
    if creators != 1 || own_role.is_none() || c.creator != (own_role == Some(MemberRole::Owner)) {
        return Err(Failure::Unconfirmed);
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
fn read_error(error: CheckedReadError) -> Failure {
    match error {
        CheckedReadError::Transport(error) => error,
        CheckedReadError::Payload(Failure::Unsupported) => Failure::Unsupported,
        CheckedReadError::Payload(_) => Failure::Unconfirmed,
    }
}
async fn active(
    wire: &Wire,
    owner: i64,
    admission: Admission,
    ticket: &ModerationTicket,
) -> Result<(), Failure> {
    tokio::task::yield_now().await;
    if !admission.allowed {
        return Err(Failure::Denied);
    }
    if !admission.ordered
        || admission.scope.account.0 == 0
        || admission.scope.generation == 0
        || !ticket.active()
        || wire.session.owner()? != Some(owner)
        || !wire.mutation_clear()
    {
        Err(Failure::Stale)
    } else {
        Ok(())
    }
}
async fn load(
    wire: &Wire,
    admission: Admission,
    owner: i64,
    ticket: &ModerationTicket,
) -> Result<(ModerationView, HashMap<i64, i64>), Failure> {
    active(wire, owner, admission, ticket).await?;
    wire.within(Duration::from_secs(12), async {
        let response = wire
            .checked_read_origin(&f::messages::GetFullChat {
                chat_id: chat_id(admission.peer)?,
            })
            .await
            .map_err(read_error)?;
        let fresh = project(admission.scope, owner, admission.peer, response)?;
        active(wire, owner, admission, ticket).await?;
        Ok(fresh)
    })
    .await
}
pub(crate) async fn open(
    wire: &Wire,
    admission: Admission,
    ticket: &ModerationTicket,
) -> Result<ModerationView, Failure> {
    let owner = wire.session.owner()?.ok_or(Failure::Denied)?;
    load(wire, admission, owner, ticket).await.map(|(v, _)| v)
}
/// Call only after a deliberate UI confirmation of this exact view/index.
/// The one-shot ticket is claimed atomically with the final dispatch fence;
/// no bulk removal or automatic retry is supported.
#[cfg(test)]
pub(crate) async fn remove<T>(
    wire: &Wire,
    intent: &RemovalIntent<T>,
    admission: Admission,
) -> Result<ModerationOutcome, Failure> {
    remove_with(wire, intent, admission, || Ok(true)).await
}
pub(crate) async fn remove_with<T>(
    wire: &Wire,
    intent: &RemovalIntent<T>,
    admission: Admission,
    before_claim: impl FnOnce() -> Result<bool, Failure>,
) -> Result<ModerationOutcome, Failure> {
    let Selection {
        view: shown,
        index,
        ticket,
        ..
    } = intent.0.as_ref();
    let index = *index;
    if !ticket.pending() || shown.scope != admission.scope || shown.peer != admission.peer {
        return Err(Failure::Stale);
    }
    active(wire, shown.owner, admission, ticket).await?;
    if !shown.can_remove(index) {
        return Err(Failure::Denied);
    }
    let wanted = &shown.members[index];
    let (fresh, hashes) = load(wire, admission, shown.owner, ticket).await?;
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
    let lease = Lease::reserve_dispatch((shown.owner, shown.peer.0, wanted.id), ticket, || {
        let current = before_claim()?;
        Ok(current
            && admission.allowed
            && admission.ordered
            && wire.session.owner()? == Some(shown.owner)
            && wire.mutation_clear())
    })?;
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
    let (view, refresh_wait) = match load(wire, admission, shown.owner, ticket).await {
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

#[cfg(test)]
mod cancellation_tests {
    use super::*;
    #[test]
    fn cancellation_after_reservation_before_claim_releases_exact_fence() {
        let key = (900001, -900002, 900003);
        let consent = ModerationConsent::default();
        let ticket = consent.ticket();
        let result = Lease::reserve_dispatch(key, &ticket, || {
            // Deterministic cut: reserve succeeded, cancellation won before dispatch.
            assert!(blocked(key));
            consent.cancel();
            Ok(true)
        });
        assert!(matches!(result, Err(Failure::Stale)));
        assert!(!blocked(key));
        assert!(!ticket.claim());
        let next = ModerationConsent::default();
        let fresh = next.ticket();
        let lease = Lease::reserve_dispatch(key, &fresh, || Ok(true)).unwrap();
        assert!(!fresh.claim());
        next.cancel(); // Already dispatched; never release an uncertain mutation.
        assert!(blocked(key));
        lease.terminal();
    }
}
