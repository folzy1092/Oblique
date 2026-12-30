// SPDX-License-Identifier: GPL-3.0-or-later
//! Capability-relative file operations. As with the migration reader, traverse
//! one component at a time from a local root and reject aliasing and links.

use std::{
    ffi::OsStr,
    fs::File,
    io::Read,
    path::{Component, Path},
};

use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
#[cfg(unix)]
use cap_std::fs::OpenOptionsExt;
use cap_std::fs::{Dir, Metadata, OpenOptions};

use crate::Error;

fn component(name: &OsStr) -> Result<(), Error> {
    let s = name.to_str().ok_or(Error::UnsafePath)?;
    if s.is_empty()
        || s.ends_with([' ', '.'])
        || s.contains([':', '/', '\\'])
        || s.chars().any(char::is_control)
        || s.eq_ignore_ascii_case("tdata")
    {
        return Err(Error::UnsafePath);
    }
    let stem = s
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    }) {
        return Err(Error::UnsafePath);
    }
    Ok(())
}

fn ordinary(meta: &Metadata) -> Result<(), Error> {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt as _;
        // Reject junctions, symlinks and any other reparse point.
        if meta.file_attributes() & 0x400 != 0 {
            return Err(Error::UnsafePath);
        }
    }
    if meta.is_symlink() {
        return Err(Error::UnsafePath);
    }
    Ok(())
}

fn unchanged(before: &Metadata, after: &Metadata) -> Result<(), Error> {
    // On Windows by-handle identity is unavailable on symlink_metadata.
    #[cfg(unix)]
    if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
        return Err(Error::UnsafePath);
    }
    #[cfg(not(unix))]
    let _ = before;
    ordinary(after)
}

fn private(meta: &Metadata) -> Result<(), Error> {
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt as _;
        if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            return Err(Error::UnsafePath);
        }
    }
    // Windows inherits the private per-user application directory ACL.
    #[cfg(not(unix))]
    let _ = meta;
    Ok(())
}

fn directory(path: &Path) -> Result<Dir, Error> {
    if !path.is_absolute() || path.to_string_lossy().starts_with("//") {
        return Err(Error::UnsafePath);
    }
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(Component::Prefix(p))
        if matches!(p.kind(), std::path::Prefix::Disk(_)))
    {
        return Err(Error::UnsafePath);
    }
    let root = path.ancestors().last().ok_or(Error::UnsafePath)?;
    #[cfg(windows)]
    oblique_windows_shell::require_local_drive(root).map_err(|_| Error::UnsafePath)?;
    let mut dir = Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
    for part in path.components() {
        match part {
            Component::RootDir | Component::Prefix(_) => {}
            Component::Normal(name) => {
                component(name)?;
                let meta = dir.symlink_metadata(name)?;
                ordinary(&meta)?;
                if !meta.is_dir() {
                    return Err(Error::UnsafePath);
                }
                dir = dir.open_dir_nofollow(name)?;
                unchanged(&meta, &dir.dir_metadata()?)?;
            }
            _ => return Err(Error::UnsafePath),
        }
    }
    Ok(dir)
}

pub(super) fn private_dir(path: &Path) -> Result<Dir, Error> {
    if path.file_name().is_none() {
        return Err(Error::UnsafePath);
    }
    let dir = directory(path)?;
    check_private_dir(&dir)?;
    Ok(dir)
}

/// Recheck the retained handle when confirmation resumes. Directory ownership
/// or permissions may have changed since the preview was produced.
pub(super) fn check_private_dir(dir: &Dir) -> Result<(), Error> {
    let meta = dir.dir_metadata()?;
    ordinary(&meta)?;
    private(&meta)?;
    #[cfg(windows)]
    oblique_windows_shell::require_private(dir).map_err(|_| Error::UnsafePath)?;
    Ok(())
}

fn open(dir: &Dir, name: &OsStr, writable: bool) -> Result<File, Error> {
    component(name)?;
    let before = dir.symlink_metadata(name)?;
    ordinary(&before)?;
    if !before.is_file() {
        return Err(Error::UnsafePath);
    }
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(writable)
        .follow(FollowSymlinks::No);
    #[cfg(unix)]
    options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    let file = dir.open_with(name, &options)?;
    let after = file.metadata()?;
    unchanged(&before, &after)?;
    if !after.is_file() || after.nlink() != 1 {
        return Err(Error::UnsafePath);
    }
    if writable {
        private(&after)?;
        #[cfg(windows)]
        oblique_windows_shell::require_private(&file).map_err(|_| Error::UnsafePath)?;
    }
    Ok(file.into_std())
}

pub(super) fn selected(path: &Path) -> Result<File, Error> {
    let dir = directory(path.parent().ok_or(Error::UnsafePath)?)?;
    open(&dir, path.file_name().ok_or(Error::UnsafePath)?, false)
}

pub(super) fn private_file(dir: &Dir, name: &str) -> Result<File, Error> {
    open(dir, OsStr::new(name), true)
}

/// Whether a file of an unfinished copy may be removed. Creation can fail
/// after the file exists but before it has its access list. It is then still
/// empty, has one name and gives no handle to read. Keep anything else that
/// is not an ordinary private file.
pub(super) fn leftover(dir: &Dir, name: &str) -> Result<Option<File>, Error> {
    let meta = dir.symlink_metadata(name)?;
    ordinary(&meta)?;
    if !meta.is_file() || meta.len() != 0 {
        return private_file(dir, name).map(Some);
    }
    // Only a handle knows the number of names here. Ask for no access to the
    // data, which the refused access list may not grant.
    #[cfg(windows)]
    let meta = {
        use cap_std::fs::OpenOptionsExt;
        let mut options = OpenOptions::new();
        options.access_mode(0).follow(FollowSymlinks::No);
        let after = dir.open_with(name, &options)?.metadata()?;
        unchanged(&meta, &after)?;
        after
    };
    if !meta.is_file() || meta.len() != 0 || meta.nlink() != 1 {
        return Err(Error::UnsafePath);
    }
    Ok(None)
}

pub(super) fn create(dir: &Dir, name: &str) -> Result<File, Error> {
    check_private_dir(dir)?;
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
        options.access_mode(0xc001_0000);
    }
    let file = dir.open_with(name, &options)?.into_std();
    #[cfg(windows)]
    if oblique_windows_shell::require_private(&file).is_err() {
        oblique_windows_shell::discard_empty_stage(file).map_err(|_| Error::State)?;
        return Err(Error::UnsafePath);
    }
    Ok(file)
}

pub(super) fn read_small(file: File, max: u64) -> Result<Vec<u8>, Error> {
    let len = file.metadata()?.len();
    if len > max {
        return Err(Error::Metadata);
    }
    let mut data = Vec::with_capacity(len as usize + 1);
    file.take(len + 1).read_to_end(&mut data)?;
    if data.len() as u64 != len {
        return Err(Error::Metadata);
    }
    Ok(data)
}

pub(super) fn sync_dir(dir: &Dir) -> Result<(), Error> {
    #[cfg(unix)]
    dir.open(".")?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}
