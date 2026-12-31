// SPDX-License-Identifier: GPL-3.0-or-later
//! Pinned Layer 233 mapping; no actual RPC. The future worker must acquire
//! exact authenticated UserFull with checked_read_origin, check queued updates
//! and recovery before and after each await, then consume consent directly
//! before one dispatch. No automatic replay, including after reconnect.
use super::{Consent, Current, Error, Live, Observation, Pending, Standing};
use grammers_client::tl::{enums as e, functions as f, types as t};

fn direct_input(current: Current, input: &e::InputPeer) -> bool {
    current.valid()
        && matches!(input, e::InputPeer::User(user) if user.user_id == current.peer.0 && user.access_hash != 0)
}

/// Observe only the block fact for the matching ordinary user. Do not retain
/// their name, access hash, phone, message or profile. Blocking remains a
/// safety operation even when the recipient is already protected, paid or TTL;
/// those flags do not authorize any other capability or content operation.
pub(crate) fn observe(
    expected: Current,
    live: Live<'_>,
    full: &e::users::UserFull,
) -> Result<Observation, Error> {
    live.check(expected)?;
    let e::users::UserFull::Full(full) = full;
    let e::UserFull::Full(info) = &full.full_user;
    if info.id != expected.peer.0 || full.users.len() > 512 || full.chats.len() > 512 {
        return Err(Error::Changed);
    }
    let mut matched = full
        .users
        .iter()
        .filter(|user| user.id() == expected.peer.0);
    let Some(e::User::User(user)) = matched.next() else {
        return Err(Error::Changed);
    };
    if matched.next().is_some() || user.min {
        return Err(Error::Changed);
    }
    // This bounded first slice covers ordinary non-self direct people only.
    if user.is_self || user.bot || user.deleted || info.bot_info.is_some() {
        return Err(Error::Denied);
    }
    live.check(expected)?;
    Ok(Observation {
        current: expected,
        owner: live.owner,
        standing: if info.blocked {
            Standing::Blocked
        } else {
            Standing::Open
        },
        ticket: live.ticket.clone(),
    })
}

/// An exact ordered update is an invalidation hint, not a readback proof.
/// The independent stories flag is never converted to an account block.
pub(crate) fn update_hint(current: Current, update: &t::UpdatePeerBlocked) -> bool {
    current.valid()
        && matches!(&update.peer_id,e::Peer::User(user) if user.user_id == current.peer.0)
}

