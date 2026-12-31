// SPDX-License-Identifier: GPL-3.0-or-later
//! The messages which wait for a notification or are in one (OB-NOTIFY-01).
//! One notification for each chat, so that reading, deleting or an edit can
//! take it back or correct it. Only in memory and only for one account.
use crate::notification_policy::{
    self as policy, Call, Chats, Content, Level, Now, Place, Verdict, Words,
};
use oblique_telegram::{MessageId, PeerId, Scope, dialog_mute::UnixTime};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// A busy chat rings once in this time.
const RINGING: Duration = Duration::from_millis(500);
/// Missed messages come in several parts. This long without another one ends
/// the count, and an unknown mute setting may hold it up no longer than this.
const QUIET: Duration = Duration::from_secs(1);
const HOLD: Duration = Duration::from_secs(15);
/// So long, counted from the first page of the list, a message waits for
/// answers about its chat. Then it is shown without calling anybody.
const PATIENCE: Duration = Duration::from_secs(10 * 60);
const MAX_CHATS: usize = 1000;
const MAX_ROWS: usize = 1000;
/// So many texts are kept in case the last ones are deleted.
const TEXTS: usize = 5;

/// A new incoming message as it came from the account.
pub struct Arrival {
    pub peer: PeerId,
    pub id: MessageId,
    pub date: i32,
    pub content: Content,
    pub call: Call,
    /// The second by Telegram's clock after which nothing of it may be left.
    pub expires: Option<i32>,
    /// How long it waits for a reader on another device. `None` if it was sent
    /// while this program was not connected.
    pub wait: Option<Duration>,
}

/// `key` names a notification. It means nothing outside this run, so the
/// system never learns the number of a chat.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Notice {
    pub key: u64,
    /// Changes whenever the notification does. An answer to what it was before
    /// must not touch what it says now.
    pub turn: u64,
    pub words: Words,
    /// A correction only replaces what the notification list shows.
    pub popup: bool,
    pub sound: bool,
    /// Seconds after which the system has to remove it, even without us.
    pub expires: Option<u32>,
    /// When its message was sent. The system would take the time of the last
    /// correction.
    pub date: Option<i32>,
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
    /// The last message of each chat about which the person has answered.
    /// After a short break Telegram may repeat it.
    told: BTreeMap<PeerKey, i32>,
    summary: Option<Summary>,
    /// When the missed messages began to come, and the last one.
    recovery: Option<(Instant, Instant)>,
    /// How many times that has happened, and the last time which has called.
    round: u32,
    called: u32,
    /// Since when the chat list is there.
    listed: Option<Instant>,
    /// The connection has ended for good, and the person has been told so.
    lost: Option<Lost>,
    numbers: Numbers,
    level: Level,
    /// Locked or switched off since the last look.
    off: Option<bool>,
    clear: bool,
}

type PeerKey = i64;

/// The numbers of notifications and of their versions.
#[derive(Default)]
struct Numbers(u64);

impl Numbers {
    fn next(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

struct Entry {
    key: u64,
    turn: u64,
    shown: bool,
    /// What is shown is no longer right.
    stale: bool,
    /// Absent until the list has named the chat.
    title: Option<String>,
    protected: bool,
    /// Shown before it was known whether the chat is muted.
    blind: bool,
    rang: Option<Instant>,
    asked: bool,
    rows: BTreeMap<i32, Row>,
}

struct Row {
    date: i32,
    content: Option<Content>,
    call: Call,
    expires: Option<i32>,
    state: State,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Waiting {
        since: Instant,
        ripe: Ripe,
    },
    /// Missed and allowed to be shown, with the others in this round.
    Missed,
    Shown,
    /// Part of the summary.
    Summed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ripe {
    At(Instant),
    /// Together with the others which were missed at that time.
    Round(u32),
}

struct Summary {
    key: u64,
    turn: u64,
    said: (usize, usize),
}

struct Lost {
    key: u64,
    turn: u64,
    shown: bool,
}

/// How a new version of a notification comes to the person.
#[derive(Clone, Copy, Default)]
struct Manner {
    popup: bool,
    sound: bool,
}

/// What every notification of one round of decisions needs.
struct Frame<'a> {
    at: Instant,
    now: &'a Now,
    level: Level,
    numbers: &'a mut Numbers,
}

impl Frame<'_> {
    fn over(&self, expires: Option<i32>) -> bool {
        expires.is_some_and(|date| i64::from(date) <= self.now.time.seconds())
    }
}

impl Entry {
    fn count(&self, state: State) -> usize {
        self.rows.values().filter(|row| row.state == state).count()
    }

