// SPDX-License-Identifier: GPL-3.0-or-later
//! Answered messages which are not in the loaded history. The headers of their
//! answers show one line of each. They live in the timeline, so they go with it
//! after a gap, a lock, a sign-out or a change of the account.
use super::{Auth, Command, Message, MessageId, Model, PeerId, Timeline, content};
use oblique_telegram::{ANSWERED, Answered, Author, Failure};
use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

/// More than several screens can name at once.
const LIMIT: usize = 4 * ANSWERED;
pub(crate) const GONE: &str = "Сообщение удалено или недоступно.";
const FIRST_WAIT: Duration = Duration::from_secs(10);
const LONGEST_WAIT: Duration = Duration::from_secs(600);

#[derive(Default)]
pub(super) struct Answers {
    known: HashMap<MessageId, Result<Answered, Gone>>,
    /// The oldest first.
    order: VecDeque<MessageId>,
    request: Option<u64>,
    /// After a failure.
    later: Option<Instant>,
    failures: u32,
}

/// What an answer can say about the message above it.
pub(crate) enum Original {
    /// Not loaded and not asked for yet, or on its way.
    Unknown,
    Gone(Gone),
    Found(Answered),
}

/// Why nobody can show it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gone {
    /// It has been deleted or has expired since, so nothing repeats its words.
    Removed,
    /// Telegram has not found it.
    Missing,
}

impl Answers {
    fn put(&mut self, id: MessageId, answered: Result<Answered, Gone>) {
        // A deleted number never comes back. The answer to an older question can
        // still describe the message, or say only that it is missing.
        if let Some(Err(Gone::Removed)) = self.known.get(&id) {
            return;
        }
        if self.known.insert(id, answered).is_some() {
            return;
        }
        self.order.push_back(id);
        if self.order.len() > LIMIT
            && let Some(oldest) = self.order.pop_front()
        {
            self.known.remove(&oldest);
        }
    }

    /// The dates on which some of them have to be gone.
    pub(super) fn expiries(&self) -> impl Iterator<Item = (MessageId, Option<i32>)> {
        let found = |(id, answered): (&MessageId, &Result<Answered, Gone>)| {
            answered
                .as_ref()
                .ok()
                .map(|answered| (*id, answered.expires))
        };
        self.known.iter().filter_map(found)
    }
}

impl Timeline {
    pub(crate) fn original(&self, id: MessageId) -> Original {
        if let Ok(i) = self.rows.binary_search_by_key(&id.0, |row| row.id.0) {
            return Original::Found(self.rows[i].answered());
        }
        match self.answers.known.get(&id) {
            None => Original::Unknown,
            Some(Err(gone)) => Original::Gone(*gone),
            Some(Ok(answered)) => Original::Found(answered.clone()),
        }
    }

    /// Somebody has deleted it, whatever an older answer still says.
    pub(super) fn removed(&self, id: MessageId) -> bool {
        matches!(self.answers.known.get(&id), Some(Err(Gone::Removed)))
    }

    pub(super) fn note_answered(&mut self, id: MessageId, answered: Result<Answered, Gone>) {
        let expires = answered.as_ref().ok().and_then(|answered| answered.expires);
        self.next_expiry = content::sooner(self.next_expiry, expires);
        self.answers.put(id, answered);
    }

    /// Another copy of a message which some header can show.
    pub(super) fn renew_answered(&mut self, row: &Message) {
        if self.answers.known.contains_key(&row.id) {
            self.note_answered(row.id, Ok(row.answered()));
        }
    }

    /// The posts of this channel do not say any more who has written them.
    pub(super) fn hide_answered(&mut self, channel: &Author) {
        for answered in self.answers.known.values_mut().flatten() {
            if answered.author.is_some() && answered.origin.is_none() {
                answered.author = Some(channel.clone());
            }
        }
    }

    /// These messages are deleted. The numbers are sorted. Their answers have
    /// to know it without asking for them.
    pub(super) fn lose_answered(&mut self, ids: &[MessageId]) {
        let gone = |id: &MessageId| ids.binary_search_by_key(&id.0, |id| id.0).is_ok();
        let named = self.rows.iter().filter_map(|row| row.extra.answers());
        let lost: Vec<_> = named
            .chain(self.answers.known.keys().copied())
            .chain(self.search.target())
            .filter(gone)
            .collect();
        for id in lost {
            self.note_answered(id, Err(Gone::Removed));
        }
    }
}

impl Model {
    /// Ask for the messages which nobody knows here, all in one request at a
    /// time. Returns the wait after a failure.
    pub(crate) fn want_answered(
        &mut self,
        peer: PeerId,
        ids: impl Iterator<Item = MessageId>,
    ) -> Option<Duration> {
        if self.auth != Auth::Authorized || self.group_unavailable(peer) {
            return None;
        }
        let t = self.timelines.get_mut(&peer)?;
        if t.answers.request.is_some() {
            return None;
        }
        let known = |id: &MessageId| t.has(*id) || t.answers.known.contains_key(id);
        let mut ids: Vec<_> = ids.filter(|id| !known(id)).collect();
        ids.sort_unstable_by_key(|id| id.0);
        ids.dedup();
        ids.truncate(ANSWERED);
        if ids.is_empty() {
            return None;
        }
        if let Some(later) = t.answers.later {
            let wait = later.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                return Some(wait);
            }
        }
        self.next_request += 1;
        let request = self.next_request;
        t.answers.request = Some(request);
        self.commands.push(Command::Answered { request, peer, ids });
        None
    }

    /// A failure stays quiet: the headers go on waiting, and nobody has asked
    /// for them.
    pub(super) fn receive_answered(
        &mut self,
        peer: PeerId,
        request: u64,
        result: Result<Vec<(MessageId, Option<Answered>)>, Failure>,
    ) {
        let Some(t) = self.timelines.get_mut(&peer) else {
            return;
        };
        if t.answers.request != Some(request) {
            return;
        }
        t.answers.request = None;
        match result {
            Ok(found) => {
                t.answers.later = None;
                t.answers.failures = 0;
                for (id, answered) in found.into_iter().take(ANSWERED) {
                    t.note_answered(id, answered.ok_or(Gone::Missing));
                }
            }
            Err(error) => {
                let wait = match error {
                    Failure::FloodWait(seconds) => Duration::from_secs(u64::from(seconds) + 1),
                    _ => (FIRST_WAIT * (1 << t.answers.failures)).min(LONGEST_WAIT),
                };
                t.answers.failures = (t.answers.failures + 1).min(6);
                t.answers.later = Some(Instant::now() + wait);
            }
        }
    }
}

#[cfg(test)]
mod tests;
