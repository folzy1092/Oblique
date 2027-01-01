// SPDX-License-Identifier: GPL-3.0-or-later
//! Pinned Layer 233 mapping; no network dispatch. The actor owns the exact
//! authenticated read ordering, queue/recovery checks and the one request.
//! Read stamps must represent new completed reads, not reused cached replies.
//! No logging of these TL requests, and no retry of ambiguous mutations.
use super::{Accepted, Consent, Current, Error, Live, Observation, Pending, Values, visible};
use grammers_client::tl::{enums as e, functions as f, types as t};
use zeroize::Zeroizing;

fn own(owner: i64, row: &e::User) -> Option<&t::User> {
    match row {
        e::User::User(user)
            if user.id == owner && user.is_self && !user.min && !user.bot && !user.deleted =>
        {
            Some(user)
        }
        _ => None,
    }
}

/// Never construct a read for another user or rely on contact access hashes.
pub(crate) fn read_request(
    expected: Current,
    live: Live<'_>,
) -> Result<f::users::GetFullUser, Error> {
    live.check(expected)?;
    Ok(f::users::GetFullUser {
        id: e::InputUser::UserSelf,
    })
}

pub(crate) fn observe(
    expected: Current,
    live: Live<'_>,
    serial: u64,
    full: &e::users::UserFull,
) -> Result<Observation, Error> {
    live.check(expected)?;
    if serial == 0 {
        return Err(Error::Stale);
    }
    let e::users::UserFull::Full(full) = full;
    let e::UserFull::Full(info) = &full.full_user;
    if info.id != live.owner || full.users.len() > 512 || full.chats.len() > 512 {
        return Err(Error::Unsupported);
    }
    let mut matched = full.users.iter().filter(|row| row.id() == live.owner);
    let Some(user) = matched.next().and_then(|row| own(live.owner, row)) else {
        return Err(Error::Denied);
    };
    if matched.next().is_some() || info.bot_info.is_some() {
        return Err(Error::Unsupported);
    }
    let first = user.first_name.as_deref().ok_or(Error::Unsupported)?;
    let last = user.last_name.as_deref().unwrap_or_default();
    let about = info.about.as_deref().unwrap_or_default();
    // Reject malformed or undisplayable values, not truncate before comparison.
    if first.trim().is_empty() || ![first, last, about].into_iter().all(visible) {
        return Err(Error::Unsupported);
    }
    live.check(expected)?;
    Ok(Observation {
        current: expected,
        owner: live.owner,
        ticket: live.ticket.clone(),
        serial,
        values: Values {
            first: Zeroizing::new(first.to_owned()),
            last: Zeroizing::new(last.to_owned()),
            about: Zeroizing::new(about.to_owned()),
        },
    })
}

pub(crate) struct Request(f::account::UpdateProfile);
impl Request {
    pub(crate) fn into_tl(self) -> f::account::UpdateProfile {
        self.0
    }
}

/// Consume just before dispatch. The call has optional fields by design, so
/// other profile fields are never written back from a snapshot. A concurrent
/// change after this read can still race; the server provides no remote CAS.
pub(crate) fn take_request(
    consent: Consent,
    live: Live<'_>,
    fresh: Observation,
) -> Result<(Request, Pending), Error> {
    let pending = consent.prepare(live, &fresh)?;
    let part = |value: &Option<Zeroizing<String>>| value.as_ref().map(|s| s.as_str().to_owned());
    let request = Request(f::account::UpdateProfile {
        first_name: part(&pending.edit.first),
        last_name: part(&pending.edit.last),
        about: part(&pending.edit.about),
    });
    Ok((request, pending))
}

