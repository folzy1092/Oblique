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
    sync::atomic::AtomicBool,
};

use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{AuthStatus, Error, Profile, Selection, check_cancel, paths};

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
        // Version 1 always writes compact JSON in declaration/key order. Serde
        // otherwise folds duplicate map keys (including escaped spellings) and
        // accepts missing Option fields as null, even with deny_unknown_fields.
        if serde_json::to_vec(&record).map_err(|_| Error::CorruptJournal)? != *file.data
            || record.version != VERSION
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

    fn previous(&self, id: u32, selected: &Profile) -> Result<Record, Error> {
        let previous = self.read(id)?;
        let restored = previous.profile.as_ref().ok_or(Error::CorruptJournal)?;
        if previous.auth != selected.summary.auth || !same_slots(selected, restored) {
            return Err(Error::CorruptJournal);
        }
        Ok(previous)
    }

    fn append(
        &self,
        record: &Record,
        cancel: &AtomicBool,
        before_publish: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(), Error> {
        check_cancel(cancel)?;
        if self.next > MAX_REVISIONS {
            return Err(Error::StorageLimit);
        }
        let bytes = serde_json::to_vec(record).map_err(|_| Error::Malformed)?;
        if bytes.len() as u64 > MAX_ENTRY {
            return Err(Error::TooLarge);
        }
        paths::ensure_space(&self.dir, bytes.len() as u64 + OVERHEAD)?;
        let name = payload(self.next);
        let mut stage = Stage {
            file: paths::create_new(&self.dir, &name)?,
            dir: &self.dir,
            name: &name,
            published: false,
        };
        stage.file.write_all(&bytes)?;
        stage.file.sync_all()?;
        paths::sync_dir(&self.dir)?;
        let digest = Sha256::digest(&bytes);
        let marker = format!("commit-{:08}-{digest:x}", self.next);
        // The final source check can take time. Verify the selected entry
        // still names our original, intact stage after that check returns.
        before_publish()?;
        let check = paths::read_file(&self.dir, OsStr::new(&name), MAX_ENTRY, true)
            .map_err(|_| Error::CorruptJournal)?;
        let original = cap_std::fs::Metadata::from_file(&stage.file)?;
        if check.id != paths::identity(&original) || *check.data != bytes {
            return Err(Error::CorruptJournal);
        }
        check_cancel(cancel)?;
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
    file: File,
    dir: &'a Dir,
    name: &'a str,
    published: bool,
}

impl Drop for Stage<'_> {
    fn drop(&mut self) {
        if !self.published
            && paths::same_stage(self.dir, OsStr::new(self.name), &self.file).unwrap_or(false)
        {
            // Only our exclusively created staging file. A crash or denied
            // removal leaves an uncommitted record which readers ignore.
            let _ = self.dir.remove_file(self.name);
        }
    }
}

fn same_slots(a: &Profile, b: &Profile) -> bool {
    a.slots().len() == b.slots().len() && a.slots().iter().all(|id| b.slots().contains(id))
}

pub(crate) fn commit(
    destination: &Path,
    profile: &Profile,
    selection: &Selection,
    cancel: &AtomicBool,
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
            if !same_slots(previous, profile) {
                return Err(Error::ProfileConflict);
            }
        }
    }
    // An idempotent retry above is safe even when its original baseline has
    // been superseded by that very commit. Never overwrite a different choice.
    if let Selection::Reviewed(expected) = selection
        && expected.as_deref() != latest.as_ref().and_then(|r| r.profile.as_ref())
    {
        return Err(Error::ProfileConflict);
    }
    let record = Record {
        version: VERSION,
        revision: journal.next,
        auth: profile.summary.auth,
        undo: latest.and_then(|r| r.profile.map(|_| r.revision)),
        profile: Some(profile.clone()),
    };
    journal.append(&record, cancel, before_publish)?;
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

/// Keep the selected non-secret snapshot stable until a separate vault has
/// atomically published its first encrypted record. The closure is local only.
/// The lock is also needed for an empty selection to serialize first runs.
pub fn with_selection<T>(
    destination: &Path,
    expected: Option<&Profile>,
    start: impl FnOnce() -> T,
) -> Result<T, Error> {
    with_selection_history(destination, expected, |_| Ok(start()))
}

