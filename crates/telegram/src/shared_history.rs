// SPDX-License-Identifier: GPL-3.0-or-later
//! Separate, explicitly opened File/Link history pager. No transcript/cache
//! mutation, no network/URL opening, no background fetch or persistent labels.
//! The account/UI adapter must revalidate current scope, peer and copy rights
//! before each request, response, render and jump. A row edit/deletion, history
//! gap, logout, permission change or panel close invalidates its revision.
//!
//! The shared-media search idea is independently implemented from the documented
//! protocol pattern in Oxigram (MIT, Timon2306), commit 4c0445b1, core/src/chats.rs
//! lines 215–251; the scoped pager, projection and safety rules here are new.
use std::{collections::BTreeMap, sync::Arc};

pub(crate) const PAGE_LIMIT: i32 = 20;
const MAX_REQUESTS: u16 = 128;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    File,
    Link,
}

/// Only an ordinary direct peer is admitted in this initial vertical slice.
/// Group/channel support requires fresh authoritative rights, not a guessed flag.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Key {
    pub(crate) slot: u64,
    pub(crate) generation: u64,
    pub(crate) owner: i64,
    pub(crate) peer: i64,
    /// A UI-owned epoch that changes on panel reopen and relevant invalidation.
    pub(crate) revision: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    Allowed,
    Denied,
    Unknown,
}
#[derive(Clone, Copy)]
pub(crate) struct Current {
    pub(crate) key: Key,
    pub(crate) admission: Admission,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Denied,
    Unknown,
    Stale,
    Busy,
    Protocol,
    Stalled,
    Limit,
    Transport,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Initial,
    Loading,
    Results { more: bool },
    NoVisible { more: bool },
    Empty,
    End,
    Failed(Error),
    Revoked,
}

/// Only a display-safe host or existing admitted document filename, never a
/// URL, path, input locator, message body or access hash. Deliberately no Debug
/// or serialization. File labels are not a download permission or a path.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Label {
    kind: Kind,
    text: String,
}
impl Label {
    pub(crate) fn file(name: &str) -> Option<Self> {
        let (stem, ext) = name.rsplit_once('.')?;
        if stem.is_empty()
            || stem.len() > 96
            || stem.trim() != stem
            || !stem
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
            || !matches!(ext, "txt" | "png" | "jpg" | "jpeg")
        {
            return None;
        }
        Some(Self {
            kind: Kind::File,
            text: name.to_owned(),
        })
    }

    /// Display only a literal, syntactically conservative DNS host. Not a URL
    /// validator; the string is never used for navigation or any network call.
    /// No hidden text URLs, userinfo, path, query, fragments or port in output.
    pub(crate) fn link(text: &str) -> Option<Self> {
        if text.len() > 16_384 {
            return None;
        }
        text.split_whitespace().find_map(|token| {
            let token = token.trim_start_matches(['(', '[', '{', '<', '"', '\'', '«']);
            let prefix = token
                .get(..8)
                .filter(|p| p.eq_ignore_ascii_case("https://"))
                .map(|_| 8)
                .or_else(|| {
                    token
                        .get(..7)
                        .filter(|p| p.eq_ignore_ascii_case("http://"))
                        .map(|_| 7)
                });
            let authority = if let Some(prefix) = prefix {
                &token[prefix..]
            } else if token
                .get(..4)
                .is_some_and(|p| p.eq_ignore_ascii_case("www."))
                || token
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case("t.me/"))
            {
                token
            } else {
                return None;
            };
            if token.chars().any(|c| {
                c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            }) {
                return None;
            }
            let authority = authority
                .split(['/', '?', '#'])
                .next()?
                .trim_end_matches(['.', ',', ')', '!', '»', ';', ']', '}', '"', '\'', '>']);
            let host = match authority.split_once(':') {
                Some((host, port)) if !port.is_empty() && port.parse::<u16>().is_ok() => host,
                Some(_) => return None,
                None => authority,
            };
            if host.len() > 253
                || !host.contains('.')
                || !host.split('.').all(|part| {
                    !part.is_empty()
                        && part.len() <= 63
                        && !part.starts_with('-')
                        && !part.ends_with('-')
                        && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                })
            {
                return None;
            }
            Some(Self {
                kind: Kind::Link,
                text: host.to_ascii_lowercase(),
            })
        })
    }
    pub(crate) fn text(&self) -> &str {
        &self.text
    }
}

