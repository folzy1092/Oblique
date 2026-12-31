// SPDX-License-Identifier: GPL-3.0-or-later
//! The current account's contact list, held in memory only. It lives as long
//! as the model, so a late reply can never match a newer request.
use super::{MAX_DIALOGS, Model, dialog_search};
use oblique_telegram::contact_projection::{
    ContactInput, ContactProjection, ContactRow, MAX_PAGE_ROWS, PageKey, PageResult, Status,
};
use oblique_telegram::{Auth, Command, Contact, Dialog, Failure, PeerId, Scope};
use std::collections::{HashMap, HashSet};
use zeroize::Zeroizing;

pub mod people;
#[cfg(test)]
mod tests;

pub struct Contacts {
    scope: Scope,
    list: ContactProjection,
    pending: Option<PageKey>,
    error: Option<Failure>,
    pub query: Zeroizing<String>,
    applied: Zeroizing<String>,
    /// Indices into the sorted list which match the applied query.
    shown: Vec<usize>,
    lookup: Option<Lookup>,
    ready: Option<PeerId>,
    refused: Option<(PeerId, Failure)>,
    /// Loaded chats which no page has listed yet. They wait behind the pages.
    apart: HashSet<PeerId>,
    /// A chat which a notification waits for. It opens nothing.
    notice: Option<(u64, PeerId)>,
    pub people: people::People,
}

/// The only outstanding request for a chat outside the loaded pages.
struct Lookup {
    request: u64,
    sent: PeerId,
    /// The latest choice. None after the user has left or opened another chat.
    wanted: Option<PeerId>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum State {
    /// Not requested on this connection yet.
    Idle,
    Loading,
    Ready,
    Failed(Failure),
}

impl Contacts {
    pub fn new(scope: Scope) -> Self {
        let mut list = ContactProjection::default();
        list.activate(scope);
        Self {
            scope,
            list,
            pending: None,
            error: None,
            query: Default::default(),
            applied: Default::default(),
            shown: Vec::new(),
            lookup: None,
            ready: None,
            refused: None,
            apart: HashSet::new(),
            notice: None,
            people: Default::default(),
        }
    }

    pub fn state(&self) -> State {
        match (self.list.status(self.scope), &self.error) {
            (_, Some(error)) => State::Failed(*error),
            (Status::Loading, _) => State::Loading,
            (Status::Ready, _) => State::Ready,
            _ => State::Idle,
        }
    }

    pub fn total(&self) -> usize {
        self.list.rows(self.scope).len()
    }

    /// Everyone in the list, for a choice made from it earlier.
    pub(super) fn names(&self) -> HashMap<PeerId, &str> {
        let rows = self.list.rows(self.scope).iter();
        rows.map(|row| (row.peer, row.name().unwrap_or_default()))
            .collect()
    }

    /// Apply the text typed since the last frame and count matching rows.
    pub fn matching(&mut self) -> usize {
        let query = Zeroizing::new(self.query.trim().to_lowercase());
        if *query != *self.applied {
            self.applied = query;
            self.filter();
        }
        self.shown.len()
    }

    pub fn row(&self, index: usize) -> Option<&ContactRow> {
        self.list.rows(self.scope).get(*self.shown.get(index)?)
    }

    fn filter(&mut self) {
        self.shown.clear();
        let rows = self.list.rows(self.scope).iter().enumerate();
        self.shown.extend(
            rows.filter(|(_, row)| {
                self.applied.is_empty()
                    || row
                        .name()
                        .is_some_and(|name| dialog_search::contains(name, &self.applied))
            })
            .map(|(index, _)| index),
        );
    }

    fn begin(&mut self) -> Option<u64> {
        if self.pending.is_some() {
            return None;
        }
        self.shown = Vec::new();
        self.pending = self.list.begin(self.scope);
        self.error = self.pending.is_none().then_some(Failure::State);
        self.pending.map(PageKey::request)
    }

    fn take(&mut self, request: u64) -> Option<PageKey> {
        self.pending.take_if(|key| key.request() == request)
    }

    /// The worker sends one complete reply. Pages only keep the core's limits.
    pub(super) fn loaded(&mut self, request: u64, contacts: &[Contact]) {
        let Some(mut key) = self.take(request) else {
            return;
        };
        let mut rest = contacts;
        loop {
            let (page, next) = rest.split_at(rest.len().min(MAX_PAGE_ROWS));
            let page: Vec<_> = page
                .iter()
                .map(|contact| ContactInput {
                    peer: contact.peer,
                    display_name: &contact.name,
                    listed: true,
                })
                .collect();
            match self.list.apply(key, &page, !next.is_empty()) {
                PageResult::More(following) => (key, rest) = (following, next),
                PageResult::Complete => {
                    self.people.relisted();
                    return self.filter();
                }
                PageResult::Stale | PageResult::Limit => {
                    self.error = Some(Failure::Unsupported);
                    return;
                }
            }
        }
    }

