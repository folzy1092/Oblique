// SPDX-License-Identifier: GPL-3.0-or-later
use std::{
    io::{self, Write},
    path::Path,
};

#[cfg(not(windows))]
use cap_std::fs::Dir;
use std::ffi::OsStr;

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

pub(crate) fn publish_bytes_if(
    path: &Path,
    extension: &str,
    bytes: &[u8],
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
    let checked = paths::checked_path(path, false)?;
    if !checked
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
    {
        return Err(Error::UnsupportedSource);
    }
    let name = checked.file_name().ok_or(Error::UnsafePath)?;
    let dir = paths::open_dir(checked.parent().ok_or(Error::UnsafePath)?)?;
    match dir.symlink_metadata(name) {
        Ok(_) => return Err(Error::ExportExists),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    paths::ensure_space(&dir, bytes.len() as u64 + 4096)?;
    let mut random = [0_u8; 16];
    getrandom::fill(&mut random).map_err(|_| Error::Io)?;
    let temp = format!(".oblique-{:032x}.part", u128::from_ne_bytes(random));
    let mut file = paths::create_new(&dir, &temp)?;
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
            guard()?;
            if !paths::same_stage(&dir, OsStr::new(&temp), &file)? {
                return Err(Error::SourceChanged);
            }
            oblique_windows_shell::publish_stage(&file, name)
        };
        #[cfg(not(windows))]
        let publication = {
            let staged = paths::read_file(&dir, OsStr::new(&temp), bytes.len() as u64, true)?;
            if staged.data.as_slice() != bytes {
                return Err(Error::Checksum);
            }
            drop(staged);
            guard()?;
            if !paths::same_stage(&dir, OsStr::new(&temp), &file)? {
                return Err(Error::SourceChanged);
            }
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
