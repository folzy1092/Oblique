// SPDX-License-Identifier: GPL-3.0-or-later
//! A result page and a read-only context window never enter the read interval.
use super::{Command, Message, MessageId, Model, PeerId, Timeline};
use oblique_telegram::Failure;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Find {
    First,
    Older,
    Newer,
    /// The same page of results once more.
    Again,
    Around(MessageId),
    /// Around a message which some header shows. No search has found it.
    Answered(MessageId),
}

#[derive(Default)]
pub(crate) struct Search {
    // IDs, not page copies. Older pages are fetched again on demand.
    pub(crate) offsets: Vec<MessageId>,
    pub(crate) next: Option<MessageId>,
    pub(crate) shown: bool,
    pub(crate) context: Option<MessageId>,
    pub(crate) neighbors: Vec<Message>,
    /// The context stands for `Find::Answered`.
    answered: bool,
    pub(crate) center: bool,
    pub(crate) retry: Option<Find>,
    pub(crate) unavailable: bool,
    pending: Option<(u64, Find)>,
    /// A page of results which is still on its way behind an answered message.
    behind: Option<(u64, Find)>,
    pub(crate) revision: u64,
}

impl Search {
    /// An answered message is being shown or looked for. That needs neither the
    /// field for a search nor its results.
    pub(crate) fn answered(&self) -> bool {
        let intent = self.pending.map(|(_, intent)| intent).or(self.retry);
        self.answered || matches!(intent, Some(Find::Answered(_)))
    }

    /// The answered message which is on its way to the screen.
    pub(super) fn target(&self) -> Option<MessageId> {
        match self.pending {
            Some((_, Find::Answered(id))) => Some(id),
            _ => None,
        }
    }

    /// Results stand behind the answered message, or will.
    pub(crate) fn searched(&self) -> bool {
        self.shown || self.behind.is_some()
    }
}

impl Timeline {
    pub(crate) fn reset_search(&mut self) {
        self.results = Vec::new();
        self.finding = false;
        self.search = Search::default();
    }
    /// The answer will not come. The person can ask again. What was only being
    /// renewed is asked for by the next connection.
    pub(super) fn interrupt_search(&mut self) {
        self.finding = false;
        self.search.behind = None;
        if let Some((_, intent)) = self.search.pending.take()
            && self.search.context.is_none()
            && intent != Find::Again
        {
            self.search.retry = Some(intent);
        }
    }
    pub(crate) fn leave_context(&mut self) {
        self.search.context = None;
        self.search.neighbors = Vec::new();
        self.search.answered = false;
        self.search.center = false;
        self.search.unavailable = false;
        self.search.retry = None;
        if matches!(
            self.search.pending,
            Some((_, Find::Around(_) | Find::Answered(_)))
        ) {
            self.finding = false;
            self.search.pending = None;
        }
        self.resume();
    }

    /// Nothing stands before the results any more.
    fn resume(&mut self) {
        if self.search.pending.is_none() && self.search.behind.is_some() {
            self.finding = true;
            self.search.pending = self.search.behind.take();
        }
    }

    /// A person reads the answered message, so its new words take the place of
    /// the old ones.
    pub(super) fn renew_shown(&mut self, row: &Message) {
        if self.search.answered
            && let Some(old) = self.search.neighbors.iter_mut().find(|r| r.id == row.id)
        {
            old.clone_from(row);
            self.next_expiry = super::content::sooner(self.next_expiry, row.extra.expires);
        }
    }

    /// Returns whether an answered message is no longer shown for that.
    pub(super) fn remove_matches(&mut self, changed: impl Fn(&Message) -> bool) -> bool {
        self.results.retain(|r| !changed(r));
        self.search.neighbors.retain(|r| !changed(r));
        if self.search.answered {
            let shown = |id| self.search.neighbors.iter().any(|r| r.id == id);
            let gone = !self.search.context.is_some_and(shown);
            if gone {
                self.leave_context();
            }
            return gone;
        }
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
        false
    }

