// SPDX-License-Identifier: GPL-3.0-or-later
//! The messages which wait for a notification or are in one (OB-NOTIFY-01).
//! One notification for each chat, so that reading, deleting or an edit can
//! take it back or correct it. Only in memory and only for one account.
use crate::notification_policy::{self as policy, Chat, Content, Level, Now, Verdict, Words};
use oblique_telegram::{MessageId, PeerId, Scope};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Time for a deletion or a receipt of another device which comes right after
/// the message, and for several messages at once. As in the reference.
const RIPE: Duration = Duration::from_millis(100);
/// A busy chat rings once in this time.
const RINGING: Duration = Duration::from_millis(500);
/// Missed messages come in several parts. This long without another one ends
/// the count, and an unknown mute setting may hold it up no longer than this.
const QUIET: Duration = Duration::from_secs(1);
const HOLD: Duration = Duration::from_secs(15);
/// Later than this a message is no news any more.
const PATIENCE: Duration = Duration::from_secs(10 * 60);
const MAX_CHATS: usize = 1000;
const MAX_ROWS: usize = 1000;
/// So many texts are kept in case the last ones are deleted.
const TEXTS: usize = 5;

/// A new incoming message as it came from the account.
pub struct Arrival {
    pub peer: PeerId,
    pub id: MessageId,
    pub content: Content,
    /// Sent while this program was not connected.
    pub recovered: bool,
}

/// `key` names a notification. It means nothing outside this run, so the
/// system never learns the number of a chat.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Notice {
    pub key: u64,
    pub words: Words,
    /// A correction only replaces what the notification list shows.
    pub popup: bool,
    pub sound: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    Show(Notice),
    Remove(u64),
    /// Everything this program has shown.
    Clear,
    Flash,
    /// The list has not loaded this chat.
    Find(PeerId),
}

#[derive(Default)]
pub struct Notices {
    scope: Option<Scope>,
    chats: BTreeMap<PeerKey, Entry>,
    summary: Option<Summary>,
    /// When the missed messages began to come, and the last one.
    recovery: Option<(Instant, Instant)>,
    keys: u64,
    level: Level,
    clear: bool,
}

type PeerKey = i64;

struct Entry {
    key: u64,
    shown: bool,
    /// What is shown is no longer right.
    stale: bool,
    title: String,
    protected: bool,
    rang: Option<Instant>,
    asked: bool,
    rows: BTreeMap<i32, Row>,
}

struct Row {
    content: Option<Content>,
    silent: bool,
    state: State,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Waiting {
        since: Instant,
        recovered: bool,
    },
    /// Missed and allowed to be shown, with the others in this round.
    Missed,
    Shown,
    /// Part of the summary.
    Summed,
}

struct Summary {
    key: u64,
    said: (usize, usize),
}

impl Entry {
    fn count(&self, state: State) -> usize {
        self.rows.values().filter(|row| row.state == state).count()
    }

    fn notice(&mut self, peer: PeerId, level: Level, popup: bool, sound: bool) -> Act {
        self.stale = false;
        self.shown = true;
        let mut shown = self.rows.values().rev().filter(|r| r.state == State::Shown);
        let last = shown.next().and_then(|row| row.content.as_ref());
        let count = self.count(State::Shown);
        let words = policy::words(peer, &self.title, self.protected, last, count, level);
        Act::Show(Notice {
            key: self.key,
            words,
            popup,
            sound,
        })
    }
}

impl Notices {
    /// Take back everything, shown or not.
    pub fn clear(&mut self) {
        self.clear |= self.summary.is_some() || self.chats.values().any(|entry| entry.shown);
        self.chats.clear();
        self.summary = None;
        self.recovery = None;
    }

    /// Another account, or this one opened again.
    fn enter(&mut self, scope: Scope) {
        if self.scope.replace(scope).is_some_and(|old| old != scope) {
            self.clear();
        }
    }

