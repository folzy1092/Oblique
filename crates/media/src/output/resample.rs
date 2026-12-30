// SPDX-License-Identifier: GPL-3.0-or-later
//! Worker-side conversion. The integer phase spans codec packets and counts
//! exactly ceil(input_frames * target / source) output frames, even at EOF.

use super::{Failure, Frame};
use std::{collections::VecDeque, f64::consts::PI};

pub(super) struct Resampler {
    last: Option<Frame>,
    phase: u32,
    source: u32,
    target: u32,
    filter: Option<LowPass>,
}

impl Resampler {
    pub(super) fn new(source: u32, target: u32) -> Self {
        Self {
            last: None,
            phase: 0,
            source,
            target,
            filter: (source > target).then(|| LowPass::new(source, target)),
        }
    }

    pub(super) fn feed(
        &mut self,
        next: Frame,
        mut emit: impl FnMut(Frame) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        if self.source == self.target {
            return emit(next);
        }
        let prev = self.last.replace(next);
        if let Some(filter) = &mut self.filter {
            if !filter.push(next) {
                return Ok(());
            }
            // Downsampling yields at most one frame per source interval.
            if self.phase < self.target {
                emit(filter.sample(f64::from(self.phase) / f64::from(self.target)))?;
                self.phase += self.source;
            }
        } else if let Some(prev) = prev {
            while self.phase < self.target {
                let t = self.phase as f32 / self.target as f32;
                emit([
                    prev[0] + t * (next[0] - prev[0]),
                    prev[1] + t * (next[1] - prev[1]),
                ])?;
                self.phase += self.source;
            }
        } else {
            return Ok(());
        }
        self.phase -= self.target;
        Ok(())
    }

    pub(super) fn finish(
        mut self,
        mut emit: impl FnMut(Frame) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        // Supply exactly the missing lookahead, including very short tracks.
        if let Some(last) = self.last {
            let tail = self.filter.as_ref().map_or(1, |f| f.radius);
            for _ in 0..tail {
                self.feed(last, &mut emit)?;
            }
        }
        Ok(())
    }
}

// Hann-windowed sinc. Leave a transition band below the device Nyquist
// frequency. Interpolate adjacent fractional delays, sharing taps across
// channels. At 192 kHz -> 8 kHz the table holds 33 * 768 doubles (198 KiB).
const PHASES: usize = 32;

struct LowPass {
    radius: usize,
    taps: Vec<f64>,
    samples: VecDeque<Frame>,
}

impl LowPass {
    fn new(source: u32, target: u32) -> Self {
        let radius = (16 * source).div_ceil(target) as usize;
        let cutoff = 0.9 * f64::from(target) / f64::from(source);
        let mut taps = Vec::with_capacity((PHASES + 1) * 2 * radius);
        for phase in 0..=PHASES {
            let start = taps.len();
            for i in 1..=2 * radius {
                let x = i as f64 - radius as f64 - phase as f64 / PHASES as f64;
                let angle = PI * x * cutoff;
                let sinc = if x == 0. { 1. } else { angle.sin() / angle };
                let window = 0.5 + 0.5 * (PI * x / radius as f64).cos();
                taps.push(sinc * window);
            }
            let gain: f64 = taps[start..].iter().sum();
            for tap in &mut taps[start..] {
                *tap /= gain;
            }
        }
        Self {
            radius,
            taps,
            samples: VecDeque::with_capacity(2 * radius),
        }
    }

    fn push(&mut self, frame: Frame) -> bool {
        if self.samples.is_empty() {
            self.samples.resize(self.radius - 1, frame);
        } else if self.samples.len() == 2 * self.radius {
            self.samples.pop_front();
        }
        self.samples.push_back(frame);
        self.samples.len() == 2 * self.radius
    }

    fn sample(&self, fraction: f64) -> Frame {
        let phase = fraction * PHASES as f64;
        let weight = phase.fract();
        let start = phase as usize * self.samples.len();
        let (a, b) = self.taps[start..].split_at(self.samples.len());
        let mut left = 0.;
        let mut right = 0.;
        for (&[l, r], (&x, &y)) in self.samples.iter().zip(a.iter().zip(b)) {
            let tap = x + weight * (y - x);
            left += f64::from(l) * tap;
            right += f64::from(r) * tap;
        }
        [left.clamp(-1., 1.) as f32, right.clamp(-1., 1.) as f32]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn convert(source: u32, target: u32, input: &[Frame]) -> Vec<Frame> {
        let mut output = Vec::new();
        let mut converter = Resampler::new(source, target);
        let mut accept = |frame: Frame| {
            assert!(frame.iter().all(|s| (-1.0..=1.0).contains(s)));
            output.push(frame);
            Ok(())
        };
        for &frame in input {
            converter.feed(frame, &mut accept).unwrap();
        }
        converter.finish(accept).unwrap();
        let expected = (input.len() * target as usize).div_ceil(source as usize);
        assert_eq!(output.len(), expected);
        output
    }

    #[test]
    fn downsampling_rejects_aliases_but_preserves_the_other_channels_passband() {
        for (source, target, high) in [
            (48000, 16000, 12000.),
            (48000, 44100, 23000.),
            (192000, 8000, 7000.),
        ] {
            let tone = |i: f64, hz: f64| 0.7 * (2. * PI * hz * i / f64::from(source)).sin();
            let input: Vec<_> = (0..source / 10)
                .map(|i| [tone(i.into(), 1000.) as f32, tone(i.into(), high) as f32])
                .collect();
            let output = convert(source, target, &input);
            let mut linear = 0.;
            let mut filtered = 0.;
            // Exclude edge padding. Compare against the old interpolation
            // at the same sample instants, including noninteger ratios.
            for (i, &[l, r]) in output.iter().enumerate().take(output.len() - 32).skip(32) {
                let at = i as f64 * f64::from(source) / f64::from(target);
                let j = at as usize;
                let a = f64::from(input[j][1]);
                let b = f64::from(input[j + 1][1]);
                linear += (a + at.fract() * (b - a)).powi(2);
                filtered += f64::from(r).powi(2);
                assert!((f64::from(l) - tone(at, 1000.)).abs() < 0.002);
            }
            assert!(filtered < linear * 0.001, "{source} -> {target}");
        }
    }

    #[test]
    fn short_and_partial_intervals_keep_channels_separate_and_stop_at_eof() {
        for n in [0, 1, 2, 23, 24, 25, 383, 384, 385, 1001] {
            let input: Vec<_> = (0..n)
                .map(|i| [if i < n / 2 { -1. } else { 1. }, 0.])
                .collect();
            for (source, target) in [
                (192000, 8000),
                (48000, 44100),
                (48000, 48000),
                (44100, 48000),
            ] {
                let output = convert(source, target, &input);
                assert!(output.iter().all(|frame| frame[1] == 0.));
                if target == source {
                    assert_eq!(output, input);
                }
            }
        }
    }

    #[test]
    fn cancellation_propagates_on_direct_output_and_on_filter_drain() {
        let cancel = |_: Frame| Err(Failure::Cancelled);
        let mut native = Resampler::new(48000, 48000);
        assert_eq!(native.feed([0.; 2], cancel), Err(Failure::Cancelled));
        let mut down = Resampler::new(192000, 8000);
        down.feed([0.; 2], cancel).unwrap();
        assert_eq!(down.finish(cancel), Err(Failure::Cancelled));
    }
}
