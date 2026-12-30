// SPDX-License-Identifier: GPL-3.0-or-later
//! The decoder feeds a fixed-size SPSC ring. Device callbacks only consume
//! ready PCM and atomics: no I/O, allocations, queue locks or UI callbacks.

use oxideav_sysaudio as audio;
use rtrb::{Consumer, Producer, RingBuffer};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    Control, Failure, Status,
    decode::{Decoder, Mp3Analysis},
};

type Frame = [f32; 2];
const CAPACITY: usize = 16384;
const REFILL: Duration = Duration::from_millis(12);

#[derive(Default, Clone, Copy)]
pub(crate) enum Backend {
    #[default]
    System,
    #[cfg(test)]
    Capture,
    #[cfg(test)]
    Unavailable,
    #[cfg(all(test, target_os = "linux"))]
    AlsaNull,
}

impl Backend {
    fn open(self, rate: u32, mut renderer: Renderer) -> Result<audio::Stream, Failure> {
        let request = audio::StreamRequest::new(rate, 2).with_buffer_frames(Some(rate / 100));
        let (name, request) = match self {
            Self::System => {
                let driver = match std::env::consts::OS {
                    "linux" => "alsa",
                    "windows" => "wasapi",
                    "macos" => "coreaudio",
                    _ => return Err(Failure::Device),
                };
                (driver, request)
            }
            #[cfg(test)]
            Self::Capture => ("mock", request.with_device("mock:capture")),
            #[cfg(test)]
            Self::Unavailable => return Err(Failure::Device),
            #[cfg(all(test, target_os = "linux"))]
            Self::AlsaNull => ("alsa", request.with_device("null")),
        };
        let driver = audio::driver_by_name(name).ok_or(Failure::Device)?;
        audio::open(driver, request, move |out, _| renderer.render(out))
            .map_err(|_| Failure::Device)
    }
}

#[derive(Default)]
struct Clock {
    channels: AtomicU8,
    consumed: AtomicU64,
}

struct Renderer {
    reader: Consumer<Frame>,
    active: Arc<AtomicU64>,
    ticket: u64,
    volume: Arc<AtomicU8>,
    clock: Arc<Clock>,
}

impl Renderer {
    fn render(&mut self, out: &mut [f32]) {
        out.fill(0.);
        let channels = self.clock.channels.load(Ordering::Acquire) as usize;
        if channels == 0 || self.active.load(Ordering::Acquire) != self.ticket {
            return;
        }
        let gain = f32::from(self.volume.load(Ordering::Relaxed).min(100)) / 100.;
        let mut count = 0;
        for frame in out.chunks_exact_mut(channels) {
            let Ok([l, r]) = self.reader.pop() else { break };
            if channels == 1 {
                frame[0] = (l + r) * 0.5 * gain;
            } else {
                frame[0] = l * gain;
                frame[1] = r * gain;
            }
            count += 1;
        }
        self.clock.consumed.fetch_add(count, Ordering::Release);
    }
}

struct Sink<'a> {
    control: &'a Control,
    ticket: u64,
    clock: Arc<Clock>,
    writer: Producer<Frame>,
    stream: audio::Stream,
    last_count: u64,
    last_change: Instant,
    rate: u32,
    // Keep about 125 ms queued, capped to the fixed capacity at high rates.
    spare: usize,
    start: u64,
}

impl<'a> Sink<'a> {
    fn new(
        control: &'a Control,
        backend: Backend,
        ticket: u64,
        requested_rate: u32,
        start: u64,
    ) -> Result<Self, Failure> {
        let (writer, reader) = RingBuffer::new(CAPACITY);
        let clock: Arc<Clock> = Arc::default();
        let renderer = Renderer {
            reader,
            clock: clock.clone(),
            active: control.active.clone(),
            volume: control.volume.clone(),
            ticket,
        };
        control.check(ticket)?;
        let stream = backend.open(requested_rate, renderer)?;
        let format = stream.format();
        if !(8000..=192000).contains(&format.sample_rate) || !(1..=8).contains(&format.channels) {
            return Err(Failure::Device);
        }
        Ok(Self {
            control,
            ticket,
            clock,
            writer,
            stream,
            last_count: 0,
            last_change: Instant::now(),
            rate: format.sample_rate,
            start,
            spare: CAPACITY.saturating_sub(format.sample_rate as usize / 8),
        })
    }

    fn poll(&mut self) -> Result<(), Failure> {
        self.control.check(self.ticket)?;
        self.clock
            .channels
            .store(self.stream.format().channels as u8, Ordering::Release);
        let consumed = self.clock.consumed.load(Ordering::Acquire);
        if consumed != self.last_count {
            self.last_change = Instant::now();
            self.last_count = consumed;
            let elapsed = consumed * 1000 / u64::from(self.rate);
            let latency = self.stream.latency().unwrap_or_default().as_millis() as u64;
            let mut state = self.control.lock();
            self.control.check(self.ticket)?;
            state.status = Status::Playing;
            let position = (self.start + elapsed.saturating_sub(latency))
                .min(state.duration.unwrap_or(u64::MAX));
            state.position = state.position.max(position);
        } else if self.writer.is_abandoned() || self.last_change.elapsed() >= Duration::from_secs(2)
        {
            return Err(Failure::Device);
        }
        self.control.wait(self.ticket, REFILL)
    }

    fn push(&mut self, frame: Frame) -> Result<(), Failure> {
        while self.writer.cached_slots() <= self.spare && self.writer.slots() <= self.spare {
            self.poll()?;
        }
        self.writer.push(frame).map_err(|_| Failure::Device)
    }