/// Typed method only, intentionally not Debug or Clone. The caller must take
/// its InputPeer from the same authenticated session's current exact resolution.
pub(crate) enum Request {
    Block(f::contacts::Block),
    Unblock(f::contacts::Unblock),
}
pub(crate) fn take_request(
    consent: Consent,
    live: Live<'_>,
    fresh: Observation,
    input: e::InputPeer,
) -> Result<(Request, Pending), Error> {
    if !direct_input(live.current, &input) {
        return Err(Error::Invalid);
    }
    let pending = consent.prepare(live, &fresh)?;
    let request = match pending.desired {
        Standing::Blocked => Request::Block(f::contacts::Block {
            my_stories_from: false,
            id: input,
        }),
        Standing::Open => Request::Unblock(f::contacts::Unblock {
            my_stories_from: false,
            id: input,
        }),
    };
    Ok((request, pending))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AccountId, PeerId, Scope,
        contact_block::{Receipt, receipt},
    };
    use grammers_client::tl::{Deserializable, Identifiable, Serializable};
    use std::sync::Arc;
    fn current() -> Current {
        Current {
            scope: Scope {
                account: AccountId(1),
                generation: 1,
            },
            peer: PeerId(6),
            revision: 1,
        }
    }
    fn live(ticket: &std::sync::Weak<()>) -> Live<'_> {
        Live {
            current: current(),
            owner: 7,
            admitted: true,
            ordered: true,
            ticket,
        }
    }
    fn user(id: i64) -> t::User {
        let mut bytes = vec![0; 8];
        bytes.extend_from_slice(&id.to_le_bytes());
        t::User::from_bytes(&bytes).unwrap()
    }
    fn full(blocked: bool) -> t::users::UserFull {
        let mut bytes = vec![0; 8];
        bytes.extend_from_slice(&6i64.to_le_bytes());
        bytes.extend_from_slice(&t::PeerSettings::CONSTRUCTOR_ID.to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&t::PeerNotifySettings::CONSTRUCTOR_ID.to_le_bytes());
        bytes.extend_from_slice(&[0; 8]);
        let mut info = t::UserFull::from_bytes(&bytes).unwrap();
        info.blocked = blocked;
        t::users::UserFull {
            full_user: info.into(),
            chats: vec![],
            users: vec![user(6).into()],
        }
    }
    fn input(id: i64) -> e::InputPeer {
        t::InputPeerUser {
            user_id: id,
            access_hash: 3,
        }
        .into()
    }
    fn obs(live: Live<'_>, blocked: bool) -> Observation {
        observe(live.current, live, &full(blocked).into()).unwrap()
    }
    #[test]
    fn exact_typed_block_and_unblock_no_stories_or_history() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let live = live(&weak);
        for (blocked, desired) in [(false, Standing::Blocked), (true, Standing::Open)] {
            let first = obs(live, blocked);
            assert_eq!(first.standing(), desired.opposite());
            let consent = first.confirm(live, desired).unwrap();
            let (request, pending) =
                take_request(consent, live, obs(live, blocked), input(6)).unwrap();
            assert_eq!(
                pending
                    .finish(live, Some(true), &obs(live, !blocked))
                    .unwrap(),
                desired
            );
            let (flags, exact) = match request {
                Request::Block(r) => {
                    assert_eq!(desired, Standing::Blocked);
                    assert!(!r.my_stories_from);
                    (r.to_bytes(), r.id)
                }
                Request::Unblock(r) => {
                    assert_eq!(desired, Standing::Open);
                    assert!(!r.my_stories_from);
                    (r.to_bytes(), r.id)
                }
            };
            assert_eq!(u32::from_le_bytes(flags[4..8].try_into().unwrap()), 0);
            assert!(matches!(exact,e::InputPeer::User(u) if u.user_id==6 && u.access_hash==3));
        }
    }
    #[test]
    fn unknown_and_duplicate_full_identity_fail_closed() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let live = live(&weak);
        let mut duplicate = full(false);
        duplicate.users.push(t::UserEmpty { id: 6 }.into());
        assert!(matches!(
            observe(current(), live, &duplicate.into()),
            Err(Error::Changed)
        ));
        let mut missing = full(false);
        missing.users = vec![user(8).into()];
        assert!(matches!(
            observe(current(), live, &missing.into()),
            Err(Error::Changed)
        ));
        let mut min = full(false);
        let mut u = user(6);
        u.min = true;
        min.users = vec![u.into()];
        assert!(matches!(
            observe(current(), live, &min.into()),
            Err(Error::Changed)
        ));
        let mut mismatched = full(false);
        let e::UserFull::Full(ref mut details) = mismatched.full_user;
        details.id = 8;
        assert!(matches!(
            observe(current(), live, &mismatched.into()),
            Err(Error::Changed)
        ));
    }
    #[test]
    fn bot_self_deleted_excluded_but_safety_block_does_not_depend_on_content_rights() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let live = live(&weak);
        for mode in 0..3 {
            let mut denied = full(false);
            let mut u = user(6);
            match mode {
                0 => u.bot = true,
                1 => u.is_self = true,
                _ => u.deleted = true,
            }
            denied.users = vec![u.into()];
            assert!(matches!(
                observe(current(), live, &denied.into()),
                Err(Error::Denied)
            ));
        }
        let mut allowed = full(false);
        let e::UserFull::Full(ref mut details) = allowed.full_user;
        details.noforwards_peer_enabled = true;
        details.ttl_period = Some(30);
        details.contact_require_premium = true;
        assert_eq!(
            observe(current(), live, &allowed.into())
                .unwrap()
                .standing(),
            Standing::Open
        );
    }
    #[test]
    fn stale_confirmation_peer_account_owner_revision_or_lease_cannot_dispatch() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let live = live(&weak);
        let make = || obs(live, false).confirm(live, Standing::Blocked).unwrap();
        let other = Arc::new(());
        let second = Arc::downgrade(&other);
        assert!(matches!(
            take_request(
                make(),
                live,
                obs(
                    Live {
                        ticket: &second,
                        ..live
                    },
                    false
                ),
                input(6)
            ),
            Err(Error::Stale)
        ));
        assert!(matches!(
            take_request(make(), live, obs(live, false), input(8)),
            Err(Error::Invalid)
        ));
        for altered in [
            Live {
                current: Current {
                    revision: 2,
                    ..current()
                },
                ..live
            },
            Live {
                current: Current {
                    scope: Scope {
                        account: AccountId(2),
                        generation: 1,
                    },
                    ..current()
                },
                ..live
            },
            Live { owner: 8, ..live },
            Live {
                ordered: false,
                ..live
            },
            Live {
                admitted: false,
                ..live
            },
        ] {
            assert!(take_request(make(), altered, obs(live, false), input(6)).is_err());
        }
        let consent = make();
        let fresh = obs(live, false);
        drop(lease);
        assert!(matches!(
            take_request(consent, live, fresh, input(6)),
            Err(Error::Stale)
        ));
    }
    #[test]
    fn readback_requires_accepted_reply_matching_state_and_current_lease() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let live = live(&weak);
        let send = || {
            take_request(
                obs(live, false).confirm(live, Standing::Blocked).unwrap(),
                live,
                obs(live, false),
                input(6),
            )
            .unwrap()
            .1
        };
        assert!(matches!(
            send().finish(live, None, &obs(live, true)),
            Err(Error::Uncertain)
        ));
        assert!(matches!(
            send().finish(live, Some(false), &obs(live, true)),
            Err(Error::Uncertain)
        ));
        assert!(matches!(
            send().finish(live, Some(true), &obs(live, false)),
            Err(Error::Uncertain)
        ));
        let pending = send();
        let reply = obs(live, true);
        drop(lease);
        assert!(matches!(
            pending.finish(live, Some(true), &reply),
            Err(Error::Stale)
        ));
    }
    #[test]
    fn no_redundant_change_or_automatic_replay_after_unknown_receipt() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let live = live(&weak);
        assert!(matches!(
            obs(live, false).confirm(live, Standing::Open),
            Err(Error::Invalid)
        ));
        let consent = obs(live, false).confirm(live, Standing::Blocked).unwrap();
        assert!(matches!(
            take_request(consent, live, obs(live, true), input(6)),
            Err(Error::Changed)
        ));
        assert_eq!(receipt(Some(true)), Receipt::AcceptedNeedsReadback);
        for outcome in [None, Some(false)] {
            assert_eq!(receipt(outcome), Receipt::Unknown)
        }
        let mut update = t::UpdatePeerBlocked {
            blocked: false,
            blocked_my_stories_from: true,
            peer_id: t::PeerUser { user_id: 6 }.into(),
        };
        assert!(update_hint(current(), &update));
        update.peer_id = t::PeerUser { user_id: 8 }.into();
        assert!(!update_hint(current(), &update));
        update.peer_id = t::PeerChat { chat_id: 6 }.into();
        assert!(!update_hint(current(), &update));
    }
}
