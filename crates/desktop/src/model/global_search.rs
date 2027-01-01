// SPDX-License-Identifier: GPL-3.0-or-later
//! The search over all chats. Telegram answers with whole messages, whose chats
//! need not be loaded here. The usual events keep the found rows current. They
//! are for reading only: nothing of them can be copied or marked as read.
use super::{Command, Event, Find, Message, MessageId, Model, PeerId, content::sooner};
use oblique_telegram::{
    Auth, Failure, FoundMessage, GLOBAL_QUERY, GlobalSearchCursor as Cursor, GlobalSearchEnd, Head,
    Kind, SearchRedactions, Who,
};
use std::{collections::HashSet, sync::Arc};
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

/// With 50 messages each. Whoever reads as far needs better words.
const MAX_PAGES: usize = 20;
/// A word behind so many letters begins the line, with some of them before it.
const NEAR: usize = 24;
const BEFORE: usize = 12;
const LINE: usize = 84;

pub(crate) type Key = (PeerId, MessageId);

/// Account-wide deletions exclude channels, which number messages locally.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Negative {
    Message(Key),
    NonChannel(MessageId),
    Peer(PeerId),
}

/// Live updates may arrive for unseen messages between any two pages. Over
/// this budget invalidate the query rather than dropping its oldest negative.
const MAX_NEGATIVES: usize = 1024;

/// What the panel shows of a message.
pub(crate) struct Row {
    pub key: Key,
    pub title: String,
    pub head: Head,
    pub line: String,
}

#[derive(Default)]
pub(crate) enum Stage {
    #[default]
    Idle,
    /// Dropping the lease ends the wait of the worker too.
    Waits {
        request: u64,
        after: Option<Cursor>,
        _lease: Arc<()>,
    },
    More(Cursor),
    Complete,
    /// There may be more, but not for this search.
    Partial,
    /// `after` is where the page which did not come begins.
    Failed {
        error: Failure,
        after: Option<Cursor>,
    },
    /// Nobody knows which of the found messages are still there.
    Outdated,
}

#[derive(Default)]
pub(crate) struct Search {
    open: bool,
    /// The field has to get the cursor.
    pub(crate) focus: bool,
    pub(crate) query: Zeroizing<String>,
    /// The words which Telegram has got.
    asked: Zeroizing<String>,
    archive: bool,
    /// Where the pages have ended. A place which comes again leads in a circle.
    ends: Vec<Cursor>,
    pub(crate) rows: Vec<Row>,
    negatives: HashSet<Negative>,
    /// Telegram has found more than what stands here.
    pub(crate) hidden: bool,
    /// How many messages there are, as Telegram has said it with the last page.
    pub(crate) count: Option<usize>,
    pub(crate) chosen: Option<Key>,
    pub(crate) stage: Stage,
    /// A chosen message whose chat this connection has not described yet.
    opening: Option<Key>,
    /// The chat a result has led to, until something happens in another one.
    pub(crate) led: Option<PeerId>,
    /// The chat in which somebody was writing before.
    pub(crate) back: Option<PeerId>,
}

/// Line breaks and tabs can be pasted into the field.
fn words(query: &str) -> Zeroizing<String> {
    let mut words = Zeroizing::new(String::with_capacity(query.len()));
    let parts = query.split(|c: char| c.is_whitespace() || c.is_control());
    for part in parts.filter(|part| !part.is_empty()) {
        if !words.is_empty() {
            words.push(' ');
        }
        words.push_str(part);
    }
    words
}

/// How many letters stand before these words. Telegram also finds other forms
/// of a word, which are not looked for here.
fn place(text: &str, words: &str) -> Option<usize> {
    let begins = |text: &str| {
        let mut text = text.chars().flat_map(char::to_lowercase);
        words.chars().all(|c| text.next() == Some(c))
    };
    let mut starts = text.char_indices().map(|(start, _)| start);
    starts.position(|start| begins(&text[start..]))
}

/// The line of the list of chats, or the part of the text around the words.
fn line(message: &Message, query: &str) -> String {
    let text = message.uncovered();
    let query = query.to_lowercase();
    let longest = query.split(' ').max_by_key(|word| word.len());
    let found = place(&text, &query).or_else(|| place(&text, longest?));
    match found {
        Some(at) if at > NEAR => {
            let part = text.chars().skip(at - BEFORE).take(LINE);
            std::iter::once('…').chain(part).collect()
        }
        _ => message.preview(),
    }
}

