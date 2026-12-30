// SPDX-License-Identifier: GPL-3.0-or-later
//! The signed receipt is both commit point and persistent replay floor.
//! An uncommitted payload is never usable. Unexpected files block updates.
//!
//! The next receipt is saved as TEMP before the payload copy begins, and its
//! rename to RECEIPT commits both. So a payload next to TEMP was interrupted
//! and is safe to remove. A payload without TEMP must match RECEIPT.

use std::{
    fs::{File, TryLockError},
    io::{ErrorKind, Write},
};

use cap_std::fs::Dir;

use crate::{
    Error, Release, VerifiedUpdate, Verifier, check_bytes, files,
    manifest::{MAX_JSON, SIGNATURE_LEN, version},
    now,
};

const LOCK: &str = "oblique-update-v1.lock";
const RECEIPT: &str = "oblique-update-v1.receipt";
const TEMP: &str = "oblique-update-v1.incomplete";
pub(super) const PAYLOAD: &str = "oblique-update-v1.pending";

pub(super) enum Access {
    Preview,
    Commit,
    Discard,
}

#[derive(Default)]
pub(super) struct Snapshot {
    lock: Option<File>,
    last: Option<Release>,
    pending: bool,
    interrupted: Option<Interrupted>,
}

/// Files left by a copy that never reached its commit point.
#[derive(Clone, Copy)]
struct Interrupted {
    payload: bool,
}

impl Snapshot {
    pub(super) fn staged_version(&self, dir: &Dir) -> Result<Option<String>, Error> {
        if !self.pending {
            return Ok(None);
        }
        let release = self.last.as_ref().ok_or(Error::State)?;
        let mut file = files::private_file(dir, PAYLOAD)?;
        check_bytes(&mut file, release, std::io::sink())?;
        Ok(Some(release.version.clone()))
    }

    /// From here on a missing receipt blocks updates. The receipt's own name
    /// must reach the disk first. A crash can leave the marker behind it.
    pub(super) fn mark_committed(&self, dir: &Dir) -> Result<(), Error> {
        files::sync_dir(dir)?;
        let lock = self.lock.as_ref().ok_or(Error::State)?;
        if lock.metadata()?.len() != 1 {
            lock.set_len(1)?;
            lock.sync_all()?;
        }
        Ok(())
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        if let Some(lock) = &self.lock {
            let _ = lock.unlock();
        }
    }
}

impl Verifier {
    pub(super) fn snapshot(&self, dir: &Dir, access: Access) -> Result<Snapshot, Error> {
        let lock = match dir.symlink_metadata(LOCK) {
            Ok(_) => files::private_file(dir, LOCK)?,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                if dir.entries()?.next().transpose()?.is_some() {
                    return Err(Error::State);
                }
                match access {
                    Access::Preview => return Ok(Snapshot::default()),
                    Access::Discard => return Err(Error::State),
                    Access::Commit => {
                        // Every later file is only recognized next to the lock,
                        // so its name must not reach the disk after theirs.
                        let lock = files::create(dir, LOCK)?;
                        files::sync_dir(dir)?;
                        lock
                    }
                }
            }
            Err(err) => return Err(err.into()),
        };
        lock.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => Error::Busy,
            TryLockError::Error(_) => Error::File,
        })?;
        let marker = lock.metadata()?.len();
        let mut state = Snapshot {
            lock: Some(lock),
            last: None,
            pending: false,
            interrupted: None,
        };
        let mut unfinished = None;
        for entry in dir.entries()? {
            match entry?.file_name().to_str() {
                Some(LOCK) => {}
                Some(RECEIPT) => {
                    // Expiry cannot erase the floor. Still authenticate the
                    // receipt and check its format and target.
                    state.last = Some(self.receipt(&read_receipt(dir, RECEIPT)?)?);
                }
                Some(TEMP) => unfinished = Some(read_receipt(dir, TEMP)?),
                Some(PAYLOAD) => state.pending = true,
                _ => return Err(Error::State),
            }
        }
        if let Some(bytes) = unfinished {
            // Before the first commit there is nothing to lose, even if this
            // build no longer trusts the key that signed the unfinished copy.
            // After it, the copy starts only once a complete newer receipt is
            // on disk and the committed payload is gone. Anything else was not
            // left by an interrupted operation.
            if state.pending
                && let Some(last) = &state.last
            {
                let next = self.receipt(&bytes)?;
                // Two releases with the same bytes are the same payload.
                if !follows(&next, last)? || (next.sha256 != last.sha256 && committed(dir, last)?) {
                    return Err(Error::State);
                }
            }
            state.interrupted = Some(Interrupted {
                payload: std::mem::take(&mut state.pending),
            });
        }
        if marker > 1 || (state.last.is_none() && (marker != 0 || state.pending)) {
            return Err(Error::State);
        }
        Ok(state)
    }

    fn receipt(&self, bytes: &[u8]) -> Result<Release, Error> {
        let (sig, raw) = bytes
            .split_at_checked(SIGNATURE_LEN as usize)
            .ok_or(Error::State)?;
        self.authenticate_any_channel(raw, sig)
            .map_err(|_| Error::State)
    }

    pub(super) fn check_newer(&self, next: &Release, state: &Snapshot) -> Result<(), Error> {
        let (candidate, _) = version(&next.version).ok_or(Error::Metadata)?;
        if candidate <= self.installed {
            return Err(Error::Replay);
        }
        if let Some(last) = &state.last
            && !follows(next, last)?
        {
            return Err(Error::Replay);
        }
        if state.pending {
            return Err(Error::Pending);
        }
        next.check_time(now()?)
    }
}

