// SPDX-License-Identifier: GPL-3.0-or-later

use ring::signature;
use semver::Version;
use serde::Deserialize;

use crate::{Error, Verifier};

pub(super) const MAX_JSON: u64 = 4096;
pub(super) const SIGNATURE_LEN: u64 = 64;
pub(super) const MAX_BYTES: u64 = 512 * 1024 * 1024;
pub(super) const MAX_LIFETIME: u64 = 7 * 24 * 60 * 60;
const APP_ID: &str = "io.github.folzy1092.Oblique";
const REPOSITORY: &str = "https://github.com/folzy1092/Oblique";

// Mirror packaging/identity.py. Do not infer a CPU solely from its OS.
#[derive(Clone, Copy)]
pub(super) struct Platform {
    pub name: &'static str,
    pub architecture: &'static str,
    pub target: &'static str,
    pub suffix: &'static str,
}

impl Platform {
    pub const WINDOWS: Self = Self {
        name: "windows-x64",
        architecture: "x86_64",
        target: "x86_64-pc-windows-msvc",
        suffix: "-setup.msi",
    };
    pub const MAC_ARM: Self = Self {
        name: "macos-arm64",
        architecture: "aarch64",
        target: "aarch64-apple-darwin",
        suffix: ".dmg",
    };

    pub fn host() -> Option<Self> {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("windows", "x86_64") if cfg!(target_env = "msvc") => Some(Self::WINDOWS),
            ("macos", "aarch64") => Some(Self::MAC_ARM),
            _ => None,
        }
    }
}

// Apply the same prerelease ranges as native installer version encoding.
pub(super) fn version(text: &str) -> Option<(Version, &'static str)> {
    let v = Version::parse(text).ok()?;
    if v.major > 255 || v.minor > 255 || v.patch > 64 || !v.build.is_empty() {
        return None;
    }
    let (track, revision) = v.pre.as_str().split_once('.')?;
    if revision.parse::<u8>().ok()? == 0 {
        return None;
    }
    let channel = match track {
        "alpha" => "alpha",
        "beta" => "beta",
        "rc" => "rc",
        _ => return None,
    };
    Some((v, channel))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Release {
    schema: String,
    app_id: String,
    repository: String,
    platform: String,
    architecture: String,
    target: String,
    channel: String,
    pub version: String,
    pub sequence: u64,
    pub source_commit: String,
    pub issued_at: u64,
    expires_at: u64,
    pub file: String,
    pub bytes: u64,
    pub sha256: String,
}

fn lower_hex(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && text.bytes().any(|b| b != b'0')
}

impl Verifier {
    /// A new release must stay on the installed prerelease track.
    pub(super) fn authenticate(&self, raw: &[u8], sig: &[u8]) -> Result<Release, Error> {
        let release = self.authenticate_any_channel(raw, sig)?;
        if release.channel != self.channel {
            return Err(Error::Identity);
        }
        Ok(release)
    }

    /// Check the signature on the *original bytes* before parsing. There is
    /// no algorithm negotiation, key lookup or path resolution from JSON.
    /// Only our own earlier receipt may name another track. A person can
    /// install a beta by hand over an alpha and must keep the same floor.
    pub(super) fn authenticate_any_channel(
        &self,
        raw: &[u8],
        sig: &[u8],
    ) -> Result<Release, Error> {
        if raw.is_empty() || raw.len() as u64 > MAX_JSON {
            return Err(Error::Metadata);
        }
        if sig.len() as u64 != SIGNATURE_LEN
            || !self.keys.iter().any(|key| {
                signature::UnparsedPublicKey::new(&signature::ED25519, key)
                    .verify(raw, sig)
                    .is_ok()
            })
        {
            return Err(Error::Signature);
        }
        // serde's derived struct decoder also accepts positional sequences.
        if raw.first() != Some(&b'{') {
            return Err(Error::Metadata);
        }
        let m: Release = serde_json::from_slice(raw).map_err(|_| Error::Metadata)?;
        if m.schema != "oblique.release.v1"
            || m.app_id != APP_ID
            || m.repository != REPOSITORY
            || m.platform != self.platform.name
            || m.architecture != self.platform.architecture
            || m.target != self.platform.target
            || version(&m.version).map(|(_, channel)| channel) != Some(m.channel.as_str())
        {
            return Err(Error::Identity);
        }
        if !lower_hex(&m.source_commit, 40)
            || !lower_hex(&m.sha256, 64)
            || !(1..=MAX_BYTES).contains(&m.bytes)
            || m.sequence == 0
        {
            return Err(Error::Metadata);
        }
        if m.issued_at >= m.expires_at || m.expires_at - m.issued_at > MAX_LIFETIME {
            return Err(Error::Time);
        }
        let expected = format!(
            "Oblique-{}-{}-{}{}",
            m.version,
            self.platform.name,
            &m.source_commit[..12],
            self.platform.suffix
        );
        if m.file != expected {
            return Err(Error::Identity);
        }
        Ok(m)
    }
}

impl Release {
    pub fn check_time(&self, now: u64) -> Result<(), Error> {
        if !(self.issued_at..self.expires_at).contains(&now) {
            return Err(Error::Time);
        }
        Ok(())
    }
}
