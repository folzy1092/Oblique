// SPDX-License-Identifier: GPL-3.0-or-later
//! Save the original server interval and a precise wall deadline for restart.
//! While connected, only the monotonic clock controls when an RPC can run.
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::time::{Duration, Instant, SystemTime};

use grammers_session::types::PeerId as Id;
use serde::{Deserialize, Serialize};

use crate::{Failure, PeerId, VaultError};

const MAX_METHODS: usize = 256;
const MAX_DESTINATIONS: usize = 40_000;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Deadline {
    unix: Duration,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seconds: Option<NonZeroU32>,
    #[serde(skip)]
    live: Option<Instant>,
}

fn wall() -> Result<Duration, Failure> {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|_| Failure::Protocol)
}

impl Deadline {
    fn new(seconds: u32) -> Result<Self, Failure> {
        let seconds = NonZeroU32::new(seconds).unwrap_or(NonZeroU32::MIN);
        let interval = Duration::from_secs(u64::from(seconds.get()));
        Ok(Self {
            unix: wall()?.checked_add(interval).ok_or(Failure::Protocol)?,
            seconds: Some(seconds),
            live: Some(
                Instant::now()
                    .checked_add(interval)
                    .ok_or(Failure::Protocol)?,
            ),
        })
    }

    fn restore(&mut self, epoch: Duration, now: Instant) -> Result<bool, Failure> {
        let mut left = self.unix.saturating_sub(epoch);
        if let Some(seconds) = self.seconds {
            left = left.min(Duration::from_secs(u64::from(seconds.get())));
        }
        // CR-T11 / r12: an old absolute deadline alone cannot distinguish
        // a clock correction from a genuine long wait. Preserve it in full.
        self.live = Some(now.checked_add(left).ok_or(VaultError::Corrupt)?);
        // Rebase once. A second attempt to open the worker must not restart
        // the entire wait if the original wall clock was ahead by a year.
        if self.unix.saturating_sub(epoch) > left {
            self.unix = epoch.checked_add(left).ok_or(VaultError::Corrupt)?;
            return Ok(true);
        }
        Ok(false)
    }

    fn active(&self, now: Instant) -> bool {
        self.live.is_some_and(|at| at > now)
    }
}

fn check_until(deadline: Option<Instant>, now: Instant) -> Result<(), Failure> {
    if let Some(at) = deadline
        && at > now
    {
        let left = at.duration_since(now);
        let seconds = left.as_secs() + u64::from(left.subsec_nanos() != 0);
        return Err(Failure::FloodWait(seconds.try_into().unwrap_or(u32::MAX)));
    }
    Ok(())
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Limits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<Deadline>,
    methods: BTreeMap<u32, Deadline>,
    destinations: BTreeMap<i64, Deadline>,
}

impl Limits {
    pub(super) fn empty(&self) -> bool {
        self.account.is_none() && self.methods.is_empty() && self.destinations.is_empty()
    }

    pub(super) fn restore(&mut self, retry_until: u64) -> Result<bool, Failure> {
        if retry_until != 0 {
            if self.account.is_some() {
                return Err(VaultError::Corrupt.into());
            }
            self.account = Some(Deadline {
                unix: Duration::from_secs(retry_until),
                seconds: None,
                live: None,
            });
        }
        if self.empty() {
            return Ok(false);
        }
        if self.methods.len() > MAX_METHODS
            || self.destinations.len() > MAX_DESTINATIONS
            || self
                .destinations
                .keys()
                .any(|id| Id::from_bot_api_dialog_id(*id).is_none())
        {
            return Err(VaultError::Corrupt.into());
        }
        let epoch = wall()?;
        let now = Instant::now();
        let mut adjusted = false;
        for entry in self
            .account
            .iter_mut()
            .chain(self.methods.values_mut())
            .chain(self.destinations.values_mut())
        {
            adjusted |= entry.restore(epoch, now)?;
        }
        self.prune(now);
        Ok(adjusted)
    }

    fn prune(&mut self, now: Instant) {
        if self.account.as_ref().is_some_and(|d| !d.active(now)) {
            self.account = None;
        }
        self.methods.retain(|_, entry| entry.active(now));
        self.destinations.retain(|_, entry| entry.active(now));
    }