    pub(super) fn failed(&mut self, request: u64, error: Failure) {
        if let Some(key) = self.take(request) {
            self.list.fail(key);
            self.error = Some(error);
        }
    }

    /// The connection is gone. Drop every name and the outstanding request,
    /// but keep counting requests from where this account stopped.
    pub(super) fn suspend(&mut self) {
        if let Some(key) = self.pending.take().or_else(|| self.list.begin(self.scope)) {
            self.list.fail(key);
        }
        self.error = None;
        self.query = Default::default();
        self.applied = Default::default();
        self.shown = Vec::new();
        self.lookup = None;
        self.ready = None;
        self.refused = None;
        self.apart = HashSet::new();
        self.notice = None;
        self.people.revoke();
    }

    pub(super) fn asking_for_notice(&self) -> bool {
        self.notice.is_some()
    }

    pub(super) fn ask_for_notice(&mut self, request: u64, peer: PeerId) {
        self.notice = Some((request, peer));
    }

    fn told_for_notice(&mut self, request: u64) -> Option<PeerId> {
        let (_, peer) = self.notice.take_if(|(asked, _)| *asked == request)?;
        Some(peer)
    }

    /// The person whose chat is being requested for the user.
    pub fn opening(&self) -> Option<PeerId> {
        self.lookup.as_ref()?.wanted
    }

    /// A chat which has arrived for a choice that still stands.
    pub fn take_ready(&mut self) -> Option<PeerId> {
        self.ready.take()
    }

    pub fn refused(&self) -> Option<(PeerId, Failure)> {
        self.refused
    }

    /// The user has chosen something else or left the page. A request already
    /// sent cannot be recalled, so its answer only loses its purpose.
    pub fn leave(&mut self) {
        if let Some(lookup) = &mut self.lookup {
            lookup.wanted = None;
        }
        self.ready = None;
        self.refused = None;
        self.people.leave();
    }

    /// The page decides where a chat belongs. Its content is already live.
    pub(super) fn place(&mut self, found: &mut Vec<Dialog>, listed: Dialog) -> Dialog {
        match found.iter().position(|row| row.peer == listed.peer) {
            Some(index) => {
                self.apart.remove(&listed.peer);
                found.remove(index)
            }
            None => listed,
        }
    }
}

impl Model {
    /// Ask once when the page opens. A failure waits for the user.
    pub fn open_contacts(&mut self) {
        if self.contacts.state() == State::Idle {
            self.request_contacts();
        }
    }

    pub(in crate::model) fn contacts_loaded(&mut self, request: u64, contacts: &[Contact]) {
        self.contacts.loaded(request, contacts);
        let people = &self.contacts.people;
        // Otherwise the user may not have read yet that something was unclear.
        if people.asked && !people.unsure() {
            self.drop_advice(people::UNCERTAIN);
        }
    }

    pub fn request_contacts(&mut self) {
        // The first list of a connection loads by itself.
        let asked = self.contacts.state() != State::Idle;
        if self.auth == Auth::Authorized
            && let Some(request) = self.contacts.begin()
        {
            self.contacts.people.asked = asked;
            self.commands.push(Command::Contacts { request });
        }
    }

    /// A contact is only a name. The loaded chat decides what may be opened.
    /// Without one, this explicit choice asks for it and opens nothing yet.
    pub fn open_contact(&mut self, peer: PeerId) -> bool {
        self.contacts.ready = None;
        self.contacts.refused = None;
        let Some(archived) = self.dialog(peer).map(|dialog| dialog.archived) else {
            match &mut self.contacts.lookup {
                Some(lookup) => lookup.wanted = Some(peer),
                None => self.look_up(peer),
            }
            return false;
        };
        self.contacts.leave();
        self.split_pick = false;
        if self.archived != archived {
            self.select_folder(archived);
        }
        self.open(peer);
        true
    }

    fn look_up(&mut self, peer: PeerId) {
        if self.auth != Auth::Authorized {
            return;
        }
        self.next_request += 1;
        let request = self.next_request;
        self.contacts.lookup = Some(Lookup {
            request,
            sent: peer,
            wanted: Some(peer),
        });
        self.commands.push(Command::PeerDialog { request, peer });
    }

