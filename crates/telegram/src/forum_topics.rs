// SPDX-License-Identifier: GPL-3.0-or-later
//! Volatile, read-only forum-topic directory. The worker must check the
//! active forum and permissions before issuing a request and before publishing
//! its result. A presentation row or cursor never authorizes other RPCs.
use crate::{PeerId, Scope};
use std::collections::BTreeSet;

pub const MAX_PAGE_ROWS: usize = 100;
pub const MAX_TOPICS: usize = 1000;
pub const MAX_PAGES: usize = 32;
const MAX_INPUT_BYTES: usize = 4096;
const MAX_LABEL_CHARS: usize = 128;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct TopicCursor {
    pub offset_date: i32,
    pub offset_id: i32,
    pub offset_topic: i32,
    /// Local response-order fence; not an argument to getForumTopics.
    pub order_by_create_date: bool,
}

impl TopicCursor {
    pub fn valid_after(self) -> bool {
        self.offset_date > 0 && self.offset_id > 0 && self.offset_topic > 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PageKey {
    pub scope: Scope,
    pub peer: PeerId,
    pub request: u64,
    pub cursor: TopicCursor,
}

/// Plain display metadata only: no message body, author, access hash or TL object.
/// No Debug, serialization, or persistence of the potentially private title.
#[derive(Clone, PartialEq, Eq)]
pub struct TopicRow {
    pub id: i32,
    pub title: String,
    pub closed: bool,
    pub pinned: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub enum TopicItem {
    Visible(TopicRow),
    /// A tombstone or a row whose metadata cannot be shown.
    Unavailable(i32),
}

#[derive(Clone, PartialEq, Eq)]
pub struct TopicPage {
    pub items: Vec<TopicItem>,
    /// The worker derives this from the raw TL page, not from displayed rows.
    /// None means verified end; malformed or missing cursor evidence is an error.
    pub continuation: Option<TopicCursor>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TopicStatus {
    #[default]
    Idle,
    Loading,
    More,
    Complete,
    Failed,
    Limit,
}

/// One instance must live across refreshes and view/authorization changes.
/// Call clear on loss of rights, logout, lock, peer change or disconnect.
/// Only an explicit user action can initiate a request; applying a page never
/// follows its continuation, sends a read receipt or navigates to a chat.
#[derive(Default)]
pub struct TopicPager {
    latest: Option<Scope>,
    target: Option<(Scope, PeerId)>,
    serial: u64,
    pending: Option<PageKey>,
    continuation: Option<TopicCursor>,
    seen_cursors: BTreeSet<TopicCursor>,
    retired_ids: BTreeSet<i32>,
    rows: Vec<TopicRow>,
    pages: usize,
    status: TopicStatus,
}

/// Only ordinary supergroup/channel IDs from the layer-233 signed Bot API
/// peer encoding supported by grammers-session 0.12. Excludes monoforums.
pub fn ordinary_channel_id(peer: PeerId) -> Option<i64> {
    (-1_997_852_516_352..=-1_000_000_000_001)
        .contains(&peer.0)
        .then(|| -peer.0 - 1_000_000_000_000)
}

/// This is a shape check, not evidence of kind, access or rights.
pub fn valid_target(scope: Scope, peer: PeerId) -> bool {
    (1..=100).contains(&scope.account.0)
        && scope.generation > 0
        && ordinary_channel_id(peer).is_some()
}

impl TopicPager {
    pub fn rows(&self) -> &[TopicRow] {
        &self.rows
    }

    pub fn status(&self) -> TopicStatus {
        self.status
    }

    pub fn target(&self) -> Option<(Scope, PeerId)> {
        self.target
    }

    pub fn clear(&mut self) {
        self.stop(TopicStatus::Idle);
    }

    fn stop(&mut self, status: TopicStatus) {
        self.target = None;
        self.pending = None;
        self.continuation = None;
        self.rows.clear();
        self.retired_ids.clear();
        self.seen_cursors.clear();
        self.pages = 0;
        self.status = status;
    }

    pub fn begin(&mut self, scope: Scope, peer: PeerId) -> Option<PageKey> {
        // Telegram uses signed Bot API channel IDs for ordinary supergroups.
        // This sanity check does NOT establish forum kind, access or rights.
        if !valid_target(scope, peer)
            || self
                .latest
                .is_some_and(|prior| scope != prior && scope.generation <= prior.generation)
        {
            return None;
        }
        self.clear();
        self.latest = Some(scope);
        self.target = Some((scope, peer));
        self.issue(scope, peer, TopicCursor::default())
    }

    fn issue(&mut self, scope: Scope, peer: PeerId, cursor: TopicCursor) -> Option<PageKey> {
        let Some(serial) = self.serial.checked_add(1) else {
            self.stop(TopicStatus::Limit);
            return None;
        };
        self.serial = serial;
        let key = PageKey {
            scope,
            peer,
            request: serial,
            cursor,
        };
        self.pending = Some(key);
        self.status = TopicStatus::Loading;
        Some(key)
    }

    /// Issue only the next explicitly requested page; this is a stateful UI
    /// command, not an Iterator over network results.
    pub fn request_more(&mut self) -> Option<PageKey> {
        if self.status != TopicStatus::More {
            return None;
        }
        let (scope, peer) = self.target?;
        let cursor = self.continuation.take()?;
        self.issue(scope, peer, cursor)
    }

    pub fn fail(&mut self, key: PageKey) -> bool {
        if self.pending != Some(key) {
            return false;
        }
        self.stop(TopicStatus::Failed);
        true
    }

    /// Returns false for a stale completion. A matched reply is consumed
    /// exactly once; inspect status to distinguish success from malformed data
    /// or a bounded local limit. Never show prior rows after a failure.
    pub fn apply(&mut self, key: PageKey, page: TopicPage) -> bool {
        if self.pending != Some(key) {
            return false;
        }
        self.pending = None;
        self.pages += 1;
        if page.items.len() > MAX_PAGE_ROWS {
            self.stop(TopicStatus::Limit);
            return true;
        }
        if let Some(cursor) = page.continuation
            && (!cursor.valid_after()
                || (key.cursor != TopicCursor::default()
                    && cursor.order_by_create_date != key.cursor.order_by_create_date)
                || !self.seen_cursors.insert(cursor))
        {
            self.stop(TopicStatus::Failed);
            return true;
        }

        // Restrictive observations dominate even when a conflicting visible
        // duplicate is earlier/later in this or any later page of the refresh.
        let mut limited = page.continuation.is_some() && self.pages >= MAX_PAGES;
        for item in page.items {
            let id = match &item {
                TopicItem::Unavailable(id) => *id,
                TopicItem::Visible(row) => row.id,
            };
            if id <= 0 {
                self.stop(TopicStatus::Failed);
                return true;
            }
            if self.retired_ids.contains(&id) {
                continue;
            }
            let visible = match item {
                TopicItem::Unavailable(_) => None,
                TopicItem::Visible(mut row) => clean_title(&row.title).map(|name| {
                    row.title = name;
                    row
                }),
            };
            if let Some(row) = visible {
                // Keep server order and avoid reordering on page overlap.
                if let Some(prior) = self.rows.iter_mut().find(|r| r.id == id) {
                    *prior = row;
                } else if self.retired_ids.len() + self.rows.len() < MAX_TOPICS {
                    self.rows.push(row);
                } else {
                    limited = true;
                }
            } else {
                self.rows.retain(|row| row.id != id);
                if self.retired_ids.len() + self.rows.len() < MAX_TOPICS {
                    self.retired_ids.insert(id);
                } else {
                    limited = true;
                }
            }
        }
        if limited {
            // The input page was valid. Preserve its checked partial result,
            // including revocations later in the page, without claiming the
            // server list is exhausted or exposing any further fetch.
            self.continuation = None;
            self.status = TopicStatus::Limit;
            return true;
        }
        self.continuation = page.continuation;
        self.status = if self.continuation.is_some() {
            TopicStatus::More
        } else {
            TopicStatus::Complete
        };
        true
    }
}

fn clean_title(raw: &str) -> Option<String> {
    if raw.len() > MAX_INPUT_BYTES {
        return None;
    }
    let mut name = String::new();
    let mut separator = false;
    let mut chars = 0;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            separator = !name.is_empty();
            continue;
        }
        if ch.is_control()
            || matches!(ch,
            '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' |
            '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        {
            continue;
        }
        if chars + usize::from(separator) + 1 > MAX_LABEL_CHARS {
            break;
        }
        if separator {
            name.push(' ');
            chars += 1;
            separator = false;
        }
        name.push(ch);
        chars += 1;
    }
    // escape_debug distinguishes Unicode nonprinting marks/formatting
    // controls from graphical scalars using Rust's Unicode tables. Retain
    // joiners and variation selectors within real words/emoji, but not a row
    // whose entire label is made of invisible modifiers or optional fillers.
    name.chars()
        .any(|c| {
            (c.is_ascii_graphic() || (!c.is_whitespace() && c.escape_debug().count() == 1))
                && !matches!(
                    c,
                    '\u{115f}' | '\u{1160}' | '\u{2800}' | '\u{3164}' | '\u{ffa0}'
                )
        })
        .then_some(name)
}
