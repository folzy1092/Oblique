// SPDX-License-Identifier: GPL-3.0-or-later
//! Live private-chat hints only. Never fetch a peer to resolve a typing update.
use crate::{Event, Failure, PeerId, session::AccountSession};
use grammers_client::tl::{enums as e, enums::SendMessageAction, types::UpdateUserTyping};
use grammers_session::{
    Session,
    types::{PeerId as Id, PeerInfo},
    updates::UpdatesLike,
};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::mpsc::{Sender, error::TrySendError};

// The desktop model expires an indicator six seconds after observation.
// Updates carry whole Unix seconds, so start at the beginning of that
// second. This can suppress activity in the same second a chat was opened.
const TTL: Duration = Duration::from_secs(6);
const CLOCK_SKEW: Duration = Duration::from_secs(1);
const SLOTS: usize = (TTL.as_secs() + CLOCK_SKEW.as_secs() + 1) as usize;

enum Exclusion {
    Deleted,
    NeedsFullUser(i32),
}

#[derive(Default)]
pub(crate) struct Ingress {
    // All batches in the same second get the same instant, even if a clock
    // adjustment or a replay follows a cancellation in that second.
    stamps: [Option<(i32, Instant)>; SLOTS],
    // PeerInfo loses deleted/restricted flags, and an older access hash can
    // survive an incomplete record. Remember exclusions for short updates.
    denied: HashMap<i64, Exclusion>,
    saturated: bool,
}

impl Ingress {
    pub(crate) fn observed(
        &mut self,
        packet: &UpdatesLike,
        now: Instant,
        wall: SystemTime,
    ) -> Option<(i32, Instant)> {
        let date = match packet {
            UpdatesLike::Updates(e::Updates::UpdateShort(u)) => u.date,
            UpdatesLike::Updates(e::Updates::Updates(u)) => u.date,
            UpdatesLike::Updates(e::Updates::Combined(u)) => u.date,
            _ => return None,
        };
        if date <= 0 {
            return None;
        }
        let sent = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(date as u64))?;
        let age = match wall.duration_since(sent) {
            Ok(age) if age < TTL => age,
            Err(ahead) if ahead.duration() <= CLOCK_SKEW => Duration::ZERO,
            _ => return None,
        };
        let slot = &mut self.stamps[date as usize % SLOTS];
        if let Some((previous, at)) = *slot {
            if previous > date {
                return None;
            }
            if previous == date {
                return (now.checked_duration_since(at)? < TTL).then_some((date, at));
            }
        }
        let at = now.checked_sub(age)?;
        *slot = Some((date, at));
        *slot
    }

    pub(crate) fn inspect(&mut self, users: &[e::User], live_date: Option<i32>) {
        if self.saturated || users.is_empty() {
            return;
        }
        // Compare Telegram seconds directly, independently of local clock
        // samples. An undated recovery can deny but cannot restore a hint.
        let cutoff = live_date.unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .ok()
                .and_then(|d| i32::try_from(d.as_secs()).ok())
                .unwrap_or(i32::MAX)
        });
        let mut seen = HashSet::with_capacity(users.len());
        for user in users {
            let id = user.id();
            let previous = match self.denied.get(&id) {
                Some(Exclusion::Deleted) => continue,
                Some(Exclusion::NeedsFullUser(date)) => *date,
                None => 0,
            };
            let unique = seen.insert(id);
            match user {
                e::User::User(u) if u.deleted => {
                    self.denied.insert(id, Exclusion::Deleted);
                }
                e::User::User(u)
                    if unique
                        && !u.bot
                        && !u.restricted
                        && u.restriction_reason.is_none()
                        && (u.min || u.access_hash.is_some()) =>
                {
                    // A partial participant in another chat cannot contradict
                    // a known identity or lift a previous exclusion. Session
                    // lookup still requires a full user with a usable hash.
                    if !u.min && live_date.is_some_and(|date| date > previous) {
                        self.denied.remove(&id);
                    }
                }
                _ => {
                    self.denied
                        .insert(id, Exclusion::NeedsFullUser(previous.max(cutoff)));
                }
            }
            // Match the session's 40,000-peer bound. Fail closed for
            // hints alone, never evict a denial to admit another user.
            if self.denied.len() > 40_000 {
                self.saturated = true;
                self.denied.clear();
                return;
            }
        }
    }

    pub(crate) fn allows(&self, user: i64) -> bool {
        !self.saturated && !self.denied.contains_key(&user)
    }
}

/// True only if a hint was actually queued and the UI should be woken.
pub(crate) async fn enqueue(
    events: &Sender<Event>,
    session: &AccountSession,
    owner: i64,
    update: UpdateUserTyping,
    observed: Instant,
) -> Result<bool, Failure> {
    let active = match update.action {
        SendMessageAction::SendMessageTypingAction => true,
        SendMessageAction::SendMessageCancelAction => false,
        _ => return Ok(false),
    };
    if update.top_msg_id.is_some() || update.user_id == owner {
        return Ok(false);
    }
    let Some(id) = Id::user(update.user_id) else {
        return Ok(false);
    };

    // The single ordered output queue has 64 slots. Suppress refreshes
    // after 8 queued events, allow cancellation up to 16, and leave at
    // least 48 for messages, command results and session transitions.
    let capacity = events.max_capacity();
    let budget = if active { capacity / 8 } else { capacity / 4 };
    if capacity - events.capacity() >= budget {
        return Ok(false);
    }
    if !matches!(
        session.peer(id).await?,
        Some(PeerInfo::User {
            id,
            bot: Some(false),
            is_self: Some(false),
            auth: Some(_),
        }) if id == update.user_id
    ) {
        return Ok(false);
    }
    match events.try_send(Event::Typing {
        peer: PeerId(update.user_id),
        active,
        observed,
    }) {
        Ok(()) => Ok(true),
        Err(TrySendError::Full(_)) => Ok(false),
        Err(TrySendError::Closed(_)) => Err(Failure::Stopped),
    }
}
