// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline verification only. No download, archive extraction, execution or installation.
//! Invoke on a worker. The application supplies a dedicated private state directory.
#![forbid(unsafe_code)]

mod files;
mod manifest;
mod state;

#[cfg(test)]
mod tests;

use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use cap_std::fs::Dir;
use manifest::{Platform, Release};
use ring::digest;
use semver::Version;
use thiserror::Error;

// Only owner-approved Oblique release public keys belong here. Never allow
// manifests, environment variables, user settings or file pickers to set trust.
const OWNER_PUBLIC_KEYS: &[[u8; 32]] = &[];

#[derive(Debug, Error, PartialEq, Eq)]
pub enum Error {
    #[error("No Oblique release verification keys are configured")]
    NoTrustedKeys,
    #[error("This build has no supported release configuration")]
    UnsupportedBuild,
    #[error("Choose ordinary local files and a private Oblique update directory")]
    UnsafePath,
    #[error("An update file is unavailable or could not be saved")]
    File,
    #[error("The update metadata is malformed or exceeds the limit")]
    Metadata,
    #[error("The Oblique release signature could not be verified")]
    Signature,
    #[error("This release is for a different app, channel, platform or installer")]
    Identity,
    #[error("This release is outside its validity window")]
    Time,
    #[error("This release is out of date or has already been staged")]
    Replay,
    #[error("Installer length or SHA-256 differs from the signed release")]
    Integrity,
    #[error("Another update operation is in progress")]
    Busy,
    #[error("Update state is incomplete, invalid or belongs to another build")]
    State,
    #[error("A previously verified package is still staged")]
    Pending,
}

impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::File
    }
}

#[derive(Clone)]
pub struct Verifier {
    keys: Vec<[u8; 32]>,
    platform: Platform,
    installed: Version,
    channel: &'static str,
}

impl Verifier {
    /// Development builds deliberately fail before reading any paths.
    pub fn for_current_build() -> Result<Self, Error> {
        Self::new(
            OWNER_PUBLIC_KEYS,
            Platform::host(),
            env!("CARGO_PKG_VERSION"),
        )
    }

    fn new(keys: &[[u8; 32]], platform: Option<Platform>, version: &str) -> Result<Self, Error> {
        if keys.is_empty() {
            return Err(Error::NoTrustedKeys);
        }
        let platform = platform.ok_or(Error::UnsupportedBuild)?;
        let (installed, channel) = manifest::version(version).ok_or(Error::UnsupportedBuild)?;
        Ok(Self {
            keys: keys.to_vec(),
            platform,
            installed,
            channel,
        })
    }

    /// Read only the three selected files and existing update state. Dropping
    /// the result cancels the operation without persisting anything.
    pub fn verify(
        &self,
        manifest: &Path,
        signature: &Path,
        installer: &Path,
        private_state_dir: &Path,
    ) -> Result<VerifiedUpdate, Error> {
        let raw = files::read_small(files::selected(manifest)?, manifest::MAX_JSON)?;
        let sig = files::read_small(files::selected(signature)?, manifest::SIGNATURE_LEN)?;
        let release = self.authenticate(&raw, &sig)?;
        if installer.file_name() != Some(release.file.as_ref()) {
            return Err(Error::Identity);
        }
        let dir = files::private_dir(private_state_dir)?;
        let snapshot = self.snapshot(&dir, state::Access::Preview)?;
        self.check_newer(&release, &snapshot)?;
        drop(snapshot);

        let mut source = files::selected(installer)?;
        check_bytes(&mut source, &release, io::sink())?;
        release.check_time(now()?)?;
        Ok(VerifiedUpdate {
            verifier: self.clone(),
            release,
            receipt: [sig, raw].concat(),
            source,
            dir,
        })
    }

    /// Recover the version available for discard after a restart. This
    /// rechecks the signed receipt and bytes, including expired packages.
    pub fn staged_version(&self, private_state_dir: &Path) -> Result<Option<String>, Error> {
        let dir = files::private_dir(private_state_dir)?;
        let snapshot = self.snapshot(&dir, state::Access::Preview)?;
        snapshot.staged_version(&dir)
    }

    /// Explicitly discard a particular staged version. Preserve the signed
    /// high-water mark even if the release is now expired.
    pub fn discard_staged(&self, private_state_dir: &Path, version: &str) -> Result<(), Error> {
        let dir = files::private_dir(private_state_dir)?;
        let snapshot = self.snapshot(&dir, state::Access::Discard)?;
        if snapshot.staged_version(&dir)?.as_deref() != Some(version) {
            return Err(Error::State);
        }
        snapshot.mark_committed(&dir)?;
        dir.remove_file(state::PAYLOAD)?;
        files::sync_dir(&dir)
    }
}

#[must_use = "Display the verified release for confirmation or drop it to cancel"]
pub struct VerifiedUpdate {
    verifier: Verifier,
    release: Release,
    receipt: Vec<u8>,
    source: File,
    dir: Dir,
}

impl VerifiedUpdate {
    pub fn version(&self) -> &str {
        &self.release.version
    }

    pub fn source_commit(&self) -> &str {
        &self.release.source_commit
    }

    pub fn bytes(&self) -> u64 {
        self.release.bytes
    }

    /// Call only after explicit confirmation. Recheck the held file, clock
    /// and persistent replay floor, then publish a receipt for inert bytes.
    pub fn stage(self) -> Result<(), Error> {
        self.commit(|_| ())
    }
}

fn now() -> Result<u64, Error> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| Error::Time)
}

fn check_bytes(source: &mut File, release: &Release, mut output: impl Write) -> Result<(), Error> {
    if source.metadata()?.len() != release.bytes {
        return Err(Error::Integrity);
    }
    source.rewind()?;
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut remaining = release.bytes;
    let mut buffer = [0; 64 * 1024];
    while remaining > 0 {
        let chunk = remaining.min(buffer.len() as u64) as usize;
        let count = source.read(&mut buffer[..chunk])?;
        if count == 0 {
            return Err(Error::Integrity);
        }
        hash.update(&buffer[..count]);
        output.write_all(&buffer[..count])?;
        remaining -= count as u64;
    }
    if source.read(&mut buffer[..1])? != 0 || hex::encode(hash.finish()) != release.sha256 {
        return Err(Error::Integrity);
    }
    Ok(())
}
