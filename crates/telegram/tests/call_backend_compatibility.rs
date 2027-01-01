// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic metadata and actual generated TL offers, no native DLL/engine.
#[path = "../src/call_backend/compatibility.rs"]
mod compatibility;
use compatibility::{
    ABI_VERSION, Error, NativeCandidate, NativeMetadata, ONLY_LAYER, ONLY_VERSION,
};
use grammers_client::tl::{Deserializable, Serializable, enums as e, types as t};

fn metadata(versions: &[u8]) -> NativeMetadata<'_> {
    NativeMetadata {
        abi: ABI_VERSION,
        max_layer: ONLY_LAYER,
        versions,
    }
}

fn native() -> NativeCandidate {
    NativeCandidate::from_metadata(metadata(b"13.0.0\n12.0.0\n9.0.0")).unwrap()
}

fn offer(min: i32, max: i32, relay: bool, p2p: bool, versions: &[&str]) -> e::PhoneCallProtocol {
    t::PhoneCallProtocol {
        udp_p2p: p2p,
        udp_reflector: relay,
        min_layer: min,
        max_layer: max,
        library_versions: versions.iter().map(|s| s.to_string()).collect(),
    }
    .into()
}

#[test]
fn actual_abi_metadata_must_match_the_reviewed_build_contract() {
    for version in [0, 4, 6, u32::MAX] {
        assert!(matches!(
            NativeCandidate::from_metadata(NativeMetadata {
                abi: version,
                ..metadata(b"13.0.0")
            }),
            Err(Error::NativeAbi)
        ));
    }
    for max_layer in [0, 91, 93, i32::MAX] {
        assert!(matches!(
            NativeCandidate::from_metadata(NativeMetadata {
                max_layer,
                ..metadata(b"13.0.0")
            }),
            Err(Error::NativeLayer)
        ));
    }
    for native_versions in [b"13.0.0".as_slice(), b"7.0.0\n8.0.0\n10.0.0\n13.0.0\n9.0.0"] {
        assert!(NativeCandidate::from_metadata(metadata(native_versions)).is_ok());
    }
}

#[test]
fn native_metadata_never_coerces_unknown_or_malformed_versions() {
    for versions in [
        b"12.0.0".as_slice(),
        b"113.0.0",
        b"13.0.0-preview",
        b"13.0.0.1",
    ] {
        assert!(matches!(
            NativeCandidate::from_metadata(metadata(versions)),
            Err(Error::NativeVersionUnsupported)
        ));
    }
    for versions in [
        b"".as_slice(),
        b"13.0.0\n",
        b"13.0.0\r\n12.0.0",
        b" 13.0.0",
        b"13.0.0\0",
        b"13.0.0\n13.0.0",
        b"13.0.0\n\xff",
        b"13.0.0\n",
    ] {
        assert!(matches!(
            NativeCandidate::from_metadata(metadata(versions)),
            Err(Error::NativeVersionList)
        ));
    }
    let too_many = (0..17)
        .map(|id| format!("{id}.1"))
        .collect::<Vec<_>>()
        .join("\n");
    let long = format!("13.0.0\n{}", "a".repeat(65));
    let huge = vec![b'a'; 4096];
    for versions in [too_many.as_bytes(), long.as_bytes(), huge.as_slice()] {
        assert!(matches!(
            NativeCandidate::from_metadata(metadata(versions)),
            Err(Error::NativeVersionList)
        ));
    }
}

#[test]
fn actual_tl_offer_intersects_exactly_and_never_uses_p2p() {
    let native = native();
    for p2p in [false, true] {
        for (min, max) in [(65, 92), (92, 92), (92, 100)] {
            let original = offer(min, max, true, p2p, &["11.0.0", "9.0.0", ONLY_VERSION]);
            let exact = e::PhoneCallProtocol::from_bytes(&original.to_bytes()).unwrap();
            let candidate = native.with_peer(&exact).unwrap();
            assert_eq!(candidate.version(), ONLY_VERSION);
            assert_eq!(candidate.layer(), ONLY_LAYER);
            assert!(!candidate.allow_p2p());
        }
    }
}

#[test]
fn the_peer_must_offer_relay_and_the_exact_supported_layer() {
    let native = native();
    assert!(matches!(
        native.with_peer(&offer(65, 92, false, true, &[ONLY_VERSION])),
        Err(Error::RelayUnavailable)
    ));
    for (min, max) in [
        (0, 92),
        (65, 91),
        (93, 100),
        (93, 92),
        (92, -1),
        (i32::MIN, i32::MAX),
    ] {
        assert!(matches!(
            native.with_peer(&offer(min, max, true, true, &[ONLY_VERSION])),
            Err(Error::PeerLayer)
        ));
    }
}

#[test]
fn ambiguous_excessive_or_unsupported_peer_versions_are_not_admitted() {
    let native = native();
    for versions in [
        vec![],
        vec![""],
        vec![ONLY_VERSION, ONLY_VERSION],
        vec![ONLY_VERSION, " bad"],
        vec![ONLY_VERSION, "12.0.0\n"],
        vec![ONLY_VERSION, "абв"],
    ] {
        assert!(matches!(
            native.with_peer(&offer(65, 92, true, false, &versions)),
            Err(Error::PeerVersionList)
        ));
    }
    let big = (0..9).map(|id| format!("{id}.1")).collect::<Vec<_>>();
    let versions = big.iter().map(String::as_str).collect::<Vec<_>>();
    assert!(matches!(
        native.with_peer(&offer(65, 92, true, false, &versions)),
        Err(Error::PeerVersionList)
    ));
    let long = "x".repeat(65);
    assert!(matches!(
        native.with_peer(&offer(65, 92, true, false, &[ONLY_VERSION, &long])),
        Err(Error::PeerVersionList)
    ));
    for versions in [
        vec!["12.0.0", "11.0.0"],
        vec!["113.0.0"],
        vec!["13.0.0-preview"],
    ] {
        assert!(matches!(
            native.with_peer(&offer(65, 92, true, false, &versions)),
            Err(Error::PeerVersionUnsupported)
        ));
    }
}
