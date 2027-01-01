// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-SELF-PROFILE-EDIT-01: an explicit edit of the authenticated user's
//! first name, last name or bio. No username, phone, photo, settings, or other
//! user's profile. Keep values out of logs and persistent operation queues.
//! The actor must supply real ordered reads and a fresh visible-form lease;
//! Telegram offers no remote compare-and-set for account.updateProfile.
use crate::Scope;
use std::sync::Weak;
use zeroize::Zeroizing;

pub mod presentation;
pub(crate) mod wire;

/// Conservative first slice, counted in UTF-16 code units. A longer existing
/// profile is observed exactly; the actor must not trim it into a write.
pub const MAX_NAME: usize = 64;
pub const MAX_BIO: usize = 70;
const MAX_OBSERVED_BYTES: usize = 2048;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Current {
    pub scope: Scope,
    pub revision: u64,
}
impl Current {
    pub(crate) fn valid(self) -> bool {
        (1..=100).contains(&self.scope.account.0) && self.scope.generation > 0 && self.revision > 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Stale,
    Changed,
    Denied,
    Unsupported,
    Uncertain,
}

#[derive(Clone, Copy)]
pub struct Live<'a> {
    pub current: Current,
    /// The authenticated identity from this account's session, not a UI field.
    pub owner: i64,
    pub admitted: bool,
    pub ordered: bool,
    pub ticket: &'a Weak<()>,
}
impl Live<'_> {
    fn check(self, expected: Current) -> Result<(), Error> {
        if !self.current.valid()
            || self.current != expected
            || self.owner <= 0
            || !self.ordered
            || self.ticket.strong_count() == 0
        {
            return Err(Error::Stale);
        }
        if !self.admitted {
            return Err(Error::Denied);
        }
        Ok(())
    }
}

fn visible(text: &str) -> bool {
    text.len() <= MAX_OBSERVED_BYTES
        && !text.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
                        | '\u{2066}'..='\u{2069}'
                )
        })
}
fn valid_part(text: &str, limit: usize, allow_empty: bool) -> bool {
    visible(text)
        && text.encode_utf16().count() <= limit
        && text.trim() == text
        && (allow_empty || !text.is_empty())
}

/// Only explicitly edited fields are supplied. None means preserve, including
/// a longer premium bio; Some("") clears the last name or bio. Never normalize
/// or silently truncate what the person confirmed. Intentionally no Debug.
pub struct Edit {
    first: Option<Zeroizing<String>>,
    last: Option<Zeroizing<String>>,
    about: Option<Zeroizing<String>>,
}
impl Edit {
    pub fn new(
        first: Option<String>,
        last: Option<String>,
        about: Option<String>,
    ) -> Result<Self, Error> {
        let edit = Self {
            first: first.map(Zeroizing::new),
            last: last.map(Zeroizing::new),
            about: about.map(Zeroizing::new),
        };
        if (edit.first.is_none() && edit.last.is_none() && edit.about.is_none())
            || edit
                .first
                .as_ref()
                .is_some_and(|s| !valid_part(s, MAX_NAME, false))
            || edit
                .last
                .as_ref()
                .is_some_and(|s| !valid_part(s, MAX_NAME, true))
            || edit
                .about
                .as_ref()
                .is_some_and(|s| !valid_part(s, MAX_BIO, true))
        {
            return Err(Error::Invalid);
        }
        Ok(edit)
    }
    fn changed_from(&self, before: &Values) -> bool {
        self.first.as_ref().is_none_or(|s| s != &before.first)
            && self.last.as_ref().is_none_or(|s| s != &before.last)
            && self.about.as_ref().is_none_or(|s| s != &before.about)
    }
    fn matches_names(&self, first: &str, last: &str) -> bool {
        self.first.as_ref().is_none_or(|s| s.as_str() == first)
            && self.last.as_ref().is_none_or(|s| s.as_str() == last)
    }
    fn matches(&self, after: &Values) -> bool {
        self.matches_names(&after.first, &after.last)
            && self.about.as_ref().is_none_or(|s| s == &after.about)
    }
}

/// Exact snapshot of own public profile text; no other User fields retained.
#[derive(PartialEq, Eq)]
struct Values {
    first: Zeroizing<String>,
    last: Zeroizing<String>,
    about: Zeroizing<String>,
}

pub(crate) struct Observation {
    current: Current,
    owner: i64,
    ticket: Weak<()>,
    /// Assigned by the actor for each completed authenticated GetFullUser.
    /// Strictly increasing during this exact scope; never a UI identifier.
    serial: u64,
    values: Values,
}
impl Observation {
    pub(crate) fn values(&self) -> (&str, &str, &str) {
        (&self.values.first, &self.values.last, &self.values.about)
    }
    fn check(&self, live: Live<'_>) -> Result<(), Error> {
        live.check(self.current)?;
        if self.owner != live.owner || !self.ticket.ptr_eq(live.ticket) {
            return Err(Error::Stale);
        }
        Ok(())
    }
    /// The UI has shown exactly these values and an exact proposed change.
    /// A scoped confirmation is consumed once, even if it is rejected.
    pub(crate) fn confirm(self, live: Live<'_>, edit: Edit) -> Result<Consent, Error> {
        self.check(live)?;
        if !edit.changed_from(&self.values) {
            return Err(Error::Invalid);
        }
        Ok(Consent { before: self, edit })
    }
}

/// Not Clone; the future actor never retains this in a retry/outbox queue.
pub(crate) struct Consent {
    before: Observation,
    edit: Edit,
}
impl Consent {
    fn prepare(self, live: Live<'_>, fresh: &Observation) -> Result<Pending, Error> {
        self.before.check(live)?;
        fresh.check(live)?;
        if fresh.serial <= self.before.serial {
            return Err(Error::Stale);
        }
        if fresh.values != self.before.values {
            return Err(Error::Changed);
        }
        Ok(Pending {
            before: self.before,
            edit: self.edit,
            prepared_serial: fresh.serial,
        })
    }
}

/// The one dispatched change. A missing reply, wrong identity, or unexpected
/// response is uncertain, not a retry invitation. Dropping it can't undo RPCs.
pub(crate) struct Pending {
    before: Observation,
    edit: Edit,
    prepared_serial: u64,
}
pub(crate) struct Accepted(Pending);
impl Accepted {
    /// Even a matching User receipt cannot prove the bio; read the full own
    /// profile once more. Never publish a stale read or optimistic local copy.
    pub(crate) fn finish(self, live: Live<'_>, fresh: Observation) -> Result<Observation, Error> {
        let pending = self.0;
        pending.before.check(live)?;
        fresh.check(live)?;
        if fresh.serial <= pending.prepared_serial {
            return Err(Error::Stale);
        }
        if !pending.edit.matches(&fresh.values) {
            return Err(Error::Uncertain);
        }
        Ok(fresh)
    }
}