/// These never stand among the results.
fn closed(message: &Message) -> bool {
    matches!(message.extra.kind, Kind::Once { .. } | Kind::Unavailable)
}

impl Search {
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn open(&mut self) {
        (self.open, self.focus) = (true, true);
    }

    /// Nothing of the search stays in memory.
    pub(crate) fn close(&mut self) {
        *self = Self::default();
    }

    /// Another query is being written, so the results are those of an old one.
    pub(crate) fn edited(&mut self) {
        let query = std::mem::take(&mut self.query);
        let (open, focus, back) = (self.open, self.focus, self.back);
        *self = Self {
            open,
            focus,
            query,
            back,
            ..Self::default()
        };
    }

    /// The connection has ended, and a page on its way with it. The words stay,
    /// and what was found in these chats can still be read.
    pub(super) fn interrupt(&mut self, kept: impl Fn(PeerId) -> bool) {
        self.remove(|(peer, _)| !kept(peer));
        (self.chosen, self.opening, self.led) = (None, None, None);
        if !matches!(self.stage, Stage::Idle) {
            self.stage = Stage::Outdated;
        }
    }

    pub(crate) fn too_long(&self) -> bool {
        words(&self.query).len() > GLOBAL_QUERY
    }

    pub(crate) fn ready(&self) -> bool {
        let words = words(&self.query);
        !matches!(self.stage, Stage::Waits { .. })
            && !words.is_empty()
            && words.len() <= GLOBAL_QUERY
    }

    /// Whether the page which did not come can be asked for again.
    pub(crate) fn can_retry(&self) -> bool {
        use Failure::{Busy, FloodWait, Server, Slow};
        matches!(
            self.stage,
            Stage::Failed {
                error: Busy | FloodWait(_) | Server | Slow,
                ..
            }
        )
    }

    pub(crate) fn at_end(&self) -> bool {
        self.rows.last().map(|row| row.key) == self.chosen
    }

    /// Choose the next or the previous row. Returns its place.
    pub(crate) fn step(&mut self, down: bool) -> Option<usize> {
        let last = self.rows.len().checked_sub(1)?;
        let now = self.rows.iter().position(|r| Some(r.key) == self.chosen);
        let next = match (now, down) {
            (None, true) => 0,
            (None, false) => last,
            (Some(now), true) => last.min(now + 1),
            (Some(now), false) => now.saturating_sub(1),
        };
        self.chosen = Some(self.rows[next].key);
        Some(next)
    }

    /// The chat which has to be read before its message can be shown.
    pub(super) fn awaits(&self) -> Option<PeerId> {
        self.opening.map(|(peer, _)| peer)
    }

    pub(crate) fn opens(&self) -> bool {
        self.opening.is_some()
    }

    /// The person has gone to this chat, or writes there.
    pub(crate) fn leave(&mut self, to: PeerId) {
        self.opening = None;
        self.used(to);
    }

    /// Something happens in this chat, so the keys do not mean another one.
    pub(crate) fn used(&mut self, peer: PeerId) {
        self.led.take_if(|led| *led != peer);
    }

    /// This connection has described the chat. Returns the message which waits
    /// for that.
    pub(super) fn described(&mut self, peer: PeerId) -> Option<Key> {
        self.opening.take_if(|key| key.0 == peer)
    }

    fn paging(&self) -> bool {
        matches!(self.stage, Stage::Waits { .. } | Stage::More(_)) || self.can_retry()
    }

    fn invalidate(&mut self) {
        self.remove(|_| true);
        self.ends.clear();
        self.negatives.clear();
        self.led = None;
        self.count = None;
        self.hidden = true;
        self.stage = Stage::Outdated;
    }

    fn remember(&mut self, negative: Negative) -> bool {
        if self.paging() && !self.negatives.contains(&negative) {
            if self.negatives.len() == MAX_NEGATIVES {
                self.invalidate();
                return false;
            }
            self.negatives.insert(negative);
        }
        true
    }

    fn denied(&self, key: Key) -> bool {
        self.negatives.contains(&Negative::Message(key))
            || self.negatives.contains(&Negative::Peer(key.0))
            || (key.0.0 > -1_000_000_000_000
                && self.negatives.contains(&Negative::NonChannel(key.1)))
    }

