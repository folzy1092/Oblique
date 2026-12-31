// SPDX-License-Identifier: GPL-3.0-or-later
//! Adapter for the metadata-only album core. No request, file reference,
//! caption, image bytes, or download permission crosses this boundary.
//! Feed only the authoritative TL rows and their current ordinary-history
//! projections from the *same* response, before filtered rows are discarded.
//! Missing projections remain barriers; unknown peer IDs invalidate coverage.

use super::{AlbumState, Continuity, Error, Input, MAX_PAGE, Scope, Sender};
use crate::{Message, PeerId, chats, content::Kind};
use grammers_client::tl::enums as e;

/// A history response's provenance, supplied by the existing history owner.
/// Search, forum/filter views, manually spliced pages, and incomplete snapshots
/// are always Unknown. Never infer Complete from matching message IDs or count.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Coverage {
    Unknown,
    CompleteUnfilteredHistory,
}

/// Current screen/policy admission, independent of the historical response.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    OrdinaryHistory,
    Hidden,
}

pub(crate) struct WireRow<'a> {
    pub raw: &'a e::Message,
    pub projected: Option<&'a Message>,
}

fn sender(peer: &e::Peer) -> Option<Sender> {
    // Reuse canonical peer validation, preserving the raw namespace separately.
    chats::peer_id(peer).ok()?;
    match peer {
        e::Peer::User(u) => Some(Sender::User(u.user_id)),
        e::Peer::Chat(c) => Some(Sender::Chat(c.chat_id)),
        e::Peer::Channel(c) => Some(Sender::Channel(c.channel_id)),
    }
}

fn expiration(raw: &e::Message) -> Option<i64> {
    let (date, period) = match raw {
        e::Message::Message(m) => (m.date, m.ttl_period),
        e::Message::Service(m) => (m.date, m.ttl_period),
        e::Message::Empty(_) => return None,
    };
    period
        .filter(|p| *p > 0)
        .map(|p| i64::from(date.saturating_add(p)))
}

fn candidate(row: &WireRow<'_>, peer: PeerId, id: i32) -> Input {
    // An unprojected service/hidden/deleted row with a validated ID remains
    // an ordering barrier. Single IDs never authorize rendering content.
    let mut input = Input {
        id,
        grouped_id: None,
        sender: None,
        ordinary_photo_allowed: false,
        expires: expiration(row.raw),
    };
    let Some(projected) = row.projected else {
        return input;
    };
    // A projection from another row cannot authorize this one.
    if projected.id.0 != id || projected.peer != peer {
        return input;
    }
    input.expires = match (input.expires, projected.extra.expires.map(i64::from)) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    let e::Message::Message(raw) = row.raw else {
        return input;
    };
    if raw.date <= 0
        || projected.date != raw.date
        || raw.noforwards
        || raw.ttl_period.is_some()
        || raw.restriction_reason.is_some()
        || raw.from_scheduled
        || raw.offline
        || raw.video_processing_pending
        || projected.extra.protected
        || projected.extra.scheduled
        || input.expires.is_some()
        || !matches!(projected.extra.kind, Kind::Photo)
        || projected
            .extra
            .picture
            .as_ref()
            .is_none_or(|picture| picture.spoiler)
    {
        return input;
    }
    let Some(e::MessageMedia::Photo(media)) = &raw.media else {
        return input;
    };
    if media.spoiler
        || media.live_photo
        || media.ttl_seconds.is_some()
        || !matches!(media.photo, Some(e::Photo::Photo(_)))
    {
        return input;
    }
    let (Some(grouped_id), Some(sender)) = (
        raw.grouped_id.filter(|id| *id != 0),
        raw.from_id.as_ref().and_then(sender),
    ) else {
        return input;
    };

    input.grouped_id = Some(grouped_id);
    input.sender = Some(sender);
    input.ordinary_photo_allowed = true;
    input
}

