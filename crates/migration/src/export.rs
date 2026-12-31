// SPDX-License-Identifier: GPL-3.0-or-later
use std::{
    io::{self, Write},
    path::Path,
};

use cap_std::fs::Dir;
use std::ffi::{OsStr, OsString};

use crate::{Error, Profile, paths};

/// Write a checksummed, settings-only export in a location explicitly selected
/// by the user. Requires a new .obliquepreset path outside any tdata tree.
pub fn export_settings_to(profile: &Profile, path: &Path) -> Result<(), Error> {
    export_settings_if(profile, path, || true)
}

/// Export a reviewed settings profile only while the user still consents.
/// An interrupted operation leaves an existing destination untouched.
pub fn export_settings_if(
    profile: &Profile,
    path: &Path,
    allowed: impl Fn() -> bool,
) -> Result<(), Error> {
    profile.validate()?;
    let bytes = profile.export_settings()?;
    publish_bytes_if(path, "obliquepreset", &bytes, allowed)
}

/// The first export may precede creation of the vault and its journal. A
/// file in that reserved directory would prevent all later imports and undo.
pub fn export_settings_outside_journal_if(
    profile: &Profile,
    path: &Path,
    journal: &Path,
    allowed: impl Fn() -> bool,
) -> Result<(), Error> {
    profile.validate()?;
    let bytes = profile.export_settings()?;
    publish_export(path, "obliquepreset", &bytes, Some(journal), allowed)
}

