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
    let existing = f.dir.join("oblique-update-v1.incomplete");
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

// ---- independent review reproductions ----

#[test]
fn review_interrupted_staging_can_be_recovered() {
    let mut f = Fixture::new(Platform::WINDOWS);
    f.verify().unwrap().stage().unwrap();
    f.verifier.discard_staged(&f.dir, "0.1.0-alpha.2").unwrap();
    // Power loss while the next installer is being copied into place.
    let pending = f.dir.join(state::PAYLOAD);
    fs::write(&pending, &f.data[..1000]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&pending, fs::Permissions::from_mode(0o600)).unwrap();
    }
    f.prepare("0.1.0-alpha.3", 3);
    eprintln!("verify after interruption: {:?}", f.verify().err());
    eprintln!("staged_version: {:?}", f.verifier.staged_version(&f.dir));
    for version in ["0.1.0-alpha.2", "0.1.0-alpha.3"] {
        eprintln!(
            "discard {version}: {:?}",
            f.verifier.discard_staged(&f.dir, version)
        );
    }
    assert!(f.verify().is_ok(), "no API can clear the interrupted copy");
}

#[test]
fn review_first_interrupted_staging_can_be_recovered() {
    let f = Fixture::new(Platform::WINDOWS);
    for name in ["oblique-update-v1.lock", state::PAYLOAD] {
        let path = f.dir.join(name);
        fs::write(&path, b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
    assert_eq!(f.verify().err(), None);
}

#[test]
fn review_manual_move_to_beta_keeps_updates_working() {
    let mut f = Fixture::new(Platform::WINDOWS);
    f.verify().unwrap().stage().unwrap();
    f.verifier.discard_staged(&f.dir, "0.1.0-alpha.2").unwrap();
    // The owner installs 0.1.0-beta.1 by hand. Same key, same state directory.
    let pin = f.key.public_key().as_ref().try_into().unwrap();
    f.verifier = Verifier::new(&[pin], Some(Platform::WINDOWS), "0.1.0-beta.1").unwrap();
    f.json["channel"] = json!("beta");
    f.prepare("0.1.0-beta.2", 3);
    assert_eq!(f.verify().err(), None);
}