/// Applies one bounded snapshot. Exact current owner/peer/generation must
/// match the core. Revocation of known deleted rows is synchronous and sticky;
/// permission loss outside these pages must call AlbumState::revoke or hide.
/// The caller keeps all ordinary single-row rendering policy and must
/// revalidate each album member before showing or requesting its image.
pub(crate) fn apply_page(
    state: &mut AlbumState,
    current: crate::Scope,
    peer: PeerId,
    revision: u64,
    admission: Admission,
    coverage: Coverage,
    rows: &[WireRow<'_>],
) -> Result<(), Error> {
    let scope = Scope {
        account: current.account.0,
        generation: current.generation,
        peer: peer.0,
    };
    // Account slots are local, 1..=100. The state's exact ticket is checked
    // before page inspection or an admission-triggered invalidation.
    if !(1..=100).contains(&scope.account) {
        return Err(Error::InvalidScope);
    }
    state.check(scope)?;
    if admission == Admission::Hidden {
        state.hide();
        return Err(Error::Hidden);
    }
    if rows.len() > MAX_PAGE || revision == 0 {
        return Err(Error::InvalidPage);
    }
    let mut continuity = match coverage {
        Coverage::Unknown => Continuity::Unknown,
        Coverage::CompleteUnfilteredHistory => Continuity::CompletePage,
    };
    let mut peerless_gap = false;
    let mut inputs = Vec::with_capacity(rows.len());
    let mut deleted = Vec::new();
    for row in rows {
        let (raw_peer, id) = chats::row_key(row.raw);
        if id <= 0 {
            return Err(Error::InvalidPage);
        }
        let Some(raw_peer) = raw_peer else {
            // A peerless empty row cannot be assigned to this conversation.
            // Avoid both a false barrier ID and any certificate across it.
            continuity = Continuity::Unknown;
            peerless_gap = true;
            continue;
        };
        let observed = chats::peer_id(raw_peer).map_err(|_| Error::InvalidPage)?;
        if observed != peer {
            return Err(Error::Stale);
        }
        if matches!(row.raw, e::Message::Empty(_))
            && !state
                .entries
                .get(&id)
                .is_some_and(|entry| entry.revision > revision)
        {
            deleted.push(id);
        }
        inputs.push(candidate(row, observed, id));
    }
    state.page(scope, revision, continuity, &inputs)?;
    if peerless_gap {
        // The row cannot belong to a proven peer, yet this page cannot
        // certify existing adjacency either. Remove only certificates at or
        // before this revision; later complete proof still takes precedence.
        state.invalidate_continuity(scope, revision)?;
    }
    for id in deleted {
        // Every non-stale deleted ID was just admitted into the same bounded state.
        state.revoke(scope, id)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::Row;
    use super::*;
    use crate::{AccountId, Message};
    use grammers_client::tl::{Deserializable, Serializable, types as t};

    const CURRENT: crate::Scope = crate::Scope {
        account: AccountId(1),
        generation: 7,
    };

    fn channel(id: i64) -> e::Peer {
        t::PeerChannel { channel_id: id }.into()
    }
    fn user(id: i64) -> e::Peer {
        t::PeerUser { user_id: id }.into()
    }

    // Construct a TL message using the real generated Grammers wire schema.
    fn photo(id: i32) -> t::Message {
        let peer = channel(99);
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&id.to_le_bytes());
        bare.extend_from_slice(&peer.to_bytes());
        bare.extend_from_slice(&123i32.to_le_bytes());
        bare.extend_from_slice(&String::new().to_bytes());
        let mut message = t::Message::from_bytes(&bare).unwrap();
        message.from_id = Some(user(3));
        message.grouped_id = Some(i64::MIN + 5);
        message.media = Some(
            t::MessageMediaPhoto {
                spoiler: false,
                live_photo: false,
                photo: Some(
                    t::Photo {
                        has_stickers: false,
                        id: i64::from(id),
                        access_hash: 2,
                        file_reference: vec![3],
                        date: 123,
                        sizes: vec![
                            t::PhotoSize {
                                r#type: "m".into(),
                                w: 320,
                                h: 240,
                                size: 1000,
                            }
                            .into(),
                        ],
                        video_sizes: None,
                        dc_id: 2,
                    }
                    .into(),
                ),
                ttl_seconds: None,
                video: None,
            }
            .into(),
        );
        message
    }

    fn state() -> (PeerId, AlbumState) {
        let peer = chats::peer_id(&channel(99)).unwrap();
        assert_eq!(peer, PeerId(-1_000_000_000_099));
        let state = AlbumState::new(
            Scope {
                account: 1,
                generation: 7,
                peer: peer.0,
            },
            false,
        )
        .unwrap();
        (peer, state)
    }

    fn projected(raw: &e::Message) -> Message {
        chats::project(raw.clone(), None).unwrap().unwrap()
    }

    #[test]
    fn typed_sender_and_signed_group_id_are_preserved() {
        let (peer, mut state) = state();
        let a: e::Message = photo(1).into();
        let b: e::Message = photo(9).into();
        let pa = projected(&a);
        let pb = projected(&b);
        let rows = [
            WireRow {
                raw: &a,
                projected: Some(&pa),
            },
            WireRow {
                raw: &b,
                projected: Some(&pb),
            },
        ];
        let item = candidate(&rows[0], peer, 1);
        assert_eq!(item.sender, Some(Sender::User(3)));
        assert_eq!(item.grouped_id, Some(i64::MIN + 5));
        apply_page(
            &mut state,
            CURRENT,
            peer,
            1,
            Admission::OrdinaryHistory,
            Coverage::CompleteUnfilteredHistory,
            &rows,
        )
        .unwrap();
        let shown = state.rows(state.scope, 124).unwrap();
        assert!(matches!(&shown[..], [Row::Album {first_id: 1, ids, ..}] if ids == &[1,9]));
    }

    #[test]
    fn unknown_coverage_and_hidden_rows_break_album_continuity() {
        let (peer, mut state) = state();
        let a: e::Message = photo(1).into();
        let b: e::Message = photo(9).into();
        let pa = projected(&a);
        let pb = projected(&b);
        let ends = [
            WireRow {
                raw: &a,
                projected: Some(&pa),
            },
            WireRow {
                raw: &b,
                projected: Some(&pb),
            },
        ];
        apply_page(
            &mut state,
            CURRENT,
            peer,
            1,
            Admission::OrdinaryHistory,
            Coverage::Unknown,
            &ends,
        )
        .unwrap();
        assert_eq!(
            state.rows(state.scope, 124).unwrap(),
            vec![Row::Single(1), Row::Single(9)]
        );
        // Known hidden row is a barrier, never photo-eligible.
        let hidden: e::Message = photo(5).into();
        let rows = [
            WireRow {
                raw: &a,
                projected: Some(&pa),
            },
            WireRow {
                raw: &hidden,
                projected: None,
            },
            WireRow {
                raw: &b,
                projected: Some(&pb),
            },
        ];
        apply_page(
            &mut state,
            CURRENT,
            peer,
            2,
            Admission::OrdinaryHistory,
            Coverage::CompleteUnfilteredHistory,
            &rows,
        )
        .unwrap();
        assert_eq!(
            state.rows(state.scope, 124).unwrap(),
            vec![Row::Single(1), Row::Single(5), Row::Single(9)]
        );
    }

    #[test]
    fn peerless_empty_downgrades_coverage_and_known_empty_revokes() {
        let (peer, mut state) = state();
        let a: e::Message = photo(1).into();
        let b: e::Message = photo(9).into();
        let pa = projected(&a);
        let pb = projected(&b);
        let empty: e::Message = t::MessageEmpty {
            id: 5,
            peer_id: None,
        }
        .into();
        let rows = [
            WireRow {
                raw: &a,
                projected: Some(&pa),
            },
            WireRow {
                raw: &empty,
                projected: None,
            },
            WireRow {
                raw: &b,
                projected: Some(&pb),
            },
        ];
        apply_page(
            &mut state,
            CURRENT,
            peer,
            1,
            Admission::OrdinaryHistory,
            Coverage::CompleteUnfilteredHistory,
            &rows,
        )
        .unwrap();
        assert_eq!(
            state.rows(state.scope, 124).unwrap(),
            vec![Row::Single(1), Row::Single(9)]
        );
        // A newer page confirms the photo; stale empty history cannot revoke it.
        apply_page(
            &mut state,
            CURRENT,
            peer,
            2,
            Admission::OrdinaryHistory,
            Coverage::Unknown,
            &[WireRow {
                raw: &b,
                projected: Some(&pb),
            }],
        )
        .unwrap();
        let deleted: e::Message = t::MessageEmpty {
            id: 9,
            peer_id: Some(channel(99)),
        }
        .into();
        apply_page(
            &mut state,
            CURRENT,
            peer,
            1,
            Admission::OrdinaryHistory,
            Coverage::Unknown,
            &[WireRow {
                raw: &deleted,
                projected: None,
            }],
        )
        .unwrap();
        assert_eq!(
            state.rows(state.scope, 124).unwrap(),
            vec![Row::Single(1), Row::Single(9)]
        );
        apply_page(
            &mut state,
            CURRENT,
            peer,
            3,
            Admission::OrdinaryHistory,
            Coverage::Unknown,
            &[WireRow {
                raw: &deleted,
                projected: None,
            }],
        )
        .unwrap();
        apply_page(
            &mut state,
            CURRENT,
            peer,
            1,
            Admission::OrdinaryHistory,
            Coverage::CompleteUnfilteredHistory,
            &[
                WireRow {
                    raw: &a,
                    projected: Some(&pa),
                },
                WireRow {
                    raw: &b,
                    projected: Some(&pb),
                },
            ],
        )
        .unwrap();
        assert_eq!(state.rows(state.scope, 124).unwrap(), vec![Row::Single(1)]);
    }

    #[test]
    fn peerless_gap_invalidates_prior_certificates_but_not_newer_proof() {
        let (peer, mut state) = state();
        let a: e::Message = photo(1).into();
        let b: e::Message = photo(9).into();
        let pa = projected(&a);
        let pb = projected(&b);
        let empty: e::Message = t::MessageEmpty {
            id: 5,
            peer_id: None,
        }
        .into();
        let ends = [
            WireRow {
                raw: &a,
                projected: Some(&pa),
            },
            WireRow {
                raw: &b,
                projected: Some(&pb),
            },
        ];
        let gap = [
            WireRow {
                raw: &a,
                projected: Some(&pa),
            },
            WireRow {
                raw: &empty,
                projected: None,
            },
            WireRow {
                raw: &b,
                projected: Some(&pb),
            },
        ];
        apply_page(
            &mut state,
            CURRENT,
            peer,
            1,
            Admission::OrdinaryHistory,
            Coverage::CompleteUnfilteredHistory,
            &ends,
        )
        .unwrap();
        assert!(matches!(
            &state.rows(state.scope, 124).unwrap()[..],
            [Row::Album { first_id: 1, .. }]
        ));
        apply_page(
            &mut state,
            CURRENT,
            peer,
            2,
            Admission::OrdinaryHistory,
            Coverage::CompleteUnfilteredHistory,
            &gap,
        )
        .unwrap();
        assert_eq!(
            state.rows(state.scope, 124).unwrap(),
            vec![Row::Single(1), Row::Single(9)]
        );
        // Neither the old page nor another response with the same revision can recertify.
        for rev in [1, 2] {
            apply_page(
                &mut state,
                CURRENT,
                peer,
                rev,
                Admission::OrdinaryHistory,
                Coverage::CompleteUnfilteredHistory,
                &ends,
            )
            .unwrap();
            assert_eq!(
                state.rows(state.scope, 124).unwrap(),
                vec![Row::Single(1), Row::Single(9)]
            );
        }
        apply_page(
            &mut state,
            CURRENT,
            peer,
            3,
            Admission::OrdinaryHistory,
            Coverage::CompleteUnfilteredHistory,
            &ends,
        )
        .unwrap();
        assert!(matches!(
            &state.rows(state.scope, 124).unwrap()[..],
            [Row::Album { first_id: 1, .. }]
        ));
        apply_page(
            &mut state,
            CURRENT,
            peer,
            2,
            Admission::OrdinaryHistory,
            Coverage::CompleteUnfilteredHistory,
            &gap,
        )
        .unwrap();
        assert!(matches!(
            &state.rows(state.scope, 124).unwrap()[..],
            [Row::Album { first_id: 1, .. }]
        ));
    }

    #[test]
    fn actual_tl_service_row_is_an_ordering_barrier() {
        let (peer, mut state) = state();
        let a: e::Message = photo(1).into();
        let b: e::Message = photo(9).into();
        let service: e::Message = t::MessageService {
            out: false,
            mentioned: false,
            media_unread: false,
            reactions_are_possible: false,
            silent: true,
            post: false,
            legacy: false,
            id: 5,
            from_id: Some(user(3)),
            peer_id: channel(99),
            saved_peer_id: None,
            reply_to: None,
            date: 123,
            action: e::MessageAction::Empty,
            reactions: None,
            ttl_period: None,
        }
        .into();
        let pa = projected(&a);
        let pb = projected(&b);
        let ps = projected(&service);
        apply_page(
            &mut state,
            CURRENT,
            peer,
            1,
            Admission::OrdinaryHistory,
            Coverage::CompleteUnfilteredHistory,
            &[
                WireRow {
                    raw: &a,
                    projected: Some(&pa),
                },
                WireRow {
                    raw: &service,
                    projected: Some(&ps),
                },
                WireRow {
                    raw: &b,
                    projected: Some(&pb),
                },
            ],
        )
        .unwrap();
        assert_eq!(
            state.rows(state.scope, 124).unwrap(),
            vec![Row::Single(1), Row::Single(5), Row::Single(9)]
        );
    }

    #[test]
    fn raw_and_projection_restrictions_and_scope_fail_closed() {
        let (peer, mut state) = state();
        let good: e::Message = photo(1).into();
        let projection = projected(&good);
        for raw in [
            {
                let mut m = photo(1);
                m.noforwards = true;
                m
            },
            {
                let mut m = photo(1);
                m.ttl_period = Some(30);
                m
            },
            {
                let mut m = photo(1);
                m.from_scheduled = true;
                m
            },
            {
                let mut m = photo(1);
                m.from_id = None;
                m
            },
            {
                let mut m = photo(1);
                m.restriction_reason = Some(Vec::new());
                m
            },
            {
                let mut m = photo(1);
                if let Some(e::MessageMedia::Photo(p)) = &mut m.media {
                    p.spoiler = true;
                }
                m
            },
        ] {
            let raw = raw.into();
            let input = candidate(
                &WireRow {
                    raw: &raw,
                    projected: Some(&projection),
                },
                peer,
                1,
            );
            assert!(!input.ordinary_photo_allowed);
            assert_eq!(input.grouped_id, None);
            assert_eq!(input.sender, None);
        }
        let mut protected = projection.clone();
        protected.extra.protected = true;
        assert!(
            !candidate(
                &WireRow {
                    raw: &good,
                    projected: Some(&protected)
                },
                peer,
                1
            )
            .ordinary_photo_allowed
        );
        assert_eq!(
            apply_page(
                &mut state,
                crate::Scope {
                    generation: 8,
                    ..CURRENT
                },
                peer,
                1,
                Admission::Hidden,
                Coverage::Unknown,
                &[]
            ),
            Err(Error::Stale)
        );
        let mut foreign = photo(2);
        foreign.peer_id = user(99);
        let foreign = foreign.into();
        assert_eq!(
            apply_page(
                &mut state,
                CURRENT,
                peer,
                1,
                Admission::OrdinaryHistory,
                Coverage::Unknown,
                &[WireRow {
                    raw: &foreign,
                    projected: None
                }]
            ),
            Err(Error::Stale)
        );
        assert_eq!(state.rows(state.scope, 124).unwrap(), Vec::<Row>::new());
        assert_eq!(
            apply_page(
                &mut state,
                CURRENT,
                peer,
                1,
                Admission::Hidden,
                Coverage::Unknown,
                &[]
            ),
            Err(Error::Hidden)
        );
        assert_eq!(state.rows(state.scope, 124), Err(Error::Hidden));
    }
}