/// First vault creation only. Walk the selected branch newest first, without
/// retaining a collection of full profiles. Each undo link strictly decreases
/// and there can be at most MAX_REVISIONS records. No scan on ordinary reopen.
pub fn with_selection_history<T>(
    destination: &Path,
    expected: Option<&Profile>,
    start: impl FnOnce(&mut dyn Iterator<Item = Result<Profile, Error>>) -> Result<T, Error>,
) -> Result<T, Error> {
    let journal = Journal::open(destination, Access::Commit)?.ok_or(Error::Io)?;
    let mut current = journal.latest()?;
    if current.as_ref().and_then(|entry| entry.profile.as_ref()) != expected {
        return Err(Error::ProfileConflict);
    }
    let mut history = std::iter::from_fn(|| {
        let record = current.take()?;
        let profile = record.profile?;
        if let Some(id) = record.undo {
            match journal.previous(id, &profile) {
                Ok(previous) => current = Some(previous),
                Err(error) => return Some(Err(error)),
            }
        }
        Some(Ok(profile))
    });
    start(&mut history)
}

/// Serialize an explicit start with defaults against first-run import jobs.
/// No selection is consumed. Leave even a damaged selection intact and refuse
/// an unsafe destination or an invalid lock file.
pub fn with_fresh_vault<T>(destination: &Path, start: impl FnOnce() -> T) -> Result<T, Error> {
    let dir = paths::private_dir(destination, true)?;
    let lock = paths::journal_lock(&dir, true, true)?.ok_or(Error::Io)?;
    let result = start();
    drop(lock);
    Ok(result)
}

/// Append the preceding accepted preferences as a new revision. The last
/// rollback returns None. Repetition after that is a read-only no-op.
pub fn rollback(destination: &Path) -> Result<Option<Profile>, Error> {
    rollback_inner(destination, None, &AtomicBool::new(false), || Ok(()))
}

/// Undo only the exact profile the user reviewed. The comparison and
/// publication occur under one exclusive journal lock.
pub fn rollback_if(
    destination: &Path,
    expected: &Profile,
    cancel: &AtomicBool,
) -> Result<Option<Profile>, Error> {
    rollback_when(destination, expected, cancel, || Ok(()))
}

/// Check the first-run state while the exclusive selection lock is held.
pub fn rollback_when(
    destination: &Path,
    expected: &Profile,
    cancel: &AtomicBool,
    check: impl FnOnce() -> Result<(), Error>,
) -> Result<Option<Profile>, Error> {
    check_cancel(cancel)?;
    rollback_inner(destination, Some(expected), cancel, check)
}