    pub fn arrived(&mut self, scope: Scope, arrival: Arrival, now: Instant) {
        self.enter(scope);
        let Arrival { peer, id, .. } = arrival;
        if id.0 <= 0 || self.chats.len() >= MAX_CHATS && !self.chats.contains_key(&peer.0) {
            return;
        }
        let entry = self.chats.entry(peer.0).or_insert_with(|| {
            self.keys += 1;
            Entry {
                key: self.keys,
                shown: false,
                stale: false,
                title: String::new(),
                protected: false,
                rang: None,
                asked: false,
                rows: BTreeMap::new(),
            }
        });
        if entry.rows.contains_key(&id.0) {
            return;
        }
        if arrival.recovered {
            let first = self.recovery.map_or(now, |(first, _)| first);
            self.recovery = Some((first, now));
        }
        let row = Row {
            silent: arrival.content.silent,
            content: Some(arrival.content),
            state: State::Waiting {
                since: now,
                recovered: arrival.recovered,
            },
        };
        entry.rows.insert(id.0, row);
        if let Some(old) = entry.rows.values_mut().rev().nth(TEXTS) {
            old.content = None;
        }
        if entry.rows.len() > MAX_ROWS {
            entry.rows.pop_first();
        }
    }

    /// An edit never calls again. It corrects what is waiting or shown.
    pub fn edited(&mut self, peer: PeerId, id: MessageId, content: impl FnOnce() -> Content) {
        if let Some(entry) = self.chats.get_mut(&peer.0)
            && let Some(row) = entry.rows.get_mut(&id.0)
            && row.content.is_some()
        {
            let content = Some(content());
            entry.stale |= row.state == State::Shown && row.content != content;
            row.content = content;
        }
    }

    /// Without a chat the numbers belong to people and ordinary groups.
    pub fn deleted(&mut self, peer: Option<PeerId>, ids: &[MessageId]) {
        for (&chat, entry) in &mut self.chats {
            if peer.map_or(chat > -1_000_000_000_000, |peer| peer.0 == chat) {
                for id in ids {
                    let shown = |row: Row| row.state == State::Shown;
                    entry.stale |= entry.rows.remove(&id.0).is_some_and(shown);
                }
            }
        }
    }

    /// The account has left or deleted this chat.
    pub fn forget(&mut self, peer: PeerId) {
        if let Some(entry) = self.chats.get_mut(&peer.0) {
            entry.rows.clear();
        }
    }

    /// The person has pressed a notification or thrown it away. The system has
    /// already removed it.
    pub fn answered(&mut self, key: u64) -> Option<PeerId> {
        if self.summary.as_ref().is_some_and(|s| s.key == key) {
            self.summary = None;
            for entry in self.chats.values_mut() {
                entry.rows.retain(|_, row| row.state != State::Summed);
            }
            return None;
        }
        let (&peer, entry) = self.chats.iter_mut().find(|(_, e)| e.key == key)?;
        entry.rows.retain(|_, row| row.state != State::Shown);
        entry.shown = false;
        Some(PeerId(peer))
    }

