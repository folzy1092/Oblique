// SPDX-License-Identifier: GPL-3.0-or-later
//! The signed receipt is both commit point and persistent replay floor.
//! An uncommitted payload is never usable. Unexpected files block updates.
//!
//! The next receipt is saved as TEMP before the payload copy begins, and its
//! rename to RECEIPT commits both. Before TEMP appears, LOCK records its
//! digest. A payload may be replaced only next to that very TEMP. If RECEIPT
//! has the digest, the copy was published and only LOCK is out of date.

use std::{
    fs::{File, TryLockError},
    io::{ErrorKind, Read, Seek, Write},
};

use cap_std::fs::Dir;
use ring::digest::{SHA256, digest};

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

type Digest = [u8; 32];

/// The content of LOCK. Its length tells which parts are present, so a torn
/// write can only damage the digest, and no file that needs it exists yet.
#[derive(Clone, Copy)]
struct Phase {
    /// A missing RECEIPT is an error, not a first use.
    committed: bool,
    /// The receipt whose payload copy has begun.
    copying: Option<Digest>,
}

impl Phase {
    fn read(mut lock: &File) -> Result<Self, Error> {
        let len = lock.metadata()?.len();
        let copying = match len {
            0 | 1 => None,
            32 | 33 => {
                let mut digest = Digest::default();
                lock.rewind()?;
                lock.read_exact(&mut digest)?;
                Some(digest)
            }
            _ => return Err(Error::State),
        };
        Ok(Self {
            committed: len % 2 == 1,
            copying,
        })
    }

    fn write(self, mut lock: &File) -> Result<(), Error> {
        let digest = self.copying.as_ref().map_or(&[][..], |digest| digest);
        lock.set_len(digest.len() as u64 + u64::from(self.committed))?;
        lock.rewind()?;
        lock.write_all(digest)?;
        lock.sync_all()?;
        Ok(())
    }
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

    /// The receipt is published. A crash can leave the phase behind it.
    pub(super) fn mark_committed(&self, dir: &Dir) -> Result<(), Error> {
        self.enter(
            dir,
            Phase {
                committed: true,
                copying: None,
            },
        )
    }

    /// Every rename and removal so far must reach the disk before the phase
    /// that relies on it, and the phase before any later file.
    fn enter(&self, dir: &Dir, phase: Phase) -> Result<(), Error> {
        files::sync_dir(dir)?;
        phase.write(self.lock.as_ref().ok_or(Error::State)?)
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
        let phase = Phase::read(&lock)?;
        let mut state = Snapshot {
            lock: Some(lock),
            last: None,
            pending: false,
            interrupted: None,
        };
        let mut published = None;
        let mut unfinished = None;
        for entry in dir.entries()? {
            match entry?.file_name().to_str() {
                Some(LOCK) => {}
                Some(RECEIPT) => {
                    // Expiry cannot erase the floor. Still authenticate the
                    // receipt and check its format and target.
                    let bytes = read_receipt(dir, RECEIPT)?;
                    state.last = Some(self.receipt(&bytes)?);
                    published = Some(sha256(&bytes));
                }
                Some(TEMP) => unfinished = Some(sha256(&read_unfinished(dir)?)),
                Some(PAYLOAD) => state.pending = true,
                _ => return Err(Error::State),
            }
        }
        if unfinished.is_some() {
            // The payload starts only once its complete receipt is on disk.
            // Without a payload TEMP may be cut short, and nothing is at stake.
            // The digest also covers a copy whose key is no longer trusted.
            if phase.copying.is_none()
                || phase.copying == published
                || (state.pending && phase.copying != unfinished)
            {
                return Err(Error::State);
            }
            state.interrupted = Some(Interrupted {
                payload: std::mem::take(&mut state.pending),
            });
        }
        if state.last.is_none() && (phase.committed || state.pending) {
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

fn sha256(bytes: &[u8]) -> Digest {
    let mut value = Digest::default();
    value.copy_from_slice(digest(&SHA256, bytes).as_ref());
    value
}

fn read_receipt(dir: &Dir, name: &str) -> Result<Vec<u8>, Error> {
    read_private(files::private_file(dir, name)?)
}

fn read_private(file: File) -> Result<Vec<u8>, Error> {
    files::read_small(file, SIGNATURE_LEN + MAX_JSON).map_err(|_| Error::State)
}

/// An empty TEMP may not even have its access list. It holds nothing to read
/// or to lose, and its digest never matches a receipt that has a payload.
fn read_unfinished(dir: &Dir) -> Result<Vec<u8>, Error> {
    match files::leftover(dir, TEMP)? {
        Some(file) => read_private(file),
        None => Ok(Vec::new()),
    }
}

/// Remove TEMP last, so a second interruption leaves the same known state.
fn remove_uncommitted(dir: &Dir, payload: bool, step: &mut impl FnMut(Step)) -> Result<(), Error> {
    if payload {
        files::leftover(dir, PAYLOAD)?;
        dir.remove_file(PAYLOAD)?;
        files::sync_dir(dir)?;
        step(Step::PayloadRemoved);
    } else if !matches!(dir.symlink_metadata(PAYLOAD), Err(e) if e.kind() == ErrorKind::NotFound) {
        // Creation failed but left a file behind, for example when Windows
        // refused its access list. Without TEMP it would block updates.
        return Err(Error::State);
    }
    files::leftover(dir, TEMP)?;
    dir.remove_file(TEMP)?;
    files::sync_dir(dir)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Step {
    PayloadRemoved,
    CopyRecorded,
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
            remove_uncommitted(dir, left.payload, &mut step)?;
        }
        state.enter(
            dir,
            Phase {
                committed: state.last.is_some(),
                copying: Some(sha256(&self.receipt)),
            },
        )?;
        step(Step::CopyRecorded);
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