    /// Returns the answered message which this page had to show and does not.
    pub(super) fn search_page(
        &mut self,
        peer: PeerId,
        request: u64,
        next: Option<MessageId>,
        mut messages: Vec<Message>,
    ) -> Option<MessageId> {
        let asked = |(token, _): &mut (u64, Find)| *token == request;
        let intent = if let Some((_, intent)) = self.search.behind.take_if(asked) {
            intent
        } else {
            let (_, intent) = self.search.pending.take_if(asked)?;
            self.finding = false;
            intent
        };
        if intent != Find::Again {
            self.search.revision = request;
        }
        messages.retain(|r| r.peer == peer && r.id.0 > 0 && !self.removed(r.id));
        messages.sort_unstable_by_key(|r| std::cmp::Reverse(r.id.0));
        messages.dedup_by_key(|r| r.id);
        self.agree(&mut messages);
        match intent {
            Find::First => self.search.offsets.clear(),
            Find::Older => {
                let next = self.search.next?;
                self.search.offsets.push(next);
            }
            Find::Newer => {
                self.search.offsets.pop();
            }
            Find::Again => (),
            Find::Answered(id) => {
                let Some(row) = messages.iter().find(|row| row.id == id) else {
                    self.leave_context();
                    return Some(id);
                };
                // A renewed one stays where the person has scrolled it.
                self.search.center = self.search.context != Some(id);
                self.note_answered(id, Ok(row.answered()));
                messages.reverse();
                self.search.neighbors = messages;
                self.search.context = Some(id);
                self.search.answered = true;
                return None;
            }
            Find::Around(id) => {
                // The answer can also bring another copy of any other result.
                self.results.retain(|hit| {
                    let copy = messages.iter().find(|row| row.id == hit.id);
                    copy.is_none_or(|row| row.text == hit.text && row.extra == hit.extra)
                });
                let target = |rows: &[Message]| rows.iter().any(|row| row.id == id);
                if !target(&messages) || !target(&self.results) {
                    self.results.retain(|r| r.id != id);
                    self.leave_context();
                    self.search.unavailable = true;
                    return None;
                }
                messages.reverse();
                self.search.neighbors = messages;
                self.search.center = self.search.context != Some(id);
                self.search.context = Some(id);
                return None;
            }
        }
        let advances = |id: MessageId| self.search.offsets.last().is_none_or(|last| id.0 < last.0);
        messages.retain(|m| advances(m.id));
        self.search.next = next.filter(|n| n.0 > 0 && advances(*n));
        self.search.shown = true;
        self.results = messages;
        None
    }
}

impl Model {
    /// The connection is back and has described the chat. What was found stays
    /// on the screen until Telegram has shown it again.
    pub(super) fn renew_found(&mut self, peer: PeerId) {
        let Some(t) = self.timelines.get_mut(&peer) else {
            return;
        };
        let search = &mut t.search;
        if search.pending.is_some() || search.retry.is_some() {
            return;
        }
        if let Some(around) = search.context {
            self.next_request += 1;
            let request = self.next_request;
            let intent = if search.answered {
                Find::Answered(around)
            } else {
                Find::Around(around)
            };
            search.pending = Some((request, intent));
            self.commands.push(Command::SearchContext {
                peer,
                request,
                around,
            });
        }
        if search.shown {
            self.next_request += 1;
            let request = self.next_request;
            let place = match search.context {
                Some(_) => &mut search.behind,
                None => &mut search.pending,
            };
            *place = Some((request, Find::Again));
            self.commands.push(Command::Search {
                peer,
                request,
                before: search.offsets.last().copied(),
                query: t.query.trim().to_owned(),
            });
        }
        t.finding = search.pending.is_some();
    }

