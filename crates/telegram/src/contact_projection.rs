//! Read-only projection of an explicitly requested contact list (OB-CONTACT-01).
//!
//! A future authenticated adapter must correlate its own responses with PageKey
//! and set listed only for IDs in the authoritative contacts response. This is
//! not a Telegram API, global user search, contact mutation, or proof of access.
//! Each refresh publishes one complete bounded snapshot; a failed refresh is
//! not a successful empty list. No names, identifiers or cursors are persisted
//! or logged by this module. The adapter owns any real transport cursor and
//! maps it to the local page ordinal; ordinals are never sent to Telegram.
use crate::{PeerId, Scope};
use std::collections::{BTreeMap, btree_map::Entry};

pub const MAX_CONTACTS: usize = 10_000;
pub const MAX_PAGE_ROWS: usize = 500;
pub const MAX_PAGES: u32 = 64;
pub const MAX_NAME_CHARS: usize = 120;
const MAX_INPUT_BYTES: usize = 4096;
// Only user peers, not signed group/channel identifiers. A conservative
// display boundary for the signed Bot API peer representation.
const MAX_USER_ID: i64 = (1_i64 << 52) - 1;

/// Borrowed, already projected provider data. No phone, username, access hash,
/// status history, profile picture, credentials or message contents.
#[derive(Clone, Copy)]
pub struct ContactInput<'a> {
    pub peer: PeerId,
    pub display_name: &'a str,
    pub listed: bool,
}

/// A presentation-only row. It cannot authorize opening or sending to a peer.
/// Intentionally no Debug/serialization of potentially private display names.
pub struct ContactRow {
    pub peer: PeerId,
    display_name: Option<String>,
}

impl ContactRow {
    /// None means the UI supplies a localized generic contact label.
    pub fn name(&self) -> Option<&str> {
        self.display_name.as_deref()
    }
}

/// A local request and page identity, scoped to one worker generation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageKey {
    scope: Scope,
    request: u64,
    ordinal: u32,
}

impl PageKey {
    pub fn scope(self) -> Scope {
        self.scope
    }

    pub fn request(self) -> u64 {
        self.request
    }

