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
                    Access::Commit => files::create(dir, LOCK)?,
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
            // The copy starts only after a complete receipt is on disk. A torn
            // receipt next to a payload, or one that is not newer than the
            // committed release, was not left by an interrupted operation.
            if state.pending {
                let next = self.receipt(&bytes)?;
                if state
                    .last
                    .as_ref()
                    .is_some_and(|last| next.sequence <= last.sequence)
                {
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
        if let Some(last) = &state.last {
            let (floor, _) = version(&last.version).ok_or(Error::State)?;
            if candidate <= floor
                || next.sequence <= last.sequence
                || next.issued_at < last.issued_at
            {
                return Err(Error::Replay);
            }
        }
        if state.pending {
            return Err(Error::Pending);
        }
        next.check_time(now()?)
    }
}

fn read_receipt(dir: &Dir, name: &str) -> Result<Vec<u8>, Error> {
    files::read_small(files::private_file(dir, name)?, SIGNATURE_LEN + MAX_JSON)
        .map_err(|_| Error::State)
}

/// Remove TEMP last, so a second interruption leaves the same known state.
fn remove_uncommitted(dir: &Dir, payload: bool) -> Result<(), Error> {
    if payload {
        dir.remove_file(PAYLOAD)?;
        files::sync_dir(dir)?;
    }
    dir.remove_file(TEMP)?;
    files::sync_dir(dir)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Step {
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

        // Only remove files of an unfinished transaction, this one or the one
        // recognized above. No input name or JSON field participates in any
        // write, rename or remove operation.
        if let Some(left) = state.interrupted {
            remove_uncommitted(dir, left.payload)?;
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
            remove_uncommitted(dir, created_payload)?;
            return Err(err);
        }
        step(Step::Published);
        // Never clean up after successful publication, even on a sync error.
        // A missing receipt after a successful stage must block further use.
        let lock = state.lock.as_ref().ok_or(Error::State)?;
        lock.set_len(1)?;
        lock.sync_all()?;
        files::sync_dir(dir)
    }
}
