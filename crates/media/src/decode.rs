// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    Failure,
    input::{self, HEADER_BYTES, MediaFileRead, MediaFileVersion, Source},
    tags::Tags,
};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use symphonia::{
    core::{
        codecs::audio::{AudioDecoder, AudioDecoderOptions},
        errors::Error,
        formats::{FormatReader, SeekMode, SeekTo, TrackType},
        io::MediaSourceStream,
        packet::Packet,
        units::{TimeBase, Timestamp},
    },
    default::{
        formats::{FlacReader, MpaReader, WavReader},
        get_codecs,
    },
};

const MAX_SECONDS: u64 = 12 * 60 * 60;
const PACKET_FRAMES: usize = 65536;
// MPEG Layer III has at most 1152 PCM frames per MPEG frame. LAME encodes
// its delay and padding in 12-bit fields. Symphonia adjusts for decoder delay.
const MP3_MAX_PADDING: usize = 4095;
const MP3_PREROLL: i64 = 32 * 1152;
const MP3_CONSECUTIVE_ERRORS: u8 = 3;
const MP3_TOTAL_ERRORS: u8 = 32;

struct Mp3Playback {
    declared_frames: Option<u64>,
    padding: usize,
    tail: Vec<f32>,
    pending: Option<Packet>,
    end: i64,
    decoded: bool,
    consecutive_errors: u8,
    errors: u8,
    ended: bool,
}

impl Mp3Playback {
    fn end_padding(&self, raw_end: i64) -> usize {
        // A stale Xing/Info/VBRI frame count cannot establish where the
        // encoder padding starts. Confirm it against the physical last frame.
        if self
            .declared_frames
            .is_some_and(|n| n.checked_add(self.padding as u64) == u64::try_from(raw_end).ok())
        {
            self.padding
        } else {
            0
        }
    }

    fn measure_frames(
        &self,
        format: &mut dyn FormatReader,
        track_id: u32,
        rate: u32,
        channels: usize,
        ticket: u64,
        active: &AtomicU64,
    ) -> Result<u64, Failure> {
        let mut end = 0;
        loop {
            check_active(ticket, active)?;
            let packet = format.next_packet();
            check_active(ticket, active)?;
            let Some(packet) = packet? else { break };
            (_, end) = mp3_packet_span(&packet, track_id, rate, channels, self.padding)?;
        }
        let frames = end - self.end_padding(end) as i64;
        if frames <= 0 {
            return Err(Failure::Format);
        }
        Ok(frames as u64)
    }
}

// Validate the real Layer III frame geometry rather than trusting packet.dur
// (trimmed by the demuxer) or a file-controlled duration estimate. A change
// of signal specification must fail rather than be concealed as corruption.
fn mp3_frames(packet: &Packet, rate: u32, channels: usize) -> Result<usize, Failure> {
    let h = packet.data.get(..4).ok_or(Failure::Format)?;
    let version = (h[1] >> 3) & 3;
    let sample_index = ((h[2] >> 2) & 3) as usize;
    let bitrate_index = (h[2] >> 4) as usize;
    if h[0] != 0xff
        || h[1] & 0xe6 != 0xe2
        || version == 1
        || sample_index == 3
        || !(1..15).contains(&bitrate_index)
        || (if h[3] >> 6 == 3 { 1 } else { 2 }) != channels
    {
        return Err(Failure::Format);
    }
    let divisor = match version {
        3 => 1,
        2 => 2,
        0 => 4,
        _ => unreachable!(),
    };
    let expected_rate = [44100, 48000, 32000][sample_index] / divisor;
    let bitrate = if version == 3 {
        [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
        ][bitrate_index]
    } else {
        [
            0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
        ][bitrate_index]
    };
    let scale = if version == 3 { 144000 } else { 72000 };
    if expected_rate != rate
        || packet.data.len() != (scale * bitrate / rate + u32::from((h[2] >> 1) & 1)) as usize
    {
        return Err(Failure::Format);
    }
    Ok(if version == 3 { 1152 } else { 576 })
}

