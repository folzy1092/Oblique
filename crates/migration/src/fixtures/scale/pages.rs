// SPDX-License-Identifier: GPL-3.0-or-later
//! Closed generator for MIG-07. A reader can reconstruct the exact expected
//! page identities and digests from the test recipe without the source files.
use std::io::Write;

use cap_std::fs::Dir;
use sha2::{Digest, Sha256};

use super::{Error, Profile, SLOTS, paths};

pub(super) const CHATS: [usize; 7] = [4100, 2300, 1200, 1000, 800, 599, 1];
pub(super) const PAGE_LIMIT: u64 = 256 * 1024;
pub(super) const DISK_LIMIT: u64 = 48 * 1024 * 1024;
const THUMB: &[u8] = b"P6\n32 32\n255\n";
const THEME: &[u8] = b"P6\n1024 1024\n255\n";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    History,
    Media,
    Emoji,
    Theme,
    Unknown,
}

pub(super) struct Page {
    pub slot: u8,
    pub name: String,
    pub kind: Kind,
    pub digest: [u8; 32],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub(super) struct Counts {
    pub chats: usize,
    pub messages: usize,
    pub drafts: usize,
    pub pending: usize,
    pub media: usize,
    pub emoji: usize,
    pub themes: usize,
}

impl Counts {
    /// Account from verified disk bytes, independently of the writer's loops.
    pub fn observe(&mut self, kind: Kind, bytes: &[u8]) {
        match kind {
            Kind::History => {
                for row in bytes.split_inclusive(|b| *b == b'\n') {
                    match row[0] {
                        b'C' => self.chats += 1,
                        b'M' => self.messages += 1,
                        b'D' => self.drafts += 1,
                        b'P' => self.pending += 1,
                        _ => panic!("unexpected synthetic record"),
                    }
                }
            }
            Kind::Media | Kind::Emoji => {
                let (thumbs, extra) = bytes.as_chunks::<{ THUMB.len() + 32 * 32 * 3 }>();
                assert!(extra.is_empty());
                for thumb in thumbs {
                    assert!(thumb.starts_with(THUMB));
                    if kind == Kind::Media {
                        self.media += 1;
                    } else {
                        self.emoji += 1;
                    }
                }
            }
            Kind::Theme => self.themes += usize::from(bytes.starts_with(THEME)),
            Kind::Unknown => unreachable!("excluded at preview"),
        }
    }
}

pub(super) fn write(dir: &Dir, name: &str, bytes: &[u8]) -> Result<(), Error> {
    let mut f = paths::create_new(dir, name)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}

/// With no output directory, compute the verification recipe in memory one
/// page at a time. The only data retained per page is small fixed metadata.
pub(super) fn generate(profile: &Profile, full: bool, out: Option<&Dir>) -> Vec<Page> {
    assert_eq!(profile.slots(), SLOTS);
    assert_eq!(profile.active(), Some(if full { 10 } else { 8 }));
    let mut pages = Vec::new();
    let mut total = 0;
    if let Some(dir) = out {
        paths::ensure_space(dir, DISK_LIMIT).unwrap();
    }
    for (slot, chats) in SLOTS.into_iter().zip(if full { CHATS } else { [1; 7] }) {
        let view = profile.fixture_view(slot).unwrap();
        assert_eq!(view.offline, slot == 3);
        assert_eq!(view.pending, slot % 2 == 0);
        assert_eq!(view.draft, format!("Synthetic draft {slot}"));
        let mut push = |kind, bytes: &[u8]| {
            total += bytes.len() as u64;
            assert!(total <= DISK_LIMIT && bytes.len() as u64 <= PAGE_LIMIT && pages.len() < 384);
            let name = format!("slot-{slot}-{:04}.page", pages.len());
            if let Some(dir) = out {
                write(dir, &name, bytes).unwrap();
            }
            pages.push(Page {
                slot,
                name,
                kind,
                digest: Sha256::digest(bytes).into(),
            });
        };
        let mut data = Vec::with_capacity(PAGE_LIMIT as usize);
        for n in 0..chats {
            let chat = usize::from(view.dialog) + n;
            writeln!(data, "C {slot} {chat} Synthetic chat {chat}").unwrap();
            for m in 1..=10 {
                let id = view.anchor as usize - 10 + n * 10 + m;
                writeln!(data, "M {slot} {chat} {id} Synthetic message {id}").unwrap();
            }
            if n % 37 == 0 {
                writeln!(data, "D {slot} {chat} {} {}", view.cursor, view.draft).unwrap();
            }
            if (n == 0 && view.pending) || (n != 0 && n % 71 == 0) {
                writeln!(data, "P {slot} {chat} {n} Synthetic pending {n}").unwrap();
            }
            if n % 128 == 127 || n + 1 == chats {
                push(Kind::History, &data);
                data.clear();
            }
        }
        if full {
            // Independent binary PPM thumbnails in account-local packs.
            let thumbs = chats.div_ceil(4);
            for kind in [Kind::Media, Kind::Emoji] {
                for n in 0..thumbs {
                    data.extend_from_slice(THUMB);
                    for row in 0..32 {
                        let color = [
                            slot | ((kind == Kind::Emoji) as u8) << 7,
                            (n >> 8) as u8 + row * 4,
                            n as u8,
                        ];
                        data.extend_from_slice(&color.repeat(32));
                    }
                    if n % 64 == 63 || n + 1 == thumbs {
                        push(kind, &data);
                        data.clear();
                    }
                }
            }
            // One 3 MiB RGB wallpaper per slot in sixteen contiguous bands.
            data.extend_from_slice(THEME);
            for y in 0_u16..1024 {
                data.extend_from_slice(&[slot, (y >> 8) as u8, y as u8].repeat(1024));
                if y % 64 == 63 {
                    push(Kind::Theme, &data);
                    data.clear();
                }
            }
        }
        push(Kind::Unknown, b"synthetic extension v2");
    }
    if let Some(dir) = out {
        paths::sync_dir(dir).unwrap();
    }
    pages
}
