// SPDX-License-Identifier: GPL-3.0-or-later
//! Immutable bounded journal. Only an exclusively created commit marker
//! publishes a record. An interrupted record is invisible even if the entire
//! payload reached disk. Rollback appends a new revision and never deletes data.
//! SHA-256 checks for corruption, not malicious changes by the same OS user.
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs::File,
    io::Write,
    path::Path,
};

use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{AuthStatus, Error, Profile, paths};

pub(crate) const MAX_ENTRY: u64 = 1024 * 1024;
pub(crate) const OVERHEAD: u64 = 64 * 1024;
const MAX_REVISIONS: u32 = 1024;
const VERSION: u8 = 1;

pub(crate) fn estimate(profile: &Profile) -> Result<u64, Error> {
    // Includes room for the record header and length of this estimate.
    let len = serde_json::to_vec(profile)
        .map_err(|_| Error::Malformed)?
        .len() as u64
        + 256;
    if len > MAX_ENTRY {
        return Err(Error::TooLarge);
    }
    Ok(len + OVERHEAD)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    revision: u32,
    auth: AuthStatus,
    undo: Option<u32>,
    profile: Option<Profile>,
}

enum Access {
    Read,
    Commit,
    Undo,
}

struct Journal {
    dir: Dir,
    lock: File,
    next: u32,
    published: BTreeMap<u32, String>,
}

impl Drop for Journal {
    fn drop(&mut self) {
        // Explicit unlock avoids keeping an inherited flock alive between an
        // unrelated thread's fork and exec, after this transaction completed.
        let _ = self.lock.unlock();
    }
}

fn sequence(text: &str) -> Result<u32, Error> {
    if text.len() != 8 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::CorruptJournal);
    }
    text.parse()
        .ok()
        .filter(|n| (1..=MAX_REVISIONS).contains(n))
        .ok_or(Error::CorruptJournal)
}

fn payload(revision: u32) -> String {
    format!("record-{revision:08}.json")
}

impl Journal {
    fn open(destination: &Path, access: Access) -> Result<Option<Self>, Error> {
        let write = matches!(access, Access::Commit);
        let dir = match paths::private_dir(destination, write) {
            Err(Error::Missing) if !write => return Ok(None),
            value => value?,
        };
        let Some(lock) = paths::journal_lock(&dir, write, !matches!(access, Access::Read))? else {
            return Ok(None);
        };
        let mut records = BTreeSet::new();
        let mut published = BTreeMap::new();
        for item in dir.entries()? {
            let name = item?.file_name();
            let name = name.to_str().ok_or(Error::ProfileConflict)?;
            if name == "oblique-migration-v1.lock" {
                continue;
            }
            if let Some(n) = name
                .strip_prefix("record-")
                .and_then(|s| s.strip_suffix(".json"))
            {
                records.insert(sequence(n)?);
            } else if let Some(marker) = name.strip_prefix("commit-") {
                let (n, digest) = marker.split_once('-').ok_or(Error::CorruptJournal)?;
                let n = sequence(n)?;
                if digest.len() != 64
                    || !digest.bytes().all(|x| x.is_ascii_hexdigit())
                    || published.insert(n, digest.to_owned()).is_some()
                {
                    return Err(Error::CorruptJournal);
                }
            } else {
                return Err(Error::ProfileConflict);
            }
        }
        if !published.keys().all(|id| records.contains(id)) {
            return Err(Error::CorruptJournal);
        }
        Ok(Some(Self {
            dir,
            lock,
            next: records.last().copied().unwrap_or_default() + 1,
            published,
        }))
    }

