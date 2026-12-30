// SPDX-License-Identifier: GPL-3.0-or-later
//! Local fixtures only. Generate a fresh test signer in RAM for each case.

use std::{fs, path::PathBuf};

use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;

fn ephemeral() -> Ed25519KeyPair {
    let bytes = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    Ed25519KeyPair::from_pkcs8(bytes.as_ref()).unwrap()
}

struct Fixture {
    _root: TempDir,
    dir: PathBuf,
    raw: PathBuf,
    sig: PathBuf,
    package: PathBuf,
    data: Vec<u8>,
    key: Ed25519KeyPair,
    verifier: Verifier,
    json: Value,
}

impl Fixture {
    fn new(platform: Platform) -> Self {
        let root = tempfile::tempdir().unwrap();
        // macOS temporary folders may have a symlinked /var ancestor.
        #[cfg(unix)]
        let path = root.path().canonicalize().unwrap();
        #[cfg(not(unix))]
        let path = root.path().to_path_buf();
        let dir = path.join("update");
        fs::create_dir(&dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let key = ephemeral();
        let pin = key.public_key().as_ref().try_into().unwrap();
        let verifier = Verifier::new(&[pin], Some(platform), "0.1.0-alpha.1").unwrap();
        let data = vec![42; 131_073];
        let time = now().unwrap();
        let json = json!({
            "schema": "oblique.release.v1",
            "app_id": "io.github.folzy1092.Oblique",
            "repository": "https://github.com/folzy1092/Oblique",
            "platform": platform.name, "architecture": platform.architecture, "target": platform.target,
            "channel": "alpha", "sequence": 2,
            "source_commit": "a".repeat(40),
            "issued_at": time - 60, "expires_at": time + 1200,
            "bytes": data.len(), "sha256": hex::encode(digest::digest(&digest::SHA256, &data)),
        });
        let mut f = Self {
            _root: root,
            dir,
            data,
            key,
            verifier,
            json,
            raw: path.join("release.json"),
            sig: path.join("release.sig"),
            package: path,
        };
        f.prepare("0.1.0-alpha.2", 2);
        f
    }

    fn prepare(&mut self, version: &str, sequence: u64) {
        let p = self.verifier.platform;
        let name = format!("Oblique-{version}-{}-aaaaaaaaaaaa{}", p.name, p.suffix);
        self.package = self.raw.with_file_name(&name);
        fs::write(&self.package, &self.data).unwrap();
        self.json["file"] = json!(name);
        self.json["version"] = json!(version);
        self.json["sequence"] = json!(sequence);
        self.sign(&self.json);
    }

    fn sign(&self, value: &Value) {
        let bytes = serde_json::to_vec(value).unwrap();
        fs::write(&self.raw, &bytes).unwrap();
        fs::write(&self.sig, self.key.sign(&bytes)).unwrap();
    }

    fn verify(&self) -> Result<VerifiedUpdate, Error> {
        self.verifier
            .verify(&self.raw, &self.sig, &self.package, &self.dir)
    }

    fn reject(&self, key: &str, value: Value, error: Error) {
        let mut m = self.json.clone();
        m[key] = value;
        self.sign(&m);
        assert_eq!(self.verify().err(), Some(error), "{key}");
    }

    fn pristine(&self) {
        assert_eq!(fs::read_dir(&self.dir).unwrap().count(), 0);
    }
}

#[test]
fn no_owner_keys_and_unsupported_builds_do_not_enable_updates() {
    assert!(matches!(
        Verifier::for_current_build(),
        Err(Error::NoTrustedKeys)
    ));
    let pin = ephemeral().public_key().as_ref().try_into().unwrap();
    assert!(matches!(
        Verifier::new(&[pin], None, "0.1.0-alpha.1"),
        Err(Error::UnsupportedBuild)
    ));
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    assert!(Platform::host().is_none());
}

#[test]
fn both_installer_targets_support_preview_cancel_stage_and_explicit_discard() {
    for platform in [Platform::WINDOWS, Platform::MAC_ARM] {
        let f = Fixture::new(platform);
        let preview = f.verify().unwrap();
        assert_eq!(preview.version(), "0.1.0-alpha.2");
        assert_eq!(preview.source_commit(), "a".repeat(40));
        assert_eq!(preview.bytes(), f.data.len() as u64);
        drop(preview);
        f.pristine();
        let pending = f.dir.join(state::PAYLOAD);
        f.verify().unwrap().stage().unwrap();
        assert_eq!(fs::read(&pending).unwrap(), f.data);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&pending).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_eq!(
            f.verifier.discard_staged(&f.dir, "0.1.0-alpha.3"),
            Err(Error::State)
        );
        assert!(pending.exists());
        f.verifier.discard_staged(&f.dir, "0.1.0-alpha.2").unwrap();
        assert!(!pending.exists());
        assert_eq!(fs::read(&f.package).unwrap(), f.data);
        assert_eq!(f.verify().err(), Some(Error::Replay));
    }
}

