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

#[cfg(windows)]
pub(crate) use oblique_windows_shell::{MediaFileRead, MediaFileVersion};

// Other filesystems keep the full decoder pass until a version that can
// detect concurrent writes and mapped updates is available for them.
#[cfg(not(windows))]
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct MediaFileVersion;

#[cfg(not(windows))]
pub(crate) struct MediaFileRead;

#[cfg(not(windows))]
impl MediaFileRead {
    pub fn open(_: &File, _: u64) -> Option<Self> {
        None
    }

    pub fn version(&self) -> MediaFileVersion {
        MediaFileVersion
    }

    pub fn stable(&self) -> bool {
        false
    }
}

#[cfg(not(windows))]
impl Drop for MediaFileRead {
    fn drop(&mut self) {
        // Match the explicit guard-release contract; open never acquires a handle here.
    }
}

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
            || (cfg!(windows) && name.ends_with([' ', '.']))
            || name
                .chars()
                .any(|c| hidden_char(c) && !(cfg!(unix) && matches!(c, '\u{200c}' | '\u{200d}')))
            || label(name)
                .trim_end_matches([' ', '.'])
                .eq_ignore_ascii_case("tdata")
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

// Retain a bounded FLAC metadata prefix, skipping optional oversized pictures by
// their declared physical length. The reader sees a contiguous logical stream:
// STREAMINFO and retained blocks, then the original, untouched audio frames.
// FLAC seek-table offsets are relative to the first audio frame, so remain valid.
fn flac_prefix(
    file: &mut File,
    size: u64,
    ticket: u64,
    active: &AtomicU64,
) -> Result<Option<(Vec<u8>, u64)>, Failure> {
    if size < 4 {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(0))?;
    let mut magic = [0; 4];
    file.read_exact(&mut magic)?;
    if &magic != b"fLaC" {
        return Ok(None);
    }
    // Reserve room for the format reader's buffered first audio frame.
    const RETAINED_LIMIT: usize = HEADER_BYTES as usize - 64 * 1024;
    const PICTURE_LIMIT: usize = 1024 * 1024 + 64 * 1024;
    const BLOCK_LIMIT: usize = 256;
    let mut prefix = magic.to_vec();
    let mut physical = 4u64;
    let mut last_retained = 0;
    for i in 0..BLOCK_LIMIT {
        if ticket != active.load(Ordering::Acquire) {
            return Err(Failure::Cancelled);
        }
        if physical + 4 > size {
            return Err(Failure::Format);
        }
        file.seek(SeekFrom::Start(physical))?;
        let mut header = [0; 4];
        file.read_exact(&mut header)?;
        let last_block = header[0] & 0x80 != 0;
        let kind = header[0] & 0x7f;
        let len = u32::from_be_bytes([0, header[1], header[2], header[3]]) as usize;
        let end = physical + 4 + len as u64;
        if end > size
            || (i == 0 && (kind != 0 || len != 34))
            || (i != 0 && kind == 0)
            || kind == 127
        {
            return Err(Failure::Format);
        }
        let retained = prefix.len() + 4 + len;
        if kind == 6 && (len > PICTURE_LIMIT || retained > RETAINED_LIMIT) {
            // No read or allocation for this optional picture, even when it is the final block.
        } else {
            if retained > RETAINED_LIMIT {
                return Err(Failure::TooLarge);
            }
            last_retained = prefix.len();
            header[0] &= 0x7f;
            prefix.extend(header);
            let start = prefix.len();
            prefix.resize(retained, 0);
            file.read_exact(&mut prefix[start..])?;
        }
        physical = end;
        // Header's last flag was stripped only on the retained copy above.
        // The original flag is observed independently before modifying that copy.
        if last_block {
            prefix[last_retained] |= 0x80;
            if physical >= size {
                return Err(Failure::Format);
            }
            return Ok(Some((prefix, physical)));
        }
    }
    Err(Failure::TooLarge)
}

/// Read budget applies even to codecs that do not enforce metadata options.
/// The exposed range excludes leading ID3 and omitted FLAC artwork. No read
/// or seek may pass the original end, including when a file grows during playback.
pub(crate) struct Source {
    file: File,
    base: u64,
    prefix: Vec<u8>,
    length: u64,
    position: u64,
    read_bytes: u64,
    pub streaming: Arc<AtomicBool>,
    #[cfg(test)]
    pub physical_reads: Arc<AtomicU64>,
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
        let (prefix, base) = if base == 0 {
            flac_prefix(&mut file, size, ticket, &active)?.unwrap_or_default()
        } else {
            (Vec::new(), base)
        };
        file.seek(SeekFrom::Start(base))?;
        let length = size.checked_sub(base).ok_or(Failure::Format)? + prefix.len() as u64;
        Ok(Self {
            file,
            base,
            prefix,
            length,
            position: 0,
            read_bytes: 0,
            streaming: Default::default(),
            #[cfg(test)]
            physical_reads: Default::default(),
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
        let read = if self.position < self.prefix.len() as u64 {
            let start = self.position as usize;
            let n = count.min(self.prefix.len() - start);
            buf[..n].copy_from_slice(&self.prefix[start..start + n]);
            n
        } else {
            let n = self.file.read(&mut buf[..count])?;
            #[cfg(test)]
            self.physical_reads.fetch_add(n as u64, Ordering::Relaxed);
            n
        };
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
        let physical = self.base + pos.saturating_sub(self.prefix.len() as u64);
        self.file.seek(SeekFrom::Start(physical))?;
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

#[cfg(test)]
#[path = "input_review.rs"]
mod input_review;
