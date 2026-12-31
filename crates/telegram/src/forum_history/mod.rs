// SPDX-License-Identifier: GPL-3.0-or-later
//! Volatile topic-specific text history; an explicit page is the only RPC intent.
//! General (topic 1) has different membership rules and is deliberately absent.
use crate::{PeerId, Scope};
use zeroize::Zeroize;

pub const PAGE_SIZE: usize = 40;
pub const MAX_PAGES: usize = 10;
pub const MAX_TEXT_BYTES: usize = 16_384;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Target {
    pub scope: Scope,
    pub peer: PeerId,
    pub topic: i32,
}

impl Target {
    pub fn valid(self) -> bool {
        crate::forum_topics::valid_target(self.scope, self.peer) && self.topic > 1
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PageKey {
    pub target: Target,
    pub serial: u64,
    pub before: i32,
}

impl PageKey {
    pub fn valid(self) -> bool {
        self.target.valid()
            && self.serial != 0
            && (self.before == 0 || self.before > self.target.topic)
    }
}

/// No Debug/serialization, no document capability, no generic Message projection.
#[derive(PartialEq, Eq)]
pub struct Row {
    pub id: i32,
    pub date: i32,
    pub outgoing: bool,
    pub text: String,
}

impl Drop for Row {
    fn drop(&mut self) {
        self.text.zeroize();
    }
}

pub struct Page {
    pub rows: Vec<Row>,
    /// Number of structurally checked raw rows omitted from text history.
    pub omitted: usize,
    /// Worker-derived oldest raw ID, not a cursor supplied by visible text rows.
    pub next: Option<i32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Idle,
    Loading,
    More,
    Complete,
    Limit,
    Failed,
}

#[derive(Default)]
pub struct Pager {
    target: Option<Target>,
    latest: Option<Scope>,
    serial: u64,
    pending: Option<PageKey>,
    rows: Vec<Row>,
    omitted: usize,
    pages: usize,
    next: Option<i32>,
    status: Status,
}

pub fn valid_body(text: &str) -> bool {
    text.len() <= MAX_TEXT_BYTES
        && !text.trim().is_empty()
        && text.encode_utf16().count() <= 4096
        && !text.chars().any(|c| {
            (c.is_control() && c != '\n' && c != '\r' && c != '\t')
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

impl Pager {
    pub fn target(&self) -> Option<Target> {
        self.target
    }
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }
    pub fn omitted(&self) -> usize {
        self.omitted
    }
    pub fn status(&self) -> Status {
        self.status
    }
    pub fn clear(&mut self) {
        self.stop(Status::Idle);
    }
    fn stop(&mut self, status: Status) {
        self.target = None;
        self.pending = None;
        self.rows.clear();
        self.omitted = 0;
        self.pages = 0;
        self.next = None;
        self.status = status;
    }
    fn issue(&mut self, before: i32) -> Option<PageKey> {
        let Some(serial) = self.serial.checked_add(1) else {
            self.stop(Status::Limit);
            return None;
        };
        let key = PageKey {
            target: self.target?,
            serial,
            before,
        };
        if !key.valid() {
            self.stop(Status::Failed);
            return None;
        }
        self.serial = serial;
        self.pending = Some(key);
        self.status = Status::Loading;
        Some(key)
    }
    pub fn begin(&mut self, target: Target) -> Option<PageKey> {
        if !target.valid()
            || self
                .latest
                .is_some_and(|s| s != target.scope && target.scope.generation <= s.generation)
        {
            return None;
        }
        self.clear();
        self.latest = Some(target.scope);
        self.target = Some(target);
        self.issue(0)
    }
    pub fn more(&mut self) -> Option<PageKey> {
        if self.status != Status::More {
            return None;
        }
        let next = self.next.take()?;
        self.issue(next)
    }
    pub fn fail(&mut self, key: PageKey) -> bool {
        if self.pending != Some(key) {
            return false;
        }
        self.stop(Status::Failed);
        true
    }
    pub fn apply(&mut self, key: PageKey, page: Page) -> bool {
        if self.pending != Some(key) {
            return false;
        }
        self.pending = None;
        let count = page.rows.len().checked_add(page.omitted);
        // Validate the entire untrusted projection before displaying any row.
        if count.is_none_or(|n| n > PAGE_SIZE)
            || (page.next.is_some() && count == Some(0))
            || page
                .next
                .is_some_and(|n| n <= key.target.topic || (key.before > 0 && n >= key.before))
            || page.rows.iter().any(|r| {
                r.id <= key.target.topic
                    || r.date <= 0
                    || (key.before > 0 && r.id >= key.before)
                    || !valid_body(&r.text)
                    || page.next.is_some_and(|n| r.id < n)
            })
            || page.rows.windows(2).any(|w| w[0].id <= w[1].id)
            || self
                .rows
                .last()
                .zip(page.rows.first())
                .is_some_and(|(a, b)| a.id <= b.id)
        {
            self.stop(Status::Failed);
            return true;
        }
        self.pages += 1;
        self.omitted += page.omitted;
        self.rows.extend(page.rows);
        self.next = if self.pages < MAX_PAGES {
            page.next
        } else {
            None
        };
        self.status = match (page.next, self.next) {
            (None, _) => Status::Complete,
            (Some(_), None) => Status::Limit,
            _ => Status::More,
        };
        true
    }
}
