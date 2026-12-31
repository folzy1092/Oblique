// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{Saved, stage::place};
use rustix::{
    fs::{CWD, RenameFlags, fsync, renameat_with, statvfs},
    io::Errno,
};
use std::{
    fs::{self, File, TryLockError},
    io::{self, ErrorKind},
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{Mutex, PoisonError},
};

pub fn free(folder: &Path) -> io::Result<u64> {
    let disk = statvfs(folder)?;
    Ok(disk.f_bavail.saturating_mul(disk.f_frsize))
}

/// Rust asks a Mac only for F_FULLFSYNC, which some network drives refuse.
pub fn sync(file: &File) -> io::Result<()> {
    let strict = file.sync_all();
    if cfg!(target_vendor = "apple") {
        return or_plain(strict, || Ok(fsync(file)?));
    }
    strict
}

/// Any other error is final, because a second try can hide lost bytes.
fn or_plain(strict: io::Result<()>, plain: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    let error = strict.as_ref().err().and_then(Errno::from_io_error);
    match error {
        Some(Errno::NOTSUP | Errno::NOTTY | Errno::INVAL) => plain(),
        _ => strict,
    }
}

/// Tell macOS that the file comes from the internet. Gatekeeper then checks a
/// program in it. The rename takes the mark along.
#[cfg(target_os = "macos")]
pub fn mark(file: &File, _: &Path) -> io::Result<()> {
    use rustix::fs::{XattrFlags, fsetxattr};
    let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
    // Flags, time and program, as browsers write it.
    let mark = format!("0081;{:08x};Oblique;", now.as_secs());
    match fsetxattr(file, QUARANTINE, mark.as_bytes(), XattrFlags::empty()) {
        // Some network drives have no attributes.
        Err(Errno::NOTSUP) => Ok(()),
        done => Ok(done?),
    }
}

#[cfg(target_os = "macos")]
const QUARANTINE: &str = "com.apple.quarantine";

#[cfg(not(target_os = "macos"))]
pub fn mark(_: &File, _: &Path) -> io::Result<()> {
    Ok(())
}

pub fn open(path: &Path) -> io::Result<File> {
    let file = File::options().read(true).write(true).open(path)?;
    // Some network drives have no locks. That is no reason to refuse them.
    if let Err(TryLockError::WouldBlock) = file.try_lock() {
        return Err(Errno::BUSY.into());
    }
    Ok(file)
}

/// Index of a plain file with one name. The entry in the folder has to be the
/// open file itself, because here everything goes by the path. The number of
/// the volume is good only for that: the next mount gives it another one.
pub fn identity(file: &File, path: &Path) -> io::Result<(u64, u64)> {
    let (open, entry) = (file.metadata()?, fs::symlink_metadata(path)?);
    let id = (open.dev(), open.ino());
    if !entry.is_file() || entry.nlink() != 1 || (entry.dev(), entry.ino()) != id {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok((0, open.ino()))
}

pub fn publish(file: File, from: &Path, name: &str) -> io::Result<Option<Saved>> {
    let name = place(name, |name| {
        identity(&file, from)?;
        let to = from.with_file_name(name);
        match renameat_with(CWD, from, CWD, &to, RenameFlags::NOREPLACE) {
            Err(Errno::INVAL | Errno::NOTSUP | Errno::NOSYS) => rename_if_free(from, &to),
            done => Ok(done?),
        }
    })?;
    Ok(name.map(|name| Saved {
        path: from.with_file_name(name),
        certain: from.parent().is_some_and(confirmed),
    }))
}

/// For a file system which cannot promise to replace nothing. Another program
/// can still take the name between the two calls, but no other file of ours.
fn rename_if_free(from: &Path, to: &Path) -> io::Result<()> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    match fs::symlink_metadata(to) {
        Ok(_) => Err(ErrorKind::AlreadyExists.into()),
        Err(error) if error.kind() == ErrorKind::NotFound => fs::rename(from, to),
        Err(error) => Err(error),
    }
}

pub fn discard(file: File, path: &Path) -> io::Result<()> {
    identity(&file, path)?;
    fs::remove_file(path)
}

