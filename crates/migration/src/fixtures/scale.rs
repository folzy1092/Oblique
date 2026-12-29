// SPDX-License-Identifier: GPL-3.0-or-later
//! MIG-07. Exercise the real settings journal and private I/O with an adjacent
//! test-only archive. Neither the fixture API nor the desktop opens this format.
mod pages;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use cap_std::fs::Dir;
use sha2::{Digest, Sha256};

use super::{Error, Plan, Profile, paths, preview_fixture, write_fixture};
use crate::{check_cancel, reopen, rollback};
use pages::{Counts, Kind, Page};

const SLOTS: [u8; 7] = [8, 0, 3, 4, 10, 7, 1];
const JOURNAL: &str = "journal";
const CHILD: &str = "OBLIQUE_MIG07_READ_ONLY_CHILD";

const COUNTS: &str = "OBLIQUE_MIG07_AGGREGATES";
const PREFIX: &str = "oblique-mig07-";

#[derive(Debug, Default, Eq, PartialEq, serde::Serialize)]
struct Report {
    slots: BTreeMap<u8, Counts>,
    bytes: u64,
    largest: usize,
    files: usize,
}

#[derive(Debug, Eq, PartialEq)]
struct Review {
    directory: paths::Identity,
    identities: Vec<paths::Identity>,
    kept: Report,
    skipped: usize,
}

fn inspect(
    dir: &Dir,
    pages: &[Page],
    source: bool,
    mut visit: impl FnMut(&Page, &mut [u8]) -> Result<(), Error>,
) -> Result<Review, Error> {
    let started = Instant::now();
    let mut kept = Report::default();
    let mut identities = Vec::new();
    let mut skipped = 0;
    for page in pages {
        if !source && page.kind == Kind::Unknown {
            continue;
        }
        if started.elapsed() > Duration::from_secs(90) {
            return Err(Error::StorageLimit);
        }
        let mut input = paths::read_file(dir, page.name.as_ref(), pages::PAGE_LIMIT, true)?;
        if <[u8; 32]>::from(Sha256::digest(&input.data)) != page.digest {
            return Err(Error::Checksum);
        }
        identities.push(input.id);
        if page.kind == Kind::Unknown {
            skipped += 1;
            continue;
        }
        kept.files += 1;
        kept.bytes += input.data.len() as u64;
        kept.largest = kept.largest.max(input.data.len());
        kept.slots
            .entry(page.slot)
            .or_default()
            .observe(page.kind, &input.data);
        visit(page, &mut input.data)?;
    }
    let files = dir
        .entries()?
        .take(pages.len() + 1)
        .try_fold(0, |n, entry| entry.map(|_| n + 1))?;
    if files != identities.len() {
        return Err(Error::ProfileConflict);
    }
    Ok(Review {
        directory: paths::identity(&dir.dir_metadata()?),
        identities,
        kept,
        skipped,
    })
}

// The test has exactly two distinct fixture profiles. Only the journal's
// selected profile identifies its archive. The prior archive remains intact.
fn archive(profile: &Profile) -> String {
    let digest = Sha256::digest(serde_json::to_vec(profile).unwrap());
    format!("fixture-{digest:x}")
}

struct Trial {
    source: PathBuf,
    plan: Plan,
    pages: Vec<Page>,
    review: Review,
}

#[derive(PartialEq)]
enum Run {
    Cancel,
    Corrupt,
    Complete,
}

impl Trial {
    fn new(root: &Path, full: bool) -> Self {
        let src = root.join(if full { "large" } else { "small" });
        write_fixture(&src, &SLOTS, if full { 10 } else { 8 }).unwrap();
        let plan = preview_fixture(&src).unwrap();
        let source = src.join("pages");
        let dir = paths::private_dir(&source, true).unwrap();
        let pages = pages::generate(plan.profile(), full, Some(&dir));
        let review = inspect(&dir, &pages, true, |_, _| Ok(())).unwrap();
        assert_eq!(review.skipped, SLOTS.len());
        Self {
            source,
            plan,
            pages,
            review,
        }
    }

    fn publish(&self, root: &Path, run: Run) -> Result<Profile, Error> {
        let journal = root.join(JOURNAL);
        let profile = self.plan.profile();
        let src = paths::private_dir(&self.source, false)?;
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let name = archive(profile);
        let stage = builder.prefix(&name).rand_bytes(0).tempdir_in(root)?;
        let dst = paths::private_dir(stage.path(), false)?;
        paths::ensure_space(
            &dst,
            self.review.kept.bytes + self.plan.summary().required_bytes,
        )?;
        let cancel = AtomicBool::new(false);
        let mut written = 0;
        let copied = inspect(&src, &self.pages, true, |page, bytes| {
            check_cancel(&cancel)?;
            if run == Run::Corrupt && written == 0 {
                bytes[0] ^= 1;
            }
            pages::write(&dst, &page.name, bytes)?;
            written += 1;
            if run == Run::Cancel && written == self.review.kept.files / 2 {
                cancel.store(true, Ordering::Release);
            }
            Ok(())
        })?;
        if copied != self.review {
            return Err(Error::SourceChanged);
        }
        paths::sync_dir(&dst)?;
        paths::sync_dir(&paths::open_dir(root)?)?;
        let staged = inspect(&dst, &self.pages, false, |_, _| Ok(()))?;
        if staged.kept != self.review.kept {
            return Err(Error::Checksum);
        }
        let verified = inspect(
            &paths::private_dir(&self.source, false)?,
            &self.pages,
            true,
            |_, _| Ok(()),
        )?;
        if verified != self.review {
            return Err(Error::SourceChanged);
        }
        let result = self.plan.commit(&journal, &cancel);
        if result.is_ok() || result == Err(Error::CheckAfterRestart) {
            // A marker may already exist. Keep the verified pages until the
            // parent test's private temporary root is dropped.
            let _ = stage.keep();
        }
        result
    }
}

