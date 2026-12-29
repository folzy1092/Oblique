// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    Failure,
    input::{self, HEADER_BYTES, Source},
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
        codecs::audio::AudioDecoder,
        formats::{FormatReader, SeekMode, SeekTo, TrackType},
        io::MediaSourceStream,
        units::{TimeBase, Timestamp},
    },
    default::{
        formats::{FlacReader, MpaReader, WavReader},
        get_codecs,
    },
};

const MAX_SECONDS: u64 = 12 * 60 * 60;
const PACKET_FRAMES: usize = 65536;

pub(crate) struct Decoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    data: Vec<f32>,
    pub rate: u32,
    pub channels: usize,
    pub duration_ms: Option<u64>,
    pub tags: Arc<Tags>,
    track_id: u32,
    target_frame: u64,
    frame_count: u64,
    exact_frames: Option<u64>,
}

impl Decoder {
    pub fn open(
        path: &Path,
        start_ms: u64,
        ticket: u64,
        active: Arc<AtomicU64>,
    ) -> Result<Self, Failure> {
        let (mut file, size) = input::open(path)?;
        let mut header = [0u8; 12];
        file.read_exact(&mut header)?;
        let mut tags = Tags::default();
        let kind = path
            .extension()
            .and_then(|ext| ext.to_str())
            .ok_or(Failure::Format)?
            .to_ascii_lowercase();
        let base = match kind.as_str() {
            "mp3" => tags.read_mp3(&mut file, &header, size)?,
            "wav" => {
                check_wav(&mut file, &header, size)?;
                0
            }
            "flac" if &header[..4] == b"fLaC" => 0,
            _ => return Err(Failure::Format),
        };
        let source = Source::new(file, size, base, ticket, active)?;
        let streaming = source.streaming.clone();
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
        if total.is_some_and(|n| n == 0 || n > MAX_SECONDS * u64::from(rate))
            || start_ms > MAX_SECONDS * 1000
        {
            return Err(Failure::TooLarge);
        }
        let duration_ms = total.map(|n| (n * 1000).div_ceil(u64::from(rate)));
        let target_frame = start_ms * u64::from(rate) / 1000;
        if total.is_some_and(|n| target_frame >= n) {
            return Err(Failure::Seek);
        }
        let mut decoder = get_codecs().make_audio_decoder(params, &Default::default())?;
        streaming.store(true, Ordering::Release);
        if target_frame != 0 {
            let seek = SeekTo::Timestamp {
                track_id,
                ts: Timestamp::new(target_frame as i64),
            };
            format
                .seek(SeekMode::Accurate, seek)
                .map_err(|_| Failure::Seek)?;
            decoder.reset();
        }
        Ok(Self {
            format,
            decoder,
            data: vec![],
            rate,
            channels,
            duration_ms,
            tags: Arc::new(tags),
            track_id,
            target_frame,
            frame_count: target_frame,
            exact_frames: if kind == "mp3" { None } else { total },
        })
    }

    /// The interleaved buffer is reused across calls, never the entire track.
    pub fn next(&mut self) -> Result<Option<&[f32]>, Failure> {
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
