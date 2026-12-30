// SPDX-License-Identifier: GPL-3.0-or-later
//! Only embedded display data. Ignore URLs, remote art, chapter trees,
//! compressed/encrypted ID3 frames and other executable/external references.

use std::{
    fs::File,
    io::{Cursor, Read},
};

use image::{ImageFormat, ImageReader, Limits};
use symphonia::core::meta::{MetadataContainer, StandardTag};

use crate::{
    Failure,
    input::{HEADER_BYTES, label},
};

#[derive(Default)]
pub(crate) struct Tags {
    pub title: String,
    pub artist: String,
    pub cover: Option<egui::ColorImage>,
    pub lines: Vec<(u64, String)>,
}

fn stamp(value: &str) -> Option<u64> {
    let (minutes, rest) = value.split_once(':')?;
    let minutes = minutes.parse::<u64>().ok().filter(|&m| m <= 12 * 60)?;
    let (seconds, fraction) = rest.split_once('.').unwrap_or((rest, "0"));
    let seconds = seconds.parse::<u64>().ok().filter(|&s| s < 60)?;
    if !(1..=3).contains(&fraction.len()) || !fraction.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let millis = fraction.parse::<u64>().ok()? * 10u64.pow(3 - fraction.len() as u32);
    Some((minutes * 60 + seconds) * 1000 + millis)
}

fn lines(value: &str) -> Vec<(u64, String)> {
    if value.len() > 65536 {
        return vec![];
    }
    let mut result: Vec<_> = value
        .lines()
        .filter_map(|line| {
            let (time, text) = line.trim().strip_prefix('[')?.split_once(']')?;
            Some((stamp(time)?, label(text)))
        })
        .take(1000)
        .collect();
    result.sort_by_key(|entry| entry.0);
    result
}

fn thumbnail(bytes: &[u8]) -> Option<egui::ColorImage> {
    if bytes.len() > 1024 * 1024 {
        return None;
    }
    let format = image::guess_format(bytes).ok()?;
    if !matches!(format, ImageFormat::Jpeg | ImageFormat::Png) {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(1536);
    limits.max_image_height = Some(1536);
    limits.max_alloc = Some(12 * 1024 * 1024);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let img = reader.decode().ok()?.thumbnail(128, 128).into_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [img.width() as usize, img.height() as usize],
        &img,
    ))
}

impl Tags {
    pub fn read_flac(&mut self, meta: &MetadataContainer) {
        for tag in meta.tags.iter().take(256) {
            match &tag.std {
                Some(StandardTag::TrackTitle(s)) if self.title.is_empty() => self.title = label(s),
                Some(StandardTag::Artist(s)) if self.artist.is_empty() => self.artist = label(s),
                Some(StandardTag::Lyrics(s)) if self.lines.is_empty() => self.lines = lines(s),
                _ => {}
            }
        }
        self.cover = meta.visuals.first().and_then(|v| thumbnail(&v.data));
    }

    /// Parse a flat subset of uncompressed ID3v2.3/4. Unsupported tag
    /// variants are skipped by their checked length, never re-probed.
    pub fn read_mp3(
        &mut self,
        file: &mut File,
        header: &[u8; 12],
        size: u64,
    ) -> Result<u64, Failure> {
        if &header[..3] != b"ID3" {
            return if frame_sync(header) {
                Ok(0)
            } else {
                Err(Failure::Format)
            };
        }
        let len = syncsafe(&header[6..10]).ok_or(Failure::Format)?;
        let footer = if header[3] == 4 && header[5] & 0x10 != 0 {
            10
        } else {
            0
        };
        let start = 10 + len as u64 + footer;
        if start + 4 > size {
            return Err(Failure::Format);
        }
        use std::io::{Seek, SeekFrom};
        file.seek(SeekFrom::Start(start))?;
        let mut sync = [0; 2];
        file.read_exact(&mut sync)?;
        if !frame_sync(&sync) {
            return Err(Failure::Format);
        }
        if matches!(header[3], 3 | 4) && header[5] == 0 {
            if start <= HEADER_BYTES {
                file.seek(SeekFrom::Start(10))?;
                let mut bytes = vec![0; len];
                file.read_exact(&mut bytes)?;
                self.id3(header[3], &bytes);
            } else {
                // The tag may contain large embedded art. Read only bounded
                // supported display frames, seeking over all other payloads.
                self.large_id3(file, header[3], 10 + len as u64)?;
            }
        }
        Ok(start)
    }