    fn read(&self, revision: u32) -> Result<Record, Error> {
        let expected = self.published.get(&revision).ok_or(Error::CorruptJournal)?;
        let marker = format!("commit-{revision:08}-{expected}");
        paths::read_file(&self.dir, OsStr::new(&marker), 0, true)
            .map_err(|_| Error::CorruptJournal)?;
        let file = paths::read_file(&self.dir, OsStr::new(&payload(revision)), MAX_ENTRY, true)
            .map_err(|_| Error::CorruptJournal)?;
        if format!("{:x}", Sha256::digest(&file.data)) != *expected {
            return Err(Error::CorruptJournal);
        }
        let record: Record =
            serde_json::from_slice(&file.data).map_err(|_| Error::CorruptJournal)?;
        if record.version != VERSION
            || record.revision != revision
            || record
                .undo
                .is_some_and(|undo| undo >= revision || !self.published.contains_key(&undo))
        {
            return Err(Error::CorruptJournal);
        }
        if let Some(profile) = &record.profile {
            if profile.summary.auth != record.auth {
                return Err(Error::CorruptJournal);
            }
            profile.validate().map_err(|_| Error::CorruptJournal)?;
        } else if record.undo.is_some() {
            return Err(Error::CorruptJournal);
        }
        Ok(record)
    }

    fn latest(&self) -> Result<Option<Record>, Error> {
        self.published
            .last_key_value()
            .map(|(&revision, _)| self.read(revision))
            .transpose()
    }

    fn append(
        &self,
        record: &Record,
        before_publish: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.next > MAX_REVISIONS {
            return Err(Error::StorageLimit);
        }
        let bytes = serde_json::to_vec(record).map_err(|_| Error::Malformed)?;
        if bytes.len() as u64 > MAX_ENTRY {
            return Err(Error::TooLarge);
        }
        paths::ensure_space(&self.dir, bytes.len() as u64 + OVERHEAD)?;
        let name = payload(self.next);
        let mut file = paths::create_new(&self.dir, &name)?;
        let mut stage = Stage {
            dir: &self.dir,
            name: &name,
            published: false,
        };
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        paths::sync_dir(&self.dir)?;
        let check = paths::read_file(&self.dir, OsStr::new(&name), MAX_ENTRY, true)?;
        if *check.data != bytes {
            return Err(Error::CorruptJournal);
        }
        let digest = Sha256::digest(&bytes);
        let marker = format!("commit-{:08}-{digest:x}", self.next);
        // Last source and cancellation checks, adjacent to the only publication.
        before_publish()?;
        let commit = match paths::create_new(&self.dir, &marker) {
            Err(Error::CheckAfterRestart) => {
                stage.published = true;
                return Err(Error::CheckAfterRestart);
            }
            result => result?,
        };
        stage.published = true;
        // A failure from this point cannot be reported as a clean cancellation.
        commit.sync_all().map_err(|_| Error::CheckAfterRestart)?;
        paths::sync_dir(&self.dir).map_err(|_| Error::CheckAfterRestart)
    }
}

struct Stage<'a> {
    dir: &'a Dir,
    name: &'a str,
    published: bool,
}

impl Drop for Stage<'_> {
    fn drop(&mut self) {
        if !self.published {
            // Only our exclusively created staging file. A crash or denied
            // removal leaves an uncommitted record which readers ignore.
            let _ = self.dir.remove_file(self.name);
        }
    }
}

pub(crate) fn commit(
    destination: &Path,
    profile: &Profile,
    before_publish: impl FnOnce() -> Result<(), Error>,
) -> Result<Profile, Error> {
    profile.validate()?;
    let journal = Journal::open(destination, Access::Commit)?.ok_or(Error::Io)?;
    let latest = journal.latest()?;
    if let Some(record) = &latest {
        if record.auth != profile.summary.auth {
            return Err(Error::ProfileConflict);
        }
        if let Some(previous) = &record.profile {
            if previous == profile {
                before_publish()?;
                return Ok(previous.clone());
            }
            if previous.slots().len() != profile.slots().len()
                || !previous
                    .slots()
                    .iter()
                    .all(|id| profile.slots().contains(id))
            {
                return Err(Error::ProfileConflict);
            }
        }
    }
    let record = Record {
        version: VERSION,
        revision: journal.next,
        auth: profile.summary.auth,
        undo: latest.and_then(|r| r.profile.map(|_| r.revision)),
        profile: Some(profile.clone()),
    };
    journal.append(&record, before_publish)?;
    Ok(profile.clone())
}