fn mp3_packet_span(
    packet: &Packet,
    track_id: u32,
    rate: u32,
    channels: usize,
    padding: usize,
) -> Result<(usize, i64), Failure> {
    if packet.track_id != track_id
        || packet.data.len() > 1024 * 1024
        || packet.dur.get() > PACKET_FRAMES as u64
    {
        return Err(Failure::Format);
    }
    let frames = mp3_frames(packet, rate, channels)?;
    let end = packet
        .pts
        .get()
        .checked_add(frames as i64)
        .ok_or(Failure::TooLarge)?;
    if end > (MAX_SECONDS * u64::from(rate)) as i64 + padding as i64 {
        return Err(Failure::TooLarge);
    }
    Ok((frames, end))
}

fn check_active(ticket: u64, active: &AtomicU64) -> Result<(), Failure> {
    if active.load(Ordering::Acquire) != ticket {
        return Err(Failure::Cancelled);
    }
    Ok(())
}

fn mp3_preroll(
    format: &mut dyn FormatReader,
    track_id: u32,
    rate: u32,
    channels: usize,
    padding: usize,
    target_frame: u64,
    check: impl Fn() -> Result<(), Failure>,
) -> Result<Packet, Failure> {
    // The demuxer's accurate seek rejects positions past its estimate and
    // may count intervening Info packets differently.
    loop {
        check()?;
        let packet = format.next_packet();
        check()?;
        let packet = packet?.ok_or(Failure::Seek)?;
        mp3_packet_span(&packet, track_id, rate, channels, padding)?;
        if packet.pts.get() >= target_frame as i64 - MP3_PREROLL {
            return Ok(packet);
        }
    }
}

// These are bitstream errors from the pinned MP3 decoder. Other decoder
// errors (including format changes, I/O, limits and resets) remain fatal.
fn recoverable_mp3(error: &Error) -> bool {
    matches!(
        error,
        Error::DecodeError(
            "mpa: granule big_values > 288"
                | "mpa: invalid block_type"
                | "mpa: invalid main_data length, will exceed resevoir buffer"
                | "mpa: invalid main_data offset"
                | "mpa: part2_3_length is not valid"
                | "mpa: huffman decode overrun"
                | "mpa: stereo channel pair block_type mismatch"
        )
    )
}

#[derive(Clone, Copy)]
pub(crate) struct Mp3Analysis {
    version: MediaFileVersion,
    frames: u64,
}

pub(crate) struct Decoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    data: Vec<f32>,
    pub rate: u32,
    pub channels: usize,
    pub duration_ms: Option<u64>,
    pub tags: Arc<Tags>,
    // Keep this last checked read guard until the first block and timeline
    // are accepted by the same playback generation.
    pub analysis: Option<(Mp3Analysis, MediaFileRead)>,
    timeline_frames: Option<u64>,
    #[cfg(test)]
    cache_hit: bool,
    #[cfg(test)]
    physical_reads: Arc<AtomicU64>,
    track_id: u32,
    target_frame: u64,
    frame_count: u64,
    exact_frames: Option<u64>,
    mp3: Option<Mp3Playback>,
    ticket: u64,
    active: Arc<AtomicU64>,
}

impl Decoder {
    #[cfg(test)]
    pub fn open(
        path: &Path,
        start_ms: u64,
        ticket: u64,
        active: Arc<AtomicU64>,
    ) -> Result<Self, Failure> {
        let mut decoder = Self::open_with_analysis(path, start_ms, ticket, active, None)?;
        decoder.analysis = None;
        Ok(decoder)
    }

    pub fn open_with_analysis(
        path: &Path,
        start_ms: u64,
        ticket: u64,
        active: Arc<AtomicU64>,
        previous: Option<Mp3Analysis>,
    ) -> Result<Self, Failure> {
        Self::open_attempt(path, start_ms, ticket, active, previous, true)
    }

