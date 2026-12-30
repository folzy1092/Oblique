// SPDX-License-Identifier: GPL-3.0-or-later
//! Interrupted profile creation. The marker is published and locked before
//! redb writes anything. Older new-*.part files have no provenance and are
//! never candidates. There is no directory scan or path read from disk.
use super::{
    Dir, Error, FollowSymlinks, OpenOptions, OpenOptionsFollowExt, PROFILE_NAME, random,
    revalidate_directory,
};
use cap_std::fs::{File, OpenOptionsExt};
use std::io::{self, Read, Write};

const MARKER: &str = "oblique-create-v1.lock";
const MAGIC: &[u8; 16] = b"oblique-stage-v1";

pub(super) fn options(create: bool, stage: bool) -> OpenOptions {
    let mut opt = OpenOptions::new();
    opt.read(true)
        .write(true)
        .create_new(create)
        .follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        let _ = stage;
        opt.mode(0o600)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    #[cfg(windows)]
    {
        opt.share_mode(0);
        if stage {
            // GENERIC_READ | GENERIC_WRITE | DELETE, never for profile.redb.
            opt.access_mode(0xc001_0000);
        }
    }
    opt
}

#[cfg(unix)]
fn identity(meta: &cap_std::fs::Metadata) -> io::Result<[u8; 32]> {
    use cap_std::fs::MetadataExt;
    if !meta.is_file() || meta.nlink() != 1 || !super::private_permissions(meta) || meta.ino() == 0
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // On filesystems without a birth time, dev+ino only identify the file
    // while its original handle remains open. Never recover one by name.
    let birth = meta
        .created()
        .ok()
        .and_then(|t| t.into_std().duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |t| t.as_nanos());
    let mut id = [0; 32];
    id[..8].copy_from_slice(&meta.dev().to_le_bytes());
    id[8..16].copy_from_slice(&meta.ino().to_le_bytes());
    id[16..].copy_from_slice(&birth.to_le_bytes());
    Ok(id)
}

struct Part {
    file: std::fs::File,
    id: [u8; 32],
}

impl Part {
    fn persistent_id(&self) -> bool {
        // Unix saves the birth time here. On Windows the final eight bytes
        // contain the non-zero creation time required by private_stage_id.
        self.id[16..] != [0; 16]
    }