fn confirmed(folder: &Path) -> bool {
    File::open(folder).and_then(|f| sync(&f)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn neither_way_to_rename_replaces_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let [part, taken, free] = ["part", "taken", "free"].map(|name| folder.path().join(name));
        fs::write(&part, "new").unwrap();
        fs::write(&taken, "mine").unwrap();
        let error = rename_if_free(&part, &taken).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&taken).unwrap(), b"mine");
        rename_if_free(&part, &free).unwrap();
        assert_eq!(fs::read(&free).unwrap(), b"new");
        let saved = publish(File::open(&free).unwrap(), &free, "taken").unwrap();
        assert_eq!(saved.unwrap().path, folder.path().join("taken (2)"));
        assert_eq!(fs::read(&taken).unwrap(), b"mine");
    }

    #[test]
    fn two_files_which_end_together_do_not_replace_each_other() {
        let folder = tempfile::tempdir().unwrap();
        let [one, two, name] = ["one", "two", "name"].map(|name| folder.path().join(name));
        let start = std::sync::Barrier::new(2);
        let rename = |part: &Path| {
            start.wait();
            rename_if_free(part, &name).is_ok()
        };
        for _ in 0..300 {
            fs::write(&one, "").unwrap();
            fs::write(&two, "").unwrap();
            let done = std::thread::scope(|scope| {
                let other = scope.spawn(|| rename(&two));
                [rename(&one), other.join().unwrap()]
            });
            assert!(done[0] != done[1] && one.exists() != two.exists());
            fs::remove_file(&name).unwrap();
        }
    }

    #[test]
    fn an_exchanged_file_is_neither_renamed_nor_deleted() {
        let folder = tempfile::tempdir().unwrap();
        let part = folder.path().join("part");
        fs::write(&part, "ours").unwrap();
        let file = File::open(&part).unwrap();
        fs::remove_file(&part).unwrap();
        fs::write(&part, "theirs").unwrap();
        let error = publish(file.try_clone().unwrap(), &part, "name")
            .err()
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(discard(file, &part).is_err());
        assert_eq!(fs::read(&part).unwrap(), b"theirs");
        // Not a plain file.
        let null = Path::new("/dev/null");
        assert!(identity(&File::open(null).unwrap(), null).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn gatekeeper_finds_its_mark_before_the_first_byte_and_after_the_rename() {
        let mark_of = |path: &Path| {
            let mut mark = [0; 128];
            let long = rustix::fs::getxattr(path, QUARANTINE, &mut mark).unwrap();
            String::from_utf8(mark[..long].to_vec()).unwrap()
        };
        let folder = tempfile::tempdir().unwrap();
        let mut stage = crate::Stage::create(folder.path(), 3).unwrap();
        let part = folder.path().join(stage.keep().unwrap().part);
        assert_eq!(fs::metadata(&part).unwrap().len(), 0);
        let mark = mark_of(&part);
        assert!(
            mark.starts_with("0081;") && mark.contains(";Oblique;"),
            "{mark}"
        );
        stage.append(b"abc").unwrap();
        assert_eq!(mark_of(&stage.publish("a.dmg").unwrap().path), mark);
    }

    #[test]
    fn only_a_disk_which_does_not_know_the_strict_way_is_asked_again() {
        for unknown in [Errno::NOTSUP, Errno::NOTTY, Errno::INVAL] {
            assert!(or_plain(Err(unknown.into()), || Ok(())).is_ok());
            let error = or_plain(Err(unknown.into()), || Err(Errno::IO.into())).unwrap_err();
            assert_eq!(Errno::from_io_error(&error), Some(Errno::IO));
        }
        for real in [Errno::IO, Errno::NOSPC, Errno::BADF] {
            let error = or_plain(Err(real.into()), || panic!("asked again")).unwrap_err();
            assert_eq!(Errno::from_io_error(&error), Some(real));
        }
        assert!(or_plain(Ok(()), || panic!("asked again")).is_ok());
    }

    #[test]
    fn a_folder_which_cannot_be_asked_leaves_a_doubt() {
        let folder = tempfile::tempdir().unwrap();
        assert!(confirmed(folder.path()));
        assert!(!confirmed(&folder.path().join("gone")));
        // Names can be written there and not read, except by the administrator.
        let closed = folder.path().join("closed");
        fs::create_dir(&closed).unwrap();
        fs::write(closed.join("part"), "").unwrap();
        let file = File::open(closed.join("part")).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o300)).unwrap();
        let saved = publish(file, &closed.join("part"), "name").unwrap();
        assert_eq!(saved.unwrap().certain, File::open(&closed).is_ok());
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
    }
}