#[test]
fn expired_future_and_unbounded_windows_fail() {
    let f = Fixture::new(Platform::WINDOWS);
    let time = now().unwrap();
    f.reject("expires_at", json!(time), Error::Time);
    f.reject("issued_at", json!(time + 600), Error::Time);
    f.reject("issued_at", json!(time + 1201), Error::Time);
    f.reject("expires_at", json!(u64::MAX), Error::Time);
    f.reject(
        "expires_at",
        json!(time + manifest::MAX_LIFETIME),
        Error::Time,
    );
    f.pristine();
}

#[test]
fn trusted_signature_does_not_override_identity_channel_or_package_policy() {
    let f = Fixture::new(Platform::MAC_ARM);
    for (key, value) in [
        ("app_id", "other.app"),
        ("schema", "oblique.release.v2"),
        ("repository", "https://example.invalid/Oblique"),
        ("channel", "beta"),
        ("platform", "windows-x64"),
        ("platform", "linux-x64"),
        ("platform", "macos-intel"),
        ("target", "x86_64-apple-darwin"),
        ("target", "x86_64-unknown-linux-gnu"),
        ("architecture", "x86_64"),
        ("version", "0.1.0-alpha.2+other"),
        ("version", "0.1.0-beta.3"),
        ("version", "0.1.0-alpha.256"),
        ("version", "0.1.0"),
        ("file", "../update.dmg"),
        ("file", "package.zip"),
        (
            "file",
            "Oblique-0.1.0-alpha.2-macos-arm64-aaaaaaaaaaaa-dev-unsigned.dmg",
        ),
        (
            "file",
            "Oblique-0.1.0-alpha.2-macos-arm64-aaaaaaaaaaaa-setup.msi",
        ),
    ] {
        f.reject(key, json!(value), Error::Identity);
    }
    f.reject("source_commit", json!("b".repeat(40)), Error::Identity);
    f.reject("source_commit", json!("abc"), Error::Metadata);
    f.reject("sha256", json!("0".repeat(64)), Error::Metadata);
    f.reject("bytes", json!(0), Error::Metadata);
    f.reject("bytes", json!(manifest::MAX_BYTES + 1), Error::Metadata);
    f.reject("sequence", json!(0), Error::Metadata);
    f.reject("key", json!("untrusted"), Error::Metadata);
    f.pristine();
}

#[test]
fn missing_wrong_signer_tampered_or_truncated_metadata_never_reaches_staging() {
    let f = Fixture::new(Platform::WINDOWS);
    let raw = fs::read(&f.raw).unwrap();
    let sig = fs::read(&f.sig).unwrap();
    fs::write(&f.sig, ephemeral().sign(&raw)).unwrap();
    assert_eq!(f.verify().err(), Some(Error::Signature));
    fs::write(&f.sig, &sig[..63]).unwrap();
    assert_eq!(f.verify().err(), Some(Error::Signature));
    fs::write(&f.sig, sig).unwrap();
    fs::write(&f.raw, [raw.as_slice(), b" "].concat()).unwrap();
    assert_eq!(f.verify().err(), Some(Error::Signature));
    fs::write(&f.raw, vec![0; manifest::MAX_JSON as usize + 1]).unwrap();
    assert_eq!(f.verify().err(), Some(Error::Metadata));
    fs::remove_file(&f.raw).unwrap();
    assert_eq!(f.verify().err(), Some(Error::File));
    f.pristine();
}