    fn finish(mut self, end_ms: u64) -> Result<(), Failure> {
        while self.writer.slots() != CAPACITY {
            self.poll()?;
        }
        // A callback may have just taken the final frame without having
        // submitted its device period yet. Drain before releasing the stream.
        let tail = self.stream.latency().unwrap_or(Duration::from_millis(60));
        self.control.wait(
            self.ticket,
            tail.min(Duration::from_secs(2)) + Duration::from_millis(24),
        )?;
        let mut state = self.control.lock();
        self.control.check(self.ticket)?;
        // The device clock may be resampled and the seek already rounded to a
        // source frame. Once output drains, report the exact source position.
        state.position = end_ms;
        Ok(())
    }
}

// Non-native device rate only. Preserve phase across codec packet boundaries.
// Native-rate output bypasses this conversion completely.
struct Resampler {
    last: Option<Frame>,
    phase: u32,
    source: u32,
    target: u32,
}

impl Resampler {
    fn feed(
        &mut self,
        next: Frame,
        mut emit: impl FnMut(Frame) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        if self.source == self.target {
            return emit(next);
        }
        let Some(prev) = self.last.replace(next) else {
            return Ok(());
        };
        while self.phase < self.target {
            let t = self.phase as f32 / self.target as f32;
            emit([
                prev[0] + t * (next[0] - prev[0]),
                prev[1] + t * (next[1] - prev[1]),
            ])?;
            self.phase += self.source;
        }
        self.phase -= self.target;
        Ok(())
    }
}

pub(crate) fn play(
    control: &Control,
    backend: Backend,
    ticket: u64,
    path: &Path,
    start: u64,
    previous: Option<Mp3Analysis>,
) -> Result<(), Failure> {
    let mut decoder =
        Decoder::open_with_analysis(path, start, ticket, control.active.clone(), previous)?;
    let mut channels = decoder.channels;
    let mut rate = decoder.rate;
    let mut tags = decoder.tags.clone();
    let mut duration = decoder.duration_ms;
    let mut analysis = decoder.analysis.take();
    // Refuse malformed inputs before touching the device or saving a result.
    // The guard is still held while decoding the initial PCM block.
    let mut block = decoder.next()?.ok_or(Failure::Format)?;
    if analysis.as_ref().is_some_and(|(_, read)| !read.stable()) {
        // Do not publish a cached duration or the first block unless it was
        // validated. Restart with the normal, uncached path; bounded retry.
        drop(analysis.take());
        decoder = Decoder::open_with_analysis(path, start, ticket, control.active.clone(), None)?;
        channels = decoder.channels;
        rate = decoder.rate;
        tags = decoder.tags.clone();
        duration = decoder.duration_ms;
        analysis = decoder.analysis.take();
        block = decoder.next()?.ok_or(Failure::Format)?;
        if analysis.as_ref().is_some_and(|(_, read)| !read.stable()) {
            return Err(Failure::Format);
        }
    }
    {
        let mut state = control.lock();
        control.check(ticket)?;
        state.tags = tags;
        state.duration = duration;
        state.analysis = analysis.as_ref().map(|(entry, _)| *entry);
        state.analysis_owner = ticket;
    }
    // Do not retain write exclusion for the entire track.
    drop(analysis);
    let mut sink = Sink::new(control, backend, ticket, rate, start)?;
    let mut converter = Resampler {
        last: None,
        phase: 0,
        source: rate,
        target: sink.rate,
    };
    loop {
        control.check(ticket)?;
        for sample in block.chunks_exact(channels) {
            converter.feed([sample[0], sample[channels - 1]], |frame| sink.push(frame))?;
        }
        let Some(next) = decoder.next()? else { break };
        block = next;
    }
    if !decoder.eof_matches_timeline() {
        control.lock().invalidate_analysis(ticket);
    }
    if let Some(last) = converter.last {
        converter.feed(last, |frame| sink.push(frame))?;
    }
    sink.finish(decoder.position_ms())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_mutes_old_generations_and_does_not_advance_on_underflow() {
        let (mut writer, reader) = RingBuffer::new(3);
        let clock = Arc::new(Clock::default());
        let mut renderer = Renderer {
            reader,
            active: Arc::new(AtomicU64::new(3)),
            ticket: 3,
            volume: Arc::new(AtomicU8::new(50)),
            clock: clock.clone(),
        };
        writer.push([0.25, -0.25]).unwrap();
        let mut out = [0.9; 8];
        renderer.render(&mut out);
        assert_eq!(out, [0.; 8]);
        assert_eq!(clock.consumed.load(Ordering::Relaxed), 0);
        clock.channels.store(2, Ordering::Release);
        renderer.render(&mut out);
        assert_eq!(out, [0.125, -0.125, 0., 0., 0., 0., 0., 0.]);
        writer.push([1., 1.]).unwrap();
        renderer.active.store(4, Ordering::Release);
        renderer.render(&mut out);
        assert_eq!(out, [0.; 8]);
        assert_eq!(clock.consumed.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn device_rate_conversion_preserves_duration_and_channel_order() {
        for (source, target) in [
            (8000, 48000),
            (44100, 48000),
            (48000, 44100),
            (48000, 48000),
            (192000, 8000),
        ] {
            let mut converter = Resampler {
                last: None,
                phase: 0,
                source,
                target,
            };
            let mut count = 0;
            let mut accept = |frame: Frame| {
                assert_eq!(frame, [0.125, -0.25]);
                count += 1;
                Ok(())
            };
            for _ in 0..source {
                converter.feed([0.125, -0.25], &mut accept).unwrap();
            }
            if let Some(last) = converter.last {
                converter.feed(last, accept).unwrap();
            }
            assert_eq!(count, target);
        }
    }
}
