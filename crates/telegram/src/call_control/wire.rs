// SPDX-License-Identifier: GPL-3.0-or-later
//! Worker-only typed Telegram TL call projection. No I/O, device access,
//! RPC builders, key generation, or authorization from an unverified UI row.
//!
//! Protocol source: https://core.telegram.org/api/calls and
//! https://core.telegram.org/constructor/phoneCallProtocol.
//! The existing Grammers 0.12 layer exposes these TL constructors, but does
//! not itself provide a verified tgcalls media/cryptographic implementation.
//! A future worker must authenticate the envelope, check peer admission,
//! validate DH safe-prime/subgroup, commitment and fingerprint in a vetted
//! crypto backend and agree on a real supported relay protocol before sending
//! accept/confirm or opening any media device. These shape checks alone are
//! intentionally insufficient for that decision.
use crate::call_control::{Binding, Direction, Error, RING_MS, Scope, valid_scope};
use grammers_client::tl::{enums as e, types as t};
use grammers_session::types::PeerId;

const MAX_VERSIONS: usize = 8;
const MAX_VERSION_BYTES: usize = 64;
const MAX_DH_BYTES: usize = 256;
const MAX_CONNECTIONS: usize = 32;

/// Worker-local opaque locator. Neither Debug nor Clone nor public access
/// hash; only the transport worker may construct an InputPhoneCall.
pub(crate) struct Locator {
    binding: Binding,
    access_hash: i64,
    date: i32,
}
impl Locator {
    fn new(
        scope: Scope,
        id: i64,
        hash: i64,
        date: i32,
        admin: i64,
        participant: i64,
    ) -> Result<Self, Error> {
        if hash == 0
            || date <= 0
            || PeerId::user(admin).is_none()
            || PeerId::user(participant).is_none()
        {
            return Err(Error::Denied);
        }
        Ok(Self {
            binding: Binding::from_participants(scope, id, admin, participant)?,
            access_hash: hash,
            date,
        })
    }

    pub(crate) fn binding(&self) -> Binding {
        self.binding
    }

    pub(crate) fn input(&self) -> t::InputPhoneCall {
        t::InputPhoneCall {
            id: self.binding.id(),
            access_hash: self.access_hash,
        }
    }

    pub(crate) fn same_call(&self, other: &Self) -> bool {
        self.binding == other.binding
            && self.access_hash == other.access_hash
            && self.date == other.date
    }
}

/// Verified shape, NOT negotiated backend capability. A relay-only first
/// implementation must not enable peer-to-peer or expose the peer's IP.
pub(crate) struct Offer(t::PhoneCallProtocol);
impl Offer {
    fn parse(protocol: e::PhoneCallProtocol) -> Result<Self, Error> {
        let e::PhoneCallProtocol::Protocol(p) = protocol;
        if !p.udp_reflector
            || p.min_layer <= 0
            || p.max_layer < p.min_layer
            || p.library_versions.is_empty()
            || p.library_versions.len() > MAX_VERSIONS
        {
            return Err(Error::Denied);
        }
        for (index, version) in p.library_versions.iter().enumerate() {
            if version.is_empty()
                || version.len() > MAX_VERSION_BYTES
                || !version
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
                || p.library_versions[..index].contains(version)
            {
                return Err(Error::Denied);
            }
        }
        Ok(Self(p))
    }

    /// The backend advertises only versions it really implements. This
    /// selection does not authorize network traffic or validate the DH key.
    pub(crate) fn common_version<'a>(
        &self,
        min_layer: i32,
        max_layer: i32,
        supported: &'a [&'a str],
    ) -> Option<&'a str> {
        if min_layer <= 0
            || max_layer < min_layer
            || self.0.min_layer > max_layer
            || self.0.max_layer < min_layer
        {
            return None;
        }
        supported
            .iter()
            .copied()
            .find(|v| self.0.library_versions.iter().any(|r| r.as_str() == *v))
    }
}