    fn open_attempt(
        path: &Path,
        start_ms: u64,
        ticket: u64,
        active: Arc<AtomicU64>,
        previous: Option<Mp3Analysis>,
        can_retry: bool,
    ) -> Result<Self, Failure> {
        check_active(ticket, &active)?;
        let (mut file, size) = input::open(path)?;
        let mut tags = Tags::default();
        let kind = path
            .extension()
            .and_then(|ext| ext.to_str())
            .ok_or(Failure::Format)?
            .to_ascii_lowercase();
        let is_mp3 = kind == "mp3";
        let mut initial_read = if is_mp3 {
            MediaFileRead::open(&file, size)
        } else {
            None
        };
        // The same deny-write guard remains alive across parsing, the full
        // scan/cache hit, seeking and first PCM acceptance. No two snapshots
        // separated by an unguarded write window can authorize this cache.
        let initial_version = initial_read.as_ref().map(MediaFileRead::version);
        let cached = previous.filter(|entry| initial_version == Some(entry.version));
        let mut header = [0u8; 12];
        file.read_exact(&mut header)?;
        let base = match kind.as_str() {
            "mp3" => tags.read_mp3(&mut file, &header, size)?,
            "wav" => {
                check_wav(&mut file, &header, size)?;
                0
            }
            "flac" if &header[..4] == b"fLaC" => 0,
            _ => return Err(Failure::Format),
        };
        let source = Source::new(file, size, base, ticket, active.clone())?;
        let streaming = source.streaming.clone();
        #[cfg(test)]
        let physical_reads = source.physical_reads.clone();
        let mss = MediaSourceStream::new(Box::new(source), Default::default());
        let mut format: Box<dyn FormatReader> = match kind.as_str() {
            "wav" => Box::new(WavReader::try_new(mss, Default::default())?),
            "mp3" => Box::new(MpaReader::try_new(mss, Default::default())?),
            "flac" => Box::new(FlacReader::try_new(mss, Default::default())?),
            _ => return Err(Failure::Format),
        };
        if kind == "flac"
            && let Some(meta) = format.metadata().current()
        {
            tags.read_flac(&meta.media);
        }
        let track = format
            .default_track(TrackType::Audio)
            .ok_or(Failure::Format)?;
        let track_id = track.id;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or(Failure::Format)?;
        let rate = params.sample_rate.ok_or(Failure::Format)?;
        let channels = params.channels.as_ref().ok_or(Failure::Format)?.count();
        if !(8000..=192000).contains(&rate)
            || !(1..=2).contains(&channels)
            || params
                .max_frames_per_packet
                .is_some_and(|n| n > PACKET_FRAMES as u64)
            || track.time_base != TimeBase::try_from_recip(rate)
        {
            return Err(Failure::Format);
        }
        let total = track.num_frames;
        if (!is_mp3 && total.is_some_and(|n| n == 0 || n > MAX_SECONDS * u64::from(rate)))
            || start_ms > MAX_SECONDS * 1000
        {
            return Err(Failure::TooLarge);
        }
        let target_frame = start_ms * u64::from(rate) / 1000;
        let mut mp3 = if is_mp3 {
            let padding = track.padding.unwrap_or(0) as usize;
            if padding > MP3_MAX_PADDING {
                return Err(Failure::Format);
            }
            Some(Mp3Playback {
                declared_frames: total,
                padding,
                tail: Vec::new(),
                pending: None,
                end: 0,
                decoded: false,
                consecutive_errors: 0,
                errors: 0,
                ended: false,
            })
        } else {
            None
        };
        // MpaReader always computes packet.trim_end against track.num_frames,
        // including an estimate or a stale Xing/Info/VBRI count. Decode raw
        // MP3 PCM, then trim encoder delay and physically verified padding.
        let opts = AudioDecoderOptions::default().gapless(!is_mp3);
        let mut decoder = get_codecs().make_audio_decoder(params, &opts)?;
        streaming.store(true, Ordering::Release);
        // Do not trust a cached timeline outside this stream's valid bounds.
        let cached = cached
            .filter(|entry| entry.frames > 0 && entry.frames <= MAX_SECONDS * u64::from(rate));
        let timeline_frames = if let Some(entry) = cached {
            Some(entry.frames)
        } else if let Some(mp3) = &mp3 {
            // Read only compressed packets to establish the seek range before
            // playback. Rewind the same bounded file handle, keeping one
            // packet at a time and using the decoder's geometry and trim rules.
            let frames =
                mp3.measure_frames(format.as_mut(), track_id, rate, channels, ticket, &active)?;
            if frames > MAX_SECONDS * u64::from(rate) {
                return Err(Failure::TooLarge);
            }
            if target_frame >= frames {
                return Err(Failure::Seek);
            }
            let mut source = format.into_inner();
            let rewind = source.rewind();
            check_active(ticket, &active)?;
            rewind?;
            let reopened = MpaReader::try_new(source, Default::default());
            check_active(ticket, &active)?;
            format = Box::new(reopened?);
            Some(frames)
        } else {
            if total.is_some_and(|n| target_frame >= n) {
                return Err(Failure::Seek);
            }
            total
        };
        let seek_result = if timeline_frames.is_some_and(|frames| target_frame >= frames) {
            Err(Failure::Seek)
        } else if target_frame == 0 {
            Ok(())
        } else if let Some(mp3) = &mut mp3 {
            mp3_preroll(
                format.as_mut(),
                track_id,
                rate,
                channels,
                mp3.padding,
                target_frame,
                || check_active(ticket, &active),
            )
            .map(|packet| mp3.pending = Some(packet))
        } else {
            let seek = SeekTo::Timestamp {
                track_id,
                ts: Timestamp::new(target_frame as i64),
            };
            format
                .seek(SeekMode::Accurate, seek)
                .map(|_| decoder.reset())
                .map_err(|_| Failure::Seek)
        };
        check_active(ticket, &active)?;
        if initial_read.as_ref().is_some_and(|read| !read.stable()) {
            // Neither a hit nor a guarded scan with changed metadata may
            // authorize a timeline. Revalidate the path and scan once; a
            // second unstable guarded attempt fails rather than publishing.
            if !can_retry {
                return Err(Failure::Format);
            }
            drop(initial_read.take());
            drop(format);
            return Self::open_attempt(path, start_ms, ticket, active, None, false);
        }
        seek_result?;
        let analysis = timeline_frames.zip(initial_read).map(|(frames, read)| {
            let entry = Mp3Analysis {
                version: read.version(),
                frames,
            };
            (entry, read)
        });
        Ok(Self {
            format,
            decoder,
            data: vec![],
            rate,
            channels,
            duration_ms: timeline_frames.map(|n| (n * 1000).div_ceil(u64::from(rate))),
            tags: Arc::new(tags),
            analysis,
            timeline_frames,
            #[cfg(test)]
            cache_hit: cached.is_some(),
            #[cfg(test)]
            physical_reads,
            track_id,
            target_frame,
            frame_count: target_frame,
            exact_frames: if is_mp3 { None } else { total },
            mp3,
            ticket,
            active,
        })
    }