    /// Only a found message has a title here. A row which is shown keeps its
    /// place, also when the next page brings it again.
    fn put(&mut self, title: Option<String>, message: &Message) {
        let key = (message.peer, message.id);
        let place = self.rows.iter().position(|row| row.key == key);
        if closed(message) {
            if self.remember(Negative::Message(key)) {
                self.hidden |= place.is_some() || title.is_some();
                self.remove(|row| row == key);
            }
        } else if self.denied(key) {
            self.hidden |= title.is_some();
        } else if let Some(place) = place {
            let row = &mut self.rows[place];
            let who = std::mem::replace(&mut row.head, message.head()).who;
            // A short packet does not say who has written it.
            if matches!(&row.head.who, Who::Person(name, _) if name.is_empty()) {
                row.head.who = who;
            }
            row.line = line(message, &self.asked);
        } else if let Some(title) = title {
            self.rows.push(Row {
                key,
                title,
                head: message.head(),
                line: line(message, &self.asked),
            });
        }
    }

    fn remove(&mut self, gone: impl Fn(Key) -> bool) {
        self.rows.retain(|row| !gone(row.key));
        self.chosen.take_if(|key| gone(*key));
        self.opening.take_if(|key| gone(*key));
    }

    /// Nothing more of this chat can be shown.
    pub(super) fn forget(&mut self, peer: PeerId) {
        if !self.remember(Negative::Peer(peer)) {
            return;
        }
        let before = self.rows.len();
        self.remove(|(chat, _)| chat == peer);
        self.hidden |= self.rows.len() < before;
    }

    /// This channel does not show any more who writes.
    pub(super) fn hide_authors(&mut self, channel: PeerId) {
        for row in self.rows.iter_mut().filter(|row| row.key.0 == channel) {
            row.head.who = Who::Nobody;
        }
    }

    /// The found messages whose time has come.
    pub(super) fn expired(&self, date: i32) -> impl Iterator<Item = Key> {
        let due = move |row: &&Row| row.head.expires.is_some_and(|end| end <= date);
        self.rows.iter().filter(due).map(|row| row.key)
    }

    pub(super) fn next_expiry(&self) -> Option<i32> {
        self.rows
            .iter()
            .map(|row| row.head.expires)
            .fold(None, sooner)
    }

    /// Without a chat the numbers are those of the account, and channels count
    /// for themselves.
    pub(super) fn deleted(&mut self, peer: Option<PeerId>, ids: &[MessageId]) {
        if self.paging() {
            for id in ids {
                let negative =
                    peer.map_or(Negative::NonChannel(*id), |p| Negative::Message((p, *id)));
                if !self.remember(negative) {
                    return;
                }
            }
        }
        self.remove(|(chat, id)| {
            peer.map_or(chat.0 > -1_000_000_000_000, |peer| peer == chat) && ids.contains(&id)
        });
    }

    /// The events which change a loaded history change the found rows as well.
    /// The worker tells an answer before everything that has happened since.
    pub(super) fn follow(&mut self, event: &Event) {
        match event {
            Event::Message(m) | Event::RecoveredMessage(m) => self.put(None, m),
            Event::HistoryReset { peer: Some(peer) } => self.forget(*peer),
            Event::HistoryReset { peer: None }
                if !self.rows.is_empty() || !self.ends.is_empty() =>
            {
                self.invalidate();
            }
            _ => (),
        }
    }
}

impl Model {
    /// The words go to Telegram, so only Enter and the button lead here.
    pub(crate) fn search_everywhere(&mut self) {
        if !self.global_search.open || !self.global_search.ready() {
            return;
        }
        if let Some(waits) = self.offline() {
            return self.not_yet(waits);
        }
        let search = &mut self.global_search;
        search.edited();
        search.asked = words(&search.query);
        search.archive = self.archived;
        self.ask_everywhere(None);
    }

    /// The next page, or the one which did not come.
    pub(crate) fn search_on(&mut self) {
        match self.global_search.stage {
            Stage::More(after) => self.ask_everywhere(Some(after)),
            Stage::Failed { after, .. } if self.global_search.can_retry() => {
                self.ask_everywhere(after);
            }
            _ => (),
        }
    }

    fn ask_everywhere(&mut self, after: Option<Cursor>) {
        if self.auth != Auth::Authorized {
            return;
        }
        self.next_request += 1;
        let request = self.next_request;
        let search = &mut self.global_search;
        let lease = Arc::new(());
        self.commands.push(Command::GlobalSearch {
            request,
            query: search.asked.to_string(),
            after,
            archive: search.archive,
            ticket: Arc::downgrade(&lease),
        });
        search.stage = Stage::Waits {
            request,
            after,
            _lease: lease,
        };
    }

