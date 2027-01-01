// SPDX-License-Identifier: GPL-3.0-or-later
//! Read a small document for preview from the handle the user selected.
//!
//! This is an offline input adapter, not permission to transmit anything.
//! The caller owns picker provenance, account/peer fencing and consent to the
//! exact staged bytes. Give the worker exclusive use of the handle cursor.
//! Run on a blocking worker: cancellation can stop the
//! next read, but cannot interrupt an OS read already in flight.
//!
//! Never reopen a path. Two bounded passes on one open file check content,
//! length and (when offered by the filesystem) last modification time. These
//! are consistency checks, not a lock or an atomic snapshot of concurrent
//! writers. The later upload must use the staged bytes, not read the file again.

use std::{
    fs::File,
    io::{Read, Seek},
    time::SystemTime,
};
use zeroize::Zeroizing;

const LIMIT: usize = 256 * 1024;
const BLOCK: usize = 8192;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SelectionError {
    NoLongerAllowed,
    NotRegular,
    Empty,
    TooLarge,
    Changed,
    Unreadable,
    NoMemory,
}

/// No derived debug/clone and no mutable view. A caller can move the zeroizing
/// buffer into the separate immutable upload stage without copying it.
pub struct SelectedBytes(Zeroizing<Vec<u8>>);

impl SelectedBytes {
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    pub fn into_buffer(self) -> Zeroizing<Vec<u8>> {
        self.0
    }
}

impl std::fmt::Debug for SelectedBytes {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("SelectedBytes([redacted])")
    }
}

fn allowed(check: &mut impl FnMut() -> bool) -> Result<(), SelectionError> {
    check().then_some(()).ok_or(SelectionError::NoLongerAllowed)
}

fn stamp(file: &File) -> Result<(u64, Option<SystemTime>), SelectionError> {
    let info = file.metadata().map_err(|_| SelectionError::Unreadable)?;
    if !info.is_file() {
        return Err(SelectionError::NotRegular);
    }
    Ok((info.len(), info.modified().ok()))
}

fn read(
    file: &mut File,
    out: &mut [u8],
    check: &mut impl FnMut() -> bool,
) -> Result<usize, SelectionError> {
    allowed(check)?;
    let count = file.read(out).map_err(|_| SelectionError::Unreadable)?;
    allowed(check)?;
    Ok(count)
}

fn end(file: &mut File, check: &mut impl FnMut() -> bool) -> Result<(), SelectionError> {
    let mut next = Zeroizing::new([0u8; 1]);
    if read(file, &mut next[..], check)? != 0 {
        return Err(SelectionError::Changed);
    }
    Ok(())
}

/// Consumes the selected handle; returns either the complete checked bytes or
/// a content-free reason. No path, network, persistent file or automatic retry.
pub fn read_selected(
    mut file: File,
    mut check: impl FnMut() -> bool,
) -> Result<SelectedBytes, SelectionError> {
    allowed(&mut check)?;
    let initial = stamp(&file)?;
    if initial.0 == 0 {
        return Err(SelectionError::Empty);
    }
    if initial.0 > LIMIT as u64 {
        return Err(SelectionError::TooLarge);
    }
    let size = initial.0 as usize;
    file.rewind().map_err(|_| SelectionError::Unreadable)?;
    let mut bytes = Zeroizing::new(Vec::new());
    bytes
        .try_reserve_exact(size)
        .map_err(|_| SelectionError::NoMemory)?;
    bytes.resize(size, 0);
    let mut offset = 0;
    while offset < size {
        let until = (offset + BLOCK).min(size);
        let count = read(&mut file, &mut bytes[offset..until], &mut check)?;
        if count == 0 {
            return Err(SelectionError::Changed);
        }
        offset += count;
    }
    end(&mut file, &mut check)?;
    if stamp(&file)? != initial {
        return Err(SelectionError::Changed);
    }

    file.rewind().map_err(|_| SelectionError::Unreadable)?;
    let mut sample = Zeroizing::new([0; BLOCK]);
    offset = 0;
    while offset < size {
        let take = (size - offset).min(BLOCK);
        let count = read(&mut file, &mut sample[..take], &mut check)?;
        if count == 0 || bytes[offset..offset + count] != sample[..count] {
            return Err(SelectionError::Changed);
        }
        offset += count;
    }
    end(&mut file, &mut check)?;
    if stamp(&file)? != initial {
        return Err(SelectionError::Changed);
    }
    allowed(&mut check)?;
    Ok(SelectedBytes(bytes))
}
