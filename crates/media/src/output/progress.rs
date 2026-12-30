// SPDX-License-Identifier: GPL-3.0-or-later
//! Worker-side playback checks. Only queued PCM can stall the device.

use crate::Failure;
use std::time::{Duration, Instant};

const STALL: Duration = Duration::from_secs(2);

pub(super) struct Progress {
    rate: u32,
    channels: u16,
    consumed: u64,
    since: Option<Instant>,
}

impl Progress {
    pub(super) fn new(rate: u32, channels: u16) -> Self {
        Self {
            rate,
            channels,
            consumed: 0,
            since: None,
        }
    }

    // Call only on an empty ring before feeding another block. The device
    // clock is cumulative across decoder pauses.
    pub(super) fn idle(&mut self) {
        self.since = None;
    }

    pub(super) fn check_device(
        &self,
        rate: u32,
        channels: u16,
        abandoned: bool,
    ) -> Result<(), Failure> {
        if abandoned || rate != self.rate || channels != self.channels {
            return Err(Failure::Device);
        }
        Ok(())
    }

    pub(super) fn poll(
        &mut self,
        now: Instant,
        consumed: u64,
        rate: u32,
        channels: u16,
        abandoned: bool,
    ) -> Result<bool, Failure> {
        self.check_device(rate, channels, abandoned)?;
        if consumed < self.consumed {
            return Err(Failure::Device);
        }
        if consumed > self.consumed {
            self.consumed = consumed;
            self.since = Some(now);
            return Ok(true);
        }
        let since = *self.since.get_or_insert(now);
        if now.saturating_duration_since(since) >= STALL {
            return Err(Failure::Device);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polling_without_pcm_never_postpones_the_first_deadline() {
        let mut p = Progress::new(48_000, 2);
        let first = Instant::now() + Duration::from_secs(30);
        for ms in [0, 500, 1500, 1999] {
            let now = first + Duration::from_millis(ms);
            assert_eq!(p.poll(now, 0, 48_000, 2, false), Ok(false));
        }
        let stalled = p.poll(first + STALL, 0, 48_000, 2, false);
        assert_eq!(stalled, Err(Failure::Device));
    }

    #[test]
    fn pcm_progress_restarts_the_wait_and_a_decoder_pause_preserves_the_counter() {
        let mut p = Progress::new(44_100, 1);
        let first = Instant::now();
        let at = |ms| first + Duration::from_millis(ms);
        assert_eq!(p.poll(first, 0, 44_100, 1, false), Ok(false));
        assert_eq!(p.poll(at(1900), 8, 44_100, 1, false), Ok(true));
        assert_eq!(p.poll(at(3800), 8, 44_100, 1, false), Ok(false));
        p.idle();
        assert_eq!(p.poll(at(9000), 8, 44_100, 1, false), Ok(false));
        assert_eq!(p.poll(at(10999), 9, 44_100, 1, false), Ok(true));
        let stalled = p.poll(at(12999), 9, 44_100, 1, false);
        assert_eq!(stalled, Err(Failure::Device));
    }

    #[test]
    fn a_drained_ring_still_needs_a_live_device_in_the_same_format() {
        let p = Progress::new(48_000, 2);
        assert_eq!(p.check_device(48_000, 2, false), Ok(()));
        let changes = [(48_000, 2, true), (48_000, 1, false), (44_100, 2, false)];
        for (rate, channels, lost) in changes {
            assert_eq!(p.check_device(rate, channels, lost), Err(Failure::Device));
        }
    }

    #[test]
    fn changed_format_lost_consumer_and_rewound_counter_stop_playback() {
        let now = Instant::now();
        for (rate, channels, count, abandoned) in [
            (44_100, 2, 9, false),
            (48_000, 1, 9, false),
            (48_000, 2, 9, true),
            (48_000, 2, 7, false),
        ] {
            let mut p = Progress::new(48_000, 2);
            assert_eq!(p.poll(now, 8, 48_000, 2, false), Ok(true));
            let result = p.poll(now, count, rate, channels, abandoned);
            assert_eq!(result, Err(Failure::Device));
        }
    }
}
