// SPDX-License-Identifier: GPL-3.0-or-later
//! The signed receipt is both commit point and persistent replay floor.
//! An uncommitted payload is never usable. Unexpected files block updates.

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
        };
        for entry in dir.entries()? {
            match entry?.file_name().to_str() {
                Some(LOCK) => {}
                Some(RECEIPT) => {
                    let bytes = files::read_small(
                        files::private_file(dir, RECEIPT)?,
                        SIGNATURE_LEN + MAX_JSON,
                    )?;
                    let (sig, raw) = bytes
                        .split_at_checked(SIGNATURE_LEN as usize)
                        .ok_or(Error::State)?;
                    // Expiry cannot erase the floor. Still authenticate the
                    // receipt and check its format, channel and target.
                    state.last = Some(self.authenticate(raw, sig).map_err(|_| Error::State)?);
                }
                Some(PAYLOAD) => state.pending = true,
                _ => return Err(Error::State),
            }
        }
        if marker > 1 || (state.last.is_none() && (marker != 0 || state.pending)) {
            return Err(Error::State);
        }
        Ok(state)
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

impl VerifiedUpdate {
    pub(super) fn commit(mut self) -> Result<(), Error> {
        let dir = &self.dir;
        files::check_private_dir(dir)?;
        let state = self.verifier.snapshot(dir, Access::Commit)?;
        self.verifier.check_newer(&self.release, &state)?;

        // Only remove files this transaction actually created. No input name
        // or JSON field participates in any write, rename or remove operation.
        let mut staged = files::create(dir, PAYLOAD)?;
        let mut created_temp = false;
        let publish = (|| {
            check_bytes(&mut self.source, &self.release, &mut staged)?;
            staged.sync_all()?;
            check_bytes(&mut staged, &self.release, std::io::sink())?;
            let mut temp = files::create(dir, TEMP)?;
            created_temp = true;
            temp.write_all(&self.receipt)?;
            temp.sync_all()?;
            drop(temp);
            files::sync_dir(dir)?;
            self.release.check_time(now()?)?;
            files::check_private_dir(dir)?;
            dir.rename(TEMP, dir, RECEIPT)?;
            Ok::<(), Error>(())
        })();
        drop(staged);
        if let Err(err) = publish {
            if created_temp {
                dir.remove_file(TEMP)?;
            }
            dir.remove_file(PAYLOAD)?;
            files::sync_dir(dir)?;
            return Err(err);
        }
        // Never clean up after successful publication, even on a sync error.
        // A missing receipt after a successful stage must block further use.
        let lock = state.lock.as_ref().ok_or(Error::State)?;
        lock.set_len(1)?;
        lock.sync_all()?;
        files::sync_dir(dir)
    }
}