#[test]
fn signed_parser_rejects_duplicate_trailing_and_truncated_fields() {
    let f = Fixture::new(Platform::MAC_ARM);
    let raw = fs::read(&f.raw).unwrap();
    let duplicate = [br#"{"sequence":2,"#.as_slice(), &raw[1..]].concat();
    for bytes in [
        duplicate,
        [raw.as_slice(), b"{}"].concat(),
        b"[]".to_vec(),
        b"{".to_vec(),
    ] {
        let sig = f.key.sign(&bytes);
        assert_eq!(
            f.verifier.authenticate(&bytes, sig.as_ref()).err(),
            Some(Error::Metadata)
        );
    }
    for end in (1..raw.len()).step_by(13) {
        let sig = f.key.sign(&raw[..end]);
        assert_eq!(
            f.verifier.authenticate(&raw[..end], sig.as_ref()).err(),
            Some(Error::Metadata)
        );
    }
}

#[test]
fn changing_installer_during_confirmation_aborts_and_allows_retry() {
    let f = Fixture::new(Platform::WINDOWS);
    let preview = f.verify().unwrap();
    let mut changed = f.data.clone();
    changed[65_536] ^= 1;
    fs::write(&f.package, changed).unwrap();
    assert_eq!(preview.stage(), Err(Error::Integrity));
    assert!(!f.dir.join(state::PAYLOAD).exists());
    assert_eq!(f.verify().err(), Some(Error::Integrity));
    fs::write(&f.package, &f.data[..f.data.len() - 1]).unwrap();
    assert_eq!(f.verify().err(), Some(Error::Integrity));
    fs::write(&f.package, &f.data).unwrap();
    f.verify().unwrap().stage().unwrap();
}

#[test]
fn restart_rechecks_version_sequence_chronology_and_outstanding_previews() {
    let mut f = Fixture::new(Platform::WINDOWS);
    f.prepare("0.1.0-alpha.1", 1);
    assert_eq!(f.verify().err(), Some(Error::Replay));
    f.prepare("0.1.0-alpha.3", 8);
    let second = f.verify().unwrap();
    f.verify().unwrap().stage().unwrap();
    assert_eq!(second.stage(), Err(Error::Replay));
    f.prepare("0.1.0-alpha.4", 9);
    assert_eq!(f.verify().err(), Some(Error::Pending));
    f.verifier.discard_staged(&f.dir, "0.1.0-alpha.3").unwrap();
    let pin = f.key.public_key().as_ref().try_into().unwrap();
    f.verifier = Verifier::new(&[pin], Some(Platform::WINDOWS), "0.1.0-alpha.1").unwrap();
    f.prepare("0.1.0-alpha.2", 9);
    assert_eq!(f.verify().err(), Some(Error::Replay));
    f.prepare("0.1.0-alpha.4", 8);
    assert_eq!(f.verify().err(), Some(Error::Replay));
    f.prepare("0.1.0-alpha.4", 9);
    f.reject("issued_at", json!(now().unwrap() - 600), Error::Replay);
    f.sign(&f.json);
    f.verify().unwrap().stage().unwrap();
}

#[test]
fn damaged_or_missing_receipt_cannot_reset_replay_floor() {
    let f = Fixture::new(Platform::MAC_ARM);
    f.verify().unwrap().stage().unwrap();
    f.verifier.discard_staged(&f.dir, "0.1.0-alpha.2").unwrap();
    let receipt = f.dir.join("oblique-update-v1.receipt");
    fs::write(&receipt, [1u8; 128]).unwrap();
    assert_eq!(f.verify().err(), Some(Error::State));
    fs::remove_file(receipt).unwrap();
    assert_eq!(f.verify().err(), Some(Error::State));
}

#[test]
fn competing_writer_or_unrelated_file_blocks_commit_without_overwrite() {
    let f = Fixture::new(Platform::WINDOWS);
    let verified = f.verify().unwrap();
    let lock = f
        .verifier
        .snapshot(&verified.dir, state::Access::Commit)
        .unwrap();
    assert_eq!(f.verify().err(), Some(Error::Busy));
    drop(lock);
    let existing = f.dir.join("oblique-update-v2.incomplete");
    fs::write(&existing, b"retained").unwrap();
    assert_eq!(verified.stage(), Err(Error::State));
    assert_eq!(fs::read(existing).unwrap(), b"retained");
}

#[cfg(unix)]
#[test]
fn inputs_and_output_reject_links_and_ancestor_traversal() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new(Platform::MAC_ARM);
    let alias = f.raw.with_file_name("linked");
    symlink(&f.dir, &alias).unwrap();
    assert_eq!(
        f.verifier.verify(&f.raw, &f.sig, &f.package, &alias).err(),
        Some(Error::UnsafePath)
    );
    assert_eq!(
        files::selected(&f.dir.join("../release.json")).err(),
        Some(Error::UnsafePath)
    );
    let backup = f.package.with_file_name("original");
    fs::rename(&f.package, &backup).unwrap();
    symlink(&backup, &f.package).unwrap();
    assert_eq!(f.verify().err(), Some(Error::UnsafePath));
    fs::remove_file(&f.package).unwrap();
    fs::hard_link(&backup, &f.package).unwrap();
    assert_eq!(f.verify().err(), Some(Error::UnsafePath));
    f.pristine();
}

