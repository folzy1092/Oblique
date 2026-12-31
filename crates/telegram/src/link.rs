// SPDX-License-Identifier: GPL-3.0-or-later
//! What the worker does about a lost connection, and what it never repeats.
use std::time::{Duration, Instant};

use crate::{Failure, VaultError};

/// The state of the worker while the account is offline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Link {
    /// Nothing happens until the person connects.
    #[default]
    Idle,
    /// The same, and another attempt would fail in the same way.
    Refused,
    /// An attempt is under way or has succeeded.
    Working,
    /// The next attempt starts at `at`. A failure which a new connection
    /// need not cure leaves only so many of them, counting this one. Nobody
    /// can shorten a wait which Telegram has demanded.
    Waiting {
        at: Instant,
        left: Option<u32>,
        demanded: bool,
    },
}

impl Link {
    pub(crate) fn offline(
        next: Option<Instant>,
        demanded: Option<Instant>,
        left: Option<u32>,
        refused: bool,
    ) -> Self {
        match next {
            Some(at) => Self::Waiting {
                at,
                left,
                demanded: demanded == next,
            },
            None if refused => Self::Refused,
            None => Self::Idle,
        }
    }
}

/// Whether a new connection may cure a failure which is not of the network.
/// The same answer or the same full disk can just as well be met again.
pub(crate) fn repairable(failure: Failure) -> bool {
    matches!(
        failure,
        Failure::Protocol | Failure::Vault(VaultError::Unavailable)
    )
}

const PAUSES: [u64; 4] = [5, 20, 60, 180];
/// A connection which held for so long has outlived the failure before it.
const PROVEN: Duration = Duration::from_secs(600);
/// A shorter one is still a part of the same bad time, and the next pause is
/// longer. The break of a longer one is followed at once.
pub(crate) const HELD: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 60 });

/// The attempts after such a failure. Reaching Telegram again proves nothing,
/// because the update which broke the last connection may come first.
#[derive(Default)]
pub(crate) struct Repairs {
    used: usize,
    online: Option<Instant>,
}

impl Repairs {
    pub(crate) fn online(&mut self, now: Instant) {
        self.online = Some(now);
    }

    /// The connection is over, whatever the reason. Returns how long it held.
    pub(crate) fn offline(&mut self, now: Instant) -> Duration {
        let since = self.online.take().unwrap_or(now);
        let held = now.saturating_duration_since(since);
        if held >= PROVEN {
            self.used = 0;
        }
        held
    }

    /// The pause before the next attempt and how many are left with it.
    pub(crate) fn next(&mut self) -> Option<(Duration, u32)> {
        let pause = Duration::from_secs(*PAUSES.get(self.used)?);
        let left = u32::try_from(PAUSES.len() - self.used).ok()?;
        self.used += 1;
        Some((pause, left))
    }
}

/// No number of attempts changes these answers.
pub(crate) fn hopeless(failure: Failure) -> bool {
    matches!(
        failure,
        Failure::Revoked
            | Failure::ConflictingSession
            | Failure::Identity
            | Failure::Credentials
            | Failure::Vault(VaultError::Corrupt | VaultError::Locked)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repairs_are_few_and_only_a_lasting_connection_brings_them_back() {
        let start = Instant::now();
        let mut repairs = Repairs::default();
        let mut now = start;
        for (pause, left) in [(5, 4), (20, 3), (60, 2), (180, 1)] {
            assert_eq!(repairs.next(), Some((Duration::from_secs(pause), left)));
            // Each of them reached Telegram and was broken soon afterwards.
            repairs.online(now);
            now += PROVEN - Duration::from_secs(1);
            repairs.offline(now);
        }
        assert_eq!(repairs.next(), None);
        // Time without a connection proves nothing either.
        repairs.offline(now + PROVEN * 9);
        assert_eq!(repairs.next(), None);
        repairs.online(now);
        repairs.offline(now + PROVEN);
        assert_eq!(repairs.next(), Some((Duration::from_secs(5), 4)));
    }
}
