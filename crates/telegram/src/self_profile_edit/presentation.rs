// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only projection for a visible self-profile form. The actor keeps the
//! original Observation to consume on Save; a caller cannot substitute UI text
//! for an authenticated observation or call a transport ACK a verified write.
use super::{Accepted, Current, Error, Live, Observation};
use std::sync::Weak;
use zeroize::Zeroizing;

pub struct Snapshot {
    current: Current,
    owner: i64,
    ticket: Weak<()>,
    serial: u64,
    fields: [Zeroizing<String>; 3],
}

impl Snapshot {
    pub(crate) fn from_observation(obs: &Observation, live: Live<'_>) -> Result<Self, Error> {
        obs.check(live)?;
        let (first, last, bio) = obs.values();
        Ok(Self {
            current: obs.current,
            owner: obs.owner,
            ticket: obs.ticket.clone(),
            serial: obs.serial,
            fields: [first, last, bio].map(|s| Zeroizing::new(s.to_owned())),
        })
    }

    pub fn matches(&self, current: Current, owner: i64, ticket: &Weak<()>) -> bool {
        self.current == current
            && self.owner == owner
            && self.ticket.ptr_eq(ticket)
            && ticket.strong_count() > 0
    }

    pub fn serial(&self) -> u64 {
        self.serial
    }
    pub fn fields(&self) -> [&str; 3] {
        self.fields.each_ref().map(|s| s.as_str())
    }
}

/// Only a typed update reply plus a newer authenticated full readback can make this.
pub struct Verified(Snapshot);
impl Verified {
    pub(crate) fn from_readback(
        accepted: Accepted,
        live: Live<'_>,
        fresh: Observation,
    ) -> Result<Self, Error> {
        let fresh = accepted.finish(live, fresh)?;
        Snapshot::from_observation(&fresh, live).map(Self)
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AccountId, Scope,
        self_profile_edit::{Edit, Values},
    };
    use std::sync::Arc;

    fn target() -> Current {
        Current {
            scope: Scope {
                account: AccountId(2),
                generation: 3,
            },
            revision: 4,
        }
    }
    fn obs(live: Live<'_>, serial: u64, bio: &str) -> Observation {
        Observation {
            current: live.current,
            owner: live.owner,
            ticket: live.ticket.clone(),
            serial,
            values: Values {
                first: Zeroizing::new("Имя".into()),
                last: Zeroizing::new(String::new()),
                about: Zeroizing::new(bio.into()),
            },
        }
    }
    #[test]
    fn read_projection_bound_to_exact_snapshot_scope_owner_and_lease() {
        let arc = Arc::new(());
        let weak = Arc::downgrade(&arc);
        let other = Arc::new(());
        let other = Arc::downgrade(&other);
        let live = Live {
            current: target(),
            owner: 11,
            admitted: true,
            ordered: true,
            ticket: &weak,
        };
        let source = obs(live, 4, "Тест");
        let s = Snapshot::from_observation(&source, live).unwrap();
        assert_eq!(s.fields(), ["Имя", "", "Тест"]);
        assert_eq!(s.serial(), 4);
        assert!(s.matches(target(), 11, &weak));
        assert!(!s.matches(target(), 11, &other));
        assert!(!s.matches(target(), 12, &weak));
        assert!(!s.matches(
            Current {
                revision: 5,
                ..target()
            },
            11,
            &weak
        ));
        assert!(
            Snapshot::from_observation(
                &source,
                Live {
                    admitted: false,
                    ..live
                }
            )
            .is_err()
        );
        assert!(
            Snapshot::from_observation(
                &source,
                Live {
                    ordered: false,
                    ..live
                }
            )
            .is_err()
        );
        drop(arc);
        assert!(!s.matches(target(), 11, &weak));
    }

    #[test]
    fn saved_projection_requires_newer_matching_full_read_after_typed_reply() {
        let arc = Arc::new(());
        let weak = Arc::downgrade(&arc);
        let live = Live {
            current: target(),
            owner: 11,
            admitted: true,
            ordered: true,
            ticket: &weak,
        };
        // The wire tests separately cover production of Accepted from the TL User.
        let accepted = || {
            let edit = Edit::new(None, None, Some("Новое".into())).unwrap();
            let consent = obs(live, 4, "Старое").confirm(live, edit).unwrap();
            Accepted(consent.prepare(live, &obs(live, 5, "Старое")).unwrap())
        };
        assert!(Verified::from_readback(accepted(), live, obs(live, 5, "Новое")).is_err());
        assert!(Verified::from_readback(accepted(), live, obs(live, 6, "Старое")).is_err());
        let v = Verified::from_readback(accepted(), live, obs(live, 6, "Новое")).unwrap();
        assert_eq!(v.snapshot().fields(), ["Имя", "", "Новое"]);
        assert!(v.snapshot().matches(target(), 11, &weak));
    }
}