fn dh_public(bytes: &[u8]) -> Result<(), Error> {
    // Telegram uses a 2048-bit DH group. TL may omit leading zero bytes.
    // Reject empty/oversized/trivial values here; the actual security checks
    // (including safe prime and public element bounds) remain mandatory.
    if bytes.is_empty() || bytes.len() > MAX_DH_BYTES {
        return Err(Error::Denied);
    }
    let first = bytes.iter().position(|&b| b != 0).ok_or(Error::Denied)?;
    if bytes.len() - first == 1 && bytes[first] <= 1 {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(crate) enum Projection {
    Incoming {
        locator: Locator,
        age_ms: u64,
        commitment: [u8; 32],
        offer: Offer,
    },
    Waiting {
        locator: Locator,
        offer: Offer,
    },
    Accepted {
        locator: Locator,
        dh_public: Vec<u8>,
        offer: Offer,
    },
    // Only the handshake shape survives. Do not retain TURN credentials,
    // endpoint addresses or custom media parameters without a real backend.
    Final {
        locator: Locator,
        dh_public: Vec<u8>,
        key_fingerprint: i64,
        connection_count: usize,
        offer: Offer,
    },
    Terminal {
        id: i64,
    },
}

fn voice_only(video: bool) -> Result<(), Error> {
    if video { Err(Error::Denied) } else { Ok(()) }
}

/// Consume an authenticated worker-side call object. `server_now` must be a
/// trusted server timestamp for the incoming request's age, never local UI
/// wall-clock supplied as authority. Empty is not a terminal proof.
pub(crate) fn project(
    scope: Scope,
    call: e::PhoneCall,
    server_now: i32,
) -> Result<Projection, Error> {
    if !valid_scope(scope) {
        return Err(Error::Denied);
    }
    match call {
        e::PhoneCall::Requested(c) => {
            voice_only(c.video)?;
            let locator = Locator::new(
                scope,
                c.id,
                c.access_hash,
                c.date,
                c.admin_id,
                c.participant_id,
            )?;
            if locator.binding.direction() != Direction::Incoming || server_now < c.date {
                return Err(Error::Denied);
            }
            let age_ms = u64::try_from(server_now - c.date).map_err(|_| Error::Clock)? * 1000;
            if age_ms >= RING_MS {
                return Err(Error::Expired);
            }
            let commitment = c.g_a_hash.try_into().map_err(|_| Error::Denied)?;
            let offer = Offer::parse(c.protocol)?;
            Ok(Projection::Incoming {
                locator,
                age_ms,
                commitment,
                offer,
            })
        }
        e::PhoneCall::Waiting(c) => {
            voice_only(c.video)?;
            let locator = Locator::new(
                scope,
                c.id,
                c.access_hash,
                c.date,
                c.admin_id,
                c.participant_id,
            )?;
            if locator.binding.direction() != Direction::Outgoing
                || c.receive_date.is_some_and(|date| date < c.date)
            {
                return Err(Error::Denied);
            }
            let offer = Offer::parse(c.protocol)?;
            Ok(Projection::Waiting { locator, offer })
        }
        e::PhoneCall::Accepted(c) => {
            voice_only(c.video)?;
            let locator = Locator::new(
                scope,
                c.id,
                c.access_hash,
                c.date,
                c.admin_id,
                c.participant_id,
            )?;
            dh_public(&c.g_b)?;
            let offer = Offer::parse(c.protocol)?;
            Ok(Projection::Accepted {
                locator,
                dh_public: c.g_b,
                offer,
            })
        }
        e::PhoneCall::Call(c) => {
            voice_only(c.video)?;
            let locator = Locator::new(
                scope,
                c.id,
                c.access_hash,
                c.date,
                c.admin_id,
                c.participant_id,
            )?;
            if c.start_date < c.date
                || c.connections.is_empty()
                || c.connections.len() > MAX_CONNECTIONS
            {
                return Err(Error::Denied);
            }
            dh_public(&c.g_a_or_b)?;
            let offer = Offer::parse(c.protocol.clone())?;
            Ok(Projection::Final {
                locator,
                dh_public: c.g_a_or_b,
                key_fingerprint: c.key_fingerprint,
                connection_count: c.connections.len(),
                offer,
            })
        }
        e::PhoneCall::Discarded(c) if c.id != 0 => {
            // Terminal constructors have no participants; caller must use
            // the authenticated scope and exact active call ID.
            Ok(Projection::Terminal { id: c.id })
        }
        e::PhoneCall::Empty(_) | e::PhoneCall::Discarded(_) => Err(Error::Denied),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const S: Scope = Scope {
        slot: 1,
        generation: 1,
        owner: 5,
    };

    fn offer() -> e::PhoneCallProtocol {
        t::PhoneCallProtocol {
            udp_p2p: false,
            udp_reflector: true,
            min_layer: 65,
            max_layer: 92,
            library_versions: vec!["synthetic-1".into()],
        }
        .into()
    }
    fn request() -> t::PhoneCallRequested {
        t::PhoneCallRequested {
            video: false,
            id: 77,
            access_hash: 9,
            date: 100,
            admin_id: 6,
            participant_id: 5,
            g_a_hash: vec![7; 32],
            protocol: offer(),
        }
    }
    fn wait() -> t::PhoneCallWaiting {
        t::PhoneCallWaiting {
            video: false,
            id: 77,
            access_hash: 9,
            date: 100,
            admin_id: 5,
            participant_id: 6,
            protocol: offer(),
            receive_date: None,
        }
    }

    #[test]
    fn exact_tl_incoming_shape_and_opaque_locator() {
        let Projection::Incoming {
            locator,
            age_ms,
            commitment,
            offer,
        } = project(S, request().into(), 102).unwrap()
        else {
            panic!()
        };
        assert_eq!(locator.binding().direction(), Direction::Incoming);
        assert_eq!(locator.input().id, 77);
        assert_eq!(locator.input().access_hash, 9);
        assert_eq!(age_ms, 2000);
        assert_eq!(commitment, [7; 32]);
        assert_eq!(
            offer.common_version(65, 92, &["unsupported", "synthetic-1"]),
            Some("synthetic-1")
        );
        assert_eq!(offer.common_version(65, 92, &["unsupported"]), None);
        assert_eq!(offer.common_version(93, 100, &["synthetic-1"]), None);
    }

    #[test]
    fn incoming_invalid_scope_age_locator_commitment_and_video_denied() {
        for row in [
            t::PhoneCallRequested {
                participant_id: 8,
                ..request()
            },
            t::PhoneCallRequested {
                admin_id: 5,
                ..request()
            },
            t::PhoneCallRequested {
                g_a_hash: vec![0; 31],
                ..request()
            },
            t::PhoneCallRequested {
                access_hash: 0,
                ..request()
            },
            t::PhoneCallRequested {
                video: true,
                ..request()
            },
            t::PhoneCallRequested {
                date: 103,
                ..request()
            },
        ] {
            assert!(matches!(project(S, row.into(), 102), Err(Error::Denied)));
        }
        assert!(matches!(
            project(S, request().into(), 130),
            Err(Error::Expired)
        ));
    }

    #[test]
    fn waiting_and_accepted_require_exact_locator_and_bounded_dh() {
        let Projection::Waiting { locator, offer } = project(S, wait().into(), 100).unwrap() else {
            panic!()
        };
        assert_eq!(
            offer.common_version(65, 92, &["synthetic-1"]),
            Some("synthetic-1")
        );
        let accepted = |hash, g| t::PhoneCallAccepted {
            video: false,
            id: 77,
            access_hash: hash,
            date: 100,
            admin_id: 5,
            participant_id: 6,
            g_b: g,
            protocol: super::tests::offer(),
        };
        let Projection::Accepted {
            locator: next,
            dh_public,
            offer,
        } = project(S, accepted(9, vec![2; 256]).into(), 102).unwrap()
        else {
            panic!()
        };
        assert!(locator.same_call(&next));
        assert_eq!(dh_public.len(), 256);
        assert_eq!(
            offer.common_version(65, 92, &["synthetic-1"]),
            Some("synthetic-1")
        );
        let Projection::Accepted { locator: other, .. } =
            project(S, accepted(10, vec![2; 256]).into(), 102).unwrap()
        else {
            panic!()
        };
        assert!(!locator.same_call(&other));
        for g in [vec![], vec![0; 256], vec![0, 1], vec![2; 257]] {
            assert!(matches!(
                project(S, accepted(9, g).into(), 102),
                Err(Error::Denied)
            ));
        }
    }

    #[test]
    fn final_shape_is_not_media_and_never_retains_endpoint_credentials() {
        let call = t::PhoneCall {
            id: 77,
            p2p_allowed: false,
            video: false,
            conference_supported: false,
            access_hash: 9,
            date: 100,
            admin_id: 5,
            participant_id: 6,
            g_a_or_b: vec![2; 256],
            key_fingerprint: 123,
            protocol: offer(),
            connections: vec![
                t::PhoneConnection {
                    tcp: false,
                    id: 1,
                    ip: "192.0.2.1".into(),
                    ipv6: String::new(),
                    port: 443,
                    peer_tag: vec![0; 16],
                }
                .into(),
            ],
            start_date: 102,
            custom_parameters: None,
        };
        let Projection::Final {
            locator,
            dh_public,
            key_fingerprint,
            connection_count,
            offer,
        } = project(S, call.into(), 102).unwrap()
        else {
            panic!()
        };
        assert_eq!(locator.binding().direction(), Direction::Outgoing);
        assert_eq!(dh_public.len(), 256);
        assert_eq!(key_fingerprint, 123);
        assert_eq!(connection_count, 1);
        assert_eq!(
            offer.common_version(65, 92, &["synthetic-1"]),
            Some("synthetic-1")
        );
    }

    #[test]
    fn empty_is_not_terminal_and_bad_offers_fail_closed() {
        assert!(matches!(
            project(S, t::PhoneCallEmpty { id: 77 }.into(), 100),
            Err(Error::Denied)
        ));
        let t = t::PhoneCallDiscarded {
            id: 77,
            need_rating: false,
            need_debug: false,
            video: false,
            reason: None,
            duration: None,
        };
        assert!(matches!(
            project(S, t.into(), 100),
            Ok(Projection::Terminal { id: 77 })
        ));
        for versions in [
            vec![],
            vec!["with space".into()],
            vec!["dup".into(), "dup".into()],
            vec!["x".repeat(65)],
        ] {
            let p = t::PhoneCallProtocol {
                udp_p2p: false,
                udp_reflector: true,
                min_layer: 65,
                max_layer: 92,
                library_versions: versions,
            };
            assert!(matches!(
                project(
                    S,
                    t::PhoneCallRequested {
                        protocol: p.into(),
                        ..request()
                    }
                    .into(),
                    100
                ),
                Err(Error::Denied)
            ));
        }
    }
}