    fn notice(&mut self, peer: PeerId, frame: &mut Frame, manner: Manner) -> Act {
        self.stale = false;
        self.shown = true;
        self.turn = frame.numbers.next();
        let mut shown = self.rows.values().rev().filter(|r| r.state == State::Shown);
        let last = shown.next();
        let text = last.and_then(|row| row.content.as_ref());
        let left = |date| (i64::from(date) - frame.now.time.seconds()).max(1);
        let expires = last.and_then(|row| row.expires).map(left);
        let count = self.count(State::Shown);
        // Without the list nobody knows what this chat allows to show.
        let level = match self.title {
            Some(_) => frame.level,
            None => Level::Nothing,
        };
        let title = self.title.as_deref().unwrap_or_default();
        Act::Show(Notice {
            key: self.key,
            turn: self.turn,
            words: policy::words(peer, title, self.protected, text, count, level),
            popup: manner.popup,
            sound: manner.sound,
            expires: expires.and_then(|left| left.try_into().ok()),
            date: last.map(|row| row.date),
        })
    }

    fn ring(&mut self, peer: PeerId, frame: &mut Frame, mut manner: Manner) -> Act {
        manner.sound &= self.rang.is_none_or(|rang| frame.at >= rang + RINGING);
        if manner.sound {
            self.rang = Some(frame.at);
        }
        self.notice(peer, frame, manner)
    }
}

impl Notices {
    /// Take back everything, also what this run does not remember any more.
    pub fn clear(&mut self) {
        self.clear = true;
        self.chats.clear();
        self.told.clear();
        self.summary = None;
        self.recovery = None;
        self.lost = None;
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
        let told = self.told.get(&peer.0).is_some_and(|last| id.0 <= *last);
        let full = self.chats.len() >= MAX_CHATS && !self.chats.contains_key(&peer.0);
        if id.0 <= 0 || told || full {
            return;
        }
        let entry = self.chats.entry(peer.0).or_insert_with(|| Entry {
            key: self.numbers.next(),
            turn: 0,
            shown: false,
            stale: false,
            title: None,
            protected: false,
            blind: false,
            rang: None,
            asked: false,
            rows: BTreeMap::new(),
        });
        if entry.rows.contains_key(&id.0) {
            return;
        }
        let ripe = if let Some(wait) = arrival.wait {
            Ripe::At(now + wait)
        } else {
            let first = match self.recovery {
                Some((first, _)) => first,
                None => {
                    self.round += 1;
                    now
                }
            };
            self.recovery = Some((first, now));
            Ripe::Round(self.round)
        };
        let row = Row {
            date: arrival.date,
            content: Some(arrival.content),
            call: arrival.call,
            expires: arrival.expires,
            state: State::Waiting { since: now, ripe },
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
    pub fn edited(
        &mut self,
        peer: PeerId,
        id: MessageId,
        expires: Option<i32>,
        content: impl FnOnce() -> Content,
    ) {
        if let Some(entry) = self.chats.get_mut(&peer.0)
            && let Some(row) = entry.rows.get_mut(&id.0)
        {
            let content = row.content.is_some().then(content);
            let same = row.content == content && row.expires == expires;
            entry.stale |= row.state == State::Shown && !same;
            (row.content, row.expires) = (content, expires);
        }
    }

    /// The posts of this channel do not say any more who has written them. As
    /// an edit, it corrects without calling again.
    pub fn unsigned(&mut self, channel: PeerId, author: Option<&str>) {
        let Some(entry) = self.chats.get_mut(&channel.0) else {
            return;
        };
        for row in entry.rows.values_mut() {
            if let Some(content) = &mut row.content
                && content.author.is_some()
                && content.author.as_deref() != author
            {
                content.author = author.map(str::to_owned);
                entry.stale |= row.state == State::Shown;
            }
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
    /// already removed it, unless there is a new version by now.
    pub fn answered(&mut self, key: u64, turn: u64) -> Option<PeerId> {
        if let Some(lost) = self.lost.as_mut().filter(|lost| lost.key == key) {
            lost.shown &= lost.turn != turn;
            return None;
        }
        let state = if self.summary.as_ref().is_some_and(|s| s.key == key) {
            self.summary.take_if(|summary| summary.turn == turn)?;
            State::Summed
        } else {
            State::Shown
        };
        let mut found = None;
        for (&peer, entry) in &mut self.chats {
            if state == State::Shown {
                if entry.key != key {
                    continue;
                }
                found = Some(PeerId(peer));
                if entry.turn != turn {
                    break;
                }
                entry.shown = false;
            }
            entry.rows.retain(|&id, row| {
                if row.state != state {
                    return true;
                }
                let told = self.told.entry(peer).or_insert(id);
                *told = id.max(*told);
                false
            });
        }
        while self.told.len() > MAX_CHATS {
            self.told.pop_first();
        }
        found
    }

    /// Decide what is to be done now. `listed` tells that the first page of the
    /// chat list is there, and `lost` that nothing will come any more until the
    /// person connects again.
    pub fn tick(
        &mut self,
        scope: Scope,
        at: Instant,
        now: &Now,
        listed: bool,
        lost: bool,
        chats: &impl Chats,
    ) -> Vec<Act> {
        self.enter(scope);
        let off = now.locked || !now.choices.enabled;
        if self.off.replace(off) == Some(false) && off {
            self.clear();
        }
        if off {
            // It has been said once that nothing is left.
            let clear = self.clear;
            self.clear();
            self.clear = clear;
        }
        let mut acts = Vec::new();
        if std::mem::take(&mut self.clear) {
            acts.push(Act::Clear);
        }
        if !listed {
            self.listed = None;
        } else if self.listed.is_none() {
            self.listed = Some(at);
            // The new list does not remember what the old one was asked for.
            self.chats
                .values_mut()
                .for_each(|entry| entry.asked = false);
        }
        let level = now.level();
        let reworded = std::mem::replace(&mut self.level, level) != level;
        let mut numbers = std::mem::take(&mut self.numbers);
        let mut frame = Frame {
            at,
            now,
            level,
            numbers: &mut numbers,
        };
        self.drop_read(&frame, chats, &mut acts);
        if self.settle(at, now, chats) {
            self.recovery = None;
        }

        let mut alerts = false;
        let mut missed = 0;
        let mut call = Manner::default();
        let mut newest = self.called;
        for (&peer, entry) in &mut self.chats {
            let peer = PeerId(peer);
            let place = chats.place(peer);
            let mut fresh = None;
            let mut find = false;
            entry.rows.retain(|&id, row| {
                let State::Waiting { since, ripe } = row.state else {
                    return true;
                };
                // The answer takes time as well.
                find |= matches!(place, Place::Awaited);
                let ripe = match ripe {
                    Ripe::At(due) if at < due => return true,
                    Ripe::Round(round) if self.recovery.is_some() && round == self.round => {
                        return true;
                    }
                    ripe => ripe,
                };
                let verdict = policy::decide(MessageId(id), &row.call, &place, now, chats);
                let (alert, manner) = match verdict {
                    Verdict::Nothing => return false,
                    Verdict::Wait => {
                        let over = |listed: Instant| at >= since.max(listed) + PATIENCE;
                        if !self.listed.is_some_and(over) {
                            return true;
                        }
                        entry.blind = true;
                        (false, Manner::default())
                    }
                    Verdict::Show { alert, sound } => {
                        entry.blind |= matches!(place, Place::Lost(_));
                        (alert, Manner { popup: true, sound })
                    }
                };
                let into = if let Ripe::Round(round) = ripe {
                    row.state = State::Missed;
                    // Those which come late do not call a second time.
                    if round <= self.called {
                        return true;
                    }
                    if manner.popup {
                        newest = newest.max(round);
                    }
                    &mut call
                } else {
                    row.state = State::Shown;
                    fresh.get_or_insert_default()
                };
                alerts |= alert;
                into.popup |= manner.popup;
                into.sound |= manner.sound;
                true
            });
            missed += usize::from(entry.count(State::Missed) > 0);
            if find && listed && !std::mem::replace(&mut entry.asked, true) {
                acts.push(Act::Find(peer));
            }
            if let Some(manner) = fresh {
                acts.push(entry.ring(peer, &mut frame, manner));
            } else if entry.shown && (entry.stale || reworded) {
                acts.push(entry.notice(peer, &mut frame, Manner::default()));
            }
        }
        self.called = newest;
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
                    acts.push(entry.ring(PeerId(peer), &mut frame, call));
                }
            }
        }
        // The newest has to be the last, also when all of them are corrected.
        acts.sort_by_key(|act| match act {
            Act::Show(notice) => notice.date,
            _ => None,
        });
        self.tell_summary(&mut frame, call, &mut acts);
        self.tell_lost(&mut frame, lost && !off, &mut acts);
        self.numbers = numbers;
        if alerts {
            acts.push(Act::Flash);
        }
        acts
    }

    /// Whether the last part of the missed messages is there. The mute settings
    /// of a new connection come after them, but not every chat has to wait for
    /// the slowest answer.
    fn settle(&self, at: Instant, now: &Now, chats: &impl Chats) -> bool {
        let Some((first, last)) = self.recovery else {
            return false;
        };
        let current = |row: &Row| matches!(row.state, State::Waiting { ripe, .. } if ripe == Ripe::Round(self.round));
        let unknown = |(&peer, entry): (&PeerKey, &Entry)| {
            let place = chats.place(PeerId(peer));
            entry.rows.iter().any(|(&id, row)| {
                let decide = || policy::decide(MessageId(id), &row.call, &place, now, chats);
                current(row) && decide() == Verdict::Wait
            })
        };
        at >= last + QUIET && (at >= first + HOLD || !self.chats.iter().any(unknown))
    }

    /// Whatever has been read, here or on another device, is no news, and
    /// nothing outlives its timer.
    fn drop_read(&mut self, frame: &Frame, chats: &impl Chats, acts: &mut Vec<Act>) {
        self.chats.retain(|&peer, entry| {
            let before = entry.rows.len();
            entry.rows.retain(|_, row| !frame.over(row.expires));
            let place = chats.place(PeerId(peer));
            if let Place::Listed(chat) = &place {
                if chat.front {
                    entry.rows.clear();
                }
                entry.rows.retain(|&id, _| id > chat.read.0);
                // Another worker does not know at once that a chat is closed.
                entry.stale |= !entry.protected && chat.protected;
                entry.protected |= chat.protected;
                if entry.title.as_deref() != Some(chat.title) {
                    entry.stale |= entry.title.is_none();
                    entry.title = Some(chat.title.into());
                }
                if entry.blind {
                    // What could not be decided then can be now.
                    let mut waits = false;
                    entry.rows.retain(|&id, row| {
                        let call = &row.call;
                        let verdict = policy::decide(MessageId(id), call, &place, frame.now, chats);
                        waits |= verdict == Verdict::Wait;
                        verdict != Verdict::Nothing
                    });
                    entry.blind = waits;
                }
            }
            entry.stale |= entry.rows.len() != before;
            if entry.shown && entry.count(State::Shown) == 0 {
                entry.shown = false;
                acts.push(Act::Remove(entry.key));
            }
            !entry.rows.is_empty()
        });
    }

    fn tell_summary(&mut self, frame: &mut Frame, call: Manner, acts: &mut Vec<Act>) {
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
        // Another break may bring as many as were read elsewhere meanwhile.
        if !call.popup && self.summary.as_ref().is_some_and(|s| s.said == said) {
            return;
        }
        let key = match &self.summary {
            Some(summary) => summary.key,
            None => frame.numbers.next(),
        };
        let turn = frame.numbers.next();
        self.summary = Some(Summary { key, turn, said });
        acts.push(Act::Show(Notice {
            key,
            turn,
            words: policy::summary(said.0, said.1),
            popup: call.popup,
            sound: call.sound,
            expires: None,
            date: None,
        }));
    }

    /// Once for each time, and not again after the person has answered.
    fn tell_lost(&mut self, frame: &mut Frame, lost: bool, acts: &mut Vec<Act>) {
        if !lost {
            if let Some(lost) = self.lost.take()
                && lost.shown
            {
                acts.push(Act::Remove(lost.key));
            }
            return;
        }
        if self.lost.is_some() {
            return;
        }
        let (key, turn) = (frame.numbers.next(), frame.numbers.next());
        self.lost = Some(Lost {
            key,
            turn,
            shown: true,
        });
        acts.push(Act::Show(Notice {
            key,
            turn,
            words: policy::lost(),
            popup: true,
            sound: frame.now.choices.sound,
            expires: None,
            date: None,
        }));
    }

    /// When the next decision is due by time alone.
    pub fn due(&self, at: Instant, time: UnixTime) -> Option<Instant> {
        let rows = self.chats.values().flat_map(|entry| entry.rows.values());
        let rows = rows.flat_map(|row| {
            let waits = match row.state {
                State::Waiting { since, ripe } => {
                    let over = self.listed.map(|listed| since.max(listed) + PATIENCE);
                    let ripe = match ripe {
                        Ripe::At(due) => Some(due),
                        Ripe::Round(_) => None,
                    };
                    [ripe, over]
                }
                _ => [None; 2],
            };
            let left = |date| i64::from(date) - time.seconds();
            let left = row.expires.map(left).and_then(|left| left.try_into().ok());
            let expires = left.and_then(|left| at.checked_add(Duration::from_secs(left)));
            waits.into_iter().flatten().chain(expires)
        });
        let missed = self.recovery.into_iter();
        rows.chain(missed.flat_map(|(first, last)| [last + QUIET, first + HOLD]))
            .filter(|due| *due > at)
            .min()
    }
}

#[cfg(test)]
mod tests;
