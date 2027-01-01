// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    Saved,
    stage::{held, patiently, place},
};
use oblique_windows_shell as shell;
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, ErrorKind},
    os::windows::fs::OpenOptionsExt,
    path::Path,
};
use windows_registry::CURRENT_USER;

const POLICY: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Attachments";

pub fn free(folder: &Path) -> io::Result<u64> {
    // FILE_FLAG_BACKUP_SEMANTICS: a folder opens only with it.
    let folder = File::options()
        .read(true)
        .custom_flags(0x0200_0000)
        .open(folder)?;
    shell::available_space(&folder)
}

pub fn sync(file: &File) -> io::Result<()> {
    file.sync_all()
}

/// Tell Windows that the file comes from the internet. SmartScreen and Office
/// look at this before they open it. The rename takes the mark along.
pub fn mark(file: &File, stage: &Path) -> io::Result<()> {
    if unwanted(POLICY) || !shell::has_streams(file) {
        return Ok(());
    }
    let mut stream = stage.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    match patiently(|| fs::write(&stream, "[ZoneTransfer]\r\nZoneId=3\r\n")) {
        Err(error) if held(&error) || error.kind() == ErrorKind::StorageFull => Err(error),
        // Some network drives refuse a stream which they have promised.
        _ => Ok(()),
    }
}

/// "Do not preserve zone information in file attachments".
fn unwanted(policy: &str) -> bool {
    // These synthetic fixtures still execute the actual mark/rename path.
    // Never read or change the owner's attachment policy to set up a test.
    #[cfg(test)]
    if policy == POLICY
        && let Some(unwanted) = tests::policy_override()
    {
        return unwanted;
    }
    let key = CURRENT_USER.open(policy);
    key.and_then(|key| key.get_u32("SaveZoneInformation")) == Ok(1)
}

pub fn open(path: &Path) -> io::Result<File> {
    File::options()
        // GENERIC_READ | GENERIC_WRITE | DELETE: this handle also renames.
        .access_mode(0xc001_0000)
        // FILE_SHARE_READ: a scanner may look, nobody else may write.
        .share_mode(1)
        // FILE_FLAG_OPEN_REPARSE_POINT: see a link instead of its target.
        .custom_flags(0x0020_0000)
        .open(path)
}

/// Volume and index of a plain file with one name. A file in a cloud folder is
/// a reparse point too, so only links are refused.
pub fn identity(file: &File, _: &Path) -> io::Result<(u64, u64)> {
    if !file.metadata()?.is_file() {
        return Err(ErrorKind::InvalidData.into());
    }
    shell::file_index(file)
}

pub fn publish(file: File, from: &Path, name: &str) -> io::Result<Option<Saved>> {
    let (name, certain) = match place(name, |name| shell::publish_new(&file, OsStr::new(name))) {
        // A network drive may not know this way. The other one needs the file
        // closed, so it is only the second choice. It waits for the disk itself.
        Err(error) if error.raw_os_error().is_some() && !held(&error) => {
            drop(file);
            let rename = |name: &str| shell::move_new(from, &from.with_file_name(name));
            (place(name, rename)?, true)
        }
        // Windows cannot ask a folder, but the file knows its new name.
        done => (done?, sync(&file).is_ok()),
    };
    Ok(name.map(|name| Saved {
        path: from.with_file_name(name),
        certain,
    }))
}