    pub fn eof_matches_timeline(&self) -> bool {
        self.mp3.is_none() || self.timeline_frames == Some(self.frame_count)
    }

    pub fn position_ms(&self) -> u64 {
        (self.frame_count * 1000).div_ceil(u64::from(self.rate))
    }

    /// The interleaved buffer is reused across calls, never the entire track.
    pub fn next(&mut self) -> Result<Option<&[f32]>, Failure> {
        if self.mp3.is_some() {
            return self.next_mp3();
        }
        for _ in 0..128 {
            let Some(packet) = self.format.next_packet()? else {
                if self.frame_count == self.target_frame
                    || self.exact_frames.is_some_and(|n| n != self.frame_count)
                {
                    return Err(Failure::Format);
                }
                return Ok(None);
            };
            if packet.track_id != self.track_id
                || packet.data.is_empty()
                || packet.data.len() > 1024 * 1024
                || packet.dur.get() > PACKET_FRAMES as u64
            {
                return Err(Failure::Format);
            }
            let audio = self.decoder.decode(&packet)?;
            if audio.frames() > PACKET_FRAMES
                || audio.spec().channels().count() != self.channels
                || audio.spec().rate() != self.rate
            {
                return Err(Failure::Format);
            }
            // Accurate seeking starts on a codec packet boundary. Decode
            // pre-roll but submit only the frames after the requested time.
            let skip = self
                .target_frame
                .saturating_sub(packet.pts.get().max(0) as u64);
            if skip >= audio.frames() as u64 {
                continue;
            }
            self.frame_count += audio.frames() as u64 - skip;
            if self.frame_count > MAX_SECONDS * u64::from(self.rate) {
                return Err(Failure::TooLarge);
            }
            self.data.resize(audio.samples_interleaved(), 0.0);
            audio.copy_to_slice_interleaved(&mut self.data);
            let result = &mut self.data[(skip as usize * self.channels)..];
            for s in &mut *result {
                if !s.is_finite() {
                    return Err(Failure::Format);
                }
                *s = s.clamp(-1.0, 1.0);
            }
            return Ok(Some(result));
        }
        Err(Failure::Format)
    }

