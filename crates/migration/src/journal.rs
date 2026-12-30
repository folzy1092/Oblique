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
// A rollback is itself an immutable append. Keep room for every possible
// predecessor of a full v1 journal, plus interrupted undo stages. This
// reserve cannot be spent on a new import or increase the live chain depth.
const LAST_UNDO: u32 = MAX_REVISIONS * 2 + 32;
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

#[derive(Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    revision: u32,
    auth: AuthStatus,
    undo: Option<u32>,
    profile: Option<Profile>,
}

// File identities belong to a review, never to the portable journal format.
#[derive(Eq, PartialEq)]
struct Revision {
    record: Record,
    payload: paths::Identity,
    marker: paths::Identity,
}

/// The selected revision and its exact rollback target, captured together.
/// No lock or open file is held while the user reviews the change.
#[derive(Eq, PartialEq)]
pub struct UndoPlan {
    directory: paths::Identity,
    lock: paths::Identity,
    selected: Revision,
    previous: Option<Revision>,
}

impl std::fmt::Debug for UndoPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UndoPlan")
            .field("previous", &self.previous())
            .finish_non_exhaustive()
    }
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
        .filter(|n| (1..=LAST_UNDO).contains(n))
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
            if paths::folder_metadata(&dir, &name) {
                continue;
            }
            let name = name.to_str().ok_or(Error::ProfileConflict)?;
            if name == paths::JOURNAL_LOCK {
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

    fn read(&self, revision: u32) -> Result<Revision, Error> {
        let expected = self.published.get(&revision).ok_or(Error::CorruptJournal)?;
        let marker = format!("commit-{revision:08}-{expected}");
        let marker = paths::read_file(&self.dir, OsStr::new(&marker), 0, true)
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
            || (revision > MAX_REVISIONS && record.undo.is_some_and(|id| id >= MAX_REVISIONS))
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
        Ok(Revision {
            record,
            payload: file.id,
            marker: marker.id,
        })
    }

    fn latest(&self) -> Result<Option<Revision>, Error> {
        self.published
            .last_key_value()
            .map(|(&revision, _)| self.read(revision))
            .transpose()
    }

    fn previous(&self, id: u32, selected: &Profile) -> Result<Revision, Error> {
        let previous = self.read(id)?;
        let record = &previous.record;
        let restored = record.profile.as_ref().ok_or(Error::CorruptJournal)?;
        if record.auth != selected.summary.auth || !same_slots(selected, restored) {
            return Err(Error::CorruptJournal);
        }
        Ok(previous)
    }

    fn undo_plan(&self, expected: Option<&Profile>) -> Result<Option<UndoPlan>, Error> {
        let current = self.latest()?;
        if expected.is_some()
            && current.as_ref().and_then(|r| r.record.profile.as_ref()) != expected
        {
            return Err(Error::ProfileConflict);
        }
        let Some(selected) = current else {
            return Ok(None);
        };
        let Some(profile) = &selected.record.profile else {
            return Ok(None);
        };
        if self.next > LAST_UNDO {
            return Err(Error::StorageLimit);
        }
        let previous = selected
            .record
            .undo
            .map(|id| self.previous(id, profile))
            .transpose()?;
        Ok(Some(UndoPlan {
            directory: paths::identity(&self.dir.dir_metadata()?),
            lock: paths::identity(&cap_std::fs::Metadata::from_file(&self.lock)?),
            selected,
            previous,
        }))
    }

    // Reopen by name after the final callback. The original directory and lock
    // handles can both stay valid after a rename. Keep the exclusive lock held.
    fn check_binding(&self, destination: &Path) -> Result<(), Error> {
        let current = paths::private_dir(destination, false)?;
        if paths::identity(&current.dir_metadata()?) != paths::identity(&self.dir.dir_metadata()?)
            || !paths::same_stage(&current, OsStr::new(paths::JOURNAL_LOCK), &self.lock)?
        {
            return Err(Error::ProfileConflict);
        }
        Ok(())
    }

    fn append(
        &self,
        destination: &Path,
        record: &Record,
        cancel: &AtomicBool,
        before_publish: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(), Error> {
        check_cancel(cancel)?;
        if self.next > LAST_UNDO {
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
        self.check_binding(destination)?;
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

pub(crate) fn storage_estimate(
    destination: &Path,
    reviewed: Option<&Profile>,
    proposed: &Profile,
) -> Result<crate::StorageEstimate, Error> {
    let destination = paths::checked_path(destination, false)?;
    let journal = Journal::open(&destination, Access::Read)?;
    let current = journal.as_ref().map(Journal::latest).transpose()?.flatten();
    // Rolling back to an empty selection preserves the journal's auth type.
    // A reordered fixture is compatible only if it retains the entire roster.
    if current.as_ref().and_then(|r| r.record.profile.as_ref()) != reviewed
        || current
            .as_ref()
            .is_some_and(|r| r.record.auth != proposed.summary.auth)
        || reviewed.is_some_and(|previous| !same_slots(previous, proposed))
    {
        return Err(Error::ProfileConflict);
    }
    let required = if reviewed == Some(proposed) {
        0
    } else if journal.as_ref().is_some_and(|j| j.next > MAX_REVISIONS) {
        return Err(Error::StorageLimit);
    } else {
        estimate(proposed)?
    };
    let available = if let Some(journal) = journal {
        paths::available_space(&journal.dir)?
    } else {
        // Even an empty pre-existing directory can be on another volume.
        let dir = match paths::private_dir(&destination, false) {
            Err(Error::Missing) => paths::open_dir(destination.parent().ok_or(Error::UnsafePath)?)?,
            result => result?,
        };
        paths::available_space(&dir)?
    };
    Ok(crate::StorageEstimate {
        required,
        available,
    })
}

pub(crate) fn commit(
    destination: &Path,
    profile: &Profile,
    selection: &Selection,
    cancel: &AtomicBool,
    before_publish: impl FnOnce() -> Result<(), Error>,
) -> Result<(Profile, Option<Profile>), Error> {
    profile.validate()?;
    let journal = Journal::open(destination, Access::Commit)?.ok_or(Error::Io)?;
    let latest = journal.latest()?.map(|r| r.record);
    if let Some(record) = &latest {
        if record.auth != profile.summary.auth {
            return Err(Error::ProfileConflict);
        }
        if let Some(previous) = &record.profile {
            if previous == profile {
                let predecessor = record
                    .undo
                    .map(|id| journal.previous(id, profile))
                    .transpose()?
                    .and_then(|r| r.record.profile);
                before_publish()?;
                journal.check_binding(destination)?;
                return Ok((previous.clone(), predecessor));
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
    if journal.next > MAX_REVISIONS {
        return Err(Error::StorageLimit);
    }
    let record = Record {
        version: VERSION,
        revision: journal.next,
        auth: profile.summary.auth,
        undo: latest
            .as_ref()
            .and_then(|r| r.profile.as_ref().map(|_| r.revision)),
        profile: Some(profile.clone()),
    };
    journal.append(destination, &record, cancel, before_publish)?;
    Ok((profile.clone(), latest.and_then(|r| r.profile)))
}

/// Reopen only a committed and validated profile. A missing destination or
/// successful rollback to the initial state yields None, without creating files.
pub fn reopen(destination: &Path) -> Result<Option<Profile>, Error> {
    let Some(journal) = Journal::open(destination, Access::Read)? else {
        return Ok(None);
    };
    Ok(journal.latest()?.and_then(|r| r.record.profile))
}

// An absent directory, an explicit undo to an empty selection and a new
// import containing identical preferences all need different treatment.
// Keep file identities in memory only. A fresh forward import points at
// its direct predecessor, an undo inherits its target's own predecessor.
#[derive(PartialEq, Eq)]
pub struct PublishedUndo {
    directory: paths::Identity,
    lock: paths::Identity,
    source: Revision,
    target: Option<Revision>,
    publication: Revision,
}

impl Journal {
    fn recovery(
        &self,
        applied: [u8; 32],
        publication: Revision,
    ) -> Result<Option<Box<PublishedUndo>>, Error> {
        let Some((&id, _)) = self.published.iter().rev().nth(1) else {
            return Ok(None);
        };
        if publication.record.undo == Some(id) {
            return Ok(None);
        }
        let source = self.read(id)?;
        let Some(profile) = &source.record.profile else {
            return Ok(None);
        };
        if profile.selection_digest()? != applied || source.record.auth != publication.record.auth {
            return Ok(None);
        }
        let target = source
            .record
            .undo
            .map(|n| self.previous(n, profile))
            .transpose()?;
        if publication.record.profile.as_ref()
            != target.as_ref().and_then(|r| r.record.profile.as_ref())
            || publication.record.undo != target.as_ref().and_then(|r| r.record.undo)
        {
            return Ok(None);
        }
        Ok(Some(Box::new(PublishedUndo {
            directory: paths::identity(&self.dir.dir_metadata()?),
            lock: paths::identity(&cap_std::fs::Metadata::from_file(&self.lock)?),
            source,
            target,
            publication,
        })))
    }
}

/// Refresh the report only after acquiring the encrypted vault. A different
/// process may have changed both records while this window was locked.
pub fn reopen_for_vault(
    destination: &Path,
    applied: Option<[u8; 32]>,
) -> Result<(Option<Profile>, Option<Box<PublishedUndo>>), Error> {
    let Some(journal) = Journal::open(destination, Access::Read)? else {
        return Ok((None, None));
    };
    let Some(publication) = journal.latest()? else {
        return Ok((None, None));
    };
    if let Some(applied) = applied
        && publication
            .record
            .profile
            .as_ref()
            .map(Profile::selection_digest)
            .transpose()?
            != Some(applied)
    {
        let selected = publication.record.profile.clone();
        return Ok((selected, journal.recovery(applied, publication)?));
    }
    Ok((publication.record.profile, None))
}

impl PublishedUndo {
    /// Revalidate the exact records shown on unlock and hold the journal
    /// read lock until the ordered vault writer confirms durable storage.
    pub fn finish<T>(
        &self,
        destination: &Path,
        applied: [u8; 32],
        cancel: &AtomicBool,
        save: impl FnOnce() -> Result<T, Error>,
    ) -> Result<T, Error> {
        check_cancel(cancel)?;
        let journal = Journal::open(destination, Access::Read)?.ok_or(Error::ProfileConflict)?;
        let publication = journal.latest()?.ok_or(Error::ProfileConflict)?;
        if journal.recovery(applied, publication)?.as_deref() != Some(self) {
            return Err(Error::ProfileConflict);
        }
        journal.check_binding(destination)?;
        check_cancel(cancel)?;
        save()
    }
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
    let mut current = journal.latest()?.map(|r| r.record);
    if current.as_ref().and_then(|entry| entry.profile.as_ref()) != expected {
        return Err(Error::ProfileConflict);
    }
    let mut history = std::iter::from_fn(|| {
        let record = current.take()?;
        let profile = record.profile?;
        if let Some(id) = record.undo {
            match journal.previous(id, &profile) {
                Ok(previous) => current = Some(previous.record),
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

/// Read the selected revision and its predecessor under a shared lock.
/// A missing or different selection is a conflict. Nothing is created.
pub fn preview_undo(destination: &Path, expected: &Profile) -> Result<UndoPlan, Error> {
    Journal::open(destination, Access::Read)?
        .ok_or(Error::ProfileConflict)?
        .undo_plan(Some(expected))?
        .ok_or(Error::ProfileConflict)
}

impl UndoPlan {
    /// None means that rollback will clear the last selection.
    pub fn previous(&self) -> Option<&Profile> {
        self.previous.as_ref()?.record.profile.as_ref()
    }

    /// Revalidate both revisions under the exclusive publication lock.
    /// Selecting the same settings again does not authorize a new revision.
    pub fn commit_when(
        self,
        destination: &Path,
        cancel: &AtomicBool,
        check: impl FnOnce() -> Result<(), Error>,
    ) -> Result<Option<Profile>, Error> {
        rollback_inner(
            destination,
            self.selected.record.profile.as_ref(),
            Some(&self),
            cancel,
            check,
        )
    }
}

/// Append the preceding accepted preferences as a new revision. The last
/// rollback returns None. Repetition after that is a read-only no-op.
pub fn rollback(destination: &Path) -> Result<Option<Profile>, Error> {
    rollback_inner(destination, None, None, &AtomicBool::new(false), || Ok(()))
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
    rollback_inner(destination, Some(expected), None, cancel, check)
}

fn rollback_inner(
    destination: &Path,
    expected: Option<&Profile>,
    reviewed: Option<&UndoPlan>,
    cancel: &AtomicBool,
    check: impl FnOnce() -> Result<(), Error>,
) -> Result<Option<Profile>, Error> {
    check_cancel(cancel)?;
    let Some(journal) = Journal::open(destination, Access::Undo)? else {
        return if expected.is_some() {
            Err(Error::ProfileConflict)
        } else {
            Ok(None)
        };
    };
    let Some(plan) = journal.undo_plan(expected)? else {
        return Ok(None);
    };
    if reviewed.is_some_and(|approved| *approved != plan) {
        return Err(Error::ProfileConflict);
    }
    let previous = plan.previous.map(|r| r.record);
    let record = Record {
        version: VERSION,
        revision: journal.next,
        auth: plan.selected.record.auth,
        undo: previous.as_ref().and_then(|r| r.undo),
        profile: previous.and_then(|r| r.profile),
    };
    journal.append(destination, &record, cancel, || {
        check()?;
        // The final check may take time. Refuse a replacement even if the
        // new file contains precisely the same validated preferences.
        if reviewed.is_some() && journal.undo_plan(expected)?.as_ref() != reviewed {
            return Err(Error::ProfileConflict);
        }
        Ok(())
    })?;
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
        .map(|(selected, _)| selected)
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
    fn undo_preview_is_read_only_and_commit_checks_cancellation_and_first_run() {
        let dir = tempfile::tempdir().unwrap();
        let root = temporary_root(&dir);
        let dst = root.join("dest");
        let first = trial(&root, true);
        let second = trial(&root, false);
        let cancel = AtomicBool::new(false);
        assert_eq!(
            preview_undo(&dst, &first).unwrap_err(),
            Error::ProfileConflict
        );
        assert!(!dst.exists());
        commit(&dst, &first, || Ok(())).unwrap();
        assert!(preview_undo(&dst, &first).unwrap().previous().is_none());
        commit(&dst, &second, || Ok(())).unwrap();
        assert_eq!(
            preview_undo(&dst, &first).unwrap_err(),
            Error::ProfileConflict
        );
        let plan = preview_undo(&dst, &second).unwrap();
        assert_eq!(plan.previous(), Some(&first));
        assert_eq!(fs::read_dir(&dst).unwrap().count(), 5);
        assert_eq!(
            plan.commit_when(&dst, &AtomicBool::new(true), || panic!("cancelled")),
            Err(Error::Cancelled)
        );
        let plan = preview_undo(&dst, &second).unwrap();
        assert_eq!(
            plan.commit_when(&dst, &cancel, || Err(Error::ProfileConflict)),
            Err(Error::ProfileConflict)
        );
        assert!(!dst.join(payload(3)).exists());
        assert_eq!(reopen(&dst).unwrap().as_ref(), Some(&second));
        let plan = preview_undo(&dst, &second).unwrap();
        let restored = plan
            .commit_when(&dst, &cancel, || {
                assert_eq!(preview_undo(&dst, &second).unwrap_err(), Error::Busy);
                Ok(())
            })
            .unwrap();
        assert_eq!(restored.as_ref(), Some(&first));
        let last = preview_undo(&dst, &first).unwrap();
        assert!(last.previous().is_none());
        assert_eq!(last.commit_when(&dst, &cancel, || Ok(())), Ok(None));
        assert!(reopen(&dst).unwrap().is_none());
    }

    #[test]
    fn undo_review_rejects_aba_even_when_both_profiles_match_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = temporary_root(&dir);
        let dst = root.join("dest");
        let a = trial(&root, true);
        let b = trial(&root, false);
        commit(&dst, &a, || Ok(())).unwrap();
        commit(&dst, &b, || Ok(())).unwrap();
        let stale = preview_undo(&dst, &b).unwrap();
        assert_eq!(stale.previous(), Some(&a));
        commit(&dst, &a, || Ok(())).unwrap();
        assert_eq!(rollback(&dst).unwrap().as_ref(), Some(&b));
        assert_eq!(preview_undo(&dst, &b).unwrap().previous(), Some(&a));
        assert_eq!(
            stale.commit_when(&dst, &AtomicBool::new(false), || panic!("stale review")),
            Err(Error::ProfileConflict)
        );
        assert!(!dst.join(payload(5)).exists());
        assert_eq!(reopen(&dst).unwrap(), Some(b));
    }

    #[test]
    fn undo_rejects_changed_predecessor_with_unchanged_revision_and_file_ids() {
        let dir = tempfile::tempdir().unwrap();
        let root = temporary_root(&dir);
        let dst = root.join("dest");
        let first = trial(&root, true);
        let second = trial(&root, false);
        commit(&dst, &first, || Ok(())).unwrap();
        commit(&dst, &second, || Ok(())).unwrap();
        let plan = preview_undo(&dst, &second).unwrap();
        // Rewrite the same file and rename its existing marker. There is
        // still a valid pair of records with the original revision numbers.
        rewrite_record(&dst, 1, |original| {
            let mut record: Record = serde_json::from_str(original).unwrap();
            record.profile = Some(second.clone());
            serde_json::to_string(&record).unwrap()
        });
        assert_eq!(
            preview_undo(&dst, &second).unwrap().previous(),
            Some(&second)
        );
        assert_eq!(
            plan.commit_when(&dst, &AtomicBool::new(false), || panic!(
                "changed predecessor"
            )),
            Err(Error::ProfileConflict)
        );
        assert!(!dst.join(payload(3)).exists());
    }

    #[test]
    fn undo_rechecks_identity_of_both_records_and_markers_before_publication() {
        for revision in [1, 2] {
            for marker in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let root = temporary_root(&dir);
                let dst = root.join("dest");
                let first = trial(&root, true);
                let second = trial(&root, false);
                commit(&dst, &first, || Ok(())).unwrap();
                commit(&dst, &second, || Ok(())).unwrap();
                let plan = preview_undo(&dst, &second).unwrap();
                let name = if marker {
                    let bytes = fs::read(dst.join(payload(revision))).unwrap();
                    format!("commit-{revision:08}-{:x}", Sha256::digest(bytes))
                } else {
                    payload(revision)
                };
                let replace = || {
                    let bytes = fs::read(dst.join(&name))?;
                    fs::rename(dst.join(&name), root.join("original"))?;
                    let directory = paths::private_dir(&dst, false)?;
                    paths::create_new(&directory, &name)?.write_all(&bytes)?;
                    Ok(())
                };
                let cancel = AtomicBool::new(false);
                let result = if marker {
                    plan.commit_when(&dst, &cancel, replace)
                } else {
                    replace().unwrap();
                    plan.commit_when(&dst, &cancel, || panic!("replaced file"))
                };
                assert_eq!(result, Err(Error::ProfileConflict));
                assert!(!dst.join(payload(3)).exists());
                assert_eq!(reopen(&dst).unwrap(), Some(second));
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn final_check_rejects_replaced_directory_or_lock_on_import_retry_and_undo() {
        for directory in [false, true] {
            for operation in ["import", "retry", "undo"] {
                let dir = tempfile::tempdir().unwrap();
                let root = temporary_root(&dir);
                let dst = root.join("dest");
                let moved = root.join("moved");
                let first = trial(&root, true);
                let second = trial(&root, false);
                commit(&dst, &first, || Ok(())).unwrap();
                commit(&dst, &second, || Ok(())).unwrap();
                let replace = || {
                    if directory {
                        fs::rename(&dst, &moved)?;
                        paths::private_dir(&dst, true)?;
                    } else {
                        fs::rename(dst.join(paths::JOURNAL_LOCK), &moved)?;
                        let current = paths::private_dir(&dst, false)?;
                        paths::create_new(&current, paths::JOURNAL_LOCK)?;
                    }
                    Ok(())
                };
                let result = match operation {
                    "import" => commit(&dst, &first, replace).map(Some),
                    "retry" => commit(&dst, &second, replace).map(Some),
                    _ => preview_undo(&dst, &second).unwrap().commit_when(
                        &dst,
                        &AtomicBool::new(false),
                        replace,
                    ),
                };
                assert_eq!(result, Err(Error::ProfileConflict), "{operation}");
                let original = if directory { &moved } else { &dst };
                assert!(!original.join(payload(3)).exists());
                assert_eq!(reopen(original).unwrap(), Some(second));
                if directory {
                    assert_eq!(reopen(&dst).unwrap(), None);
                }
            }
        }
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
    fn recovery_requires_an_actual_published_undo_and_the_reviewed_pair() {
        let dir = tempfile::tempdir().unwrap();
        let root = temporary_root(&dir);
        let dst = root.join("dest");
        let a = trial(&root, true);
        let b = trial(&root, false);
        let applied = b.selection_digest().unwrap();
        let cancel = AtomicBool::new(false);
        let read = || reopen_for_vault(&dst, Some(applied)).unwrap();
        let (absent, proof) = read();
        assert!(absent.is_none() && proof.is_none() && !dst.exists());
        commit(&dst, &a, || Ok(())).unwrap();
        commit(&dst, &b, || Ok(())).unwrap();
        assert!(read().1.is_none());
        // B -> A through a fresh import looks exactly like an undo by
        // value, but it has a different predecessor. Never restore from it.
        commit(&dst, &a, || Ok(())).unwrap();
        assert!(read().1.is_none());
        rollback_if(&dst, &a, &cancel).unwrap();
        rollback_if(&dst, &b, &cancel).unwrap();
        let (selected, proof) = read();
        assert_eq!(selected.as_ref(), Some(&a));
        let proof = proof.unwrap();
        let no_write = || -> Result<(), Error> { panic!("stale recovery wrote settings") };
        assert_eq!(
            proof.finish(&dst, applied, &AtomicBool::new(true), no_write),
            Err(Error::Cancelled)
        );
        assert_eq!(
            proof.finish(&dst, a.selection_digest().unwrap(), &cancel, no_write),
            Err(Error::ProfileConflict)
        );
        proof
            .finish(&dst, applied, &cancel, || {
                assert_eq!(commit(&dst, &b, || Ok(())), Err(Error::Busy));
                Ok(())
            })
            .unwrap();
        // Recreate the same pair in a later revision while UI is open.
        commit(&dst, &b, || Ok(())).unwrap();
        rollback_if(&dst, &b, &cancel).unwrap();
        assert!(read().1.is_some());
        assert_eq!(
            proof.finish(&dst, applied, &cancel, no_write),
            Err(Error::ProfileConflict)
        );
        rollback_if(&dst, &a, &cancel).unwrap();
        let (empty, proof) = read();
        assert!(empty.is_none() && proof.is_none());
        let (empty, proof) = reopen_for_vault(&dst, Some(a.selection_digest().unwrap())).unwrap();
        assert!(empty.is_none() && proof.is_some());
    }

    #[test]
    fn a_full_import_journal_keeps_undo_capacity_across_interrupt_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let root = temporary_root(&dir);
        let dst = root.join("dest");
        let on = trial(&root, true);
        let off = trial(&root, false);
        commit(&dst, &on, || Ok(())).unwrap();
        // An unpublished stage is immutable and consumes a number. Jump to
        // the final regular number without thousands of synchronous writes.
        fs::write(dst.join(payload(MAX_REVISIONS - 1)), b"stale").unwrap();
        commit(&dst, &off, || Ok(())).unwrap();
        assert_eq!(commit(&dst, &on, || Ok(())), Err(Error::StorageLimit));
        assert_eq!(commit(&dst, &off, || Ok(())).unwrap(), off);
        let cancel = AtomicBool::new(false);
        let review = preview_undo(&dst, &off).unwrap();
        assert_eq!(review.previous(), Some(&on));
        assert_eq!(
            review.commit_when(&dst, &cancel, || Err(Error::Cancelled)),
            Err(Error::Cancelled)
        );
        assert_eq!(reopen(&dst).unwrap().as_ref(), Some(&off));
        fs::write(dst.join(payload(MAX_REVISIONS + 1)), b"interrupted").unwrap();
        let restored = preview_undo(&dst, &off)
            .unwrap()
            .commit_when(&dst, &cancel, || Ok(()))
            .unwrap();
        assert_eq!(restored.as_ref(), Some(&on));
        assert_eq!(reopen(&dst).unwrap(), restored);
        assert_eq!(commit(&dst, &off, || Ok(())), Err(Error::StorageLimit));
        assert_eq!(rollback_if(&dst, &on, &cancel).unwrap(), None);
        assert_eq!(reopen(&dst).unwrap(), None);
        assert_eq!(
            fs::read(dst.join(payload(MAX_REVISIONS + 1))).unwrap(),
            b"interrupted"
        );
    }

    #[test]
    fn exhausted_undo_reserve_is_reported_before_offering_a_plan() {
        let dir = tempfile::tempdir().unwrap();
        let root = temporary_root(&dir);
        let dst = root.join("dest");
        let on = trial(&root, true);
        commit(&dst, &on, || Ok(())).unwrap();
        fs::write(dst.join(payload(LAST_UNDO)), b"stale").unwrap();
        assert_eq!(preview_undo(&dst, &on).unwrap_err(), Error::StorageLimit);
        assert_eq!(reopen(&dst).unwrap(), Some(on));
        assert_eq!(
            sequence(&format!("{:08}", LAST_UNDO + 1)),
            Err(Error::CorruptJournal)
        );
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