pub fn discard(file: File, _: &Path) -> io::Result<()> {
    shell::discard_handle(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kept, Stage, Trouble};
    use std::{cell::Cell, marker::PhantomData, process::Command, rc::Rc};
    use tempfile::tempdir;

    const MARK: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";

    thread_local! {
        static POLICY_OVERRIDE: Cell<Option<bool>> = const { Cell::new(None) };
    }

    pub(super) fn policy_override() -> Option<bool> {
        POLICY_OVERRIDE.get()
    }

    enum SyntheticPolicy {
        Preserve,
        DoNotPreserve,
    }

    // The guard cannot be moved to another thread. Restore both on normal
    // return and on unwind, including when nested in a separate fixture.
    #[must_use]
    struct PolicyOverride {
        previous: Option<bool>,
        _thread: PhantomData<Rc<()>>,
    }

    impl Drop for PolicyOverride {
        fn drop(&mut self) {
            POLICY_OVERRIDE.set(self.previous);
        }
    }

    fn synthetic_policy(policy: SyntheticPolicy) -> PolicyOverride {
        PolicyOverride {
            previous: POLICY_OVERRIDE
                .replace(Some(matches!(policy, SyntheticPolicy::DoNotPreserve))),
            _thread: PhantomData,
        }
    }

    fn mark_of(file: &Path) -> io::Result<Vec<u8>> {
        let mut stream = file.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        fs::read(stream)
    }

    #[test]
    fn the_mark_is_there_before_the_first_byte_and_after_the_rename() {
        let _policy = synthetic_policy(SyntheticPolicy::Preserve);
        let folder = tempdir().unwrap();
        let mut stage = Stage::create(folder.path(), 3).unwrap();
        let kept = stage.keep().unwrap();
        let part = folder.path().join(&kept.part);
        assert_eq!(fs::metadata(&part).unwrap().len(), 0);
        assert_eq!(mark_of(&part).unwrap(), MARK);
        stage.append(b"abc").unwrap();
        drop(stage);
        let stage = Stage::reopen(folder.path(), &Kept { done: 0, ..kept }, 0).unwrap();
        assert_eq!(mark_of(&part).unwrap(), MARK);
        let saved = stage.publish("a.exe").unwrap();
        assert_eq!(mark_of(&saved.path).unwrap(), MARK);
        assert!(saved.certain);
    }

    #[test]
    fn opting_out_saves_the_bytes_without_an_internet_mark() {
        let _policy = synthetic_policy(SyntheticPolicy::DoNotPreserve);
        let folder = tempdir().unwrap();
        let mut stage = Stage::create(folder.path(), 3).unwrap();
        let part = folder.path().join(stage.keep().unwrap().part);
        // Missing ADS must be caused by policy, not unavailable streams.
        assert!(shell::has_streams(&File::open(&part).unwrap()));
        assert_eq!(mark_of(&part).unwrap_err().kind(), ErrorKind::NotFound);
        stage.append(b"abc").unwrap();
        let saved = stage.publish("a.txt").unwrap();
        assert_eq!(fs::read(&saved.path).unwrap(), b"abc");
        assert_eq!(
            mark_of(&saved.path).unwrap_err().kind(),
            ErrorKind::NotFound
        );
        assert!(saved.certain);
    }

    #[test]
    fn synthetic_policy_is_thread_local_and_restored_on_unwind() {
        assert_eq!(policy_override(), None);
        {
            let _policy = synthetic_policy(SyntheticPolicy::Preserve);
            assert_eq!(policy_override(), Some(false));
            std::thread::spawn(|| assert_eq!(policy_override(), None))
                .join()
                .unwrap();
            let result = std::panic::catch_unwind(|| {
                let _policy = synthetic_policy(SyntheticPolicy::DoNotPreserve);
                assert_eq!(policy_override(), Some(true));
                panic!("synthetic failure");
            });
            assert!(result.is_err());
            assert_eq!(policy_override(), Some(false));
        }
        assert_eq!(policy_override(), None);
    }

    /// The real key of the computer is left alone.
    #[test]
    fn only_the_policy_turns_the_mark_off() {
        let policy = format!(r"Software\Oblique-test-mark-{}", std::process::id());
        assert!(!unwanted(&policy));
        let key = CURRENT_USER.create(&policy).unwrap();
        assert!(!unwanted(&policy));
        for (value, off) in [(1, true), (2, false), (0, false)] {
            key.set_u32("SaveZoneInformation", value).unwrap();
            assert_eq!(unwanted(&policy), off);
        }
        CURRENT_USER.remove_tree(&policy).unwrap();
    }

    #[test]
    fn a_mark_which_a_scanner_holds_up_is_no_missing_stream() {
        let _policy = synthetic_policy(SyntheticPolicy::Preserve);
        let folder = tempdir().unwrap();
        let file = folder.path().join("a");
        let open = File::create(&file).unwrap();
        mark(&open, &file).unwrap();
        let mut stream = file.clone().into_os_string();
        stream.push(":Zone.Identifier");
        let mut options = File::options();
        let _scanner = options.read(true).share_mode(0).open(stream).unwrap();
        assert!(held(&mark(&open, &file).unwrap_err()));
    }

    #[test]
    fn a_folder_open_to_everybody_and_a_long_path_are_fine() {
        let _policy = synthetic_policy(SyntheticPolicy::Preserve);
        let root = tempdir().unwrap();
        let everybody = root.path().join("everybody");
        fs::create_dir(&everybody).unwrap();
        let mut icacls = Command::new("icacls");
        icacls
            .arg(&everybody)
            .args(["/grant", "*S-1-1-0:(OI)(CI)F"]);
        assert!(icacls.output().unwrap().status.success());
        let long = root.path().join("a".repeat(200)).join("b".repeat(200));
        fs::create_dir_all(&long).unwrap();
        for folder in [everybody, long] {
            let mut stage = Stage::create(&folder, 3).unwrap();
            stage.append(b"abc").unwrap();
            let saved = stage.publish("a.txt").unwrap();
            assert_eq!(fs::read(&saved.path).unwrap(), b"abc");
            assert_eq!(mark_of(&saved.path).unwrap(), MARK);
        }
    }

    #[test]
    fn nobody_else_can_write_delete_or_move_the_unfinished_file() {
        let folder = tempdir().unwrap();
        let mut stage = Stage::create(folder.path(), 3).unwrap();
        let part = folder.path().join(stage.keep().unwrap().part);
        assert!(File::options().write(true).open(&part).is_err());
        assert!(fs::remove_file(&part).is_err());
        assert!(fs::rename(&part, folder.path().join("a")).is_err());
        assert!(fs::read(&part).is_ok());
        stage.discard().unwrap();
        assert!(!part.exists());
    }

    #[test]
    fn a_scanner_delays_the_file_and_does_not_stop_it() {
        let folder = tempdir().unwrap();
        let mut stage = Stage::create(folder.path(), 0).unwrap();
        let kept = stage.keep().unwrap();
        drop(stage);
        let mut options = File::options();
        let scanner = options.read(true).share_mode(1);
        let scanner = scanner.open(folder.path().join(&kept.part)).unwrap();
        let busy = Stage::reopen(folder.path(), &kept, 0);
        assert_eq!(busy.err(), Some(Trouble::Busy));
        let end = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(scanner);
        });
        assert!(Stage::reopen(folder.path(), &kept, 0).is_ok());
        end.join().unwrap();
    }
}