    pub(super) fn defer_account(&mut self, seconds: u32) -> Result<(), Failure> {
        let deadline = Deadline::new(seconds)?;
        if self
            .account
            .as_ref()
            .is_none_or(|old| old.live < deadline.live)
        {
            self.account = Some(deadline);
        }
        Ok(())
    }

    fn reserve<K: Ord>(
        map: &mut BTreeMap<K, Deadline>,
        key: K,
        capacity: usize,
        deadline: Deadline,
    ) -> bool {
        if let Some(old) = map.get_mut(&key) {
            if old.live < deadline.live {
                *old = deadline;
            }
        } else if map.len() < capacity {
            map.insert(key, deadline);
        } else {
            return false;
        }
        true
    }

    pub(super) fn defer(
        &mut self,
        method: u32,
        destination: Option<PeerId>,
        seconds: u32,
    ) -> Result<(), Failure> {
        self.prune(Instant::now());
        // Never evict an active restriction or write a journal the next
        // process cannot reopen. At capacity, cover the new wait globally.
        let deadline = Deadline::new(seconds)?;
        let stored = if let Some(peer) = destination {
            if Id::from_bot_api_dialog_id(peer.0).is_none() {
                return Err(VaultError::Corrupt.into());
            }
            Self::reserve(&mut self.destinations, peer.0, MAX_DESTINATIONS, deadline)
        } else {
            Self::reserve(&mut self.methods, method, MAX_METHODS, deadline)
        };
        if !stored {
            self.defer_account(seconds)?;
        }
        Ok(())
    }

    pub(super) fn check_account(&self) -> Result<(), Failure> {
        check_until(self.account.as_ref().and_then(|d| d.live), Instant::now())
    }

    pub(crate) fn ready_at(&self, method: u32) -> Option<Instant> {
        self.methods
            .get(&method)
            .and_then(|d| d.live)
            .max(self.account.as_ref().and_then(|d| d.live))
    }

    pub(crate) fn check(&self, method: u32, destination: Option<PeerId>) -> Result<(), Failure> {
        let slow = destination.and_then(|peer| self.destinations.get(&peer.0)?.live);
        check_until(self.ready_at(method).max(slow), Instant::now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_subsecond_deadline_uses_monotonic_time_after_open() {
        let start = Instant::now();
        let mut d = Deadline {
            unix: Duration::from_millis(101_125),
            seconds: NonZeroU32::new(60),
            live: None,
        };
        assert!(!d.restore(Duration::from_millis(100_750), start).unwrap());
        assert_eq!(d.live, Some(start + Duration::from_millis(375)));
        d.unix = Duration::ZERO;
        assert_eq!(
            check_until(d.live, start + Duration::from_millis(374)),
            Err(Failure::FloodWait(1))
        );
        assert_eq!(
            check_until(d.live, start + Duration::from_millis(375)),
            Ok(())
        );
    }

    #[test]
    fn shorter_repeated_waits_never_replace_later_live_deadlines() {
        let mut limits = Limits::default();
        for seconds in [100, 1] {
            limits.defer_account(seconds).unwrap();
            limits.defer(7, None, seconds + 100).unwrap();
            limits.defer(8, Some(PeerId(6)), seconds + 200).unwrap();
        }
        assert_eq!(limits.check_account(), Err(Failure::FloodWait(100)));
        assert_eq!(limits.check(7, None), Err(Failure::FloodWait(200)));
        assert_eq!(
            limits.check(7, Some(PeerId(6))),
            Err(Failure::FloodWait(300))
        );
    }

    #[test]
    fn method_capacity_falls_back_to_global_without_evicting_any_wait() {
        let mut limits = Limits::default();
        for method in 1..=MAX_METHODS as u32 {
            limits.defer(method, None, 120).unwrap();
        }
        limits.defer(1, None, 180).unwrap();
        assert_eq!(limits.check_account(), Ok(()));
        limits.defer(999, None, 55).unwrap();
        assert_eq!(limits.methods.len(), MAX_METHODS);
        assert_eq!(limits.check_account(), Err(Failure::FloodWait(55)));
        assert_eq!(limits.check(1, None), Err(Failure::FloodWait(180)));
        let mut restored: Limits =
            serde_json::from_slice(&serde_json::to_vec(&limits).unwrap()).unwrap();
        assert!(!restored.restore(0).unwrap());
        assert_eq!(restored.check(2, None), Err(Failure::FloodWait(120)));
        assert_eq!(restored.check(999, None), Err(Failure::FloodWait(55)));
    }
}