fn restart(root: &Path, phase: &str, report: Option<&Report>) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "fixtures::scale::large_profile", "--nocapture"])
        .current_dir(root)
        .env(CHILD, phase)
        .env(COUNTS, serde_json::to_string(&report).unwrap())
        .status()
        .unwrap();
    // A stale test filter (zero tests run) must not look like a restart.
    assert_eq!(status.code(), Some(43));
}

fn verify_restart(root: &Path, phase: &str) {
    assert!(
        root.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(PREFIX)
    );
    let selected = reopen(&root.join(JOURNAL)).unwrap();
    match phase {
        "empty" => assert!(selected.is_none()),
        "large" | "small" => {
            let profile = selected.unwrap();
            let dir = paths::private_dir(&root.join(archive(&profile)), false).unwrap();
            let pages = pages::generate(&profile, phase == "large", None);
            let actual = inspect(&dir, &pages, false, |_, _| Ok(())).unwrap();
            assert_eq!(actual.skipped, 0);
            let counts = serde_json::to_string(&actual.kept).unwrap();
            assert_eq!(counts, std::env::var(COUNTS).unwrap());
            if phase == "large" {
                println!("MIG-07 cold reopen {counts}");
            }
        }
        _ => panic!("invalid synthetic restart phase"),
    }
}

fn private_lab() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::Builder::new().prefix(PREFIX).tempdir().unwrap();
    #[cfg(windows)]
    let root = temp.path().to_owned();
    #[cfg(not(windows))]
    let root = temp.path().canonicalize().unwrap();
    (temp, root)
}

#[test]
fn replaced_and_oversized_pages_do_not_publish() {
    let (_temp, root) = private_lab();
    let trial = Trial::new(&root, false);
    let dir = paths::private_dir(&trial.source, false).unwrap();
    let name = &trial.pages[0].name;
    let page = trial.source.join(name);
    let original = paths::read_file(&dir, name.as_ref(), pages::PAGE_LIMIT, true).unwrap();
    let bytes = original.data.to_vec();
    drop(original);
    std::fs::rename(&page, root.join("original.page")).unwrap();
    pages::write(&dir, name, &bytes).unwrap();
    assert_eq!(
        trial.publish(&root, Run::Complete),
        Err(Error::SourceChanged)
    );
    std::fs::File::options()
        .write(true)
        .open(&page)
        .unwrap()
        .set_len(pages::PAGE_LIMIT + 1)
        .unwrap();
    assert_eq!(trial.publish(&root, Run::Complete), Err(Error::TooLarge));
    assert!(!root.join(archive(trial.plan.profile())).exists());
    assert_eq!(reopen(&root.join(JOURNAL)).unwrap(), None);
}

#[test]
fn large_profile() {
    if let Ok(phase) = std::env::var(CHILD) {
        verify_restart(&std::env::current_dir().unwrap(), &phase);
        std::process::exit(43);
    }
    let started = Instant::now();
    let (_temp, root) = private_lab();
    let root = root.as_path();
    let small = Trial::new(root, false);
    let prior = small.publish(root, Run::Complete).unwrap();
    let trial = Trial::new(root, true);
    let journal = root.join(JOURNAL);
    let reviewed = &trial.review.kept;
    for (slot, chats) in SLOTS.into_iter().zip(pages::CHATS) {
        let counts = reviewed.slots[&slot];
        assert_eq!(counts.chats, chats);
        assert_eq!(counts.messages, chats * 10);
        assert_eq!(counts.drafts, chats.div_ceil(37));
        assert_eq!(
            counts.pending,
            (chats - 1) / 71 + usize::from(slot % 2 == 0)
        );
        assert_eq!(counts.media, chats.div_ceil(4));
        assert_eq!(counts.emoji, chats.div_ceil(4));
        assert_eq!(counts.themes, 1);
    }
    assert_eq!(
        reviewed.slots.values().map(|s| s.chats).sum::<usize>(),
        10_000
    );
    assert_eq!(
        reviewed.slots.values().map(|s| s.messages).sum::<usize>(),
        100_000
    );
    let large = root.join(archive(trial.plan.profile()));
    for (run, error) in [
        (Run::Cancel, Error::Cancelled),
        (Run::Corrupt, Error::Checksum),
    ] {
        assert_eq!(trial.publish(root, run), Err(error));
        assert!(!large.exists());
        assert_eq!(reopen(&journal).unwrap().as_ref(), Some(&prior));
    }
    restart(root, "small", Some(&small.review.kept));
    let before_copy = Instant::now();
    let accepted = trial.publish(root, Run::Complete).unwrap();
    println!(
        "MIG-07 verified copy {:?}, skipped {}",
        before_copy.elapsed(),
        trial.review.skipped
    );
    // Retrying the same profile must leave a single undo step.
    assert_eq!(
        trial
            .plan
            .commit(&journal, &AtomicBool::new(false))
            .unwrap(),
        accepted
    );
    restart(root, "large", Some(reviewed));
    assert_eq!(rollback(&journal).unwrap(), Some(prior));
    restart(root, "small", Some(&small.review.kept));
    assert_eq!(rollback(&journal).unwrap(), None);
    restart(root, "empty", None);
    let src = paths::private_dir(&trial.source, false).unwrap();
    assert_eq!(
        inspect(&src, &trial.pages, true, |_, _| Ok(())).unwrap(),
        trial.review
    );
    println!("MIG-07 total {:?}", started.elapsed());
}