#[test]
fn recovery_requires_intact_pending_bytes_and_a_trusted_receipt() {
    let f = Fixture::new(Platform::MAC_ARM);
    assert_eq!(f.verifier.staged_version(&f.dir).unwrap(), None);
    f.verify().unwrap().stage().unwrap();
    let other_pin = ephemeral().public_key().as_ref().try_into().unwrap();
    let untrusted = Verifier::new(&[other_pin], Some(Platform::MAC_ARM), "0.1.0-alpha.1").unwrap();
    assert_eq!(untrusted.staged_version(&f.dir), Err(Error::State));
    let pin = f.key.public_key().as_ref().try_into().unwrap();
    let overlap =
        Verifier::new(&[other_pin, pin], Some(Platform::MAC_ARM), "0.1.0-alpha.1").unwrap();
    assert_eq!(
        overlap.staged_version(&f.dir).unwrap().as_deref(),
        Some("0.1.0-alpha.2")
    );
    let pending = f.dir.join(state::PAYLOAD);
    fs::write(&pending, b"unexpected").unwrap();
    assert_eq!(overlap.staged_version(&f.dir), Err(Error::Integrity));
    assert_eq!(
        overlap.discard_staged(&f.dir, "0.1.0-alpha.2"),
        Err(Error::Integrity)
    );
    assert_eq!(fs::read(pending).unwrap(), b"unexpected");
}

#[test]
fn package_selection_and_file_errors_do_not_expose_user_paths() {
    let f = Fixture::new(Platform::WINDOWS);
    let other = f.package.with_file_name("other.msi");
    fs::write(&other, &f.data).unwrap();
    assert_eq!(
        f.verifier.verify(&f.raw, &f.sig, &other, &f.dir).err(),
        Some(Error::Identity)
    );
    for name in [
        "personal:stream",
        "NUL.json",
        "COM1.sig",
        "folder.",
        "tdata",
    ] {
        let path = f.raw.with_file_name(name);
        let error = files::selected(&path).unwrap_err();
        assert_eq!(error, Error::UnsafePath);
        assert!(!error.to_string().contains(name));
    }
    fs::remove_file(&f.package).unwrap();
    assert_eq!(f.verify().err(), Some(Error::File));
    f.pristine();
}

#[cfg(unix)]
#[test]
fn changing_state_permissions_during_confirmation_prevents_any_stage_creation() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new(Platform::WINDOWS);
    let preview = f.verify().unwrap();
    fs::set_permissions(&f.dir, fs::Permissions::from_mode(0o755)).unwrap();
    let result = preview.stage();
    fs::set_permissions(&f.dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(result, Err(Error::UnsafePath));
    f.pristine();
}

const RECEIPT: &str = "oblique-update-v1.receipt";
const TEMP: &str = "oblique-update-v1.incomplete";
const STEPS: [state::Step; 6] = [
    state::Step::CopyRecorded,
    state::Step::ReceiptCreated,
    state::Step::ReceiptSaved,
    state::Step::PayloadCreated,
    state::Step::PayloadSaved,
    state::Step::Published,
];