    fn next_mp3(&mut self) -> Result<Option<&[f32]>, Failure> {
        let mp3 = self.mp3.as_mut().expect("MP3 decoder state");
        for _ in 0..128 {
            check_active(self.ticket, &self.active)?;
            if mp3.ended {
                return Ok(None);
            }
            let packet = match mp3.pending.take() {
                Some(packet) => Ok(Some(packet)),
                None => self.format.next_packet(),
            };
            check_active(self.ticket, &self.active)?;
            let packet = packet?;
            let Some(packet) = packet else {
                let padding_samples = mp3.end_padding(mp3.end) * self.channels;
                mp3.tail
                    .truncate(mp3.tail.len().saturating_sub(padding_samples));
                if !mp3.decoded {
                    return Err(Failure::Format);
                }
                if mp3.tail.is_empty() && self.frame_count == self.target_frame {
                    return Err(if self.target_frame == 0 {
                        Failure::Format
                    } else {
                        Failure::Seek
                    });
                }
                self.frame_count += (mp3.tail.len() / self.channels) as u64;
                if self.frame_count > MAX_SECONDS * u64::from(self.rate) {
                    return Err(Failure::TooLarge);
                }
                mp3.ended = true;
                self.data.clear();
                std::mem::swap(&mut self.data, &mut mp3.tail);
                return Ok((!self.data.is_empty()).then_some(self.data.as_slice()));
            };
            let (frames, end) = mp3_packet_span(
                &packet,
                self.track_id,
                self.rate,
                self.channels,
                mp3.padding,
            )?;
            mp3.end = end;
            let samples = frames * self.channels;
            match self.decoder.decode(&packet) {
                Ok(audio) => {
                    if audio.frames() != frames
                        || audio.spec().channels().count() != self.channels
                        || audio.spec().rate() != self.rate
                    {
                        return Err(Failure::Format);
                    }
                    self.data.resize(samples, 0.0);
                    audio.copy_to_slice_interleaved(&mut self.data);
                    mp3.decoded = true;
                    mp3.consecutive_errors = 0;
                }
                Err(error)
                    if mp3.decoded
                        && recoverable_mp3(&error)
                        && mp3.consecutive_errors < MP3_CONSECUTIVE_ERRORS
                        && mp3.errors < MP3_TOTAL_ERRORS =>
                {
                    // A corrupt frame has a known PCM duration. Replace only
                    // that bounded frame with silence; do not jump the clock.
                    // Reset compressed reservoir/filter state after corruption.
                    self.decoder.reset();
                    mp3.consecutive_errors += 1;
                    mp3.errors += 1;
                    self.data.resize(samples, 0.0);
                    self.data.fill(0.0);
                }
                Err(error) => return Err(error.into()),
            }
            let skip = (self.target_frame as i64)
                .saturating_sub(packet.pts.get())
                .max(0) as u64;
            if skip >= frames as u64 {
                continue;
            }
            let result = &mut self.data[skip as usize * self.channels..];
            for s in &mut *result {
                if !s.is_finite() {
                    return Err(Failure::Format);
                }
                *s = s.clamp(-1.0, 1.0);
            }
            if mp3.padding == 0 {
                self.frame_count += (result.len() / self.channels) as u64;
                if self.frame_count > MAX_SECONDS * u64::from(self.rate) {
                    return Err(Failure::TooLarge);
                }
                return Ok(Some(&self.data[skip as usize * self.channels..]));
            }
            // Keep at most the potential tail padding plus one bounded MPEG
            // frame, never the entire track, and emit the rest immediately.
            mp3.tail.extend_from_slice(result);
            let emit = mp3.tail.len().saturating_sub(mp3.padding * self.channels);
            if emit == 0 {
                continue;
            }
            self.frame_count += (emit / self.channels) as u64;
            if self.frame_count > MAX_SECONDS * u64::from(self.rate) {
                return Err(Failure::TooLarge);
            }
            self.data.clear();
            self.data.extend_from_slice(&mp3.tail[..emit]);
            mp3.tail.copy_within(emit.., 0);
            mp3.tail.truncate(mp3.tail.len() - emit);
            return Ok(Some(&self.data));
        }
        Err(Failure::Format)
    }
}

