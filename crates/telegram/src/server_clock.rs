// SPDX-License-Identifier: GPL-3.0-or-later
//! Telegram's time, shared by the worker with the window. Deadlines from the
//! server are dates of its own clock, which this computer's need not match.
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant, SystemTime};

const UNKNOWN: i64 = i64::MIN;

/// It runs on by itself, so changing the time of the computer changes nothing.
/// Some systems stop it while they sleep. The next connection corrects that,
/// and `after_sleep` does not wait for it.
#[derive(Clone)]
pub struct ServerClock(Arc<Inner>);

struct Inner {
    base: Instant,
    /// Milliseconds since 1970 at `base`.
    start: AtomicI64,
    /// How far the computer's own time was behind Telegram's one, in
    /// milliseconds, when it was last set.
    ahead: AtomicI64,
}

/// The computer's own time since 1970 in milliseconds.
fn own() -> Option<i64> {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    i64::try_from(now.ok()?.as_millis()).ok()
}

impl Default for ServerClock {
    fn default() -> Self {
        Self(Arc::new(Inner {
            base: Instant::now(),
            start: AtomicI64::new(UNKNOWN),
            ahead: AtomicI64::new(UNKNOWN),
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
        let now = i64::from(date) * 1000;
        let now = now.saturating_add(between(Instant::now(), at));
        let ahead = own().map_or(UNKNOWN, |own| now.saturating_sub(own));
        self.0.ahead.store(ahead, Ordering::Relaxed);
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

    /// `now`, or later if the computer's own time says so, which goes on while
    /// it sleeps. Only for what has to end in time: whoever moves that time
    /// forward by hand moves this one as well.
    pub fn after_sleep(&self) -> Option<Duration> {
        let now = self.now()?;
        let ahead = self.0.ahead.load(Ordering::Relaxed);
        let own = own().filter(|_| ahead != UNKNOWN);
        let own = own.and_then(|own| u64::try_from(own.checked_add(ahead)?).ok());
        Some(own.map_or(now, |own| now.max(Duration::from_millis(own))))
    }

    /// The computer has slept, or its own time was moved if this is negative.
    #[cfg(any(test, feature = "lab"))]
    pub fn sleep(&self, seconds: i32) {
        let passed = i64::from(seconds) * 1000;
        self.0.ahead.fetch_add(passed, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_has_to_end_in_time_counts_the_sleep_of_the_computer() {
        let clock = ServerClock::default();
        assert_eq!(clock.after_sleep(), None);
        let seconds = |time: Option<Duration>| time.unwrap().as_secs() as i32;
        clock.set(1_900_000_000, Instant::now());
        assert!((0..5).contains(&(seconds(clock.after_sleep()) - 1_900_000_000)));
        clock.sleep(3600);
        assert!((0..5).contains(&(seconds(clock.now()) - 1_900_000_000)));
        assert!((0..5).contains(&(seconds(clock.after_sleep()) - 1_900_003_600)));
        // The time of the computer was set back. The other clock goes on.
        clock.sleep(-7200);
        assert_eq!(seconds(clock.after_sleep()), seconds(clock.now()));
        // The next connection corrects both, and nothing is counted twice.
        clock.set(1_900_003_600, Instant::now());
        assert!((0..5).contains(&(seconds(clock.after_sleep()) - 1_900_003_600)));
    }
}