    pub fn ordinal(self) -> u32 {
        self.ordinal
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Inactive,
    Idle,
    Loading,
    Ready,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageResult {
    More(PageKey),
    Complete,
    Stale,
    Limit,
}

struct Pending {
    key: PageKey,
    rows: BTreeMap<i64, ContactRow>,
}

pub struct ContactProjection {
    scope: Option<Scope>,
    highest_generation: Option<u64>,
    last_request: u64,
    capacity: usize,
    pending: Option<Pending>,
    status: Status,
    rows: Vec<ContactRow>,
}

impl Default for ContactProjection {
    fn default() -> Self {
        Self::new(MAX_CONTACTS)
    }
}

impl ContactProjection {
    pub fn new(capacity: usize) -> Self {
        Self {
            scope: None,
            highest_generation: None,
            last_request: 0,
            capacity: capacity.min(MAX_CONTACTS),
            pending: None,
            status: Status::Inactive,
            rows: Vec::new(),
        }
    }

    /// The app's generation increases across all account/worker changes.
    /// Delayed activations (including ABA) cannot restore a previous list.
    pub fn activate(&mut self, scope: Scope) -> bool {
        if self.scope == Some(scope) {
            return true;
        }
        if scope.generation == 0
            || !(1..=100).contains(&scope.account.0)
            || self
                .highest_generation
                .is_some_and(|generation| scope.generation <= generation)
        {
            return false;
        }
        self.highest_generation = Some(scope.generation);
        self.scope = Some(scope);
        self.reset(Status::Idle);
        true
    }

    pub fn deactivate(&mut self, scope: Scope) -> bool {
        if self.scope != Some(scope) {
            return false;
        }
        self.scope = None;
        self.reset(Status::Inactive);
        true
    }

    fn reset(&mut self, status: Status) {
        self.pending = None;
        self.rows.clear();
        self.status = status;
    }

    /// Start a new refresh on the active account and discard any prior
    /// snapshot, so revoked contacts cannot remain visible during recovery.
    pub fn begin(&mut self, scope: Scope) -> Option<PageKey> {
        if self.scope != Some(scope) {
            return None;
        }
        let Some(request) = self.last_request.checked_add(1) else {
            self.reset(Status::Failed);
            return None;
        };
        self.last_request = request;
        let key = PageKey {
            scope,
            request,
            ordinal: 1,
        };
        self.reset(Status::Loading);
        self.pending = Some(Pending {
            key,
            rows: BTreeMap::new(),
        });
        Some(key)
    }

    /// Only the exact outstanding page can fail a refresh. It is not safe to
    /// show a partial list as authoritative or to fail a newer request.
    pub fn fail(&mut self, key: PageKey) -> bool {
        if !self.matches(key) {
            return false;
        }
        self.reset(Status::Failed);
        true
    }

    fn matches(&self, key: PageKey) -> bool {
        self.scope == Some(key.scope) && self.pending.as_ref().is_some_and(|p| p.key == key)
    }

    /// Apply one correlated page in local ordinal order. Malformed or
    /// nonmember peers are skipped, and the first occurrence of a peer
    /// within this refresh wins. Empty intermediate pages are permitted;
    /// page and row budgets still bound a nonprogressing adapter.
    pub fn apply(&mut self, key: PageKey, inputs: &[ContactInput<'_>], more: bool) -> PageResult {
        if !self.matches(key) {
            return PageResult::Stale;
        }
        if inputs.len() > MAX_PAGE_ROWS || (more && key.ordinal >= MAX_PAGES) {
            self.reset(Status::Failed);
            return PageResult::Limit;
        }
        let Some(mut pending) = self.pending.take() else {
            return PageResult::Stale;
        };
        for input in inputs {
            if !input.listed || !(1..=MAX_USER_ID).contains(&input.peer.0) {
                continue;
            }
            let at_capacity = pending.rows.len() >= self.capacity;
            if let Entry::Vacant(slot) = pending.rows.entry(input.peer.0) {
                if at_capacity {
                    self.reset(Status::Failed);
                    return PageResult::Limit;
                }
                slot.insert(ContactRow {
                    peer: input.peer,
                    display_name: clean_name(input.display_name),
                });
            }
        }
        if more {
            pending.key.ordinal += 1;
            let next = pending.key;
            self.pending = Some(pending);
            return PageResult::More(next);
        }
        self.rows = pending.rows.into_values().collect();
        self.rows.sort_by_cached_key(order);
        self.status = Status::Ready;
        PageResult::Complete
    }

    /// Show one confirmed addition or new name in the current snapshot. During
    /// a refresh there is none, and its answer will contain the change itself.
    pub fn put(&mut self, scope: Scope, input: ContactInput<'_>) -> bool {
        if self.status(scope) != Status::Ready
            || !input.listed
            || !(1..=MAX_USER_ID).contains(&input.peer.0)
        {
            return false;
        }
        self.remove(scope, input.peer);
        if self.rows.len() >= self.capacity {
            return false;
        }
        let row = ContactRow {
            peer: input.peer,
            display_name: clean_name(input.display_name),
        };
        let place = order(&row);
        let at = self.rows.partition_point(|other| order(other) < place);
        self.rows.insert(at, row);
        true
    }

    /// Stop showing one contact whose removal has been confirmed.
    pub fn remove(&mut self, scope: Scope, peer: PeerId) -> bool {
        if self.status(scope) != Status::Ready {
            return false;
        }
        let before = self.rows.len();
        self.rows.retain(|row| row.peer != peer);
        self.rows.len() != before
    }

    pub fn status(&self, scope: Scope) -> Status {
        if self.scope == Some(scope) {
            self.status
        } else {
            Status::Inactive
        }
    }

    pub fn rows(&self, scope: Scope) -> &[ContactRow] {
        if self.status(scope) == Status::Ready {
            &self.rows
        } else {
            &[]
        }
    }
}

/// Deterministic, locale-independent display ordering. No inference of
/// online/last-seen status. Unknown names follow known names.
fn order(row: &ContactRow) -> (bool, String, i64) {
    let name = row.display_name.as_ref().map(|name| name.to_lowercase());
    (name.is_none(), name.unwrap_or_default(), row.peer.0)
}

/// Characters which draw nothing, or only an empty space.
pub fn blank(ch: char) -> bool {
    ch.is_whitespace()
        || ch.is_control()
        || matches!(ch,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}' | '\u{ffa0}' | '\u{e0000}'..='\u{e0fff}')
}

/// None when nothing of the name could be seen.
pub(crate) fn clean_name(input: &str) -> Option<String> {
    // Limit both inspection and retained characters. Do not truncate a UTF-8
    // scalar halfway, expose formatting controls, or invent an identity.
    let mut limit = input.len().min(MAX_INPUT_BYTES);
    while !input.is_char_boundary(limit) {
        limit -= 1;
    }
    let mut out = String::new();
    let mut count = 0;
    let mut separator = false;
    for ch in input[..limit].chars() {
        if matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            continue;
        }
        if ch.is_whitespace() || ch.is_control() {
            separator = !out.is_empty();
            continue;
        }
        if separator {
            if count + 1 >= MAX_NAME_CHARS {
                break;
            }
            out.push(' ');
            count += 1;
            separator = false;
        }
        if count >= MAX_NAME_CHARS {
            break;
        }
        out.push(ch);
        count += 1;
    }
    // Emoji need the invisible joiners inside a name.
    (!out.chars().all(blank)).then_some(out)
}