/// Reopen only a committed and validated profile. A missing destination or
/// successful rollback to the initial state yields None, without creating files.
pub fn reopen(destination: &Path) -> Result<Option<Profile>, Error> {
    let Some(journal) = Journal::open(destination, Access::Read)? else {
        return Ok(None);
    };
    Ok(journal.latest()?.and_then(|r| r.profile))
}

/// Append the preceding accepted preferences as a new revision. The last
/// rollback returns None. Repetition after that is a read-only no-op.
pub fn rollback(destination: &Path) -> Result<Option<Profile>, Error> {
    let Some(journal) = Journal::open(destination, Access::Undo)? else {
        return Ok(None);
    };
    let Some(current) = journal.latest()? else {
        return Ok(None);
    };
    if current.profile.is_none() {
        return Ok(None);
    }
    let (profile, undo) = if let Some(id) = current.undo {
        let previous = journal.read(id)?;
        if previous.auth != current.auth {
            return Err(Error::CorruptJournal);
        }
        (previous.profile, previous.undo)
    } else {
        (None, None)
    };
    let record = Record {
        version: VERSION,
        revision: journal.next,
        auth: current.auth,
        undo,
        profile,
    };
    journal.append(&record, || Ok(()))?;
    Ok(record.profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview_preset;
    use std::{fs, process::Command};

    fn temporary_root(dir: &tempfile::TempDir) -> std::path::PathBuf {
        #[cfg(windows)]
        let path = dir.path().to_owned();
        #[cfg(not(windows))]
        let path = dir.path().canonicalize().unwrap();
        path
    }

    fn trial(path: &Path, glass: bool) -> Profile {
        let preset = path.join("trial.mawpreset");
        fs::write(
            &preset,
            format!(r#"{{"format":"mawgram-preset-v1","settings":{{"maw_glass":{glass}}}}}"#),
        )
        .unwrap();
        preview_preset(&preset).unwrap().profile
    }

    #[test]
    fn late_cancel_and_injected_full_disk_preserve_last_revision() {
        let dir = tempfile::tempdir().unwrap();
        let root = temporary_root(&dir);
        let dst = root.join("dest");
        let before = trial(&root, true);
        let after = trial(&root, false);
        commit(&dst, &before, || Ok(())).unwrap();
        let full = Error::from(std::io::Error::from(std::io::ErrorKind::StorageFull));
        assert_eq!(full, Error::NoSpace);
        for error in [
            Error::Cancelled,
            full,
            Error::Permission,
            Error::SourceChanged,
        ] {
            assert_eq!(commit(&dst, &after, || Err(error)), Err(error));
            assert_eq!(reopen(&dst).unwrap().as_ref(), Some(&before));
            assert!(!dst.join("record-00000002.json").exists());
        }
    }

    #[test]
    fn interrupted_process() {
        const PHASE: &str = "OBLIQUE_MIGRATION_TEST_PHASE";
        if let Ok(phase) = std::env::var(PHASE) {
            let root = std::env::current_dir().unwrap();
            let later = preview_preset(&root.join("trial.mawpreset"))
                .unwrap()
                .profile;
            commit(&root.join("dest"), &later, || {
                if phase == "staged" {
                    std::process::exit(41);
                }
                Ok(())
            })
            .unwrap();
            std::process::exit(42);
        }
        let dir = tempfile::tempdir().unwrap();
        let root = temporary_root(&dir);
        let dst = root.join("dest");
        let before = trial(&root, true);
        commit(&dst, &before, || Ok(())).unwrap();
        trial(&root, false);
        for (phase, code, expected) in [("staged", 41, true), ("published", 42, false)] {
            let status = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "journal::tests::interrupted_process"])
                .current_dir(&root)
                .env(PHASE, phase)
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(code));
            assert_eq!(
                reopen(&dst).unwrap().unwrap().bool("maw_glass"),
                Some(expected)
            );
        }
        assert_eq!(rollback(&dst).unwrap(), Some(before));
    }
}