    pub(crate) fn find(&mut self, peer: PeerId, intent: Find) {
        if let Some(waits) = self.waits(peer) {
            return self.not_yet(waits);
        }
        if (self.primary != Some(peer) && self.secondary != Some(peer))
            || self.group_unavailable(peer)
        {
            return;
        }
        let Some(t) = self.timelines.get_mut(&peer) else {
            return;
        };
        // A click on a header says what the person wants to see now.
        let answered = matches!(intent, Find::Answered(_));
        let busy = t.finding || intent != Find::First && t.search.behind.is_some();
        if !answered && (busy || t.query.trim().is_empty()) {
            return;
        }
        // It is on its way. Another request would throw that answer away.
        if t.search
            .pending
            .is_some_and(|(_, pending)| answered && pending == intent)
        {
            return;
        }
        if let Find::Answered(id) = intent
            && t.search.answered
            && t.search.context == Some(id)
        {
            t.search.center = true;
            return;
        }
        let request = self.next_request + 1;
        let command = match intent {
            Find::Answered(around) if around.0 > 0 => Command::SearchContext {
                peer,
                request,
                around,
            },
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
                    Find::Again => t.search.offsets.last().copied(),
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
        // Only a header is pressed while results are on their way.
        t.search.behind = t.search.pending.take();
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
        let asked = |(token, _): &mut (u64, Find)| *token == request;
        if t.search.behind.take_if(asked).is_some() {
            self.network_error(error);
        } else if let Some((token, intent)) = t.search.pending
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
            let near = t
                .rows
                .range(i.saturating_sub(10)..(i + 11).min(t.rows.len()));
            let rows = if t.has(id) {
                near.cloned().collect()
            } else {
                super::content::stand::unloaded()
            };
            (rows, None)
        } else {
            return;
        };
        let page = oblique_telegram::Event::Search {
            peer,
            request,
            next,
            messages,
        };
        self.ingest(self.scope, page);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::{AccountId, Event, Scope, TextKind};
    const PEER: PeerId = PeerId(7);
    fn row(id: i32) -> Message {
        Message {
            byline: Default::default(),
            peer: PEER,
            id: MessageId(id),
            text: format!("Текст {id}"),
            document: None,
            date: 1234567890,
            outgoing: false,
            text_kind: TextKind::Plain,
            edited: false,
            extra: Default::default(),
        }
    }
    fn model() -> Model {
        let mut m = Model::new(Scope {
            account: AccountId(2),
            generation: 8,
        });
        m.auth = crate::model::Auth::Authorized;
        m.primary = Some(PEER);
        let t = m.timelines.entry(PEER).or_default();
        t.query = "ТЕКСТ".into();
        t.page(PEER, vec![row(900)]);
        m
    }
    fn send(m: &mut Model, intent: Find, offset: Option<i32>) -> u64 {
        m.find(PEER, intent);
        match m.commands.pop().unwrap() {
            Command::Search {
                request, before, ..
            } => {
                assert_eq!(before, offset.map(MessageId));
                request
            }
            Command::SearchContext {
                request, around, ..
            } => {
                assert_eq!(Some(around.0), offset);
                request
            }
            _ => panic!(),
        }
    }
    fn finish(m: &mut Model, request: u64, ids: &[i32], cursor: Option<i32>) {
        m.ingest(
            m.scope,
            Event::Search {
                peer: PEER,
                request,
                next: cursor.map(MessageId),
                messages: ids.iter().copied().map(row).collect(),
            },
        );
    }
    #[test]
    fn cursor_commits_on_success_only_and_cancel_invalidates_late_replies() {
        let mut m = model();
        let first = send(&mut m, Find::First, None);
        finish(&mut m, first, &[61, 63, 61], Some(60));
        let older = send(&mut m, Find::Older, Some(60));
        finish(&mut m, first, &[100], None);
        assert!(m.timelines[&PEER].finding);
        m.ingest(
            m.scope,
            Event::SearchFailed {
                peer: PEER,
                request: older,
                error: Failure::Busy,
            },
        );
        let t = &m.timelines[&PEER];
        assert!(t.search.offsets.is_empty() && t.search.retry == Some(Find::Older));
        assert!(t.results.iter().map(|m| m.id.0).eq([63, 61]));
        let retry = send(&mut m, Find::Older, Some(60));
        finish(&mut m, retry, &[60, 58], Some(58));
        assert_eq!(m.timelines[&PEER].results.len(), 1);
        let oldest = send(&mut m, Find::Older, Some(58));
        finish(&mut m, oldest, &[2], Some(58));
        assert!(m.timelines[&PEER].search.next.is_none());
        let newer = send(&mut m, Find::Newer, Some(60));
        finish(&mut m, newer, &[58], Some(58));
        let newest = send(&mut m, Find::Newer, None);
        m.timelines.get_mut(&PEER).unwrap().reset_search();
        finish(&mut m, newest, &[61], None);
        assert!(m.timelines[&PEER].results.is_empty());
    }
    #[test]
    fn remote_context_is_isolated_and_revoked_with_the_hit() {
        let mut m = model();
        let token = send(&mut m, Find::First, None);
        finish(&mut m, token, &[38, 40], None);
        let context = send(&mut m, Find::Around(MessageId(38)), Some(38));
        finish(&mut m, context, &[39, 37, 38], None);
        let t = &m.timelines[&PEER];
        assert!(t.search.neighbors.iter().map(|r| r.id.0).eq([37, 38, 39]));
        assert!(t.passive && t.rows.len() == 1 && t.before == Some(MessageId(900)));
        m.deleted(Some(PEER), vec![MessageId(37)]);
        assert_eq!(m.timelines[&PEER].search.neighbors.len(), 2);
        m.deleted(Some(PEER), vec![MessageId(38)]);
        assert!(m.timelines[&PEER].search.neighbors.is_empty());
        let late = send(&mut m, Find::Around(MessageId(40)), Some(40));
        m.deleted(Some(PEER), vec![MessageId(40)]);
        finish(&mut m, late, &[40], None);
        assert!(m.timelines[&PEER].search.context.is_none() && m.commands.is_empty());
    }
    #[cfg(feature = "lab")]
    #[test]
    fn lab_paginates_case_insensitive_results_without_leaking_other_chats() {
        let mut m = model();
        m.timelines
            .get_mut(&PEER)
            .unwrap()
            .page(PEER, (1..=104).map(row).collect());
        for (intent, cursor, first, len) in [
            (Find::First, None, 900, 50),
            (Find::Older, Some(56), 55, 50),
            (Find::Older, Some(6), 5, 5),
            (Find::Newer, Some(56), 55, 50),
        ] {
            let request = send(&mut m, intent, cursor);
            m.fixture_find(PEER, request, Some("ТЕКСТ"), cursor.map(MessageId));
            let t = &m.timelines[&PEER];
            assert_eq!(t.results[0].id, MessageId(first));
            assert_eq!(t.results.len(), len);
        }
    }
}
