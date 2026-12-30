// SPDX-License-Identifier: GPL-3.0-or-later
//! Resolve components individually under directory handles. Limit ambient path
//! authority to the local filesystem root and never follow a selected link.
use std::{
    ffi::OsStr,
    fs::{File, TryLockError},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, DirBuilder, Metadata, OpenOptions};
#[cfg(unix)]
use cap_std::fs::{DirBuilderExt, OpenOptionsExt};
use zeroize::Zeroizing;

use crate::Error;

pub(crate) type Identity = (u64, u64);

pub(crate) fn identity(meta: &Metadata) -> Identity {
    (meta.dev(), meta.ino())
}

fn safe_component(name: &OsStr) -> Result<(), Error> {
    let s = name.to_str().ok_or(Error::UnsafePath)?;
    if s.is_empty()
        || s.ends_with([' ', '.'])
        || s.contains([':', '/', '\\'])
        || s.chars().any(char::is_control)
    {
        return Err(Error::UnsafePath);
    }
    let stem = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].into_iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    }) {
        return Err(Error::UnsafePath);
    }
    Ok(())
}

/// Reject user-provided parent traversals before converting relative paths to
/// absolute paths. Only the explicit MawGram reader may select a tdata folder.
pub(crate) fn checked_path(path: &Path, allow_tdata: bool) -> Result<PathBuf, Error> {
    if path.as_os_str().is_empty()
        || path.components().any(|c| matches!(c, Component::ParentDir))
        || path.to_string_lossy().starts_with("//")
    {
        return Err(Error::UnsafePath);
    }
    #[cfg(windows)]
    {
        // Inspect the exact picker input first. Windows absolute-path
        // normalization may silently trim a trailing dot or space.
        for part in path.components() {
            match part {
                Component::Prefix(p) if !matches!(p.kind(), std::path::Prefix::Disk(_)) => {
                    return Err(Error::UnsafePath);
                }
                Component::Normal(name) => safe_component(name)?,
                _ => {}
            }
        }
    }
    let path = std::path::absolute(path)?;
    for c in path.components() {
        if let Component::Normal(name) = c {
            safe_component(name)?;
            if !allow_tdata && name.eq_ignore_ascii_case("tdata") {
                return Err(Error::UnsafePath);
            }
        }
    }
    if path.file_name().is_none() {
        return Err(Error::UnsafePath);
    }
    Ok(path)
}

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt as _;
        // All reparse points, including junctions and cloud placeholders.
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.is_symlink()
}

fn child(dir: &Dir, name: &OsStr) -> Result<Dir, Error> {
    let meta = dir.symlink_metadata(name)?;
    if is_link(&meta) || !meta.is_dir() {
        return Err(Error::UnsafePath);
    }
    let opened = dir.open_dir_nofollow(name)?;
    let after = opened.dir_metadata()?;
    #[cfg(unix)]
    if identity(&meta) != identity(&after) {
        return Err(Error::SourceChanged);
    }
    if is_link(&after) {
        return Err(Error::UnsafePath);
    }
    Ok(opened)
}

pub(crate) fn open_dir(path: &Path) -> Result<Dir, Error> {
    let root = path
        .ancestors()
        .last()
        .filter(|root| root.is_absolute())
        .ok_or(Error::UnsafePath)?;
    #[cfg(windows)]
    oblique_windows_shell::require_local_drive(root).map_err(|_| Error::UnsafePath)?;
    let mut dir = Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
    for component in path.components() {
        match component {
            Component::Normal(name) => dir = child(&dir, name)?,
            Component::ParentDir => return Err(Error::UnsafePath),
            _ => (),
        }
    }
    Ok(dir)
}

pub(crate) fn private_dir(path: &Path, create: bool) -> Result<Dir, Error> {
    let path = checked_path(path, false)?;
    let parent = open_dir(path.parent().ok_or(Error::UnsafePath)?)?;
    let name = path.file_name().ok_or(Error::UnsafePath)?;
    if create {
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        #[cfg(not(unix))]
        builder.recursive(false);
        match parent.create_dir_with(name, &builder) {
            Ok(()) => sync_dir(&parent)?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error.into()),
        }
    }
    let dir = child(&parent, name)?;
    private(&dir.dir_metadata()?)?;
    #[cfg(windows)]
    oblique_windows_shell::require_private(&dir).map_err(|_| Error::Permission)?;
    Ok(dir)
}