    pub(super) fn found_dialog(&mut self, request: u64, dialog: Dialog) {
        if let Some(peer) = self.contacts.told_for_notice(request) {
            if dialog.peer == peer {
                self.insert_found(vec![dialog]);
            }
            return;
        }
        if let Some(peer) = self.settle_lookup(request) {
            if dialog.peer == peer {
                self.insert_found(vec![dialog]);
            }
            if self.indices.contains_key(&peer) {
                self.contacts.ready = Some(peer);
            } else {
                self.contacts.refused = Some((peer, Failure::Unsupported));
            }
        }
    }

    pub(super) fn lookup_failed(&mut self, request: u64, error: Failure) {
        if self.contacts.told_for_notice(request).is_some() {
            return;
        }
        if let Some(peer) = self.settle_lookup(request) {
            // A page may have listed the chat in the meantime.
            if self.dialog(peer).is_some() {
                self.contacts.ready = Some(peer);
            } else {
                self.contacts.refused = Some((peer, error));
            }
        }
    }

    /// The person this answer is still wanted for. A newer choice made while
    /// waiting gets its own request now, so two are never outstanding.
    fn settle_lookup(&mut self, request: u64) -> Option<PeerId> {
        let lookup = self.contacts.lookup.take_if(|l| l.request == request)?;
        let wanted = lookup.wanted?;
        if wanted == lookup.sent {
            return Some(wanted);
        }
        if self.dialog(wanted).is_some() {
            self.contacts.ready = Some(wanted);
        } else {
            self.look_up(wanted);
        }
        None
    }

    /// The account has just left or deleted this chat. An answer which is still
    /// on its way finds nobody who waits for it.
    pub(super) fn forget_found(&mut self, peer: PeerId) {
        let contacts = &mut self.contacts;
        contacts.apart.remove(&peer);
        contacts.ready.take_if(|ready| *ready == peer);
        contacts.refused.take_if(|(refused, _)| *refused == peer);
        let Some(lookup) = &mut contacts.lookup else {
            return;
        };
        lookup.wanted.take_if(|wanted| *wanted == peer);
        let (request, sent) = (lookup.request, lookup.sent);
        let queued =
            |c: &Command| matches!(c, Command::PeerDialog { request: id, .. } if *id == request);
        if sent == peer && self.commands.iter().any(queued) {
            self.commands.retain(|command| !queued(command));
            self.settle_lookup(request);
        }
    }

    /// Neither the page state nor the server's offsets change here.
    pub(super) fn insert_found(&mut self, found: Vec<Dialog>) {
        let known = self.dialogs.len();
        let mut pinned = false;
        for mut dialog in found {
            // A row from a page may already have received live updates.
            if self.indices.contains_key(&dialog.peer) || self.dialogs.len() >= MAX_DIALOGS {
                continue;
            }
            self.revoke_unavailable(&mut dialog);
            self.contacts.apart.insert(dialog.peer);
            self.folders.order.listed(dialog.peer);
            self.watch_preview(dialog.head.expires);
            pinned |= dialog.pinned;
            self.indices.insert(dialog.peer, self.dialogs.len());
            self.dialogs.push(dialog);
        }
        if pinned {
            self.arrange_pins();
        } else if self.dialogs.len() > known {
            self.reorder();
        }
    }

    /// Whether a page has put this chat where it stands.
    pub(super) fn paged(&self, peer: PeerId) -> bool {
        !self.contacts.apart.contains(&peer) && !self.folders.order.is_placed(peer)
    }

    /// Take the waiting rows of this folder out before its next page. The
    /// caller puts every one of them back and restores the indices.
    pub(super) fn lift_found(&mut self, archived: bool, page: &[Dialog]) -> Vec<Dialog> {
        let apart = &mut self.contacts.apart;
        if apart.is_empty() {
            return Vec::new();
        }
        let found: Vec<_> = self
            .dialogs
            .extract_if(.., |row| {
                if row.archived != archived || !apart.contains(&row.peer) {
                    return false;
                }
                if !row.pinned {
                    // Its date may have given it a place already.
                    return !self.folders.order.is_placed(row.peer);
                }
                // The pins have numbers, so this one stays unless the page
                // itself brings their order. Listed otherwise, it waits no more.
                let listed = page.iter().find(|listed| listed.peer == row.peer);
                let ordered = listed.is_some_and(|listed| listed.pinned);
                if listed.is_some() && !ordered {
                    apart.remove(&row.peer);
                }
                ordered
            })
            .collect();
        for row in &found {
            self.indices.remove(&row.peer);
            // The view must not travel behind the new page with its first row.
            self.dialog_anchor.take_if(|anchor| anchor.peer == row.peer);
        }
        found
    }
}
