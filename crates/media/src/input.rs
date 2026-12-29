// SPDX-License-Identifier: GPL-3.0-or-later
//! Resolve only explicit regular files. Do not follow links, scan directories,
//! load neighbouring files or pass paths to OS launchers / remote services.

use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
#[cfg(unix)]
use cap_std::fs::OpenOptionsExt;
use cap_std::fs::{Dir, Metadata, OpenOptions};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Component, Path},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use symphonia::core::io::MediaSource;

use crate::Failure;

pub(crate) const AUDIO: &[&str] = &["wav", "mp3", "flac"];
pub(crate) const MAX_BYTES: u64 = 512 * 1024 * 1024;
pub(crate) const HEADER_BYTES: u64 = 2 * 1024 * 1024;

fn hidden_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

pub(crate) fn label(value: &str) -> String {
    value
        .trim()
        .chars()
        .filter(|&c| !hidden_char(c))
        .take(160)
        .collect()
}

pub(crate) fn validate(path: &Path, extensions: &[&str]) -> Result<(), Failure> {
    if !path.is_absolute()
        || path.as_os_str().len() > 4096
        || path.to_string_lossy().starts_with("//")
    {
        return Err(Failure::Path);
    }
    for component in path.components() {
        let name = match component {
            Component::Normal(name) => name.to_str().ok_or(Failure::Path)?,
            Component::RootDir => continue,
            #[cfg(windows)]
            Component::Prefix(prefix) if matches!(prefix.kind(), std::path::Prefix::Disk(_)) => {
                continue;
            }
            _ => return Err(Failure::Path),
        };
        if name.contains([':', '/', '\\'])
            || name.ends_with([' ', '.'])
            || name.chars().any(hidden_char)
            || name.eq_ignore_ascii_case("tdata")
        {
            return Err(Failure::Path);
        }
        let stem = name
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_ascii_uppercase();
        if matches!(
            stem.as_str(),
            "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$"
        ) || ["LPT", "COM"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|s| {
                matches!(
                    s,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        }) {
            return Err(Failure::Path);
        }
    }
    if !path
        .extension()
        .is_some_and(|ext| extensions.iter().any(|s| ext.eq_ignore_ascii_case(s)))
    {
        return Err(Failure::Format);
    }
    Ok(())
}

fn forbidden(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt as _;
        // Junctions, other reparse points and offline placeholders.
        if meta.file_attributes() & (0x400 | 0x1000) != 0 {
            return true;
        }
    }
    meta.is_symlink()
}

fn verify(before: &Metadata, after: &Metadata) -> Result<(), Failure> {
    if forbidden(after) {
        return Err(Failure::Path);
    }
    #[cfg(unix)]
    if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
        return Err(Failure::Path);
    }
    #[cfg(not(unix))]
    let _ = before;
    Ok(())
}

pub(crate) fn open(path: &Path) -> Result<(File, u64), Failure> {
    validate(path, AUDIO)?;
    let root = path.ancestors().last().ok_or(Failure::Path)?;
    let parent = path.parent().ok_or(Failure::Path)?;
    // A mapped network share may have a normal drive letter. Check the
    // volume class on the playback worker, before every open or seek.
    #[cfg(windows)]
    oblique_windows_shell::require_local_drive(root).map_err(|_| Failure::Path)?;
    let mut dir = Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
    for component in parent.components() {
        if let Component::Normal(name) = component {
            let before = dir.symlink_metadata(name)?;
            if forbidden(&before) || !before.is_dir() {
                return Err(Failure::Path);
            }
            dir = dir.open_dir_nofollow(name)?;
            verify(&before, &dir.dir_metadata()?)?;
        }
    }
    let name = path.file_name().ok_or(Failure::Path)?;
    let before = dir.symlink_metadata(name)?;
    if forbidden(&before) || !before.is_file() {
        return Err(Failure::Path);
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    let file = dir.open_with(name, &options)?;
    let after = file.metadata()?;
    verify(&before, &after)?;
    if !after.is_file() || after.nlink() != 1 {
        return Err(Failure::Path);
    }
    if after.len() > MAX_BYTES {
        return Err(Failure::TooLarge);
    }
    if after.len() < 12 {
        return Err(Failure::Format);
    }
    Ok((file.into_std(), after.len()))
}

/// Read budget applies even to codecs that do not enforce metadata options.
/// The exposed address range excludes any leading ID3 tag. No read or seek
/// may pass the original end, including when a file grows during playback.
pub(crate) struct Source {
    file: File,
    base: u64,
    length: u64,
    position: u64,
    read_bytes: u64,
    pub streaming: Arc<AtomicBool>,
    ticket: u64,
    active: Arc<AtomicU64>,
}

impl Source {
    pub fn new(
        mut file: File,
        size: u64,
        base: u64,
        ticket: u64,
        active: Arc<AtomicU64>,
    ) -> Result<Self, Failure> {
        file.seek(SeekFrom::Start(base))?;
        Ok(Self {
            file,
            base,
            length: size.checked_sub(base).ok_or(Failure::Format)?,
            position: 0,
            read_bytes: 0,
            streaming: Default::default(),
            ticket,
            active,
        })
    }

    fn check(&self) -> io::Result<()> {
        if self.ticket != self.active.load(Ordering::Acquire) {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        Ok(())
    }
}

impl Read for Source {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        if buf.is_empty() || self.position == self.length {
            return Ok(0);
        }
        let limit = if self.streaming.load(Ordering::Acquire) {
            self.length * 3 + HEADER_BYTES
        } else {
            HEADER_BYTES
        };
        let count = (self.length - self.position)
            .min(limit.saturating_sub(self.read_bytes))
            .min(buf.len() as u64) as usize;
        if count == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let read = self.file.read(&mut buf[..count])?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.position += read as u64;
        self.read_bytes += read as u64;
        Ok(read)
    }
}

impl Seek for Source {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.check()?;
        let pos = match from {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
            SeekFrom::End(delta) => self.length.checked_add_signed(delta),
        }
        .filter(|&p| p <= self.length)
        .ok_or(io::ErrorKind::InvalidInput)?;
        self.file.seek(SeekFrom::Start(self.base + pos))?;
        self.position = pos;
        Ok(pos)
    }
}

impl MediaSource for Source {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.length)
    }
}