fn rollback_inner(
    destination: &Path,
    expected: Option<&Profile>,
    cancel: &AtomicBool,
    check: impl FnOnce() -> Result<(), Error>,
) -> Result<Option<Profile>, Error> {
    let journal = Journal::open(destination, Access::Undo)?;
    let current = journal.as_ref().map(Journal::latest).transpose()?.flatten();
    if expected.is_some() && current.as_ref().and_then(|r| r.profile.as_ref()) != expected {
        return Err(Error::ProfileConflict);
    }
    let (Some(journal), Some(current)) = (journal, current) else {
        return Ok(None);
    };
    let Some(selected) = &current.profile else {
        return Ok(None);
    };
    let (profile, undo) = if let Some(id) = current.undo {
        let previous = journal.previous(id, selected)?;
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
    journal.append(&record, cancel, check)?;
    Ok(record.profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview_preset;
    use std::{fs, process::Command};

    fn commit(
        destination: &Path,
        profile: &Profile,
        before_publish: impl FnOnce() -> Result<(), Error>,
    ) -> Result<Profile, Error> {
        super::commit(
            destination,
            profile,
            &Selection::Unspecified,
            &AtomicBool::new(false),
            before_publish,
        )
    }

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

    // Simulate a checksum-valid but noncanonical local record. The journal
    // digest is a damage detector and cannot authorize arbitrary JSON.
    fn rewrite_record(dst: &Path, revision: u32, edit: impl FnOnce(&str) -> String) {
        let path = dst.join(payload(revision));
        let original = fs::read_to_string(&path).unwrap();
        let modified = edit(&original);
        assert_ne!(modified, original);
        let marker = |raw: &str| format!("commit-{revision:08}-{:x}", Sha256::digest(raw));
        fs::write(path, &modified).unwrap();
        fs::rename(dst.join(marker(&original)), dst.join(marker(&modified))).unwrap();
    }

    #[test]
    fn first_vault_history_streams_the_revision_limit_and_refuses_corrupt_ancestry() {
        let dir = tempfile::tempdir().unwrap();
        let root = temporary_root(&dir);
        let dst = root.join("dest");
        let on = trial(&root, true);
        let off = trial(&root, false);
        let sample = |revision: u32| {
            if revision.is_multiple_of(2) {
                &on
            } else {
                &off
            }
        };
        let journal = Journal::open(&dst, Access::Commit).unwrap().unwrap();
        // Generate immutable test records directly, avoiding quadratic scans
        // and thousands of durable sync operations just to set up the test.
        for revision in 1..=MAX_REVISIONS {
            let record = Record {
                revision,
                version: VERSION,
                auth: AuthStatus::Unsupported,
                profile: Some(sample(revision).clone()),
                undo: (revision > 1).then_some(revision - 1),
            };
            let bytes = serde_json::to_vec(&record).unwrap();
            paths::create_new(&journal.dir, &payload(revision))
                .unwrap()
                .write_all(&bytes)
                .unwrap();
            let marker = format!("commit-{revision:08}-{:x}", Sha256::digest(&bytes));
            paths::create_new(&journal.dir, &marker).unwrap();
        }
        drop(journal);
        let selected = Some(sample(MAX_REVISIONS));
        let start = std::time::Instant::now();
        with_selection_history(&dst, selected, |history| {
            for revision in (1..=MAX_REVISIONS).rev() {
                assert_eq!(&history.next().unwrap()?, sample(revision));
            }
            assert!(history.next().is_none());
            Ok(())
        })
        .unwrap();
        eprintln!(
            "Streamed {MAX_REVISIONS} small first-run records in {:?}",
            start.elapsed()
        );
        // Ordinary reopen still needs only the latest profile. A new vault
        // cannot silently authorize a damaged historical checkpoint.
        fs::write(dst.join(payload(1)), b"damaged").unwrap();
        assert_eq!(reopen(&dst).unwrap().as_ref(), selected);
        let result = with_selection_history(&dst, selected, |history| {
            for profile in history {
                profile?;
            }
            panic!("published despite damaged ancestry");
        });
        assert_eq!(result, Err::<(), _>(Error::CorruptJournal));
    }

    #[test]
    fn ambiguous_records_are_rejected_before_reopen_rollback_or_append() {
        for (before, after) in [
            (
                r#""maw_glass":true"#,
                r#""maw_glass":false,"maw_glass":true"#,
            ),
            (
                r#""maw_glass":true"#,
                r#""maw_glass":false,"maw_\u0067lass":true"#,
            ),
            (r#""undo":null,"#, ""),
            (r#""active":null,"#, ""),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = temporary_root(&dir);
            let dst = root.join("dest");
            let initial = trial(&root, true);
            commit(&dst, &initial, || Ok(())).unwrap();
            rewrite_record(&dst, 1, |s| s.replace(before, after));
            assert_eq!(reopen(&dst), Err(Error::CorruptJournal));
            assert_eq!(rollback(&dst), Err(Error::CorruptJournal));
            assert_eq!(
                commit(&dst, &initial, || Ok(())),
                Err(Error::CorruptJournal)
            );
            assert!(!dst.join(payload(2)).exists());
        }
    }

    #[test]
    fn changed_stage_is_neither_published_nor_removed_on_cancel() {
        for cancel in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let root = temporary_root(&dir);
            let dst = root.join("dest");
            let before = trial(&root, true);
            let after = trial(&root, false);
            commit(&dst, &before, || Ok(())).unwrap();
            let stage = dst.join(payload(2));
            let result = commit(&dst, &after, || {
                fs::rename(&stage, root.join("moved")).unwrap();
                fs::write(&stage, b"unrelated").unwrap();
                if cancel {
                    Err(Error::Cancelled)
                } else {
                    Ok(())
                }
            });
            assert!(result.is_err());
            assert_eq!(fs::read(stage).unwrap(), b"unrelated");
            assert_eq!(reopen(&dst).unwrap(), Some(before));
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