    fn large_id3(&mut self, file: &mut File, version: u8, end: u64) -> Result<(), Failure> {
        use std::io::{Seek, SeekFrom};
        let mut retained = Vec::new();
        let mut pos = 10u64;
        for _ in 0..256 {
            if pos + 10 > end {
                break;
            }
            file.seek(SeekFrom::Start(pos))?;
            let mut frame = [0; 10];
            file.read_exact(&mut frame)?;
            let len = if version == 4 {
                let Some(n) = syncsafe(&frame[4..8]) else {
                    break;
                };
                n
            } else {
                u32::from_be_bytes([frame[4], frame[5], frame[6], frame[7]]) as usize
            };
            if len == 0 || pos + 10 + len as u64 > end {
                break;
            }
            let limit = match &frame[..4] {
                b"TPE1" | b"TIT2" => 1025,
                b"USLT" => 65537,
                // Do not read oversized art. The decoder additionally checks
                // the image payload, MIME-independent format and allocation.
                b"APIC" => 1024 * 1024 + 1024,
                _ => 0,
            };
            if frame[9] == 0
                && len <= limit
                && retained.len() + 10 + len <= HEADER_BYTES as usize - 256 * 10
            {
                retained.extend(frame);
                let start = retained.len();
                retained.resize(start + len, 0);
                file.read_exact(&mut retained[start..])?;
            }
            pos += 10 + len as u64;
        }
        self.id3(version, &retained);
        Ok(())
    }

    fn id3(&mut self, version: u8, mut bytes: &[u8]) {
        let mut tried_cover = false;
        for _ in 0..256 {
            let Some((header, tail)) = bytes.split_at_checked(10) else {
                break;
            };
            let size = if version == 4 {
                let Some(n) = syncsafe(&header[4..8]) else {
                    break;
                };
                n
            } else {
                u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize
            };
            if size == 0 {
                break;
            }
            let Some((data, rest)) = tail.split_at_checked(size) else {
                break;
            };
            bytes = rest;
            if header[9] != 0 {
                continue;
            }
            let encoding = data[0];
            if !matches!(encoding, 0 | 3) {
                continue;
            }
            let content = &data[1..];
            let text = |slice: &[u8]| {
                if encoding == 0 {
                    slice.iter().map(|&c| char::from(c)).collect::<String>()
                } else {
                    String::from_utf8_lossy(slice).into_owned()
                }
            };
            match &header[..4] {
                b"TPE1" if content.len() <= 1024 => self.artist = label(&text(content)),
                b"TIT2" if content.len() <= 1024 => self.title = label(&text(content)),
                b"APIC" if !tried_cover => {
                    tried_cover = true;
                    self.cover = tail_after_nul(content)
                        .and_then(|tail| tail.get(1..))
                        .and_then(tail_after_nul)
                        .and_then(thumbnail);
                }
                b"USLT" if content.len() <= 65536 => {
                    if let Some(value) = content.get(3..).and_then(tail_after_nul) {
                        self.lines = lines(&text(value));
                    }
                }
                _ => {}
            }
        }
    }
}

fn tail_after_nul(data: &[u8]) -> Option<&[u8]> {
    data.iter().position(|&c| c == 0).map(|n| &data[n + 1..])
}

fn frame_sync(data: &[u8]) -> bool {
    data.len() >= 2 && data[0] == 0xff && data[1] & 0xe6 == 0xe2
}

fn syncsafe(data: &[u8]) -> Option<usize> {
    if data.len() != 4 || data.iter().any(|&b| b > 127) {
        return None;
    }
    Some(data.iter().fold(0, |n, &b| (n << 7) | b as usize))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;

    fn frame(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::from(tag);
        bytes.extend((body.len() as u32).to_be_bytes());
        bytes.extend([0, 0]);
        bytes.extend(body);
        bytes
    }

    #[test]
    fn embedded_display_data_is_bounded_and_never_follows_urls() {
        let mut data = frame(b"TIT2", b"\x03Block\x00");
        data.extend(frame(b"TPE1", b"\x03Test"));
        data.extend(frame(
            b"USLT",
            b"\x03eng\0[00:02.1]C\n[00:00.003]A\n[00:01.99]B\n[88:72]skip",
        ));
        data.extend(frame(
            b"APIC",
            b"\0-->\0\x03\0https://example.invalid/picture",
        ));
        let mut tags = Tags::default();
        tags.id3(3, &data);
        assert_eq!((&*tags.title, &*tags.artist), ("Block", "Test"));
        assert_eq!(
            tags.lines,
            vec![(3, "A".into()), (1990, "B".into()), (2100, "C".into())]
        );
        assert!(tags.cover.is_none());
        assert!(lines(&"x".repeat(65537)).is_empty());
        assert_eq!(syncsafe(&[0, 0, 1, 0]), Some(128));
        assert_eq!(syncsafe(&[0, 0, 128, 0]), None);
        let mut picture = b"\0image/png\0\x03\0".to_vec();
        image::codecs::png::PngEncoder::new(&mut picture)
            .write_image(&[100; 16], 2, 2, image::ExtendedColorType::Rgba8)
            .unwrap();
        tags.id3(3, &frame(b"APIC", &picture));
        let art = tags.cover.unwrap();
        assert!(art.resolution().iter().all(|&n| n > 0 && n <= 128));
        assert!(thumbnail(&vec![0; 1024 * 1024 + 1]).is_none());
    }

    #[test]
    fn truncated_and_declared_large_id3_frames_stop_safely() {
        let mut data = frame(b"TIT2", b"\x03A");
        data[4..8].fill(0xff);
        for version in [3, 4] {
            for prefix in 0..=data.len() {
                let mut tags = Tags::default();
                tags.id3(version, &data[..prefix]);
                assert!(tags.title.is_empty());
            }
        }
    }
}
