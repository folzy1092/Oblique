// SPDX-License-Identifier: GPL-3.0-or-later
//! The current account's contact list, held in memory only. It lives as long
//! as the model, so a late reply can never match a newer request.
use super::{Model, dialog_search};
use oblique_telegram::contact_projection::{
    ContactInput, ContactProjection, ContactRow, MAX_PAGE_ROWS, PageKey, PageResult, Status,
};
use oblique_telegram::{Auth, Command, Contact, Failure, PeerId, Scope};
use zeroize::Zeroizing;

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
        }
    }

    pub fn state(&self) -> State {
        match (self.list.status(self.scope), &self.error) {
            (_, Some(error)) => State::Failed(error.clone()),
            (Status::Loading, _) => State::Loading,
            (Status::Ready, _) => State::Ready,
            _ => State::Idle,
        }
    }

    pub fn total(&self) -> usize {
        self.list.rows(self.scope).len()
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
                PageResult::Complete => return self.filter(),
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
    }
}

impl Model {
    /// Ask once when the page opens. A failure waits for the user.
    pub fn open_contacts(&mut self) {
        if self.contacts.state() == State::Idle {
            self.request_contacts();
        }
    }

    pub fn request_contacts(&mut self) {
        if self.auth == Auth::Authorized
            && let Some(request) = self.contacts.begin()
        {
            self.commands.push(Command::Contacts { request });
        }
    }

    /// A contact is only a name. The loaded chat decides what may be opened.
    pub fn open_contact(&mut self, peer: PeerId) -> bool {
        let Some(archived) = self.dialog(peer).map(|dialog| dialog.archived) else {
            return false;
        };
        self.split_pick = false;
        if self.archived != archived {
            self.select_folder(archived);
        }
        self.open(peer);
        true
    }
}