impl Fixture {
    /// Unwinding skips the error cleanup, as a power loss would.
    fn interrupt(&self, at: state::Step) {
        let update = self.verify().unwrap();
        let stop = std::panic::AssertUnwindSafe(|| {
            update.commit(|step| {
                if step == at {
                    std::panic::resume_unwind(Box::new("power loss"));
                }
            })
        });
        assert!(std::panic::catch_unwind(stop).is_err());
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn signed(&self) -> Vec<u8> {
        [fs::read(&self.sig).unwrap(), fs::read(&self.raw).unwrap()].concat()
    }

    fn phase(&self) -> u64 {
        let lock = self.dir.join("oblique-update-v1.lock");
        fs::metadata(lock).unwrap().len()
    }

    fn write_private(&self, name: &str, bytes: &[u8]) {
        let path = self.dir.join(name);
        fs::write(&path, bytes).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
}

#[test]
fn staging_interrupted_at_any_step_can_be_repeated_without_losing_the_floor() {
    for earlier in [false, true] {
        for step in STEPS {
            let mut f = Fixture::new(Platform::WINDOWS);
            if earlier {
                f.verify().unwrap().stage().unwrap();
                f.verifier.discard_staged(&f.dir, "0.1.0-alpha.2").unwrap();
                f.prepare("0.1.0-alpha.3", 3);
            }
            let version = f.json["version"].as_str().unwrap().to_owned();
            f.interrupt(step);
            if step == state::Step::Published {
                let staged = f.verifier.staged_version(&f.dir).unwrap();
                assert_eq!(staged.as_deref(), Some(version.as_str()));
                assert_eq!(f.verify().err(), Some(Error::Replay));
                f.verifier.discard_staged(&f.dir, &version).unwrap();
                continue;
            }
            // Nothing half-written is ever offered, and reading changes nothing.
            let before = f.names();
            assert_eq!(
                before.iter().any(|name| name == TEMP),
                step != state::Step::CopyRecorded
            );
            assert_eq!(f.verifier.staged_version(&f.dir).unwrap(), None);
            assert_eq!(
                f.verifier.discard_staged(&f.dir, &version),
                Err(Error::State)
            );
            drop(f.verify().unwrap());
            assert_eq!(f.names(), before, "{step:?}");
            // The committed floor still applies next to an unfinished copy.
            if earlier {
                f.prepare("0.1.0-alpha.2", 9);
                assert_eq!(f.verify().err(), Some(Error::Replay));
                f.prepare("0.1.0-alpha.3", 3);
            }
            f.verify().unwrap().stage().unwrap();
            assert_eq!(
                f.verifier.staged_version(&f.dir).unwrap().as_deref(),
                Some(version.as_str())
            );
            assert_eq!(fs::read(f.dir.join(state::PAYLOAD)).unwrap(), f.data);
            assert!(!f.names().iter().any(|name| name == TEMP));
        }
    }
}

#[test]
fn recovery_interrupted_between_its_removals_can_be_repeated() {
    for earlier in [false, true] {
        for left in [state::Step::PayloadCreated, state::Step::PayloadSaved] {
            let mut f = Fixture::new(Platform::WINDOWS);
            if earlier {
                f.verify().unwrap().stage().unwrap();
                f.verifier.discard_staged(&f.dir, "0.1.0-alpha.2").unwrap();
                f.prepare("0.1.0-alpha.3", 3);
            }
            f.interrupt(left);
            f.interrupt(state::Step::PayloadRemoved);
            // The receipt that explains the removed payload is still here.
            let names = f.names();
            assert!(names.iter().any(|name| name == TEMP));
            assert!(!names.iter().any(|name| name == state::PAYLOAD));
            assert_eq!(f.verifier.staged_version(&f.dir).unwrap(), None);
            f.verify().unwrap().stage().unwrap();
            assert_eq!(fs::read(f.dir.join(state::PAYLOAD)).unwrap(), f.data);
        }
    }
}

#[test]
fn failed_cleanup_keeps_the_receipt_next_to_a_payload_it_did_not_create() {
    let f = Fixture::new(Platform::WINDOWS);
    let result = f.verify().unwrap().commit(|step| {
        if step == state::Step::ReceiptSaved {
            f.write_private(state::PAYLOAD, b"");
        }
    });
    assert_eq!(result, Err(Error::State));
    assert!(f.names().iter().any(|name| name == TEMP));
    f.verify().unwrap().stage().unwrap();
    assert_eq!(fs::read(f.dir.join(state::PAYLOAD)).unwrap(), f.data);
}

#[test]
fn a_crash_right_after_publication_cannot_leave_a_lost_receipt_unnoticed() {
    let f = Fixture::new(Platform::WINDOWS);
    f.interrupt(state::Step::Published);
    // The copy was the first one, and the phase still says so.
    assert_eq!(f.phase(), 32);
    f.verifier.discard_staged(&f.dir, "0.1.0-alpha.2").unwrap();
    assert_eq!(f.phase(), 1);
    fs::remove_file(f.dir.join(RECEIPT)).unwrap();
    assert_eq!(f.verify().err(), Some(Error::State));

    // An ordinary stage sets it at once.
    let f = Fixture::new(Platform::WINDOWS);
    f.verify().unwrap().stage().unwrap();
    assert_eq!(f.phase(), 1);
}

#[cfg(unix)]
#[test]
fn an_unreadable_leftover_does_not_block_a_later_release() {
    use std::os::unix::fs::PermissionsExt;
    let mut f = Fixture::new(Platform::MAC_ARM);
    f.verify().unwrap().stage().unwrap();
    f.verifier.discard_staged(&f.dir, "0.1.0-alpha.2").unwrap();
    f.prepare("0.1.0-alpha.3", 3);
    let path = f.dir.join(state::PAYLOAD);
    let leave = |bytes: &[u8]| {
        f.write_private(state::PAYLOAD, bytes);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    };
    // Only an empty file can come from a failed creation. Keep any other file,
    // link or directory that this operation cannot have left.
    f.interrupt(state::Step::ReceiptSaved);
    leave(b"someone else's file");
    let kept = f.names();
    assert_eq!(f.verify().unwrap().stage(), Err(Error::UnsafePath));
    assert_eq!(fs::read(&path).unwrap(), b"someone else's file");
    let other = f.dir.parent().unwrap().join("other");
    fs::rename(&path, &other).unwrap();
    std::os::unix::fs::symlink(&other, &path).unwrap();
    assert_eq!(f.verify().unwrap().stage(), Err(Error::UnsafePath));
    assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
    fs::remove_file(&path).unwrap();
    fs::set_permissions(&other, fs::Permissions::from_mode(0o600)).unwrap();
    fs::hard_link(&other, &path).unwrap();
    assert_eq!(f.verify().unwrap().stage(), Err(Error::UnsafePath));
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert_eq!(f.verify().unwrap().stage(), Err(Error::UnsafePath));
    assert_eq!(f.names(), kept);
    fs::remove_dir(&path).unwrap();
    leave(b"");
    f.verify().unwrap().stage().unwrap();
    assert_eq!(fs::read(&path).unwrap(), f.data);
}

#[test]
fn an_empty_file_with_another_name_is_not_a_leftover() {
    for (at, name) in [
        (state::Step::ReceiptCreated, TEMP),
        (state::Step::PayloadCreated, state::PAYLOAD),
    ] {
        let f = Fixture::new(Platform::WINDOWS);
        f.interrupt(at);
        let path = f.dir.join(name);
        assert_eq!(fs::metadata(&path).unwrap().len(), 0);
        let other = f.dir.parent().unwrap().join("other");
        fs::hard_link(&path, &other).unwrap();
        let result = f.verify().and_then(|update| update.stage());
        assert_eq!(result, Err(Error::UnsafePath));
        assert!(path.exists() && other.exists());
        fs::remove_file(&other).unwrap();
        f.verify().unwrap().stage().unwrap();
        assert_eq!(fs::read(f.dir.join(state::PAYLOAD)).unwrap(), f.data);
    }
}

/// Like the payload above, but the creation failed one step earlier.
#[cfg(unix)]
#[test]
fn an_unreadable_empty_receipt_does_not_block_a_later_release() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new(Platform::WINDOWS);
    f.interrupt(state::Step::ReceiptCreated);
    let path = f.dir.join(TEMP);
    let kept = f.names();
    let leave = |bytes: &[u8]| {
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    };
    // Content under foreign permissions is not a failed creation.
    leave(b"other");
    assert_eq!(f.verify().err(), Some(Error::UnsafePath));
    assert_eq!(fs::read(&path).unwrap(), b"other");
    // Nor is an empty folder, a link to an empty file or a socket, which has
    // no length here either. Windows reports none for folders and links.
    fs::remove_file(&path).unwrap();
    let socket = std::os::unix::net::UnixListener::bind(&path).unwrap();
    assert_eq!(f.verify().err(), Some(Error::UnsafePath));
    drop(socket);
    fs::remove_file(&path).unwrap();
    let other = f.dir.parent().unwrap().join("other");
    fs::write(&other, b"").unwrap();
    std::os::unix::fs::symlink(&other, &path).unwrap();
    assert_eq!(f.verify().err(), Some(Error::UnsafePath));
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert_eq!(f.verify().err(), Some(Error::UnsafePath));
    fs::remove_dir(&path).unwrap();
    // It cannot vouch for a payload either.
    leave(b"");
    f.write_private(state::PAYLOAD, &f.data);
    assert_eq!(f.verify().err(), Some(Error::State));
    fs::remove_file(f.dir.join(state::PAYLOAD)).unwrap();
    assert_eq!(f.names(), kept);
    f.verify().unwrap().stage().unwrap();
    assert_eq!(fs::read(f.dir.join(state::PAYLOAD)).unwrap(), f.data);
}

#[test]
fn a_first_copy_signed_by_a_retired_key_does_not_block_updates() {
    let mut f = Fixture::new(Platform::MAC_ARM);
    f.interrupt(state::Step::PayloadSaved);
    f.key = ephemeral();
    let pin = f.key.public_key().as_ref().try_into().unwrap();
    f.verifier = Verifier::new(&[pin], Some(Platform::MAC_ARM), "0.1.0-alpha.1").unwrap();
    f.sign(&f.json);
    f.verify().unwrap().stage().unwrap();
    // Once a release is committed, its receipt must stay trusted.
    let pin = ephemeral().public_key().as_ref().try_into().unwrap();
    let other = Verifier::new(&[pin], Some(Platform::MAC_ARM), "0.1.0-alpha.1").unwrap();
    assert_eq!(other.staged_version(&f.dir), Err(Error::State));
}

#[test]
fn a_partly_written_receipt_or_payload_is_replaced_by_the_next_stage() {
    for length in [0, 1, 64, 200] {
        let f = Fixture::new(Platform::MAC_ARM);
        f.interrupt(state::Step::ReceiptSaved);
        let bytes = fs::read(f.dir.join(TEMP)).unwrap();
        f.write_private(TEMP, &bytes[..length]);
        f.verify().unwrap().stage().unwrap();
        f.verifier.discard_staged(&f.dir, "0.1.0-alpha.2").unwrap();
    }
    for length in [1, 65_536, 131_072] {
        let f = Fixture::new(Platform::MAC_ARM);
        f.interrupt(state::Step::PayloadCreated);
        f.write_private(state::PAYLOAD, &f.data[..length]);
        f.verify().unwrap().stage().unwrap();
        assert_eq!(fs::read(f.dir.join(state::PAYLOAD)).unwrap(), f.data);
    }
}

#[test]
fn a_different_newer_release_can_replace_an_interrupted_copy() {
    let mut f = Fixture::new(Platform::WINDOWS);
    f.interrupt(state::Step::PayloadSaved);
    f.data = vec![7; 1000];
    f.json["bytes"] = json!(f.data.len());
    f.json["sha256"] = json!(hex::encode(digest::digest(&digest::SHA256, &f.data)));
    f.prepare("0.1.0-alpha.3", 3);
    // The old parts must be gone before the new digest is written. In the
    // other order a stop here leaves files that no operation recognizes.
    f.interrupt(state::Step::CopyRecorded);
    f.verify().unwrap().stage().unwrap();
    assert_eq!(fs::read(f.dir.join(state::PAYLOAD)).unwrap(), f.data);
}

#[test]
fn a_committed_payload_is_never_mistaken_for_an_interrupted_one() {
    // No operation leaves these states, so nothing may be removed.
    let mut f = Fixture::new(Platform::WINDOWS);
    f.verify().unwrap().stage().unwrap();
    let receipt = fs::read(f.dir.join(RECEIPT)).unwrap();
    // Not even a trusted receipt of a later release makes the payload partial,
    // whether that release has other bytes or exactly the same ones.
    f.prepare("0.1.0-alpha.3", 3);
    let same = f.signed();
    let committed = std::mem::replace(&mut f.data, vec![7; 1000]);
    f.json["bytes"] = json!(f.data.len());
    f.json["sha256"] = json!(hex::encode(digest::digest(&digest::SHA256, &f.data)));
    let mut signed = |version, sequence| {
        f.prepare(version, sequence);
        f.signed()
    };
    let (newer, older) = (signed("0.1.0-alpha.3", 3), signed("0.1.0-alpha.1", 3));
    signed("0.1.0-alpha.3", 3);
    for unexpected in [
        &receipt[..],
        &receipt[..100],
        b"",
        &[1; 300],
        &same,
        &newer,
        &older,
    ] {
        f.write_private(TEMP, unexpected);
        assert_eq!(f.verifier.staged_version(&f.dir), Err(Error::State));
        assert_eq!(f.verify().err(), Some(Error::State));
        assert_eq!(
            f.verifier.discard_staged(&f.dir, "0.1.0-alpha.2"),
            Err(Error::State)
        );
        assert_eq!(fs::read(f.dir.join(state::PAYLOAD)).unwrap(), committed);
    }
    fs::remove_file(f.dir.join(TEMP)).unwrap();
    assert!(f.verifier.staged_version(&f.dir).unwrap().is_some());
    assert_eq!(f.phase(), 1);
    // The same holds for a first copy that never entered its phase.
    f.verifier.discard_staged(&f.dir, "0.1.0-alpha.2").unwrap();
    f.write_private(TEMP, &newer);
    assert_eq!(f.verify().err(), Some(Error::State));
    fs::remove_file(f.dir.join(RECEIPT)).unwrap();
    for phase in [&b""[..], b"1", b"22", &[0; 31], &[0; 32], &[0; 34]] {
        f.write_private("oblique-update-v1.lock", phase);
        f.write_private(TEMP, &newer);
        f.write_private(state::PAYLOAD, &committed);
        assert_eq!(f.verify().err(), Some(Error::State));
        assert_eq!(fs::read(f.dir.join(state::PAYLOAD)).unwrap(), committed);
    }
    // Without a payload, an unfinished receipt still needs a recorded copy,
    // and a lock of any other length was not written by this version.
    fs::remove_file(f.dir.join(state::PAYLOAD)).unwrap();
    for (phase, temp) in [(0, true), (2, false), (31, false), (34, false)] {
        f.write_private("oblique-update-v1.lock", &vec![0; phase]);
        if !temp {
            let _ = fs::remove_file(f.dir.join(TEMP));
        }
        assert_eq!(f.verify().err(), Some(Error::State), "{phase}");
        assert_eq!(f.dir.join(TEMP).exists(), temp);
    }
    // A payload with neither receipt has no known origin.
    let f = Fixture::new(Platform::WINDOWS);
    f.write_private("oblique-update-v1.lock", b"");
    f.write_private(state::PAYLOAD, &f.data);
    assert_eq!(f.verify().err(), Some(Error::State));
    assert_eq!(fs::read(f.dir.join(state::PAYLOAD)).unwrap(), f.data);
}

#[test]
fn a_later_copy_keeps_the_floor_and_accepts_only_its_own_receipt() {
    let mut f = Fixture::new(Platform::WINDOWS);
    f.verify().unwrap().stage().unwrap();
    f.verifier.discard_staged(&f.dir, "0.1.0-alpha.2").unwrap();
    let floor = fs::read(f.dir.join(RECEIPT)).unwrap();
    f.prepare("0.1.0-alpha.3", 3);
    f.interrupt(state::Step::PayloadSaved);
    assert_eq!(f.phase(), 33);
    // The copy cannot hide that an earlier receipt is missing.
    fs::remove_file(f.dir.join(RECEIPT)).unwrap();
    assert_eq!(f.verify().err(), Some(Error::State));
    f.write_private(RECEIPT, &floor);
    // Not even a trusted newer receipt can take the place of its own.
    let own = fs::read(f.dir.join(TEMP)).unwrap();
    f.prepare("0.1.0-alpha.4", 4);
    let newer = f.signed();
    for other in [&floor[..], &newer, &own[..100], b""] {
        f.write_private(TEMP, other);
        assert_eq!(f.verify().err(), Some(Error::State));
        assert_eq!(fs::read(f.dir.join(state::PAYLOAD)).unwrap(), f.data);
    }
    f.write_private(TEMP, &own);
    f.verify().unwrap().stage().unwrap();
    assert_eq!(f.phase(), 1);
}

#[test]
fn a_copy_published_just_before_a_crash_is_not_unfinished() {
    for earlier in [false, true] {
        let mut f = Fixture::new(Platform::WINDOWS);
        if earlier {
            f.verify().unwrap().stage().unwrap();
            f.verifier.discard_staged(&f.dir, "0.1.0-alpha.2").unwrap();
            f.prepare("0.1.0-alpha.3", 3);
        }
        let version = f.json["version"].as_str().unwrap().to_owned();
        f.interrupt(state::Step::Published);
        assert_eq!(f.phase(), if earlier { 33 } else { 32 });
        let receipt = fs::read(f.dir.join(RECEIPT)).unwrap();
        // A trusted newer release with exactly the same installer bytes.
        f.prepare("0.1.0-alpha.4", 4);
        let same = f.signed();
        for foreign in [&same[..], &receipt, &receipt[..100], b""] {
            f.write_private(TEMP, foreign);
            assert_eq!(f.verifier.staged_version(&f.dir), Err(Error::State));
            assert_eq!(f.verify().err(), Some(Error::State));
            assert_eq!(
                f.verifier.discard_staged(&f.dir, &version),
                Err(Error::State)
            );
            assert_eq!(fs::read(f.dir.join(RECEIPT)).unwrap(), receipt);
            assert_eq!(fs::read(f.dir.join(state::PAYLOAD)).unwrap(), f.data);
            assert_eq!(fs::read(f.dir.join(TEMP)).unwrap(), foreign);
        }
        fs::remove_file(f.dir.join(TEMP)).unwrap();
        assert_eq!(f.verify().err(), Some(Error::Pending));
        f.verifier.discard_staged(&f.dir, &version).unwrap();
        assert_eq!(f.phase(), 1);
        f.verify().unwrap().stage().unwrap();
    }
}

#[test]
fn a_manual_channel_change_keeps_updates_and_the_replay_floor() {
    let mut f = Fixture::new(Platform::WINDOWS);
    f.verify().unwrap().stage().unwrap();
    let pin: [u8; 32] = f.key.public_key().as_ref().try_into().unwrap();
    let build = |version| Verifier::new(&[pin], Some(Platform::WINDOWS), version).unwrap();
    // The person installs a beta by hand. The staged alpha stays removable.
    f.verifier = build("0.1.0-beta.1");
    let staged = f.verifier.staged_version(&f.dir).unwrap();
    assert_eq!(staged.as_deref(), Some("0.1.0-alpha.2"));
    f.json["channel"] = json!("beta");
    f.prepare("0.1.0-beta.2", 3);
    assert_eq!(f.verify().err(), Some(Error::Pending));
    f.verifier.discard_staged(&f.dir, "0.1.0-alpha.2").unwrap();
    // The signed sequence is shared by every channel.
    f.prepare("0.1.0-beta.2", 2);
    assert_eq!(f.verify().err(), Some(Error::Replay));
    f.prepare("0.1.0-beta.2", 3);
    f.verify().unwrap().stage().unwrap();
    f.verifier.discard_staged(&f.dir, "0.1.0-beta.2").unwrap();
    // A signed manifest still cannot move a build to another channel, and
    // returning to an older alpha by hand does not lower the floor.
    f.json["channel"] = json!("rc");
    f.prepare("0.1.0-rc.1", 4);
    assert_eq!(f.verify().err(), Some(Error::Identity));
    f.verifier = build("0.1.0-alpha.1");
    f.json["channel"] = json!("alpha");
    f.prepare("0.1.0-alpha.3", 4);
    assert_eq!(f.verify().err(), Some(Error::Replay));
    f.prepare("0.2.0-alpha.1", 4);
    f.verify().unwrap().stage().unwrap();
    // The channel of a receipt must still agree with its own version.
    f.reject("channel", json!("beta"), Error::Identity);
}
