// SPDX-License-Identifier: GPL-3.0-or-later
//! Authoritative read-only Telegram folder snapshot. The user sees only
//! currently loaded dialogs, never a claim that the complete list is loaded.
//!
//! The TL variant mapping and explicit-filter precedence are adapted from
//! Oxigram, commit 4c0445b14c6d3fb0b205690aef258637c3e23508:
//! core/src/chats.rs and native/src/folders.rs.
//!
//! MIT License
//! Copyright (c) 2026 Timon2306
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//! The above copyright notice and this permission notice shall be included in all
//! copies or substantial portions of the Software.
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE.

use crate::{PeerId, Scope};
use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::types::PeerId as Id;
use std::collections::{HashMap, HashSet};

pub const MAX_FOLDERS: usize = 100;
pub const MAX_REFS: usize = 20_000;
pub const MAX_DIALOGS: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TabId {
    All,
    Folder(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    Budget,
    Malformed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rules {
    pub contacts: bool,
    pub non_contacts: bool,
    pub bots: bool,
    pub groups: bool,
    pub channels: bool,
    pub exclude_archived: bool,
    pub exclude_muted: bool,
    pub exclude_read: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Contact,
    NonContact,
    Bot,
    Group,
    Channel,
    Community,
    Unknown,
}

impl Kind {
    /// Bot classification has precedence; incomplete/min records stay unknown.
    pub fn user(bot: Option<bool>, contact: Option<bool>) -> Self {
        match (bot, contact) {
            (Some(true), _) => Self::Bot,
            (Some(false), Some(true)) => Self::Contact,
            (Some(false), Some(false)) => Self::NonContact,
            _ => Self::Unknown,
        }
    }
}

/// Each field must be derived from authoritative, current account metadata.
/// A missing entity or incomplete/min record isn't a negative fact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DialogFacts {
    pub peer: PeerId,
    pub kind: Kind,
    pub archived: Option<bool>,
    pub muted: Option<bool>,
    /// True only when the unread badge and explicit unread mark are both clear.
    /// Callers may conservatively incorporate a visible fake-unread hold into
    /// this value; the default represents server truth, not a local guess.
    pub read: Option<bool>,
    pub has_unread_mention: Option<bool>,
    /// What orders the chat: the date of its last message, also after that
    /// has been deleted, or the time at which the user's own one was sent.
    pub activity_date: Option<i32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Count {
    pub chats: u32,
    pub muted: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Membership {
    Included,
    Excluded,
    Unknown,
}

pub struct Folder {
    id: i32,
    title: String,
    pinned: Vec<PeerId>,
    pin_rank: HashMap<PeerId, usize>,
    include: HashSet<PeerId>,
    exclude: HashSet<PeerId>,
    rules: Rules,
}

impl Folder {
    pub fn id(&self) -> i32 {
        self.id
    }
    pub fn title(&self) -> &str {
        &self.title
    }
    pub fn pinned(&self) -> &[PeerId] {
        &self.pinned
    }
    /// Whether chats which the folder does not name can belong to it.
    fn has_types(&self) -> bool {
        let r = self.rules;
        r.contacts || r.non_contacts || r.bots || r.groups || r.channels
    }

    pub fn membership(&self, facts: DialogFacts) -> Membership {
        use Membership::*;
        if self.exclude.contains(&facts.peer) {
            return Excluded;
        }
        if self.pin_rank.contains_key(&facts.peer) || self.include.contains(&facts.peer) {
            return Included;
        }
        let r = self.rules;
        // These are partial, three-valued facts. A confirmed negative
        // gate wins; missing metadata must not become a false value.
        let kind = match facts.kind {
            Kind::Contact => Some(r.contacts),
            Kind::NonContact => Some(r.non_contacts),
            Kind::Bot => Some(r.bots),
            Kind::Group => Some(r.groups),
            Kind::Channel => Some(r.channels),
            Kind::Community => Some(false),
            // A group is never a person, and nobody can tell more about one
            // whose type Telegram did not name.
            Kind::Unknown if facts.peer.0 < 0 || !self.has_types() => Some(false),
            Kind::Unknown => None,
        };
        // Telegram's muted exception applies to unread mentions in a
        // confirmed nonarchived chat. An unread mention also keeps a read
        // chat included. The user-facing unread mark/hold may be folded
        // into read by the adapter, never automatically changed here.
        let unarchived = facts.archived.map(|value| !value);
        let mention_unarchived = known_and(facts.has_unread_mention, unarchived);
        let mute = if r.exclude_muted {
            known_or(facts.muted.map(|value| !value), mention_unarchived)
        } else {
            Some(true)
        };
        let read = if r.exclude_read {
            known_or(facts.read.map(|value| !value), facts.has_unread_mention)
        } else {
            Some(true)
        };
        let archive = if r.exclude_archived {
            unarchived
        } else {
            Some(true)
        };
        let gates = [kind, mute, read, archive];
        if gates.contains(&Some(false)) {
            Excluded
        } else if gates.contains(&None) {
            Unknown
        } else {
            Included
        }
    }
}

fn known_and(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn known_or(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

fn input_id(peer: &e::InputPeer, own: PeerId) -> Result<PeerId, Invalid> {
    use e::InputPeer as I;
    let id = match peer {
        I::PeerSelf => return Ok(own),
        I::User(p) if p.user_id > 0 => Id::user(p.user_id),
        I::UserFromMessage(p) if p.user_id > 0 => Id::user(p.user_id),
        I::Chat(p) if p.chat_id > 0 => Id::chat(p.chat_id),
        I::Channel(p)
            if p.channel_id > 0 && p.channel_id.checked_add(1_000_000_000_000).is_some() =>
        {
            Id::channel(p.channel_id)
        }
        I::ChannelFromMessage(p)
            if p.channel_id > 0 && p.channel_id.checked_add(1_000_000_000_000).is_some() =>
        {
            Id::channel(p.channel_id)
        }
        _ => return Err(Invalid::Malformed),
    };
    id.and_then(Id::bot_api_dialog_id)
        .map(PeerId)
        .ok_or(Invalid::Malformed)
}

fn title(raw: e::TextWithEntities) -> Result<String, Invalid> {
    let e::TextWithEntities::Entities(value) = raw;
    if value.text.len() > 4096 {
        return Err(Invalid::Budget);
    }
    let clean: String = value
        .text
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(120)
        .collect();
    Ok(match clean.trim() {
        "" => "Папка".to_owned(),
        name => name.to_owned(),
    })
}

fn peers(raw: &[e::InputPeer], own: PeerId, budget: &mut usize) -> Result<Vec<PeerId>, Invalid> {
    *budget = budget
        .checked_add(raw.len())
        .filter(|n| *n <= MAX_REFS)
        .ok_or(Invalid::Budget)?;
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for p in raw {
        // It names nobody.
        if matches!(p, e::InputPeer::Empty) {
            continue;
        }
        let id = input_id(p, own)?;
        if seen.insert(id) {
            result.push(id);
        }
    }
    Ok(result)
}

/// How to ask for the chats which the folders name. It stays in the worker.
pub(crate) type References = HashMap<PeerId, e::InputPeer>;

pub(crate) fn references(response: &e::messages::DialogFilters, own: PeerId) -> References {
    let e::messages::DialogFilters::Filters(found) = response;
    let named = found.filters.iter().flat_map(|raw| match raw {
        e::DialogFilter::Default => [&[][..], &[]],
        e::DialogFilter::Filter(f) => [&f.pinned_peers[..], &f.include_peers],
        e::DialogFilter::Chatlist(f) => [&f.pinned_peers[..], &f.include_peers],
    });
    named
        .flatten()
        .filter_map(|peer| Some((input_id(peer, own).ok()?, peer.clone())))
        .collect()
}

pub enum Tab {
    All,
    Folder(Box<Folder>),
}

impl Tab {
    pub fn id(&self) -> TabId {
        match self {
            Self::All => TabId::All,
            Self::Folder(f) => TabId::Folder(f.id()),
        }
    }
}

pub struct FolderSet {
    tabs: Vec<Tab>,
}

impl FolderSet {
    /// This official method returns a complete filter snapshot, not pages.
    /// No peer access hashes or invite links leave with it.
    pub fn from_tl(response: e::messages::DialogFilters, own: PeerId) -> Result<Self, Invalid> {
        if own.0 <= 0 || Id::user(own.0).is_none() {
            return Err(Invalid::Malformed);
        }
        let e::messages::DialogFilters::Filters(found) = response;
        if found.filters.len() > MAX_FOLDERS {
            return Err(Invalid::Budget);
        }
        let mut tabs = Vec::new();
        let mut seen = HashSet::new();
        let mut budget = 0;
        for raw in found.filters {
            let (id, name, pins, include, exclude, rules) = match raw {
                e::DialogFilter::Default => {
                    if !seen.insert(TabId::All) {
                        return Err(Invalid::Malformed);
                    }
                    tabs.push(Tab::All);
                    continue;
                }
                e::DialogFilter::Filter(f) => (
                    f.id,
                    f.title,
                    f.pinned_peers,
                    f.include_peers,
                    f.exclude_peers,
                    Rules {
                        contacts: f.contacts,
                        non_contacts: f.non_contacts,
                        bots: f.bots,
                        groups: f.groups,
                        channels: f.broadcasts,
                        exclude_archived: f.exclude_archived,
                        exclude_muted: f.exclude_muted,
                        exclude_read: f.exclude_read,
                    },
                ),
                e::DialogFilter::Chatlist(f) => (
                    f.id,
                    f.title,
                    f.pinned_peers,
                    f.include_peers,
                    Vec::new(),
                    Rules::default(),
                ),
            };
            if id <= 0 || !seen.insert(TabId::Folder(id)) {
                return Err(Invalid::Malformed);
            }
            let name = title(name)?;
            let pinned = peers(&pins, own, &mut budget)?;
            let include = peers(&include, own, &mut budget)?.into_iter().collect();
            let exclude = peers(&exclude, own, &mut budget)?.into_iter().collect();
            let pin_rank = pinned.iter().enumerate().map(|(i, p)| (*p, i)).collect();
            tabs.push(Tab::Folder(Box::new(Folder {
                id,
                title: name,
                pinned,
                pin_rank,
                include,
                exclude,
                rules,
            })));
        }
        if !seen.contains(&TabId::All) {
            tabs.insert(0, Tab::All);
        }
        Ok(Self { tabs })
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    /// Only Premium can move the whole list from the first place.
    pub(crate) fn all_first(&mut self) {
        self.tabs.sort_by_key(|tab| tab.id() != TabId::All);
    }

    /// Stable loaded-dialog projection: manual pins first in folder order,
    /// then included rows by known latest activity. Unknown/tied dates keep
    /// their input order; a global-only pin cannot become a folder pin.
    /// Unknown facts are withheld and named, never coerced to non-contact.
    pub fn select(&self, tab: TabId, loaded: &[DialogFacts]) -> Result<Visible, Invalid> {
        if loaded.len() > MAX_DIALOGS {
            return Err(Invalid::Budget);
        }
        let selected = self
            .tabs
            .iter()
            .find(|t| t.id() == tab)
            .ok_or(Invalid::Malformed)?;
        let mut seen = HashSet::new();
        let mut ranked = Vec::new();
        let mut unknown = Vec::new();
        for facts in loaded {
            if !seen.insert(facts.peer) {
                return Err(Invalid::Malformed);
            }
            if facts.peer.0 == 0 || Id::from_bot_api_dialog_id(facts.peer.0).is_none() {
                return Err(Invalid::Malformed);
            }
            let (member, rank) = match selected {
                Tab::All => (
                    match facts.archived {
                        Some(false) => Membership::Included,
                        Some(true) => Membership::Excluded,
                        None => Membership::Unknown,
                    },
                    usize::MAX,
                ),
                Tab::Folder(f) => (
                    f.membership(*facts),
                    f.pin_rank.get(&facts.peer).copied().unwrap_or(usize::MAX),
                ),
            };
            match member {
                Membership::Included => {
                    let date = if matches!(selected, Tab::Folder(_)) {
                        facts.activity_date.filter(|d| *d > 0)
                    } else {
                        None
                    };
                    ranked.push((rank, date, facts.peer));
                }
                Membership::Unknown => unknown.push(facts.peer),
                Membership::Excluded => {}
            }
        }
        ranked.sort_by_key(|(rank, date, _)| (*rank, std::cmp::Reverse(*date)));
        Ok(Visible {
            peers: ranked.into_iter().map(|(_, _, p)| p).collect(),
            unknown,
        })
    }
}

/// A subset of loaded dialogs, not server totals.
pub struct Visible {
    pub peers: Vec<PeerId>,
    /// Loaded chats of which it is not known whether they belong here.
    pub unknown: Vec<PeerId>,
}

/// Keep authentication, timeout and server permission in the existing worker.
/// Adapters invoke this only for an explicitly active authenticated account.
pub fn request() -> f::messages::GetDialogFilters {
    f::messages::GetDialogFilters {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    scope: Scope,
    request: u64,
}

impl Ticket {
    pub fn scope(self) -> Scope {
        self.scope
    }
    pub fn request_id(self) -> u64 {
        self.request
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LoadStatus {
    #[default]
    Inactive,
    Idle,
    Loading,
    Ready,
    Failed,
}

#[derive(Default)]
pub struct FolderBook {
    active: Option<Scope>,
    max_generation: u64,
    request: u64,
    pending: Option<Ticket>,
    snapshot: Option<FolderSet>,
    selected: Option<TabId>,
    /// The folder which was open when the connection ended.
    wanted: Option<TabId>,
    status: LoadStatus,
}

impl FolderBook {
    /// Scope generations are monotonically increasing in Oblique; reject ABA
    /// and stale account switches rather than showing old rows.
    pub fn activate(&mut self, scope: Scope) -> bool {
        if self.active == Some(scope) {
            if self.status == LoadStatus::Inactive {
                self.status = LoadStatus::Idle;
            }
            return true;
        }
        if !(1..=100).contains(&scope.account.0) || scope.generation <= self.max_generation {
            return false;
        }
        self.deactivate();
        self.active = Some(scope);
        self.max_generation = scope.generation;
        self.status = LoadStatus::Idle;
        true
    }

    pub fn deactivate(&mut self) {
        self.active = None;
        self.pending = None;
        self.snapshot = None;
        self.selected = None;
        self.wanted = None;
        self.status = LoadStatus::Inactive;
    }

    pub fn forget_choice(&mut self) {
        self.wanted = None;
    }

    /// A disconnected worker can reauthorize in the same model scope.
    /// Drop all private presentation and pending results but do not reset
    /// the request counter or accept old tickets.
    pub fn suspend(&mut self, scope: Scope) {
        if self.active == Some(scope) {
            self.wanted = self.selected.or(self.wanted);
            self.pending = None;
            self.snapshot = None;
            self.selected = None;
            self.status = LoadStatus::Inactive;
        }
    }

    /// The answer of a lost connection never comes, but the folders stay on
    /// the screen until the next one.
    pub fn interrupt(&mut self, scope: Scope) {
        if self.active == Some(scope) {
            self.pending = None;
            if self.status == LoadStatus::Loading {
                self.status = LoadStatus::Idle;
            }
        }
    }

    /// The open folder. None for the ordinary list.
    fn folder(&self, scope: Scope) -> Option<&Folder> {
        let id = self.selected(scope)?;
        self.tabs(scope).iter().find_map(|tab| match tab {
            Tab::Folder(folder) if tab.id() == id => Some(&**folder),
            _ => None,
        })
    }

    pub fn filters_muted(&self, scope: Scope) -> bool {
        self.folder(scope).is_some_and(|f| f.rules.exclude_muted)
    }

    /// Whether this chat may be in the open folder only by its unread mention.
    pub fn needs_mention(&self, scope: Scope, facts: DialogFacts) -> bool {
        let unknown = DialogFacts {
            has_unread_mention: None,
            ..facts
        };
        self.folder(scope)
            .is_some_and(|f| f.membership(unknown) == Membership::Unknown)
    }

    /// Whether pages of the list, or of the archive, can bring chats of the
    /// open folder. Those which it names are read by themselves.
    pub fn needs_pages(&self, scope: Scope, archived: bool) -> bool {
        self.folder(scope)
            .is_some_and(|f| f.has_types() && !(archived && f.rules.exclude_archived))
    }

    /// The chats which the open folder names, the pinned ones first.
    pub fn named(&self, scope: Scope) -> impl Iterator<Item = PeerId> {
        let folder = self.folder(scope).into_iter();
        folder.flat_map(|f| f.pinned.iter().chain(&f.include).copied())
    }

    pub fn is_pinned(&self, scope: Scope, peer: PeerId) -> bool {
        self.folder(scope)
            .is_some_and(|f| f.pin_rank.contains_key(&peer))
    }

    pub fn loading(&self, scope: Scope) -> bool {
        self.active == Some(scope) && self.pending.is_some()
    }

    pub fn begin(&mut self, scope: Scope) -> Option<Ticket> {
        if self.active != Some(scope) || self.status == LoadStatus::Inactive {
            return None;
        }
        let next = self.request.checked_add(1)?;
        let ticket = Ticket {
            scope,
            request: next,
        };
        self.request = next;
        self.pending = Some(ticket);
        if self.snapshot.is_none() {
            self.status = LoadStatus::Loading;
        }
        Some(ticket)
    }

    /// The same for chats, which says nothing about the folders themselves.
    pub fn begin_chats(&mut self, scope: Scope) -> Option<Ticket> {
        let status = self.status;
        let ticket = self.begin(scope)?;
        self.status = status;
        Some(ticket)
    }

    pub fn complete(&mut self, ticket: Ticket, snapshot: Result<FolderSet, Invalid>) -> bool {
        if self.active != Some(ticket.scope) || self.pending != Some(ticket) {
            return false;
        }
        self.pending = None;
        match snapshot {
            Ok(set) => {
                let known = |id: &TabId| set.tabs().iter().any(|t| t.id() == *id);
                let wanted = self.selected.or(self.wanted.take());
                self.selected = Some(wanted.filter(known).unwrap_or(TabId::All));
                self.snapshot = Some(set);
                self.status = LoadStatus::Ready;
            }
            // The last known folders are still better than none.
            Err(_) if self.snapshot.is_some() => {}
            Err(_) => {
                self.selected = None;
                self.status = LoadStatus::Failed;
            }
        }
        true
    }

    /// The answer about chats, not about the folders themselves.
    pub fn finish(&mut self, ticket: Ticket) -> bool {
        self.active == Some(ticket.scope) && self.pending.take_if(|p| *p == ticket).is_some()
    }

    pub fn status(&self, scope: Scope) -> LoadStatus {
        if self.active == Some(scope) {
            self.status
        } else {
            LoadStatus::Inactive
        }
    }

    pub fn tabs(&self, scope: Scope) -> &[Tab] {
        if self.active != Some(scope) {
            return &[];
        }
        self.snapshot.as_ref().map_or(&[], FolderSet::tabs)
    }

    /// How many of these chats each tab has, in the order of `tabs`, and how
    /// many of them are muted. Only what is known for certain counts. A folder
    /// shows no chats beyond its limit, so only the first `near` count there.
    pub fn count(&self, scope: Scope, chats: &[DialogFacts], near: usize) -> Vec<Count> {
        let has = |tab: &Tab, chat: DialogFacts| match tab {
            Tab::All => chat.archived == Some(false),
            Tab::Folder(folder) => folder.membership(chat) == Membership::Included,
        };
        let count = |tab: &Tab| {
            let mut count = Count::default();
            let limit = if matches!(tab, Tab::All) {
                chats.len()
            } else {
                near
            };
            for chat in chats.iter().take(limit).filter(|chat| has(tab, **chat)) {
                count.chats += 1;
                count.muted += u32::from(chat.muted == Some(true));
            }
            count
        };
        self.tabs(scope).iter().map(count).collect()
    }

    /// Leaving a custom folder for the ordinary/archive navigation is an
    /// explicit user choice even while a refresh has no visible snapshot.
    pub fn choose_standard(&mut self, scope: Scope) {
        self.wanted = None;
        if self.active == Some(scope) && self.status != LoadStatus::Inactive {
            self.selected = Some(TabId::All);
        }
    }

    pub fn choose(&mut self, scope: Scope, id: TabId) -> bool {
        if !self.tabs(scope).iter().any(|t| t.id() == id) {
            return false;
        }
        self.selected = Some(id);
        true
    }

    pub fn selected(&self, scope: Scope) -> Option<TabId> {
        if self.active == Some(scope) && self.status == LoadStatus::Ready {
            self.selected
        } else {
            None
        }
    }

    pub fn visible(
        &self,
        scope: Scope,
        loaded: &[DialogFacts],
    ) -> Option<Result<Visible, Invalid>> {
        let selected = self.selected(scope)?;
        Some(self.snapshot.as_ref()?.select(selected, loaded))
    }
}

/// The authoritative entity/mention subset attached to a loaded dialog page.
/// No access hashes, titles, phone numbers or message contents are retained.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DialogMetadata {
    pub peer: PeerId,
    pub kind: Kind,
    pub has_unread_mention: Option<bool>,
    /// (top message ID, authoritative Unix second), not a message body. After
    /// a loss, as with the kind of a person, only Telegram's own answer can
    /// tell it again.
    pub activity: Option<(i32, i32)>,
}

#[derive(Default)]
pub(crate) struct MetadataCache {
    rows: HashMap<PeerId, DialogMetadata>,
    /// Chats with news which no list has shown yet.
    unlisted: HashSet<PeerId>,
}

impl MetadataCache {
    /// Overlapping pages never undo a later live observation.
    pub(crate) fn page(&mut self, rows: Vec<DialogMetadata>) -> Vec<DialogMetadata> {
        let mut added = Vec::new();
        for row in rows {
            if self.rows.len() == MAX_DIALOGS {
                break;
            }
            if let std::collections::hash_map::Entry::Vacant(slot) = self.rows.entry(row.peer) {
                slot.insert(row);
                added.push(row);
            }
        }
        added
    }

    /// The account has left or deleted this chat. It may come back as new.
    pub(crate) fn forget(&mut self, peer: PeerId) {
        self.rows.remove(&peer);
    }

    pub(crate) fn take_unlisted(&mut self) -> Vec<PeerId> {
        std::mem::take(&mut self.unlisted).into_iter().collect()
    }

    pub(crate) fn snapshot(&self) -> Vec<DialogMetadata> {
        self.rows.values().copied().collect()
    }

    /// A direct, unscheduled send can receive an authoritative date before
    /// Telegram delivers the matching live projection. Only a loaded peer's
    /// newer head is relevant; an equal or older receipt never re-dates it.
    pub(crate) fn sent_at(&mut self, peer: PeerId, id: i32, date: i32) -> Option<DialogMetadata> {
        if id <= 0 || date <= 0 {
            return None;
        }
        let row = self.rows.get_mut(&peer)?;
        if row.activity.is_some_and(|(old, _)| old >= id) {
            return None;
        }
        row.activity = Some((id, date));
        Some(*row)
    }

    /// A skipped history interval may contain a new top or unread mention.
    pub(crate) fn history_reset(&mut self, peer: Option<PeerId>) {
        for row in self.rows.values_mut() {
            if peer.is_none_or(|peer| peer == row.peer) {
                row.has_unread_mention = None;
                row.activity = None;
            }
        }
    }

    /// Telegram's own answer about these chats replaces what was known, but an
    /// incomplete person or a missing message says nothing.
    pub(crate) fn answered(&mut self, rows: Vec<DialogMetadata>) -> Vec<DialogMetadata> {
        let mut fresh = Vec::with_capacity(rows.len());
        for mut row in rows {
            if let Some(known) = self.rows.get(&row.peer) {
                if row.kind == Kind::Unknown {
                    row.kind = known.kind;
                }
                row.activity = row.activity.or(known.activity);
            } else if self.rows.len() == MAX_DIALOGS {
                continue;
            }
            self.rows.insert(row.peer, row);
            fresh.push(row);
        }
        fresh
    }

    /// The own deletion comes back without its numbers.
    pub(crate) fn deleted(&mut self, peer: PeerId, ids: &[i32]) -> Option<DialogMetadata> {
        let row = self.rows.get_mut(&peer)?;
        let last = row.activity.take_if(|(last, _)| ids.contains(last));
        // Any of them may have been the one which mentions this account.
        let mention = row.has_unread_mention.take_if(|unread| *unread);
        (last.is_some() || mention.is_some()).then_some(*row)
    }

    /// The UI sees only loaded metadata. Unmentioned new messages cannot
    /// invalidate known mention state; reads/deletions cannot create an
    /// unread mention, so only existing positive facts can become unknown.
    pub(crate) fn observe<'a>(
        &mut self,
        users: &[e::User],
        updates: impl IntoIterator<Item = &'a e::Update>,
    ) -> (Vec<DialogMetadata>, bool) {
        let mut user_kinds = HashMap::new();
        for user in users {
            if let e::User::User(user) = user
                && !user.min
                && self.rows.contains_key(&PeerId(user.id))
            {
                let kind = Kind::user(Some(user.bot), Some(user.contact));
                user_kinds
                    .entry(PeerId(user.id))
                    .and_modify(|previous| {
                        if *previous != kind {
                            *previous = Kind::Unknown;
                        }
                    })
                    .or_insert(kind);
            }
        }
        let mut changed = HashSet::new();
        let mut clear = HashSet::new();
        let mut clear_nonchannel = false;
        let mut deleted_nonchannel = HashSet::new();
        let mut clear_nonchannel_activity = false;
        let mut filters_changed = false;
        for update in updates {
            use e::Update::*;
            match update {
                DialogFilter(_) | DialogFilterOrder(_) | DialogFilters => filters_changed = true,
                // Without the person itself nobody knows what has changed.
                User(u) => {
                    let peer = PeerId(u.user_id);
                    user_kinds.entry(peer).or_insert(Kind::Unknown);
                }
                PeerSettings(u) => {
                    if let e::Peer::User(user) = &u.peer {
                        let peer = PeerId(user.user_id);
                        user_kinds.entry(peer).or_insert(Kind::Unknown);
                    }
                }
                // The account may have joined it on another device.
                Channel(u) => self.unlisted.extend(metadata_channel(u.channel_id)),
                ReadMessagesContents(_) => clear_nonchannel = true,
                // Only the receipt of an own request, which names no messages.
                DeleteMessages(u) if u.messages.is_empty() => {}
                DeleteMessages(u) => {
                    clear_nonchannel = true;
                    if u.messages.len().saturating_add(deleted_nonchannel.len()) <= MAX_REFS {
                        deleted_nonchannel.extend(u.messages.iter().copied());
                    } else {
                        clear_nonchannel_activity = true;
                    }
                }
                ReadHistoryInbox(u) => {
                    if let Some(peer) = metadata_peer(&u.peer) {
                        clear.insert(peer);
                    }
                }
                ReadChannelInbox(u) => {
                    if let Some(peer) = metadata_channel(u.channel_id) {
                        clear.insert(peer);
                    }
                }
                ChannelReadMessagesContents(u) => {
                    if let Some(peer) = metadata_channel(u.channel_id) {
                        clear.insert(peer);
                    }
                }
                DeleteChannelMessages(u) => {
                    if let Some(peer) = metadata_channel(u.channel_id) {
                        clear.insert(peer);
                        if let Some(row) = self.rows.get_mut(&peer)
                            && row.activity.is_some_and(|(id, _)| u.messages.contains(&id))
                        {
                            row.activity = None;
                            changed.insert(peer);
                        }
                    }
                }
                NewMessage(t::UpdateNewMessage { message, .. })
                | NewChannelMessage(t::UpdateNewChannelMessage { message, .. }) => {
                    self.unlisted.extend(self.without_row(message));
                    self.observe_message(message, false, &mut changed, &mut clear)
                }
                EditMessage(u) => self.observe_message(&u.message, true, &mut changed, &mut clear),
                EditChannelMessage(u) => {
                    self.observe_message(&u.message, true, &mut changed, &mut clear)
                }
                _ => {}
            }
        }
        for (peer, kind) in user_kinds {
            if let Some(row) = self.rows.get_mut(&peer)
                && row.kind != kind
            {
                row.kind = kind;
                changed.insert(peer);
            }
        }
        if clear_nonchannel {
            for row in self
                .rows
                .values_mut()
                .filter(|r| r.peer.0 > -1_000_000_000_000)
            {
                if row.has_unread_mention == Some(true) {
                    row.has_unread_mention = None;
                    changed.insert(row.peer);
                }
                if row.activity.is_some_and(|(id, _)| {
                    clear_nonchannel_activity || deleted_nonchannel.contains(&id)
                }) {
                    row.activity = None;
                    changed.insert(row.peer);
                }
            }
        }
        for peer in clear {
            if let Some(row) = self.rows.get_mut(&peer)
                && row.has_unread_mention == Some(true)
            {
                row.has_unread_mention = None;
                changed.insert(peer);
            }
        }
        (
            changed
                .into_iter()
                .filter_map(|peer| self.rows.get(&peer).copied())
                .collect(),
            filters_changed,
        )
    }

    /// The chat of this message, if no list has shown it with a last message.
    /// Every kind of message counts, also one which gets no row of its own.
    fn without_row(&self, raw: &e::Message) -> Option<PeerId> {
        let (peer, ..) = raw_message_fact(raw)?;
        let known = self
            .rows
            .get(&peer)
            .is_some_and(|row| row.activity.is_some());
        (!known).then_some(peer)
    }

    fn observe_message(
        &mut self,
        raw: &e::Message,
        edited: bool,
        changed: &mut HashSet<PeerId>,
        clear: &mut HashSet<PeerId>,
    ) {
        let Some((peer, id, date, mention)) = raw_message_fact(raw) else {
            return;
        };
        if id <= 0 || date <= 0 {
            return;
        }
        let Some(row) = self.rows.get_mut(&peer) else {
            return;
        };
        if !edited && id > 0 && date > 0 && row.activity.is_none_or(|(old, _)| id > old) {
            row.activity = Some((id, date));
            changed.insert(peer);
        }
        if mention {
            if row.has_unread_mention != Some(true) {
                row.has_unread_mention = Some(true);
                changed.insert(peer);
            }
        } else if edited && row.has_unread_mention == Some(true) {
            // An edit may remove the last mention; a fresh dialog read can settle it.
            clear.insert(peer);
        }
    }
}

fn metadata_channel(id: i64) -> Option<PeerId> {
    (id > 0 && id.checked_add(1_000_000_000_000).is_some())
        .then(|| Id::channel(id))
        .flatten()
        .and_then(Id::bot_api_dialog_id)
        .map(PeerId)
}

fn metadata_peer(peer: &e::Peer) -> Option<PeerId> {
    match peer {
        e::Peer::User(u) if u.user_id > 0 => Some(PeerId(u.user_id)),
        e::Peer::Chat(c) if c.chat_id > 0 => Id::chat(c.chat_id)
            .and_then(Id::bot_api_dialog_id)
            .map(PeerId),
        e::Peer::Channel(c) => metadata_channel(c.channel_id),
        _ => None,
    }
}

fn raw_message_fact(message: &e::Message) -> Option<(PeerId, i32, i32, bool)> {
    match message {
        e::Message::Message(m) => Some((
            metadata_peer(&m.peer_id)?,
            m.id,
            m.date,
            !m.out && m.mentioned && m.media_unread,
        )),
        e::Message::Service(m) => Some((
            metadata_peer(&m.peer_id)?,
            m.id,
            m.date,
            !m.out && m.mentioned && m.media_unread,
        )),
        e::Message::Empty(_) => None,
    }
}

/// Synthetic folders 2, 3 and so on, excluded from production builds.
#[cfg(feature = "lab")]
pub fn lab_folders(folders: &[(&str, &[PeerId], Rules)]) -> FolderSet {
    let folder = |(id, &(title, pins, rules)): (i32, &(&str, &[PeerId], Rules))| {
        Tab::Folder(Box::new(Folder {
            id,
            title: title.into(),
            pinned: pins.to_vec(),
            pin_rank: pins.iter().enumerate().map(|(i, p)| (*p, i)).collect(),
            include: HashSet::new(),
            exclude: HashSet::new(),
            rules,
        }))
    };
    let tabs = (2..).zip(folders).map(folder);
    FolderSet {
        tabs: std::iter::once(Tab::All).chain(tabs).collect(),
    }
}

/// The same folders after another device has put one of them before the others.
#[cfg(feature = "lab")]
pub fn lab_moved_to_front(mut folders: FolderSet, id: i32) -> FolderSet {
    let front = |tab: &Tab| [TabId::Folder(id), TabId::All].contains(&tab.id());
    folders.tabs.sort_by_key(|tab| !front(tab));
    folders
}

/// The same folders with the tab of all chats behind so many of them, as an
/// account with Premium can have it.
#[cfg(feature = "lab")]
pub fn lab_all_at(mut folders: FolderSet, place: usize) -> FolderSet {
    let all = folders.tabs.remove(0);
    folders.tabs.insert(place, all);
    folders
}

#[cfg(feature = "lab")]
pub fn lab_ordered_folder(pins: &[PeerId]) -> FolderSet {
    lab_folders(&[("Тестовая папка", pins, Rules::default())])
}

#[cfg(feature = "lab")]
pub fn lab_rule_folder(rules: Rules) -> FolderSet {
    lab_folders(&[("Тестовая папка", &[], rules)])
}

#[cfg(test)]
mod history_gap_tests {
    use super::*;

    #[test]
    fn sent_date_only_advances_a_loaded_matching_peer_and_never_redates() {
        let peer = PeerId(7);
        let row = DialogMetadata {
            peer,
            kind: Kind::Contact,
            has_unread_mention: Some(false),
            activity: Some((20, 100)),
        };
        let mut cache = MetadataCache::default();
        cache.page(vec![row]);
        for (target, id, date) in [
            (PeerId(8), 21, 200),
            (peer, 21, 0),
            (peer, 0, 200),
            (peer, 20, 500),
            (peer, 19, 500),
        ] {
            assert!(cache.sent_at(target, id, date).is_none());
        }
        let updated = cache.sent_at(peer, 21, 200).unwrap();
        assert!(
            updated
                == DialogMetadata {
                    activity: Some((21, 200)),
                    ..row
                }
        );
        assert!(cache.sent_at(peer, 21, 600).is_none());
        assert!(cache.sent_at(peer, 20, 700).is_none());
        assert_eq!(cache.rows.len(), 1);
    }
    #[test]
    fn a_gap_loses_the_dates_of_its_chats_until_telegram_answers() {
        let a = PeerId(-1_000_000_000_007);
        let b = PeerId(2);
        let row = |peer| DialogMetadata {
            peer,
            kind: Kind::Contact,
            has_unread_mention: Some(true),
            activity: Some((20, 100)),
        };
        let lost = |peer| DialogMetadata {
            has_unread_mention: None,
            activity: None,
            ..row(peer)
        };
        let mut cache = MetadataCache::default();
        cache.page(vec![row(a), row(b)]);
        cache.history_reset(Some(a));
        assert!(cache.rows[&a] == lost(a) && cache.rows[&b] == row(b));
        // A repeated initial page cannot manufacture fresh evidence.
        assert!(cache.page(vec![row(a)]).is_empty());
        assert!(cache.rows[&a] == lost(a));
        // The answer may name an older message, and an incomplete one says
        // nothing about the kind and the date.
        let answer = DialogMetadata {
            kind: Kind::Unknown,
            activity: Some((19, 90)),
            ..row(a)
        };
        cache.answered(vec![answer]);
        assert!(
            cache.rows[&a]
                == DialogMetadata {
                    activity: Some((19, 90)),
                    ..row(a)
                }
        );
        cache.answered(vec![DialogMetadata {
            activity: None,
            ..answer
        }]);
        assert_eq!(cache.rows[&a].activity, Some((19, 90)));
        cache.history_reset(None);
        assert!(cache.rows.values().all(|r| *r == lost(r.peer)));
        assert_eq!(cache.rows.len(), 2);
    }
}