    pub(super) fn found_everywhere(
        &mut self,
        request: u64,
        found: Vec<FoundMessage>,
        redactions: SearchRedactions,
        end: GlobalSearchEnd,
        hidden: bool,
        count: Option<usize>,
    ) {
        let search = &mut self.global_search;
        if !matches!(search.stage, Stage::Waits { request: own, .. } if own == request) {
            return;
        }
        if end == GlobalSearchEnd::Invalidated {
            search.invalidate();
            return;
        }
        // Apply negatives atomically before projecting any sibling (or newer
        // page) into the list. Never invalidate a different active request.
        search
            .remove(|key| redactions.peers.contains(&key.0) || redactions.messages.contains(&key));
        let mut negatives = redactions
            .messages
            .into_iter()
            .map(Negative::Message)
            .chain(redactions.peers.into_iter().map(Negative::Peer));
        if !negatives.all(|negative| search.remember(negative)) {
            return;
        }
        for FoundMessage { title, message } in found {
            search.put(Some(title), &message);
            if matches!(search.stage, Stage::Outdated) {
                return;
            }
        }
        search.hidden |= hidden;
        search.count = count;
        search.stage = match end {
            GlobalSearchEnd::More(next)
                if search.ends.len() + 1 < MAX_PAGES && !search.ends.contains(&next) =>
            {
                search.ends.push(next);
                Stage::More(next)
            }
            GlobalSearchEnd::Complete => Stage::Complete,
            _ => Stage::Partial,
        };
    }

    pub(super) fn everywhere_failed(&mut self, request: u64, error: Failure) {
        let search = &mut self.global_search;
        if let Stage::Waits {
            request: own,
            after,
            ..
        } = search.stage
            && own == request
        {
            search.stage = Stage::Failed { error, after };
        }
    }

    /// Show a found message in its chat. Opening it marks nothing as read.
    pub(crate) fn open_found(&mut self, key: Key) {
        let search = &self.global_search;
        if search.denied(key) || (matches!(search.stage, Stage::Outdated) && search.rows.is_empty())
        {
            return;
        }
        let (peer, id) = key;
        self.global_search.chosen = Some(key);
        if self.dialog(peer).is_some() {
            // The second one of two chats stays where it is, if it can be seen.
            self.split_pick |= self.split_fits && self.secondary == Some(peer);
            crate::chat_keys::open_passive(self, peer);
            self.global_search.led = Some(peer);
            if !self.online() || !self.untold.contains(&peer) {
                return self.find(peer, Find::Answered(id));
            }
        }
        // The folders read the chats which no page of this connection has
        // brought.
        self.global_search.opening = Some(key);
    }

    /// The answer about that chat has come.
    pub(super) fn settle_found(&mut self, asked: &[PeerId], error: Option<Failure>) {
        let Some(key) = self
            .global_search
            .opening
            .filter(|key| asked.contains(&key.0))
        else {
            return;
        };
        self.global_search.opening = None;
        if self.dialog(key.0).is_some() && !self.untold.contains(&key.0) {
            return self.open_found(key);
        }
        self.warn(crate::errors::network(match error {
            None => Failure::UnknownPeer,
            // Nothing was to be changed, so there is no result to look for.
            Some(Failure::Timeout) => Failure::Slow,
            Some(error) => error,
        }));
    }
}

#[cfg(feature = "lab")]
impl Model {
    /// The stand has no Telegram, so it looks at what is loaded.
    pub(crate) fn stand_found(&self, query: &str) -> Vec<FoundMessage> {
        let query = query.to_lowercase();
        let rows = self.timelines.values().flat_map(|t| &t.rows);
        let rows = rows.filter(|row| place(&row.text, &query).is_some());
        let mut found: Vec<_> = rows
            .filter_map(|row| {
                let title = self.dialog(row.peer)?.title.clone();
                let message = row.clone();
                Some(FoundMessage { title, message })
            })
            .collect();
        found.sort_unstable_by_key(|FoundMessage { message, .. }| {
            std::cmp::Reverse((message.date, message.peer.0, message.id.0))
        });
        found.truncate(50);
        found
    }
}
