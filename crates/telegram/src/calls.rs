//! Observe only the lifetime of an incoming request. No RPCs, signaling
//! payloads, device access, call history or media belong in this adapter.
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use grammers_client::tl::enums as e;
use grammers_session::types::PeerId;
use grammers_session::updates::UpdateAndPeers;

use crate::Event;

// This is a local display limit, not a claim about Telegram's ring timeout.
const DISPLAY: Duration = Duration::from_secs(30);
const MAX_RECENT: usize = 64;

/// An anonymous, transient hint for the active Chats view. No call identifiers,
/// user identifiers, protocol objects or authorization material cross into UI.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct IncomingCall {
    pub video: bool,
    pub expires: SystemTime,
    pub deadline: Instant,
}

impl IncomingCall {
    /// The wall clock covers suspend. The monotonic clock prevents a clock
    /// correction or a stalled UI queue from granting a fresh display interval.
    pub fn remaining(&self) -> Duration {
        self.expires
            .duration_since(SystemTime::now())
            .unwrap_or_default()
            .min(self.deadline.saturating_duration_since(Instant::now()))
    }

    fn request(video: bool, date: i32) -> Option<Self> {
        let start = UNIX_EPOCH.checked_add(Duration::from_secs(date.try_into().ok()?))?;
        let now = SystemTime::now();
        let age = now.duration_since(start).ok()?;
        if age >= DISPLAY {
            return None;
        }
        Some(Self {
            video,
            expires: start.checked_add(DISPLAY)?,
            deadline: Instant::now().checked_add(DISPLAY - age)?,
        })
    }
}

/// Per authorized connection only. Keep a bounded list of observed IDs to
/// suppress duplicate and out-of-order requests during the display interval.
#[derive(Default)]
pub(crate) struct Monitor {
    active: Option<(i64, IncomingCall)>,
    recent: Vec<i64>,
    forget_after: Option<Instant>,
}

impl Monitor {
    pub(crate) fn changes(&mut self, batch: &mut UpdateAndPeers, owner: i64) -> Option<Event> {
        let before = self.active;
        // Drop the raw objects before a UI queue can block the worker.
        batch.0.retain(|(update, _)| {
            if let e::Update::PhoneCall(update) = update {
                self.observe(&update.phone_call, owner);
                false
            } else {
                true
            }
        });
        // A request already closed in this batch must not briefly flash.
        (self.active != before).then(|| Event::IncomingCall(self.active.map(|(_, hint)| hint)))
    }

    fn observe(&mut self, call: &e::PhoneCall, owner: i64) {
        let id = call.id();
        let incoming = |from, to| from != owner && to == owner && PeerId::user(from).is_some();
        let request = match call {
            e::PhoneCall::Requested(c) if incoming(c.admin_id, c.participant_id) => Some(c),
            e::PhoneCall::Accepted(c) if incoming(c.admin_id, c.participant_id) => None,
            e::PhoneCall::Call(c) if incoming(c.admin_id, c.participant_id) => None,
            e::PhoneCall::Empty(_) | e::PhoneCall::Discarded(_) => None,
            // Waiting alone and updates for another participant cannot
            // establish or dismiss this owner's incoming request.
            e::PhoneCall::Waiting(_)
            | e::PhoneCall::Requested(_)
            | e::PhoneCall::Accepted(_)
            | e::PhoneCall::Call(_) => return,
        };
        if id == 0 {
            return;
        }
        let now = Instant::now();
        if self.forget_after.is_some_and(|until| until <= now) {
            self.recent.clear();
        }
        self.forget_after = Some(now + DISPLAY);
        if self.active.is_some_and(|(active, hint)| {
            hint.remaining().is_zero() || (request.is_none() && active == id)
        }) {
            self.active = None;
        }
        // If saturated, suppress new hints until a quiet interval. Never
        // evict a recent terminal ID to make room for an apparent replay.
        if self.recent.len() == MAX_RECENT || self.recent.contains(&id) {
            return;
        }
        self.recent.push(id);
        if self.active.is_none()
            && let Some(c) = request
            && let Some(hint) = IncomingCall::request(c.video, c.date)
        {
            self.active = Some((id, hint));
        }
    }
}