/// Every raw row is represented, including withheld labels. The raw cursor
/// advances independently of visible matches; a hidden/deleted row cannot
/// accidentally terminate pagination or expose its text/name.
pub(crate) struct RawRow {
    pub(crate) peer: Option<i64>,
    pub(crate) id: i32,
    pub(crate) label: Option<Label>,
}
#[derive(Clone, Copy)]
pub(crate) enum Extent {
    Complete,
    Slice { count: i32, inexact: bool },
}
pub(crate) struct RawPage {
    pub(crate) rows: Vec<RawRow>,
    pub(crate) extent: Extent,
}

#[derive(Clone)]
pub(crate) struct Request {
    token: Arc<()>,
    serial: u16,
    key: Key,
    kind: Kind,
    before: Option<i32>,
}
impl Request {
    pub(crate) fn key(&self) -> Key {
        self.key
    }
    pub(crate) fn kind(&self) -> Kind {
        self.kind
    }
    pub(crate) fn offset(&self) -> i32 {
        self.before.unwrap_or(0)
    }
    pub(crate) fn limit(&self) -> i32 {
        PAGE_LIMIT
    }
    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.token, &other.token) && self.serial == other.serial
    }
}

pub(crate) struct Hit {
    id: i32,
    label: Label,
}
impl Hit {
    pub(crate) fn id(&self) -> i32 {
        self.id
    }
    pub(crate) fn label(&self) -> &str {
        self.label.text()
    }
}

/// A jump is only an intent to locate the row through the existing guarded
/// SearchContext route. It does not carry a URL, text, file handle, or read ACK.
#[derive(Clone, Copy)]
pub(crate) struct Jump {
    pub(crate) key: Key,
    pub(crate) id: i32,
}