    /// Decide what is to be done now. `chat` tells what the list knows, and
    /// `listed` that its first page is there.
    pub fn tick<'a>(
        &mut self,
        scope: Scope,
        at: Instant,
        now: &Now,
        listed: bool,
        chat: impl Fn(PeerId) -> Option<Chat<'a>>,
    ) -> Vec<Act> {
        self.enter(scope);
        if now.locked || !now.choices.enabled {
            self.clear();
        }
        let mut acts = Vec::new();
        if std::mem::take(&mut self.clear) {
            acts.push(Act::Clear);
        }
        let level = now.level();
        let reworded = std::mem::replace(&mut self.level, level) != level;
        self.drop_read(at, &chat, &mut acts);

        // The mute settings of a new connection come after the messages.
        let unknown = |(&peer, entry): (&PeerKey, &Entry)| {
            let missed =
                |row: &Row| matches!(row.state, State::Waiting { recovered, .. } if recovered);
            let chat = chat(PeerId(peer));
            entry.rows.iter().any(|(&id, row)| {
                missed(row)
                    && policy::decide(MessageId(id), row.silent, chat.as_ref(), now)
                        == Verdict::Wait
            })
        };
        let settled = self.recovery.is_none_or(|(first, last)| {
            at >= last + QUIET && (at >= first + HOLD || !self.chats.iter().any(unknown))
        });

        let mut alerts = false;
        let mut missed = 0;
        let mut missed_sound = false;
        for (&peer, entry) in &mut self.chats {
            let peer = PeerId(peer);
            let chat = chat(peer);
            if let Some(chat) = &chat {
                entry.protected = chat.protected;
                if entry.title != chat.title {
                    entry.title = chat.title.into();
                }
            }
            let mut fresh = false;
            let mut sound = false;
            let mut find = false;
            entry.rows.retain(|&id, row| {
                let State::Waiting { since, recovered } = row.state else {
                    return true;
                };
                if !(recovered && settled || !recovered && at >= since + RIPE) {
                    return true;
                }
                match policy::decide(MessageId(id), row.silent, chat.as_ref(), now) {
                    Verdict::Nothing => return false,
                    Verdict::Wait => find |= chat.is_none(),
                    Verdict::Show { alert, sound: loud } => {
                        alerts |= alert;
                        if recovered {
                            row.state = State::Missed;
                            missed_sound |= loud;
                        } else {
                            row.state = State::Shown;
                            fresh = true;
                            sound |= loud;
                        }
                    }
                }
                true
            });
            missed += usize::from(entry.count(State::Missed) > 0);
            if find && listed && !std::mem::replace(&mut entry.asked, true) {
                acts.push(Act::Find(peer));
            }
            if fresh {
                acts.push(entry.ring(peer, level, sound, at));
            } else if entry.shown && (entry.stale || reworded) {
                acts.push(entry.notice(peer, level, false, false));
            }
        }
        if missed > 0 {
            // One chat has a better title than a number of chats.
            let alone = missed == 1 && self.summary.is_none();
            for (&peer, entry) in &mut self.chats {
                let state = if alone { State::Shown } else { State::Summed };
                let mut found = false;
                for row in entry.rows.values_mut().filter(|r| r.state == State::Missed) {
                    row.state = state;
                    found = true;
                }
                if alone && found {
                    acts.push(entry.ring(PeerId(peer), level, missed_sound, at));
                }
            }
        }
        self.tell_summary(missed_sound, &mut acts);
        if settled {
            let waits =
                |row: &Row| matches!(row.state, State::Waiting { recovered, .. } if recovered);
            let mut rows = self.chats.values().flat_map(|entry| entry.rows.values());
            if !rows.any(waits) {
                self.recovery = None;
            }
        }
        if alerts {
            acts.push(Act::Flash);
        }
        acts
    }

    /// Whatever has been read, here or on another device, is no news.
    fn drop_read<'a>(
        &mut self,
        at: Instant,
        chat: &impl Fn(PeerId) -> Option<Chat<'a>>,
        acts: &mut Vec<Act>,
    ) {
        self.chats.retain(|&peer, entry| {
            let before = entry.rows.len();
            if let Some(chat) = chat(PeerId(peer)) {
                if chat.front {
                    entry.rows.clear();
                }
                entry.rows.retain(|&id, _| id > chat.read.0);
            }
            entry.stale |= entry.rows.len() != before;
            entry.rows.retain(|_, row| {
                !matches!(row.state, State::Waiting { since, .. } if at >= since + PATIENCE)
            });
            if entry.shown && entry.count(State::Shown) == 0 {
                entry.shown = false;
                acts.push(Act::Remove(entry.key));
            }
            !entry.rows.is_empty()
        });
    }

    fn tell_summary(&mut self, sound: bool, acts: &mut Vec<Act>) {
        let counts = self.chats.values().map(|e| e.count(State::Summed));
        let said = counts.fold((0, 0), |(messages, chats), count| {
            (messages + count, chats + usize::from(count > 0))
        });
        if said.0 == 0 {
            if let Some(summary) = self.summary.take() {
                acts.push(Act::Remove(summary.key));
            }
            return;
        }
        let new = self.summary.is_none();
        if self.summary.as_ref().is_some_and(|s| s.said == said) {
            return;
        }
        let key = self.summary.as_ref().map_or_else(
            || {
                self.keys += 1;
                self.keys
            },
            |summary| summary.key,
        );
        self.summary = Some(Summary { key, said });
        acts.push(Act::Show(Notice {
            key,
            words: policy::summary(said.0, said.1),
            popup: new,
            sound: new && sound,
        }));
    }

    /// When the next decision is due by time alone.
    pub fn due(&self, at: Instant) -> Option<Instant> {
        let rows = self.chats.values().flat_map(|entry| entry.rows.values());
        let ripe = rows.filter_map(|row| match row.state {
            State::Waiting {
                since,
                recovered: false,
            } => Some(since + RIPE),
            _ => None,
        });
        let missed = self.recovery.into_iter();
        ripe.chain(missed.flat_map(|(first, last)| [last + QUIET, first + HOLD]))
            .filter(|due| *due > at)
            .min()
    }
}

impl Entry {
    fn ring(&mut self, peer: PeerId, level: Level, sound: bool, at: Instant) -> Act {
        let sound = sound && self.rang.is_none_or(|rang| at >= rang + RINGING);
        if sound {
            self.rang = Some(at);
        }
        self.notice(peer, level, true, sound)
    }
}

#[cfg(test)]
mod tests;