/// Reject *all* recognized journals, including those belonging to another
/// local profile. Do not open the lock, follow links, or enumerate the folder.
fn outside_journal(dir: &Dir, reserved: Option<&Path>) -> Result<(), Error> {
    match dir.symlink_metadata(paths::JOURNAL_LOCK) {
        Ok(_) => return Err(Error::JournalDestination),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    if let Some(path) = reserved {
        match paths::open_dir(path) {
            Ok(other) => {
                if paths::identity(&other.dir_metadata()?) == paths::identity(&dir.dir_metadata()?)
                {
                    return Err(Error::JournalDestination);
                }
            }
            Err(Error::Missing) => (),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub(crate) fn publish_bytes_if(
    path: &Path,
    extension: &str,
    bytes: &[u8],
    allowed: impl Fn() -> bool,
) -> Result<(), Error> {
    publish_export(path, extension, bytes, None, allowed)
}

/// The open folder and the name of a file that does not exist yet.
fn destination(
    path: &Path,
    extension: &str,
    reserved: Option<&Path>,
) -> Result<(Dir, OsString), Error> {
    let checked = paths::checked_path(path, false)?;
    if !checked
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
    {
        return Err(Error::UnsupportedSource);
    }
    let name = checked.file_name().ok_or(Error::UnsafePath)?;
    if reserved.is_some_and(|path| checked.starts_with(path)) {
        return Err(Error::JournalDestination);
    }
    let dir = paths::open_dir(checked.parent().ok_or(Error::UnsafePath)?)?;
    outside_journal(&dir, reserved)?;
    match dir.symlink_metadata(name) {
        Ok(_) => return Err(Error::ExportExists),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    Ok((dir, name.to_owned()))
}

/// Refuse an unsuitable name or folder before the contents are fetched.
/// Creates nothing. Both can change later, so publishing checks them again.
pub(crate) fn check_destination(path: &Path, extension: &str) -> Result<(), Error> {
    let (dir, _) = destination(path, extension, None)?;
    #[cfg(windows)]
    oblique_windows_shell::require_private(&dir).map_err(|_| Error::Permission)?;
    #[cfg(unix)]
    {
        use rustix::fs::{Access, AtFlags, accessat};
        let new_files = Access::WRITE_OK | Access::EXEC_OK;
        accessat(&dir, ".", new_files, AtFlags::empty()).map_err(io::Error::from)?;
    }
    paths::ensure_space(&dir, 4096)
}

fn publish_export(
    path: &Path,
    extension: &str,
    bytes: &[u8],
    reserved: Option<&Path>,
    allowed: impl Fn() -> bool,
) -> Result<(), Error> {
    let guard = || {
        if allowed() {
            Ok(())
        } else {
            Err(Error::Cancelled)
        }
    };
    guard()?;
    let reserved = reserved
        .map(|path| paths::checked_path(path, false))
        .transpose()?;
    let (dir, name) = destination(path, extension, reserved.as_deref())?;
    let name = name.as_os_str();
    paths::ensure_space(&dir, bytes.len() as u64 + 4096)?;
    let mut random = [0_u8; 16];
    getrandom::fill(&mut random).map_err(|_| Error::Io)?;
    let temp = format!(".oblique-{:032x}.part", u128::from_ne_bytes(random));
    let mut file = paths::create_new(&dir, &temp)?;
    let before_rename = |file: &std::fs::File| {
        guard()?;
        outside_journal(&dir, reserved.as_deref())?;
        if !paths::same_stage(&dir, OsStr::new(&temp), file)? {
            return Err(Error::SourceChanged);
        }
        Ok(())
    };
    let result = (|| {
        guard()?;
        file.write_all(bytes)?;
        file.sync_all()?;
        #[cfg(windows)]
        let publication = {
            use std::io::{Read, Seek};
            file.rewind()?;
            let mut staged = vec![0; bytes.len()];
            file.read_exact(&mut staged)?;
            if staged != bytes || file.metadata()?.len() != bytes.len() as u64 {
                return Err(Error::Checksum);
            }
            before_rename(&file)?;
            oblique_windows_shell::publish_stage(&file, name)
        };
        #[cfg(not(windows))]
        let publication = {
            let staged = paths::read_file(&dir, OsStr::new(&temp), bytes.len() as u64, true)?;
            if staged.data.as_slice() != bytes {
                return Err(Error::Checksum);
            }
            drop(staged);
            before_rename(&file)?;
            publish(&dir, &temp, name)
        };
        publication.map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => Error::ExportExists,
            _ => e.into(),
        })
    })();
    if result.is_err() {
        if paths::same_stage(&dir, OsStr::new(&temp), &file).unwrap_or(false) {
            let _ = dir.remove_file(&temp);
        }
        return result;
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    dir.remove_file(&temp)
        .map_err(|_| Error::CheckAfterRestart)?;
    paths::sync_dir(&dir).map_err(|_| Error::CheckAfterRestart)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn publish(dir: &Dir, source: &str, target: &OsStr) -> io::Result<()> {
    rustix::fs::renameat_with(dir, source, dir, target, rustix::fs::RenameFlags::NOREPLACE)?;
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn publish(dir: &Dir, source: &str, target: &OsStr) -> io::Result<()> {
    dir.hard_link(source, dir, target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs};

    #[test]
    fn reserved_empty_journal_and_lock_created_during_export_are_both_protected() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let root = dir.path().canonicalize().unwrap();
        #[cfg(not(unix))]
        let root = dir.path().to_path_buf();
        let reserved = root.join("import");
        fs::create_dir(&reserved).unwrap();
        let target = reserved.join("user.test");
        assert_eq!(
            publish_export(&target, "test", b"data", Some(&reserved), || true),
            Err(Error::JournalDestination)
        );
        assert_eq!(fs::read_dir(&reserved).unwrap().count(), 0);

        // Simulate another profile declaring this directory its recovery
        // journal just as a non-settings export is about to be published.
        let calls = Cell::new(0);
        let lock = reserved.join(paths::JOURNAL_LOCK);
        assert_eq!(
            publish_bytes_if(&target, "test", b"data", || {
                calls.set(calls.get() + 1);
                if calls.get() == 3 {
                    fs::write(&lock, []).unwrap();
                }
                true
            }),
            Err(Error::JournalDestination)
        );
        assert!(lock.exists() && !target.exists());
        assert_eq!(fs::read_dir(&reserved).unwrap().count(), 1);
        assert_eq!(
            publish_bytes_if(&target, "test", b"other", || true),
            Err(Error::JournalDestination)
        );
        assert_eq!(fs::read_dir(&reserved).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn cancel_and_publish_never_take_the_place_of_another_file() {
        for permitted in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let calls = Cell::new(0);
            let out = root.join("saved.test");
            let result = publish_bytes_if(&out, "test", b"expected", || {
                calls.set(calls.get() + 1);
                if calls.get() != 3 {
                    return true;
                }
                let stage = fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
                fs::rename(&stage, root.join("moved")).unwrap();
                fs::write(&stage, b"replaced").unwrap();
                permitted
            });
            assert!(result.is_err());
            assert!(!out.exists());
            let remaining = fs::read_dir(&root)
                .unwrap()
                .map(|p| p.unwrap().path())
                .find(|path| path.extension().is_some_and(|e| e == "part"))
                .unwrap();
            assert_eq!(fs::read(remaining).unwrap(), b"replaced");
        }
    }

    #[test]
    fn export_cancel_during_publication_keeps_the_directory_clean() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let root = dir.path().canonicalize().unwrap();
        #[cfg(not(unix))]
        let root = dir.path().to_path_buf();
        let path = root.join("sample.test");
        for cancel_at in 1..=3 {
            let seen = Cell::new(0);
            assert_eq!(
                publish_bytes_if(&path, "test", b"synthetic", || {
                    seen.set(seen.get() + 1);
                    seen.get() < cancel_at
                }),
                Err(Error::Cancelled)
            );
            assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        }
        publish_bytes_if(&path, "test", b"original", || true).unwrap();
        assert_eq!(
            publish_bytes_if(&path, "test", b"overwrite", || true),
            Err(Error::ExportExists)
        );
        assert_eq!(fs::read(&path).unwrap(), b"original");
    }
}
