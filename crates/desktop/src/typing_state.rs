//! Incoming typing indicators for the active account/session/chat (OB-TYPING-01).
//!
//! This model neither sends nor suppresses outgoing typing actions. The caller
//! supplies a local monotonic millisecond clock and an ordered ingress sequence
//! for each activation. The adapter MUST serialize model application in that
//! ingress order, including events for different actors. Assigning a sequence
//! and then dispatching independently is not enough: a delayed cancellation
//! behind a newer event for another actor is rejected until the old indicator
//! expires (bounded TTL). Use a single ordered ingress queue, not per-actor
//! asynchronous apply calls. Genuine refreshes get a new sequence; retries keep
//! the original. This model is not yet attached to a production adapter.
use std::collections::BTreeMap;

pub const MAX_ACTORS: usize = 64;
pub const DEFAULT_TTL_MS: u64 = 6_000;
pub const MAX_TTL_MS: u64 = 15_000;

/// The activation generation is globally increasing within this model, including
/// a return to the same chat and account. Identifiers are opaque to this layer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Scope {
    pub account: u64,
    pub session: u64,
    pub chat: i64,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Typing,
    Cancel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Update {
    pub scope: Scope,
    pub actor: i64,
    /// A strictly increasing ingress revision across actors in this activation.
    pub sequence: u64,
    pub action: Action,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Started,
    Refreshed,
    Cancelled,
    Absent,
    StaleScope,
    StaleSequence,
    AtCapacity,
    Expired,
}

#[derive(Debug)]
pub struct TypingState {
    scope: Option<Scope>,
    newest_generation: Option<u64>,
    newest_sequence: Option<u64>,
    now_ms: u64,
    ttl_ms: u64,
    capacity: usize,
    // Only the active chat is retained; no hidden per-account history or
    // unbounded actor tombstones. The scope-wide sequence fences expired actors.
    expires: BTreeMap<i64, u64>,
}

impl Default for TypingState {
    fn default() -> Self {
        Self::new(MAX_ACTORS, DEFAULT_TTL_MS)
    }
}

impl TypingState {
    /// The caller can choose a smaller budget and TTL for synthetic tests or a
    /// specific UI. Hard bounds prevent a configuration from disabling limits.
    pub fn new(capacity: usize, ttl_ms: u64) -> Self {
        Self {
            scope: None,
            newest_generation: None,
            newest_sequence: None,
            now_ms: 0,
            ttl_ms: ttl_ms.clamp(1, MAX_TTL_MS),
            capacity: capacity.min(MAX_ACTORS),
            expires: BTreeMap::new(),
        }
    }

    /// Activate a freshly numbered chat/session. Repeating the exact current
    /// scope is idempotent; an old generation (including an ABA return) is denied.
    pub fn activate(&mut self, scope: Scope) -> bool {
        if self.scope == Some(scope) {
            return true;
        }
        if self
            .newest_generation
            .is_some_and(|generation| scope.generation <= generation)
        {
            return false;
        }
        self.newest_generation = Some(scope.generation);
        self.scope = Some(scope);
        self.newest_sequence = None;
        self.expires.clear();
        true
    }

    /// Remove an active view without forgetting its generation fence. A stale
    /// asynchronous close cannot clear a newer chat's indicators.
    pub fn deactivate(&mut self, scope: Scope) -> bool {
        if self.scope != Some(scope) {
            return false;
        }
        self.scope = None;
        self.newest_sequence = None;
        self.expires.clear();
        true
    }

    /// Advance the local clock; a backwards sample does not rejuvenate actors.
    /// Expiration is inclusive at the deadline, including u64::MAX saturation.
    pub fn advance(&mut self, now_ms: u64) {
        self.now_ms = self.now_ms.max(now_ms);
        self.expires.retain(|_, expiry| *expiry > self.now_ms);
    }

    /// Call serially in scope-wide ingress sequence order, even across actors.
    /// A delayed event with an older sequence is rejected regardless of actor;
    /// this prevents replay after expiration without unbounded tombstones.
    /// `observed_at_ms` is the event's ingress time; `now_ms` is delivery
    /// time on the same local monotonic clock. Future ingress timestamps are
    /// clamped to delivery time, not allowed to grant additional lifetime.
    pub fn apply(&mut self, update: Update, observed_at_ms: u64, now_ms: u64) -> Outcome {
        if self.scope != Some(update.scope) {
            return Outcome::StaleScope;
        }
        self.advance(now_ms);
        if self
            .newest_sequence
            .is_some_and(|sequence| update.sequence <= sequence)
        {
            return Outcome::StaleSequence;
        }
        // Even a dropped update or cancellation of a missing actor advances the
        // fence, so replay after eviction/expiry cannot recreate a stale actor.
        self.newest_sequence = Some(update.sequence);
        match update.action {
            Action::Cancel => {
                if self.expires.remove(&update.actor).is_some() {
                    Outcome::Cancelled
                } else {
                    Outcome::Absent
                }
            }
            Action::Typing => {
                // The provided time is the ingress observation, not the later
                // delivery time. An asynchronous late update must not extend TTL.
                let expiry = observed_at_ms.min(now_ms).saturating_add(self.ttl_ms);
                if expiry <= self.now_ms {
                    return Outcome::Expired;
                }
                if let Some(old) = self.expires.get_mut(&update.actor) {
                    // A newer revision with an older timestamp must not shorten a
                    // genuine visible refresh; neither may extend it by skew.
                    *old = (*old).max(expiry);
                    return Outcome::Refreshed;
                }
                if self.expires.len() >= self.capacity {
                    return Outcome::AtCapacity;
                }
                self.expires.insert(update.actor, expiry);
                Outcome::Started
            }
        }
    }

    /// Actor IDs in deterministic order for rendering; an unrelated view can
    /// never obtain records by asking with a non-current scope.
    pub fn actors(&mut self, scope: Scope, now_ms: u64) -> Vec<i64> {
        if self.scope != Some(scope) {
            return Vec::new();
        }
        self.advance(now_ms);
        self.expires.keys().copied().collect()
    }

    /// The UI can schedule one wake at the earliest deadline, not poll or sleep
    /// in this model. Non-current scopes receive no timers.
    pub fn next_deadline(&mut self, scope: Scope, now_ms: u64) -> Option<u64> {
        if self.scope != Some(scope) {
            return None;
        }
        self.advance(now_ms);
        self.expires.values().copied().min()
    }
}
