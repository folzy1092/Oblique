// SPDX-License-Identifier: GPL-3.0-or-later
//! Conservative protocol intersection for a future private native adapter.
//!
//! Exact source references (no native library is loaded or attested here):
//! - Quill 2483d28fc99b4eada51b854e9f6539ae4dbdabd4, C ABI 5 and metadata:
//!   https://github.com/shinycake/quill/blob/2483d28fc99b4eada51b854e9f6539ae4dbdabd4/native/quill-calls/include/quill_calls.h
//!   https://github.com/shinycake/quill/blob/2483d28fc99b4eada51b854e9f6539ae4dbdabd4/native/quill-calls/src/quill_calls.cpp
//! - Its actual build pin (not the older design document) is tgcalls
//!   dfd598e4397bd152e6a7910b535607a62de3abf6, whose two registered V2 engines
//!   report maximum layer 92; InstanceV2Impl includes 13.0.0:
//!   https://github.com/TelegramMessenger/tgcalls/blob/dfd598e4397bd152e6a7910b535607a62de3abf6/tgcalls/v2/InstanceV2Impl.cpp
//!
//! This is an independently written allowlist and shape check, not copied
//! implementation code. A worker must independently verify the source/DLL,
//! loader symbols and hardware-denial lab, validate authenticated participants
//! and call offer using call_control::wire, and require the separate strict
//! DH/key-ownership and media gates. This helper supplies no key, transport
//! config, TL request, backend instance, or actual library capability proof.

use grammers_client::tl::enums as e;

/// Exact ABI and deliberately single tested-plan candidate, not an actual
/// proven native configuration. Don't silently widen these limits when an
/// unreviewed newer library advertises another layer or protocol.
pub(crate) const ABI_VERSION: u32 = 5;
pub(crate) const ONLY_VERSION: &str = "13.0.0";
pub(crate) const ONLY_LAYER: i32 = 92;

const MAX_NATIVE_VERSIONS: usize = 16;
const MAX_PEER_VERSIONS: usize = 8;
const MAX_VERSION: usize = 64;
const MAX_NATIVE_BYTES: usize = MAX_NATIVE_VERSIONS * MAX_VERSION + MAX_NATIVE_VERSIONS - 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Error {
    NativeAbi,
    NativeLayer,
    NativeVersionList,
    NativeVersionUnsupported,
    RelayUnavailable,
    PeerLayer,
    PeerVersionList,
    PeerVersionUnsupported,
}

/// Metadata from the private already-verified loader's qc_* queries. Safe
/// bounded copied bytes, excluding the terminal C NUL; not a raw pointer or
/// a pathname. The future loader must itself bound its C-string reads.
pub(crate) struct NativeMetadata<'a> {
    pub(crate) abi: u32,
    pub(crate) max_layer: i32,
    pub(crate) versions: &'a [u8],
}

/// Shape-checked metadata only. It is not a loader, attestation, key receipt,
/// or proof that this native object can send/receive audio.
pub(crate) struct NativeCandidate(());

/// Candidate intersection for the *lab plan*. No ready/connected flag or
/// authority to instantiate an engine.
pub(crate) struct ProtocolCandidate(());

fn version_list<'a>(versions: impl IntoIterator<Item = &'a str>, max: usize) -> Result<bool, ()> {
    let mut known = Vec::with_capacity(max);
    for version in versions {
        if known.len() >= max
            || version.is_empty()
            || version.len() > MAX_VERSION
            || !version
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
            || known.contains(&version)
        {
            return Err(());
        }
        known.push(version);
    }
    if known.is_empty() {
        return Err(());
    }
    Ok(known.contains(&ONLY_VERSION))
}

impl NativeCandidate {
    pub(crate) fn from_metadata(metadata: NativeMetadata<'_>) -> Result<Self, Error> {
        if metadata.abi != ABI_VERSION {
            return Err(Error::NativeAbi);
        }
        if metadata.max_layer != ONLY_LAYER {
            return Err(Error::NativeLayer);
        }
        if metadata.versions.is_empty() || metadata.versions.len() > MAX_NATIVE_BYTES {
            return Err(Error::NativeVersionList);
        }
        // Quill joins its versions with '\n', without a trailing separator.
        // Never substring-match or trim a malformed ABI result into acceptance.
        let listed =
            std::str::from_utf8(metadata.versions).map_err(|_| Error::NativeVersionList)?;
        if !version_list(listed.split('\n'), MAX_NATIVE_VERSIONS)
            .map_err(|_| Error::NativeVersionList)?
        {
            return Err(Error::NativeVersionUnsupported);
        }
        Ok(Self(()))
    }

    /// Intersect with an actual typed peer offer that the worker otherwise
    /// already validated with its own call_control projection. This second
    /// gate independently refuses shapes outside the exact chosen adapter.
    /// No use of peer-provided IPs or ability to authorize P2P.
    pub(crate) fn with_peer(
        &self,
        offer: &e::PhoneCallProtocol,
    ) -> Result<ProtocolCandidate, Error> {
        let e::PhoneCallProtocol::Protocol(offer) = offer;
        if !offer.udp_reflector {
            return Err(Error::RelayUnavailable);
        }
        if offer.min_layer <= 0
            || offer.max_layer < offer.min_layer
            || offer.min_layer > ONLY_LAYER
            || offer.max_layer < ONLY_LAYER
        {
            return Err(Error::PeerLayer);
        }
        if !version_list(
            offer.library_versions.iter().map(String::as_str),
            MAX_PEER_VERSIONS,
        )
        .map_err(|_| Error::PeerVersionList)?
        {
            return Err(Error::PeerVersionUnsupported);
        }
        Ok(ProtocolCandidate(()))
    }
}

impl ProtocolCandidate {
    pub(crate) fn version(&self) -> &'static str {
        ONLY_VERSION
    }

    pub(crate) fn layer(&self) -> i32 {
        ONLY_LAYER
    }

    /// Never copy the peer's P2P flag into local configuration.
    pub(crate) fn allow_p2p(&self) -> bool {
        false
    }
}
