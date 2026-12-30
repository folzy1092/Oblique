// SPDX-License-Identifier: GPL-3.0-or-later
//! A result page and a read-only context window never enter the read interval.
use super::{Auth, Command, Message, MessageId, Model, PeerId, Timeline};
use oblique_telegram::Failure;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Find {
    First,
    Older,
    Newer,
    Around(MessageId),
}

#[derive(Default)]
pub(crate) struct Search {
    // IDs, not page copies. Older pages are fetched again on demand.
    pub(crate) offsets: Vec<MessageId>,
    pub(crate) next: Option<MessageId>,
    pub(crate) shown: bool,
    pub(crate) context: Option<MessageId>,
    pub(crate) neighbors: Vec<Message>,
    pub(crate) center: bool,
    pub(crate) retry: Option<Find>,
    pub(crate) unavailable: bool,
    pending: Option<(u64, Find)>,
    pub(crate) revision: u64,
}

impl Timeline {
    pub(crate) fn reset_search(&mut self) {
        self.results = Vec::new();
        self.finding = false;
        self.search = Search::default();
    }
    pub(crate) fn leave_context(&mut self) {
        self.search.context = None;
        self.search.neighbors = Vec::new();
        self.search.center = false;
        self.search.unavailable = false;
        self.search.retry = None;
        if matches!(self.search.pending, Some((_, Find::Around(_)))) {
            self.finding = false;
            self.search.pending = None;
        }
    }

    pub(super) fn remove_matches(&mut self, changed: impl Fn(&Message) -> bool) {
        self.results.retain(|r| !changed(r));
        self.search.neighbors.retain(|r| !changed(r));
        let target = self.search.context.or_else(|| {
            match self.search.pending.map(|x| x.1).or(self.search.retry) {
                Some(Find::Around(id)) => Some(id),
                _ => None,
            }
        });
        if target.is_some_and(|id| !self.results.iter().any(|r| r.id == id)) {
            self.leave_context();
            self.search.unavailable = true;
        }
    }
    pub(super) fn search_page(
        &mut self,
        peer: PeerId,
        request: u64,
        next: Option<MessageId>,
        mut messages: Vec<Message>,
    ) {
        let Some((token, intent)) = self.search.pending else {
            return;
        };
        if token != request {
            return;
        }
        self.finding = false;
        self.search.pending = None;
        self.search.revision = request;
        messages.retain(|r| r.peer == peer && r.id.0 > 0);
        messages.sort_unstable_by_key(|r| std::cmp::Reverse(r.id.0));
        messages.dedup_by_key(|r| r.id);
        match intent {
            Find::First => self.search.offsets.clear(),
            Find::Older => {
                let Some(next) = self.search.next else { return };
                self.search.offsets.push(next);
            }
            Find::Newer => {
                self.search.offsets.pop();
            }
            Find::Around(id) => {
                let Some(row) = messages.iter().find(|r| r.id == id) else {
                    self.results.retain(|r| r.id != id);
                    self.search.unavailable = true;
                    return;
                };
                if !self
                    .results
                    .iter()
                    .any(|r| r.id == id && r.text == row.text)
                {
                    self.results.retain(|r| r.id != id);
                    self.search.unavailable = true;
                    return;
                }
                messages.reverse();
                self.search.neighbors = messages;
                self.search.context = Some(id);
                self.search.center = true;
                return;
            }
        }
        let advances = |id: MessageId| self.search.offsets.last().is_none_or(|last| id.0 < last.0);
        messages.retain(|m| advances(m.id));
        self.search.next = next.filter(|n| n.0 > 0 && advances(*n));
        self.search.shown = true;
        self.results = messages;
    }
}

impl Model {
    pub(crate) fn find(&mut self, peer: PeerId, intent: Find) {
        if self.auth != Auth::Authorized
            || (self.primary != Some(peer) && self.secondary != Some(peer))
            || self.group_unavailable(peer)
        {
            return;
        }
        let Some(t) = self.timelines.get_mut(&peer) else {
            return;
        };
        if t.finding || t.query.trim().is_empty() {
            return;
        }
        let request = self.next_request + 1;
        let command = match intent {
            Find::Around(around) => {
                if !t
                    .results
                    .iter()
                    .any(|m| m.peer == peer && m.id == around && around.0 > 0)
                {
                    return;
                }
                Command::SearchContext {
                    peer,
                    request,
                    around,
                }
            }
            _ => {
                let before = match intent {
                    Find::First => None,
                    Find::Older => {
                        let Some(id) = t.search.next else { return };
                        Some(id)
                    }
                    Find::Newer if !t.search.offsets.is_empty() => {
                        t.search.offsets.iter().rev().nth(1).copied()
                    }
                    _ => return,
                };
                Command::Search {
                    peer,
                    request,
                    before,
                    query: t.query.trim().to_owned(),
                }
            }
        };
        if intent == Find::First {
            t.reset_search()
        } else {
            t.leave_context()
        }
        self.next_request = request;
        t.finding = true;
        t.passive = true;
        t.search.pending = Some((request, intent));
        self.commands.push(command);
    }

    pub(super) fn find_failed(&mut self, peer: PeerId, request: u64, error: Failure) {
        let Some(t) = self.timelines.get_mut(&peer) else {
            return;
        };
        if let Some((token, intent)) = t.search.pending
            && token == request
        {
            t.finding = false;
            t.search.pending = None;
            t.search.retry = Some(intent);
            self.network_error(error);
        }
    }

    #[cfg(feature = "lab")]
    pub(crate) fn fixture_find(
        &mut self,
        peer: PeerId,
        request: u64,
        query: Option<&str>,
        offset: Option<MessageId>,
    ) {
        let Some(t) = self.timelines.get_mut(&peer) else {
            return;
        };
        let (messages, next) = if let Some(query) = query {
            let query = query.to_lowercase();
            let end = offset.map_or(t.rows.len(), |id| t.rows.partition_point(|m| m.id.0 < id.0));
            let mut rows = t
                .rows
                .range(..end)
                .rev()
                .filter(|m| super::dialog_search::contains(&m.text, &query));
            let visible: Vec<_> = rows.by_ref().take(50).cloned().collect();
            let more = rows.next().and_then(|_| visible.last().map(|m| m.id));
            (visible, more)
        } else if let Some(id) = offset {
            let i = t.rows.partition_point(|m| m.id.0 < id.0);
            (
                t.rows
                    .range(i.saturating_sub(10)..(i + 11).min(t.rows.len()))
                    .cloned()
                    .collect(),
                None,
            )
        } else {
            return;
        };
        t.search_page(peer, request, next, messages);
    }
}