/// The version, the sequence and the issue time may only move forward.
fn follows(next: &Release, last: &Release) -> Result<bool, Error> {
    let (candidate, _) = version(&next.version).ok_or(Error::Metadata)?;
    let (floor, _) = version(&last.version).ok_or(Error::State)?;
    Ok(candidate > floor && next.sequence > last.sequence && next.issued_at >= last.issued_at)
}

/// Whether the payload is the complete one that `last` describes.
fn committed(dir: &Dir, last: &Release) -> Result<bool, Error> {
    // A file left by a failed creation may not even pass the access check.
    if dir.symlink_metadata(PAYLOAD)?.len() != last.bytes {
        return Ok(false);
    }
    let mut file = files::private_file(dir, PAYLOAD)?;
    match check_bytes(&mut file, last, std::io::sink()) {
        Ok(()) => Ok(true),
        Err(Error::Integrity) => Ok(false),
        Err(err) => Err(err),
    }
}

fn read_receipt(dir: &Dir, name: &str) -> Result<Vec<u8>, Error> {
    files::read_small(files::private_file(dir, name)?, SIGNATURE_LEN + MAX_JSON)
        .map_err(|_| Error::State)
}

/// Remove TEMP last, so a second interruption leaves the same known state.
fn remove_uncommitted(dir: &Dir, payload: bool, step: &mut impl FnMut(Step)) -> Result<(), Error> {
    if payload {
        dir.remove_file(PAYLOAD)?;
        files::sync_dir(dir)?;
        step(Step::PayloadRemoved);
    } else if !matches!(dir.symlink_metadata(PAYLOAD), Err(e) if e.kind() == ErrorKind::NotFound) {
        // Creation failed but left a file behind, for example when Windows
        // refused its access list. Without TEMP it would block updates.
        return Err(Error::State);
    }
    dir.remove_file(TEMP)?;
    files::sync_dir(dir)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Step {
    PayloadRemoved,
    ReceiptCreated,
    ReceiptSaved,
    PayloadCreated,
    PayloadSaved,
    Published,
}

impl VerifiedUpdate {
    /// `step` runs between durable operations. Tests stop there to reproduce
    /// a power loss, which skips the ordinary error cleanup.
    pub(super) fn commit(mut self, mut step: impl FnMut(Step)) -> Result<(), Error> {
        let dir = &self.dir;
        files::check_private_dir(dir)?;
        let state = self.verifier.snapshot(dir, Access::Commit)?;
        self.verifier.check_newer(&self.release, &state)?;

        // A discarded payload may still be on disk after a crash. It must be
        // gone before TEMP appears, or it would look committed next to it.
        if state.last.is_some() {
            state.mark_committed(dir)?;
        } else {
            files::sync_dir(dir)?;
        }
        // Only remove files of an unfinished transaction, this one or the one
        // recognized above. No input name or JSON field participates in any
        // write, rename or remove operation.
        if let Some(left) = state.interrupted {
            remove_uncommitted(dir, left.payload, &mut step)?;
        }
        let mut temp = files::create(dir, TEMP)?;
        let mut created_payload = false;
        let publish = (|| {
            step(Step::ReceiptCreated);
            temp.write_all(&self.receipt)?;
            temp.sync_all()?;
            files::sync_dir(dir)?;
            step(Step::ReceiptSaved);
            let mut staged = files::create(dir, PAYLOAD)?;
            created_payload = true;
            step(Step::PayloadCreated);
            check_bytes(&mut self.source, &self.release, &mut staged)?;
            staged.sync_all()?;
            check_bytes(&mut staged, &self.release, std::io::sink())?;
            files::sync_dir(dir)?;
            step(Step::PayloadSaved);
            self.release.check_time(now()?)?;
            files::check_private_dir(dir)?;
            Ok::<(), Error>(())
        })();
        // Windows cannot rename or remove a file while this handle is open.
        drop(temp);
        if let Err(err) = publish.and_then(|()| Ok(dir.rename(TEMP, dir, RECEIPT)?)) {
            remove_uncommitted(dir, created_payload, &mut step)?;
            return Err(err);
        }
        step(Step::Published);
        // Never clean up after successful publication, even on a sync error.
        state.mark_committed(dir)
    }
}