/// Telegram returns User, not Bool, and its User does not contain the bio.
/// Check own identity and any edited name against that receipt. The next
/// step requires a distinct fresh full record proving every edited field.
pub(crate) fn accept(
    pending: Pending,
    live: Live<'_>,
    reply: Option<&e::User>,
) -> Result<Accepted, Error> {
    pending.before.check(live)?;
    let user = reply
        .and_then(|row| own(live.owner, row))
        .ok_or(Error::Uncertain)?;
    let first = user.first_name.as_deref().ok_or(Error::Uncertain)?;
    let last = user.last_name.as_deref().unwrap_or_default();
    if !pending.edit.matches_names(first, last) {
        return Err(Error::Uncertain);
    }
    Ok(Accepted(pending))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccountId, Scope, self_profile_edit::Edit};
    use grammers_client::tl::{Deserializable, Identifiable, Serializable};
    use std::sync::Arc;

    fn current() -> Current {
        Current {
            scope: Scope {
                account: AccountId(1),
                generation: 1,
            },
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
    fn user(id: i64, first: &str, last: &str) -> t::User {
        let mut bytes = vec![0; 8];
        bytes.extend_from_slice(&id.to_le_bytes());
        let mut u = t::User::from_bytes(&bytes).unwrap();
        u.is_self = true;
        u.first_name = Some(first.into());
        u.last_name = Some(last.into());
        u
    }
    fn full(first: &str, last: &str, about: Option<&str>) -> t::users::UserFull {
        let mut bytes = vec![0; 8];
        bytes.extend_from_slice(&7i64.to_le_bytes());
        bytes.extend_from_slice(&t::PeerSettings::CONSTRUCTOR_ID.to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&t::PeerNotifySettings::CONSTRUCTOR_ID.to_le_bytes());
        bytes.extend_from_slice(&[0; 8]);
        let mut info = t::UserFull::from_bytes(&bytes).unwrap();
        info.about = about.map(str::to_owned);
        t::users::UserFull {
            full_user: info.into(),
            chats: vec![],
            users: vec![user(7, first, last).into()],
        }
    }
    fn obs(
        live: Live<'_>,
        serial: u64,
        first: &str,
        last: &str,
        about: Option<&str>,
    ) -> Observation {
        observe(live.current, live, serial, &full(first, last, about).into()).unwrap()
    }
    fn edit(first: Option<&str>, last: Option<&str>, about: Option<&str>) -> Edit {
        Edit::new(
            first.map(str::to_owned),
            last.map(str::to_owned),
            about.map(str::to_owned),
        )
        .unwrap()
    }
    fn pending(live: Live<'_>) -> Pending {
        let initial = obs(live, 1, "Alice", "Smith", Some("Old"));
        let consent = initial
            .confirm(live, edit(None, None, Some("New")))
            .unwrap();
        take_request(consent, live, obs(live, 2, "Alice", "Smith", Some("Old")))
            .unwrap()
            .1
    }

    #[test]
    fn read_targets_only_self_and_full_identity_is_exact() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let live = live(&weak);
        assert!(matches!(
            read_request(current(), live).unwrap().id,
            e::InputUser::UserSelf
        ));
        let base = full("Alice", "Smith", None);
        let mut duplicate = base.clone();
        duplicate.users.push(t::UserEmpty { id: 7 }.into());
        let mut wrong = base.clone();
        let e::UserFull::Full(ref mut details) = wrong.full_user;
        details.id = 8;
        let mut unrelated = base.clone();
        unrelated.users = vec![user(8, "Bob", "").into()];
        let mut absent = base.clone();
        let mut no_first = user(7, "Alice", "Smith");
        no_first.first_name = None;
        absent.users = vec![no_first.into()];
        for bad in [duplicate, wrong, unrelated, absent] {
            assert!(observe(current(), live, 1, &bad.into()).is_err());
        }
        for kind in 0..4 {
            let mut denied = base.clone();
            let mut u = user(7, "Alice", "Smith");
            match kind {
                0 => u.is_self = false,
                1 => u.min = true,
                2 => u.bot = true,
                _ => u.deleted = true,
            }
            denied.users = vec![u.into()];
            assert!(observe(current(), live, 1, &denied.into()).is_err());
        }
        assert_eq!(
            obs(live, 1, "Alice", "Smith", None).values(),
            ("Alice", "Smith", "")
        );
    }

    #[test]
    fn exact_optional_fields_never_resend_unchanged_data_and_empty_clears() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let live = live(&weak);
        // Existing premium-length bio is retained exactly, never re-sent.
        let long = "x".repeat(140);
        let c = obs(live, 1, "Alice", "Smith", Some(&long))
            .confirm(live, edit(Some("Anne"), None, None))
            .unwrap();
        let (r, p) = take_request(c, live, obs(live, 2, "Alice", "Smith", Some(&long))).unwrap();
        let tl = r.into_tl();
        assert_eq!(
            u32::from_le_bytes(tl.to_bytes()[4..8].try_into().unwrap()),
            1
        );
        assert_eq!(tl.first_name.as_deref(), Some("Anne"));
        assert!(tl.last_name.is_none() && tl.about.is_none());
        let a = accept(p, live, Some(&user(7, "Anne", "Smith").into())).unwrap();
        let end = a
            .finish(live, obs(live, 3, "Anne", "Smith", Some(&long)))
            .unwrap();
        assert_eq!(end.values(), ("Anne", "Smith", long.as_str()));
        let c = end.confirm(live, edit(None, Some(""), Some(""))).unwrap();
        let (r, p) = take_request(c, live, obs(live, 4, "Anne", "Smith", Some(&long))).unwrap();
        let tl = r.into_tl();
        assert_eq!(
            u32::from_le_bytes(tl.to_bytes()[4..8].try_into().unwrap()),
            6
        );
        assert!(tl.first_name.is_none());
        assert_eq!(tl.last_name.as_deref(), Some(""));
        assert_eq!(tl.about.as_deref(), Some(""));
        let a = accept(p, live, Some(&user(7, "Anne", "").into())).unwrap();
        assert_eq!(
            a.finish(live, obs(live, 5, "Anne", "", None))
                .unwrap()
                .values(),
            ("Anne", "", "")
        );
    }

    #[test]
    fn malformed_or_unsupported_text_is_rejected_without_silent_trim() {
        for first in ["", " ", " padded", "name\nline", "a\u{202e}b", "a\u{2028}b"] {
            assert!(Edit::new(Some(first.into()), None, None).is_err());
        }
        assert!(Edit::new(None, None, None).is_err());
        assert!(Edit::new(Some("x".repeat(65)), None, None).is_err());
        assert!(Edit::new(None, None, Some("😀".repeat(36))).is_err());
        assert!(Edit::new(None, None, Some("😀".repeat(35))).is_ok());
        assert!(Edit::new(Some("Алиса 👩‍💻".into()), None, None).is_ok());
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let live = live(&weak);
        assert!(
            observe(
                current(),
                live,
                1,
                &full("Alice", "", Some("x\u{202e}")).into()
            )
            .is_err()
        );
        let init = obs(live, 1, "Alice", "", None);
        assert!(matches!(
            init.confirm(live, edit(Some("Alice"), None, None)),
            Err(Error::Invalid)
        ));
    }

    #[test]
    fn fresh_record_must_be_newer_and_unchanged_before_one_request() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let live = live(&weak);
        let make = || {
            obs(live, 2, "Alice", "Smith", None)
                .confirm(live, edit(Some("Anne"), None, None))
                .unwrap()
        };
        assert!(matches!(
            take_request(make(), live, obs(live, 2, "Alice", "Smith", None)),
            Err(Error::Stale)
        ));
        assert!(matches!(
            take_request(make(), live, obs(live, 1, "Alice", "Smith", None)),
            Err(Error::Stale)
        ));
        assert!(matches!(
            take_request(make(), live, obs(live, 3, "Alice", "Jones", None)),
            Err(Error::Changed)
        ));
        assert!(matches!(
            take_request(make(), live, obs(live, 3, "Anne", "Smith", None)),
            Err(Error::Changed)
        ));
        assert!(matches!(
            observe(current(), live, 0, &full("Alice", "", None).into()),
            Err(Error::Stale)
        ));
    }

    #[test]
    fn lease_account_generation_owner_and_order_fence_every_step() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let live = live(&weak);
        let second = Arc::new(());
        let second_weak = Arc::downgrade(&second);
        let make = || {
            obs(live, 1, "Alice", "", None)
                .confirm(live, edit(Some("Anne"), None, None))
                .unwrap()
        };
        for changed in [
            Live {
                ticket: &second_weak,
                ..live
            },
            Live { owner: 8, ..live },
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
            Live {
                current: Current {
                    scope: Scope {
                        account: AccountId(1),
                        generation: 2,
                    },
                    ..current()
                },
                ..live
            },
            Live {
                ordered: false,
                ..live
            },
            Live {
                admitted: false,
                ..live
            },
        ] {
            assert!(take_request(make(), changed, obs(live, 2, "Alice", "", None)).is_err());
        }
        let p = pending(live);
        let a = accept(p, live, Some(&user(7, "Alice", "Smith").into())).unwrap();
        let fresh = obs(live, 3, "Alice", "Smith", Some("New"));
        drop(lease);
        assert!(matches!(a.finish(live, fresh), Err(Error::Stale)));
    }

    #[test]
    fn missing_wrong_or_min_receipt_and_old_readback_are_never_success() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let live = live(&weak);
        assert!(matches!(
            accept(pending(live), live, None),
            Err(Error::Uncertain)
        ));
        assert!(matches!(
            accept(pending(live), live, Some(&user(8, "Alice", "Smith").into())),
            Err(Error::Uncertain)
        ));
        let mut min = user(7, "Alice", "Smith");
        min.min = true;
        assert!(matches!(
            accept(pending(live), live, Some(&min.into())),
            Err(Error::Uncertain)
        ));
        let accepted =
            || accept(pending(live), live, Some(&user(7, "Alice", "Smith").into())).unwrap();
        assert!(matches!(
            accepted().finish(live, obs(live, 2, "Alice", "Smith", Some("New"))),
            Err(Error::Stale)
        ));
        assert!(matches!(
            accepted().finish(live, obs(live, 3, "Alice", "Smith", Some("Old"))),
            Err(Error::Uncertain)
        ));
        assert_eq!(
            accepted()
                .finish(live, obs(live, 3, "Alice", "Smith", Some("New")))
                .unwrap()
                .values(),
            ("Alice", "Smith", "New")
        );

        let c = obs(live, 1, "Alice", "", None)
            .confirm(live, edit(Some("Anne"), None, None))
            .unwrap();
        let (_, p) = take_request(c, live, obs(live, 2, "Alice", "", None)).unwrap();
        assert!(matches!(
            accept(p, live, Some(&user(7, "Alice", "").into())),
            Err(Error::Uncertain)
        ));
    }
}
