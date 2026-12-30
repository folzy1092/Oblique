//! OB-REACT-01 / NET-04: isolated, in-memory state for ordinary reactions.
//!
//! This model does not authorize or send a Telegram RPC. Its trusted transport
//! adapter must first verify the loaded row, account, connection generation,
//! dialog permissions and server-advertised ordinary emoji catalogue. Unknown
//! permissions, paid/custom reactions, and unsupported snapshots fail closed.
//! Adapters must close/drop states on account switches, reconnect, deletion,
//! permission changes or logout; ensure only one live state per message key;
//! and never automatically retry a request with an unknown outcome.

use std::sync::atomic::{AtomicU64, Ordering};

pub const MAX_ALLOWED: usize = 128;
pub const MAX_SELECTED: usize = 16;
pub const MAX_EMOJI_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    account: u64,
    generation: u64,
    peer: i64,
    message: i32,
}

impl Key {
    pub fn new(account: u64, generation: u64, peer: i64, message: i32) -> Result<Self, Error> {
        // Mirror AccountId's local slot range, preserve signed peer identity,
        // and reject unsent/local message IDs. The trusted adapter must also
        // validate the peer against its actual Telegram peer type.
        if !(1..=100).contains(&account) || generation == 0 || peer == 0 || message <= 0 {
            return Err(Error::InvalidKey);
        }
        Ok(Self {
            account,
            generation,
            peer,
            message,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Allowed,
    Denied,
    Unknown,
}

/// These classifications must originate from the trusted Telegram adapter,
/// not a caller-provided string, URL, plugin, message text or emoji picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reaction<'a> {
    Ordinary(&'a str),
    Paid,
    Custom,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Emoji(String);

impl Emoji {
    /// A structural bound, not a Unicode catalogue or rights check. Exact
    /// emoji sequences must be verified by the adapter against Telegram's
    /// ordinary-reaction catalogue or an authoritative ordinary snapshot.
    fn parse(value: Reaction<'_>) -> Result<Self, Error> {
        let Reaction::Ordinary(value) = value else {
            return Err(Error::UnsupportedReaction);
        };
        if value.is_empty() || value.len() > MAX_EMOJI_BYTES {
            return Err(Error::InvalidEmoji);
        }
        if value.ends_with('\u{20e3}') {
            let mut chars = value.chars();
            if !matches!(chars.next(), Some('0'..='9' | '#' | '*')) {
                return Err(Error::InvalidEmoji);
            }
            let suffix = chars.as_str();
            if suffix != "\u{20e3}" && suffix != "\u{fe0f}\u{20e3}" {
                return Err(Error::InvalidEmoji);
            }
        } else {
            let mut chars = value.chars();
            if !chars.next().is_some_and(emoji_base)
                || !chars.all(emoji_component)
                || value.ends_with('\u{200d}')
            {
                return Err(Error::InvalidEmoji);
            }
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn emoji_base(c: char) -> bool {
    matches!(c, '\u{00a9}' | '\u{00ae}' | '\u{203c}' | '\u{2049}' | '\u{2122}' | '\u{2139}' | '\u{2194}'..='\u{21aa}' | '\u{231a}'..='\u{23ff}' | '\u{24c2}' | '\u{25aa}'..='\u{27ff}' | '\u{2934}'..='\u{2935}' | '\u{2b05}'..='\u{2b55}' | '\u{3030}' | '\u{303d}' | '\u{3297}' | '\u{3299}' | '\u{1f000}'..='\u{1faff}')
}

fn emoji_component(c: char) -> bool {
    emoji_base(c)
        || matches!(
            c,
            '\u{fe0e}' | '\u{fe0f}' | '\u{200d}' | '\u{e0020}'..='\u{e007f}'
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidKey,
    InvalidEmoji,
    UnsupportedReaction,
    Limit,
    Duplicate,
    InvalidRevision,
    RevisionConflict,
    WrongKey,
    NoPermission,
    NotAllowed,
    Busy,
    RefreshRequired,
    NoRefreshPending,
    Closed,
    TicketExhausted,
}

fn parse_set(values: &[Reaction<'_>], bound: usize) -> Result<Vec<Emoji>, Error> {
    if values.len() > bound {
        return Err(Error::Limit);
    }
    let mut result = Vec::with_capacity(values.len());
    for value in values {
        result.push(Emoji::parse(*value)?);
    }
    result.sort_unstable();
    if result.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(Error::Duplicate);
    }
    Ok(result)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    key: Key,
    revision: u64,
    selected: Vec<Emoji>,
}

impl Snapshot {
    /// A revision is an adapter-provided monotonic authoritative ordering,
    /// NOT local arrival order when transport semantics permit stale data.
    pub fn new(key: Key, revision: u64, selected: &[Reaction<'_>]) -> Result<Self, Error> {
        if revision == 0 {
            return Err(Error::InvalidRevision);
        }
        Ok(Self {
            key,
            revision,
            selected: parse_set(selected, MAX_SELECTED)?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    key: Key,
    serial: u64,
}

static NEXT_TICKET: AtomicU64 = AtomicU64::new(1);

impl Ticket {
    fn next(key: Key) -> Result<Self, Error> {
        let mut serial = NEXT_TICKET.load(Ordering::Relaxed);
        loop {
            let next = serial.checked_add(1).ok_or(Error::TicketExhausted)?;
            match NEXT_TICKET.compare_exchange_weak(
                serial,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Ok(Self { key, serial }),
                Err(actual) => serial = actual,
            }
        }
    }
}

/// A complete desired ordinary-reaction set, produced once per local change.
/// The trusted adapter must recheck generation/permissions before dispatch and
/// send exactly this set through the ordinary reaction API (no paid variant).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mutation {
    ticket: Ticket,
    desired: Vec<Emoji>,
    base_revision: u64,
}

impl Mutation {
    pub fn ticket(&self) -> Ticket {
        self.ticket
    }
    pub fn key(&self) -> Key {
        self.ticket.key
    }
    pub fn desired(&self) -> &[Emoji] {
        &self.desired
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change<'a> {
    Choose(Reaction<'a>),
    Remove(Reaction<'a>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observation {
    Applied,
    Duplicate,
    Stale,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Completion {
    Accepted(Snapshot),
    /// A definitive rejection: the server did not commit this mutation.
    Rejected,
    /// A timeout, disconnect or other ambiguous result. Do not retry until
    /// a causally fresh authoritative reconciliation establishes the state.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finish {
    Accepted,
    RolledBack,
    RefreshRequired,
    Ignored,
}

pub struct ReactionState {
    key: Key,
    allowed: Vec<Emoji>,
    limit: usize,
    confirmed: Snapshot,
    pending: Option<Mutation>,
    refresh_required: bool,
    closed: bool,
}

impl ReactionState {
    /// Construct from current, verified rights and an authoritative snapshot.
    /// If permissions, allowance, or supported state are unknown, do not
    /// create a writable model. The adapter closes the model on policy change.
    pub fn new(
        key: Key,
        access: Access,
        allowed: &[Reaction<'_>],
        max_selected: Option<usize>,
        confirmed: Snapshot,
    ) -> Result<Self, Error> {
        if access != Access::Allowed {
            return Err(Error::NoPermission);
        }
        if confirmed.key != key {
            return Err(Error::WrongKey);
        }
        let Some(limit) = max_selected.filter(|n| *n <= MAX_SELECTED) else {
            return Err(Error::NoPermission);
        };
        Ok(Self {
            key,
            allowed: parse_set(allowed, MAX_ALLOWED)?,
            limit,
            confirmed,
            pending: None,
            refresh_required: false,
            closed: false,
        })
    }

    pub fn selected(&self) -> &[Emoji] {
        if self.closed {
            return &[];
        }
        self.pending
            .as_ref()
            .map_or(&self.confirmed.selected, |pending| &pending.desired)
    }
    pub fn confirmed(&self) -> &[Emoji] {
        if self.closed {
            &[]
        } else {
            &self.confirmed.selected
        }
    }
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }
    pub fn needs_refresh(&self) -> bool {
        self.refresh_required
    }

    /// Explicit idempotent choose/remove, not a toggle.
    /// One in-flight mutation per state: a second click cannot emit another
    /// RPC, including duplicate clicks; the caller can wait for completion.
    pub fn begin(&mut self, key: Key, change: Change<'_>) -> Result<Option<Mutation>, Error> {
        if self.closed {
            return Err(Error::Closed);
        }
        if key != self.key {
            return Err(Error::WrongKey);
        }
        if self.refresh_required {
            return Err(Error::RefreshRequired);
        }
        if self.pending.is_some() {
            return Err(Error::Busy);
        }
        let limit = self.limit;
        let (value, choose) = match change {
            Change::Choose(v) => (v, true),
            Change::Remove(v) => (v, false),
        };
        let emoji = Emoji::parse(value)?;
        let mut desired = self.confirmed.selected.clone();
        match (desired.binary_search(&emoji), choose) {
            (Ok(_), true) | (Err(_), false) => return Ok(None),
            (Ok(index), false) => {
                desired.remove(index);
            }
            (Err(index), true) => {
                if self.allowed.binary_search(&emoji).is_err() {
                    return Err(Error::NotAllowed);
                }
                if desired.len() >= limit {
                    return Err(Error::Limit);
                }
                desired.insert(index, emoji);
            }
        }
        // The entire outgoing vector must be permitted, including reactions
        // carried forward from an older snapshot. Removal of a previously
        // allowed emoji is valid only when the remaining set is permitted.
        if desired
            .iter()
            .any(|emoji| self.allowed.binary_search(emoji).is_err())
        {
            return Err(Error::NotAllowed);
        }
        // Never dispatch an unsupported oversized vector, even when removing.
        if desired.len() > limit {
            return Err(Error::Limit);
        }
        let mutation = Mutation {
            ticket: Ticket::next(key)?,
            desired,
            base_revision: self.confirmed.revision,
        };
        self.pending = Some(mutation.clone());
        Ok(Some(mutation))
    }

    /// Updates may arrive while a request is pending. Preserve the newest
    /// confirmed baseline independently of optimistic display; older events
    /// never overwrite it. Same revision with different data is a conflict.
    pub fn observe(&mut self, snapshot: Snapshot) -> Result<Observation, Error> {
        if self.closed {
            return Err(Error::Closed);
        }
        if snapshot.key != self.key {
            return Err(Error::WrongKey);
        }
        if snapshot.revision < self.confirmed.revision {
            return Ok(Observation::Stale);
        }
        if snapshot.revision == self.confirmed.revision {
            if snapshot.selected == self.confirmed.selected {
                return Ok(Observation::Duplicate);
            }
            self.refresh_required = true;
            return Err(Error::RevisionConflict);
        }
        self.confirmed = snapshot;
        // An ordinary update can have been generated before an ambiguous
        // request resolved. Even a newer revision cannot clear that fence.
        Ok(Observation::Applied)
    }

    /// Clear a fenced state only after the trusted adapter has independently
    /// established that the previous request can no longer mutate the server
    /// and obtained a causally later authoritative snapshot. This is NOT a
    /// normal queued update or merely a newer local arrival counter. If the
    /// transport cannot provide that guarantee, the state must stay fenced.
    /// The revision must strictly exceed every observation already accepted.
    pub fn reconcile(&mut self, snapshot: Snapshot) -> Result<(), Error> {
        if self.closed {
            return Err(Error::Closed);
        }
        if snapshot.key != self.key {
            return Err(Error::WrongKey);
        }
        if self.pending.is_some() {
            return Err(Error::Busy);
        }
        if !self.refresh_required {
            return Err(Error::NoRefreshPending);
        }
        if snapshot.revision <= self.confirmed.revision {
            return Err(Error::InvalidRevision);
        }
        self.confirmed = snapshot;
        self.refresh_required = false;
        Ok(())
    }

    /// A result from another key, generation, request or prior state instance
    /// cannot settle the current request. Accepted snapshots use the same
    /// authoritative ordering as observe; a newer server event wins. A bad
    /// acknowledgement is ambiguous, not a successful commit.
    pub fn finish(&mut self, ticket: Ticket, outcome: Completion) -> Finish {
        if self.closed
            || self
                .pending
                .as_ref()
                .is_none_or(|pending| pending.ticket != ticket)
        {
            return Finish::Ignored;
        }
        let pending = self
            .pending
            .take()
            .expect("ticket matched pending mutation");
        match outcome {
            Completion::Rejected if self.refresh_required => Finish::RefreshRequired,
            Completion::Rejected => Finish::RolledBack,
            Completion::Unknown => {
                self.refresh_required = true;
                Finish::RefreshRequired
            }
            Completion::Accepted(snapshot) => {
                if snapshot.key != self.key
                    || snapshot.revision <= pending.base_revision
                    || snapshot.selected != pending.desired
                {
                    self.refresh_required = true;
                    return Finish::RefreshRequired;
                }
                match self.observe(snapshot) {
                    Ok(_) if !self.refresh_required => Finish::Accepted,
                    Ok(_) => Finish::RefreshRequired,
                    Err(_) => {
                        self.refresh_required = true;
                        Finish::RefreshRequired
                    }
                }
            }
        }
    }

    /// Remove optimistic and displayed state and make all old callbacks inert.
    /// No automatic replay, restart persistence or network behavior.
    pub fn close(&mut self) {
        self.pending = None;
        self.allowed.clear();
        self.confirmed.selected.clear();
        self.refresh_required = false;
        self.closed = true;
    }
}