/// Owns at most one bounded set of ephemeral labels, never accumulated pages.
pub(crate) struct Pager {
    key: Key,
    kind: Kind,
    token: Arc<()>,
    serial: u16,
    pending: Option<Request>,
    before: Option<i32>,
    hits: Vec<Hit>,
    status: Status,
}
impl Pager {
    pub(crate) fn new(current: Current, kind: Kind) -> Result<Self, Error> {
        let key = current.key;
        Self::admit(current)?;
        Ok(Self {
            key,
            kind,
            token: Arc::new(()),
            serial: 0,
            pending: None,
            before: None,
            hits: vec![],
            status: Status::Initial,
        })
    }
    fn admit(current: Current) -> Result<(), Error> {
        match current.admission {
            Admission::Denied => return Err(Error::Denied),
            Admission::Unknown => return Err(Error::Unknown),
            Admission::Allowed => {}
        }
        let k = current.key;
        if !(1..=100).contains(&k.slot) || k.owner <= 0 || k.peer <= 0 || k.revision == 0 {
            return Err(Error::Unknown);
        }
        Ok(())
    }
    fn verify(&mut self, current: Current) -> Result<(), Error> {
        let result = if current.key != self.key {
            Err(Error::Stale)
        } else {
            Self::admit(current)
        };
        if result.is_err() {
            self.cancel();
        }
        if self.status == Status::Revoked {
            return result.and(Err(Error::Stale));
        }
        result
    }
    pub(crate) fn cancel(&mut self) {
        self.pending = None;
        self.hits.clear();
        self.status = Status::Revoked;
    }
    pub(crate) fn status(&self) -> Status {
        self.status
    }
    /// Request is explicit; no automatic continuation/retry even for a sparse page.
    pub(crate) fn request(&mut self, current: Current) -> Result<Option<Request>, Error> {
        self.verify(current)?;
        if self.pending.is_some() {
            return Err(Error::Busy);
        }
        if matches!(
            self.status,
            Status::Empty
                | Status::End
                | Status::Results { more: false }
                | Status::NoVisible { more: false }
        ) {
            return Ok(None);
        }
        if self.serial >= MAX_REQUESTS {
            self.hits.clear();
            self.status = Status::Failed(Error::Limit);
            return Err(Error::Limit);
        }
        self.serial += 1;
        let request = Request {
            token: Arc::clone(&self.token),
            serial: self.serial,
            key: self.key,
            kind: self.kind,
            before: self.before,
        };
        self.pending = Some(request.clone());
        self.hits.clear();
        self.status = Status::Loading;
        Ok(Some(request))
    }
    fn pending(&self, response: &Request) -> Result<(), Error> {
        if self
            .pending
            .as_ref()
            .is_some_and(|current| current.same(response))
        {
            Ok(())
        } else {
            Err(Error::Stale)
        }
    }
    /// Generic error only, no raw remote exception or message/URL log. A current
    /// failure drops labels and retains the cursor for explicit Retry.
    pub(crate) fn fail(
        &mut self,
        response: &Request,
        current: Current,
        error: Error,
    ) -> Result<(), Error> {
        self.pending(response)?;
        self.verify(current)?;
        self.pending = None;
        self.hits.clear();
        if matches!(error, Error::Denied | Error::Unknown | Error::Stale) {
            self.cancel();
        } else {
            self.status = Status::Failed(error);
        }
        Ok(())
    }
    pub(crate) fn accept(
        &mut self,
        response: &Request,
        current: Current,
        page: RawPage,
    ) -> Result<(), Error> {
        self.pending(response)?;
        self.verify(current)?;
        match self.project(page) {
            Ok((hits, before, state)) => {
                self.pending = None;
                self.hits = hits;
                self.before = before;
                self.status = state;
                Ok(())
            }
            Err(error) => {
                self.fail(response, current, error)?;
                Err(error)
            }
        }
    }
    fn project(&self, page: RawPage) -> Result<(Vec<Hit>, Option<i32>, Status), Error> {
        let raw_len = page.rows.len();
        if raw_len > PAGE_LIMIT as usize {
            return Err(Error::Protocol);
        }
        let mut more = match page.extent {
            Extent::Complete => raw_len == PAGE_LIMIT as usize,
            Extent::Slice { count, inexact }
                if count >= 0 && (inexact || count as usize >= raw_len) =>
            {
                // The exact count is global to the search, not the number
                // of matches older than our cursor. An empty later page
                // proves exhaustion even with a nonzero global count.
                // Initial positive-count or inexact empty pages remain unknown.
                if raw_len == 0 && self.before.is_some() && !inexact {
                    false
                } else {
                    inexact || count as usize > raw_len || raw_len == PAGE_LIMIT as usize
                }
            }
            Extent::Slice { .. } => return Err(Error::Protocol),
        };
        let mut projected = BTreeMap::<i32, Option<Label>>::new();
        for row in page.rows {
            if row.peer != Some(self.key.peer) || row.id <= 0 {
                return Err(Error::Protocol);
            }
            if row
                .label
                .as_ref()
                .is_some_and(|label| label.kind != self.kind)
            {
                return Err(Error::Protocol);
            }
            if let Some(before) = self.before {
                if row.id > before {
                    return Err(Error::Protocol);
                }
                if row.id == before {
                    continue;
                } // inclusive overlap is not progress
            }
            // Any conflict, including a withheld duplicate, suppresses the ID.
            projected
                .entry(row.id)
                .and_modify(|prior| {
                    if *prior != row.label {
                        *prior = None;
                    }
                })
                .or_insert(row.label);
        }
        let next = projected.keys().next().copied();
        if raw_len != 0 && next.is_none() {
            return Err(Error::Stalled);
        }
        if next == Some(1) {
            more = false;
        }
        if more && next.is_none() {
            return Err(Error::Stalled);
        }
        let hits: Vec<_> = projected
            .into_iter()
            .rev()
            .filter_map(|(id, label)| label.map(|label| Hit { id, label }))
            .collect();
        let status = if raw_len == 0 {
            if self.before.is_none() {
                Status::Empty
            } else {
                Status::End
            }
        } else if hits.is_empty() {
            Status::NoVisible { more }
        } else {
            Status::Results { more }
        };
        Ok((hits, next.or(self.before), status))
    }
    /// Revalidate scope and rights at every render. On invalidation, labels are
    /// discarded rather than leaving a cached page, and the pager is terminal.
    pub(crate) fn view(&mut self, current: Current) -> Result<&[Hit], Error> {
        self.verify(current)?;
        Ok(&self.hits)
    }
    pub(crate) fn jump(&mut self, current: Current, id: i32) -> Result<Jump, Error> {
        self.verify(current)?;
        if self.hits.iter().any(|h| h.id == id) {
            Ok(Jump { key: self.key, id })
        } else {
            Err(Error::Stale)
        }
    }
}