// Reject malformed lengths, excessive metadata, channels or block alignment
// before the WAV reader can compute a packet size from those values.
fn check_wav(file: &mut File, header: &[u8; 12], size: u64) -> Result<(), Failure> {
    if &header[..4] != b"RIFF"
        || &header[8..] != b"WAVE"
        || u64::from(le32(&header[4..])) + 8 != size
    {
        return Err(Failure::Format);
    }
    let mut pos = 12u64;
    let mut align = 0;
    for _ in 0..128 {
        if pos + 8 > HEADER_BYTES || pos + 8 > size {
            return Err(Failure::Format);
        }
        file.seek(SeekFrom::Start(pos))?;
        let mut chunk = [0; 8];
        file.read_exact(&mut chunk)?;
        let len = u64::from(le32(&chunk[4..]));
        pos += 8;
        if pos + len > size {
            return Err(Failure::Format);
        }
        match &chunk[..4] {
            b"fmt " if (16..=40).contains(&len) && align == 0 => {
                let mut fmt = [0; 16];
                file.read_exact(&mut fmt)?;
                let kind = u16::from_le_bytes([fmt[0], fmt[1]]);
                let channels = u16::from_le_bytes([fmt[2], fmt[3]]);
                align = u16::from_le_bytes([fmt[12], fmt[13]]);
                let bits = u16::from_le_bytes([fmt[14], fmt[15]]);
                if !matches!(kind, 1 | 3 | 65534)
                    || !(1..=2).contains(&channels)
                    || !matches!(bits, 8 | 16 | 24 | 32 | 64)
                    || align != channels * (bits / 8)
                {
                    return Err(Failure::Format);
                }
            }
            b"data" if align != 0 && len > 0 && len % u64::from(align) == 0 => return Ok(()),
            b"data" | b"fmt " => return Err(Failure::Format),
            _ => (),
        }
        pos += len + (len % 2);
    }
    Err(Failure::Format)
}

fn le32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[cfg(test)]
#[path = "decoder_review.rs"]
mod review;