#[cfg(unix)]
fn private(meta: &Metadata) -> Result<(), Error> {
    use cap_std::fs::MetadataExt as _;
    if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
        return Err(Error::Permission);
    }
    Ok(())
}

#[cfg(not(unix))]
fn private(_: &Metadata) -> Result<(), Error> {
    // Windows checks the owner and DACL on the open handle instead.
    Ok(())
}

pub(crate) fn sync_dir(dir: &Dir) -> Result<(), Error> {
    // Directory handles may be O_PATH. Reopen "." for fsync on Unix.
    #[cfg(unix)]
    dir.open(".")?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Snapshot the caller's available bytes on the already opened volume.
/// A preview reserves no space. Check again before staging.
pub(crate) fn available_space(dir: &Dir) -> Result<u64, Error> {
    #[cfg(unix)]
    {
        let stat = rustix::fs::fstatvfs(dir).map_err(io::Error::from)?;
        stat.f_bavail.checked_mul(stat.f_frsize).ok_or(Error::Io)
    }
    #[cfg(windows)]
    {
        Ok(oblique_windows_shell::available_space(dir)?)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = dir;
        Err(Error::Io)
    }
}

pub(crate) fn ensure_space(dir: &Dir, bytes: u64) -> Result<(), Error> {
    if available_space(dir)? < bytes {
        return Err(Error::NoSpace);
    }
    Ok(())
}

/// Fresh files are created with exclusive create, never truncate or replace.
pub(crate) fn create_new(dir: &Dir, name: &str) -> Result<File, Error> {
    safe_component(OsStr::new(name))?;
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create_new(true)
        .follow(FollowSymlinks::No);
    #[cfg(unix)]
    options.mode(0o600);
    #[cfg(windows)]
    {
        use cap_std::fs::OpenOptionsExt;
        // GENERIC_READ | GENERIC_WRITE | DELETE. A rejected stage can be
        // discarded without a second pathname lookup.
        options.access_mode(0xc001_0000);
        oblique_windows_shell::require_private(dir).map_err(|_| Error::Permission)?;
    }
    let file = dir.open_with(name, &options)?.into_std();
    #[cfg(windows)]
    if oblique_windows_shell::require_private(&file).is_err() {
        oblique_windows_shell::discard_empty_stage(file).map_err(|_| Error::CheckAfterRestart)?;
        return Err(Error::Permission);
    }
    Ok(file)
}

/// Only ordinary, single-link local files are opened. O_NONBLOCK avoids a
/// blocking FIFO open if an input is swapped after the metadata check.
fn open_file(dir: &Dir, name: &OsStr, private_file: bool) -> Result<(File, Metadata), Error> {
    safe_component(name)?;
    let before = dir.symlink_metadata(name)?;
    if is_link(&before) || !before.is_file() {
        return Err(Error::UnsafePath);
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    let file = dir.open_with(name, &options)?;
    let meta = file.metadata()?;
    #[cfg(unix)]
    if identity(&before) != identity(&meta) {
        return Err(Error::SourceChanged);
    }
    if !meta.is_file() || is_link(&meta) || meta.nlink() != 1 {
        return Err(Error::UnsafePath);
    }
    if private_file {
        private(&meta)?;
        #[cfg(windows)]
        oblique_windows_shell::require_private(&file).map_err(|_| Error::Permission)?;
    }
    Ok((file.into_std(), meta))
}

/// Match a checked single-link directory entry to a still-open stage. Keeping
/// the creating handle live prevents an unlinked object's ID from being reused.
pub(crate) fn same_stage(dir: &Dir, name: &OsStr, stage: &File) -> Result<bool, Error> {
    let (_, current) = open_file(dir, name, true)?;
    Ok(identity(&current) == identity(&Metadata::from_file(stage)?))
}

fn lock_error(error: TryLockError) -> Error {
    match error {
        TryLockError::WouldBlock => Error::Busy,
        TryLockError::Error(e) => e.into(),
    }
}

/// Files that Finder and Explorer add to any folder a user opens. They hold
/// view settings only. Ignore a plain file by name, never open or remove it.
/// The system can also delete one while the folder is being listed.
pub(crate) fn folder_metadata(dir: &Dir, name: &OsStr) -> bool {
    [".DS_Store", "desktop.ini", "Thumbs.db"]
        .iter()
        .any(|known| name.eq_ignore_ascii_case(known))
        && match dir.symlink_metadata(name) {
            Ok(meta) => meta.is_file() && !is_link(&meta),
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        }
}

pub(crate) const JOURNAL_LOCK: &str = "oblique-migration-v1.lock";

pub(crate) fn journal_lock(
    dir: &Dir,
    create: bool,
    exclusive: bool,
) -> Result<Option<File>, Error> {
    let name = JOURNAL_LOCK;
    let lock = match open_file(dir, OsStr::new(name), true) {
        Ok((file, meta)) if meta.len() == 0 => file,
        Ok(_) => return Err(Error::ProfileConflict),
        Err(Error::Missing) => {
            for entry in dir.entries()? {
                if !folder_metadata(dir, &entry?.file_name()) {
                    return Err(Error::ProfileConflict);
                }
            }
            if !create {
                return Ok(None);
            }
            create_new(dir, name)?
        }
        Err(error) => return Err(error),
    };
    if exclusive {
        lock.try_lock().map_err(lock_error)?;
    } else {
        lock.try_lock_shared().map_err(lock_error)?;
    }
    Ok(Some(lock))
}

pub(crate) struct Input {
    pub(crate) data: Zeroizing<Vec<u8>>,
    pub(crate) id: Identity,
    pub(crate) lock: File,
}

pub(crate) fn read_file(
    dir: &Dir,
    name: &OsStr,
    max: u64,
    private_file: bool,
) -> Result<Input, Error> {
    let (mut file, meta) = open_file(dir, name, private_file)?;
    file.try_lock_shared().map_err(lock_error)?;
    let len = meta.len();
    if len > max {
        return Err(Error::TooLarge);
    }
    let mut data = Zeroizing::new(Vec::with_capacity(len as usize + 1));
    (&mut file).take(len + 1).read_to_end(&mut data)?;
    if data.len() as u64 != len || file.metadata()?.len() != len {
        return Err(Error::SourceChanged);
    }
    Ok(Input {
        data,
        id: identity(&meta),
        lock: file,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_check_rejects_an_impossible_write_without_staging() {
        let temp = tempfile::tempdir().unwrap();
        // macOS may expose a temporary directory through the /var symlink.
        // Windows canonicalization would add a rejected verbatim prefix.
        #[cfg(unix)]
        let dir = open_dir(&temp.path().canonicalize().unwrap()).unwrap();
        #[cfg(not(unix))]
        let dir = open_dir(temp.path()).unwrap();
        assert_eq!(ensure_space(&dir, 0), Ok(()));
        assert_eq!(ensure_space(&dir, u64::MAX), Err(Error::NoSpace));
        assert!(dir.entries().unwrap().next().is_none());
    }

    #[test]
    fn a_view_file_deleted_during_the_scan_is_not_a_conflict() {
        let temp = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let dir = open_dir(&temp.path().canonicalize().unwrap()).unwrap();
        #[cfg(not(unix))]
        let dir = open_dir(temp.path()).unwrap();
        // The entry was listed, then the system removed it before this check.
        assert!(folder_metadata(&dir, OsStr::new(".DS_Store")));
        assert!(!folder_metadata(&dir, OsStr::new("notes.txt")));
        dir.create_dir("Thumbs.db").unwrap();
        assert!(!folder_metadata(&dir, OsStr::new("Thumbs.db")));
    }
}