    fn open(dir: &Dir, name: &str, create: bool) -> io::Result<Self> {
        if create {
            revalidate_directory(dir)?;
        } else {
            let meta = dir.symlink_metadata(name)?;
            if !meta.is_file() || meta.is_symlink() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            #[cfg(windows)]
            {
                use cap_std::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
        }
        let file = dir.open_with(name, &options(create, true))?.into_std();
        #[cfg(windows)]
        let id = oblique_windows_shell::private_stage_id(&file)?;
        #[cfg(unix)]
        let id = identity(&cap_std::fs::Metadata::from_file(&file)?)?;
        let part = Self { file, id };
        if !create && !part.persistent_id() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok(part)
    }

    #[cfg(unix)]
    fn check(&self, dir: &Dir, name: &str) -> io::Result<()> {
        use cap_std::fs::{Metadata, MetadataExt};
        let entry = dir.symlink_metadata(name)?;
        let current = identity(&Metadata::from_file(&self.file)?)?;
        if self.id != current
            || !entry.is_file()
            || entry.nlink() != 1
            || self.id[..8] != entry.dev().to_le_bytes()
            || self.id[8..16] != entry.ino().to_le_bytes()
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    fn discard(self, dir: &Dir, name: &str) -> io::Result<()> {
        #[cfg(unix)]
        self.check(dir, name)?;
        revalidate_directory(dir)?;
        #[cfg(windows)]
        {
            let _ = name;
            oblique_windows_shell::discard_private_stage(self.file, self.id)
        }
        #[cfg(unix)]
        dir.remove_file(name)
    }

    fn publish(&self, dir: &Dir, name: &str, target: &str) -> io::Result<()> {
        #[cfg(unix)]
        self.check(dir, name)?;
        revalidate_directory(dir)?;
        #[cfg(windows)]
        {
            let _ = name;
            oblique_windows_shell::publish_stage(&self.file, target.as_ref())
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            rustix::fs::renameat_with(dir, name, dir, target, rustix::fs::RenameFlags::NOREPLACE)
                .map_err(Into::into)
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        {
            dir.hard_link(name, dir, target)?;
            revalidate_directory(dir)?;
            dir.remove_file(name)
        }
    }
}

fn stage_name(nonce: [u8; 16]) -> String {
    format!("oblique-create-v1-{:032x}.part", u128::from_le_bytes(nonce))
}

fn register(dir: &Dir, nonce: [u8; 16], data: &Part) -> io::Result<Part> {
    let tmp = format!("{}.lock", stage_name(nonce));
    let mut marker = Part::open(dir, &tmp, true)?;
    let result = (|| {
        if !marker.persistent_id() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        marker.file.try_lock().map_err(io::Error::from)?;
        marker.file.write_all(MAGIC)?;
        marker.file.write_all(&nonce)?;
        marker.file.write_all(&marker.id)?;
        marker.file.write_all(&data.id)?;
        marker.file.sync_all()?;
        #[cfg(windows)]
        let created = marker.file.metadata()?.created()?;
        marker.publish(dir, &tmp, MARKER)?;
        #[cfg(windows)]
        {
            use std::{fs::FileTimes, os::windows::fs::FileTimesExt};

            // NTFS can restore a deleted target's creation time when a
            // different file is renamed to that name. Keep the recorded
            // birth identity on our still-exclusive marker handle. Never
            // allow an identity change other than the tunneled birth time.
            let live = oblique_windows_shell::private_stage_id(&marker.file)?;
            if live[..24] != marker.id[..24] {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if live != marker.id {
                marker
                    .file
                    .set_times(FileTimes::new().set_created(created))?;
                marker.file.sync_all()?;
                if oblique_windows_shell::private_stage_id(&marker.file)? != marker.id {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        let _ = marker.discard(dir, &tmp);
        return Err(e);
    }
    Ok(marker)
}

pub(super) fn create<T>(
    dir: &Dir,
    init: impl FnOnce(File) -> Result<T, Error>,
) -> Result<T, Error> {
    if dir.symlink_metadata(PROFILE_NAME).is_ok() {
        return Err(Error::Unavailable);
    }
    let nonce = random()?;
    let name = stage_name(nonce);
    let stage = Part::open(dir, &name, true).map_err(|_| Error::Unavailable)?;
    let Ok(marker) = stage
        .persistent_id()
        .then(|| register(dir, nonce, &stage))
        .transpose()
    else {
        let _ = stage.discard(dir, &name);
        return Err(Error::Unavailable);
    };
    let result = (|| {
        #[cfg(unix)]
        dir.open(".")
            .and_then(|f| f.sync_all())
            .map_err(|_| Error::Unavailable)?;
        let file = stage.file.try_clone().map_err(|_| Error::Unavailable)?;
        let value = init(File::from_std(file)).map_err(|_| Error::Unavailable)?;
        stage
            .publish(dir, &name, PROFILE_NAME)
            .map_err(|_| Error::Unavailable)?;
        Ok(value)
    })();
    if result.is_err() {
        stage.discard(dir, &name).map_err(|_| Error::Unavailable)?;
    }
    // A successful publication is final even if marker cleanup is interrupted.
    if let Some(marker) = marker {
        let _ = marker.discard(dir, MARKER);
    }
    #[cfg(unix)]
    dir.open(".")
        .and_then(|f| f.sync_all())
        .map_err(|_| Error::Unavailable)?;
    result
}

pub(super) fn recover(dir: &Dir) {
    // Cleanup is optional. Missing, busy or unfamiliar files never prevent
    // opening an existing profile, nor do we follow a path supplied by a marker.
    let _ = recover_locked(dir);
}

fn recover_locked(dir: &Dir) -> io::Result<()> {
    revalidate_directory(dir)?;
    let mut marker = Part::open(dir, MARKER, false)?;
    marker.file.try_lock().map_err(io::Error::from)?;
    let mut bytes = [0; 96];
    if marker.file.metadata()?.len() != bytes.len() as u64 {
        return Ok(());
    }
    marker.file.read_exact(&mut bytes)?;
    if &bytes[..16] != MAGIC || bytes[32..64] != marker.id {
        return Ok(());
    }
    #[cfg(unix)]
    marker.check(dir, MARKER)?;
    let name = stage_name(bytes[16..32].try_into().unwrap());
    match Part::open(dir, &name, false) {
        Ok(data) => {
            if bytes[64..] != data.id {
                return Ok(());
            }
            // Apple uses one lock namespace for flock and redb's OFD ranges.
            // A second exclusive lock on a duplicate can conflict with our
            // own first lock. The full range below excludes both kinds of
            // holder there. On Linux the namespaces can be independent.
            #[cfg(not(target_vendor = "apple"))]
            data.file.try_lock().map_err(io::Error::from)?;
            #[cfg(unix)]
            let _ranges = {
                use redb::{StorageBackend, backends::FileBackend};
                use std::ops::Bound::Unbounded;
                let backend = FileBackend::new(data.file.try_clone()?);
                if !matches!(backend.try_lock_range(Unbounded, Unbounded), Ok(true)) {
                    return Ok(());
                }
                backend
            };
            data.discard(dir, &name)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    marker.discard(dir, MARKER)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
