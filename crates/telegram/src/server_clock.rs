// SPDX-License-Identifier: GPL-3.0-or-later
//! Telegram's time, shared by the worker with the window. Deadlines from the
//! server are dates of its own clock, which this computer's need not match.
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

const UNKNOWN: i64 = i64::MIN;

/// It runs on by itself, so changing the time of the computer changes nothing.
/// Some systems stop it while they sleep. The next connection corrects that.
#[derive(Clone)]
pub struct ServerClock(Arc<Inner>);

struct Inner {
    base: Instant,
    /// Milliseconds since 1970 at `base`.
    start: AtomicI64,
}

impl Default for ServerClock {
    fn default() -> Self {
        Self(Arc::new(Inner {
            base: Instant::now(),
            start: AtomicI64::new(UNKNOWN),
        }))
    }
}

impl ServerClock {
    /// Only for a date which the server has just called its current one.
    pub fn set(&self, date: i32, at: Instant) {
        let between = |later: Instant, earlier| {
            let passed = later.saturating_duration_since(earlier).as_millis();
            i64::try_from(passed).unwrap_or(i64::MAX)
        };
        let base = self.0.base;
        let start = (i64::from(date) * 1000)
            .saturating_add(between(base, at))
            .saturating_sub(between(at, base));
        self.0.start.store(start, Ordering::Relaxed);
    }

    /// The time since 1970, once the server has named it.
    pub fn now(&self) -> Option<Duration> {
        let start = self.0.start.load(Ordering::Relaxed);
        if start == UNKNOWN {
            return None;
        }
        let passed = i64::try_from(self.0.base.elapsed().as_millis()).ok()?;
        let now = u64::try_from(start.checked_add(passed)?).ok()?;
        Some(Duration::from_millis(now))
    }
}
