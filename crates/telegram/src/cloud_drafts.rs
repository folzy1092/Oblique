// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit ordinary direct cloud-draft reconciliation. No storage, RPC,
//! autosave, automatic overwrite, text logging, or local send/prune side effect.
//! Telegram saveDraft has no compare-and-swap date/hash. A read immediately
//! before a write reduces (but cannot eliminate) a cross-device write race.
//! A newer local editor revision is never replaced by a remote observation.
use crate::{PeerId, Scope};
use std::sync::Weak;
use zeroize::Zeroizing;

pub(crate) mod wire;

const MAX_UTF16: usize = 4096;
const MAX_BYTES: usize = 4 * MAX_UTF16;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Key {
    pub scope: Scope,
    pub peer: PeerId,
    /// Expected verified Telegram owner, from the owning account session.
    /// Do not reconstruct a choice or receipt under a newer owner.
    pub owner: i64,
}
impl Key {
    pub fn valid(self) -> bool {
        (1..=100).contains(&self.scope.account.0)
            && self.scope.generation > 0
            && self.peer.0 > 0
            && self.owner > 0
            && self.owner != self.peer.0
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    Invalid,
    Unsupported,
    Stale,
    Changed,
    Denied,
}

/// Keep exact bytes, not a trimmed or normalized replacement. Never Debug/Serde.
#[derive(PartialEq, Eq)]
pub struct Body(Zeroizing<String>);
impl Body {
    pub fn new(text: String) -> Result<Self, Error> {
        let text = Zeroizing::new(text);
        if text.len() > MAX_BYTES
            || text.encode_utf16().count() > MAX_UTF16
            || text.chars().any(|c| {
                (c.is_control() && c != '\n' && c != '\t')
                    || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
        {
            return Err(Error::Invalid);
        }
        Ok(Self(text))
    }
    pub fn text(&self) -> &str {
        self.0.as_str()
    }
    pub fn empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Empty without a date is still only an observation, never a remote deletion
/// instruction. Date is an opaque proof field, NOT a total ordering clock.
#[derive(PartialEq, Eq)]
pub enum Remote {
    Empty(Option<i32>),
    Text { date: i32, body: Body },
}
impl Remote {
    pub fn text(&self) -> &str {
        match self {
            Self::Empty(_) => "",
            Self::Text { body, .. } => body.text(),
        }
    }
    fn valid(&self) -> bool {
        match self {
            Self::Empty(date) => date.is_none_or(|date| date > 0),
            Self::Text { date, body } => *date > 0 && !body.empty(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Current {
    pub key: Key,
    /// Increment on every edit including same bytes, erase, paste acceptance,
    /// paired-draft choice, cursor-independent restoration and submission.
    pub revision: u64,
    /// Only a durable, single, admitted ordinary editor; never transient
    /// paste/edit, a quote/reply/attachment, paired or in-flight draft.
    pub ordinary: bool,
}
impl Current {
    fn valid(self) -> bool {
        self.key.valid() && self.revision > 0 && self.ordinary
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Difference {
    Same,
    LocalOnly,
    CloudOnly,
    Conflict,
}
pub struct Inspection {
    bound: Current,
    local: Body,
    remote: Remote,
}
impl Inspection {
    pub fn new(current: Current, local: Body, remote: Remote) -> Result<Self, Error> {
        if !current.valid() || !remote.valid() {
            return Err(Error::Invalid);
        }
        Ok(Self {
            bound: current,
            local,
            remote,
        })
    }
    pub fn difference(&self) -> Difference {
        let a = self.local.text();
        let b = self.remote.text();
        if a == b {
            Difference::Same
        } else if b.is_empty() {
            Difference::LocalOnly
        } else if a.is_empty() {
            Difference::CloudOnly
        } else {
            Difference::Conflict
        }
    }
    pub fn texts(&self, current: Current, local: &Body) -> Result<(&str, &str), Error> {
        self.check(current, local)?;
        Ok((self.local.text(), self.remote.text()))
    }
    fn check(&self, current: Current, local: &Body) -> Result<(), Error> {
        if !current.valid() || current != self.bound || local != &self.local {
            return Err(Error::Stale);
        }
        Ok(())
    }
    /// Explicit confirmed user choice; no automatic upload even if one side
    /// is empty. A cloud clear is an intentional upload of an empty body.
    pub fn keep_local(self, current: Current, local: &Body) -> Result<Upload, Error> {
        self.check(current, local)?;
        if self.difference() == Difference::Same {
            return Err(Error::Invalid);
        }
        Ok(Upload {
            bound: self.bound,
            local: self.local,
            expected: self.remote,
        })
    }
    /// Explicit choice only. Caller performs the existing encrypted local
    /// save path and must not overwrite a newer editor after this check.
    pub fn use_cloud(
        self,
        current: Current,
        local: &Body,
        fresh: &Remote,
    ) -> Result<Remote, Error> {
        self.check(current, local)?;
        if fresh != &self.remote {
            return Err(Error::Changed);
        }
        if self.difference() == Difference::Same {
            return Err(Error::Invalid);
        }
        Ok(self.remote)
    }
}

/// Unique, non-Clone consent; consumed once, including failed proof. The
/// worker must acquire fresh peer rights and a fresh exact remote observation.
pub struct Upload {
    bound: Current,
    local: Body,
    expected: Remote,
}
impl Upload {
    pub fn current(&self) -> Current {
        self.bound
    }
    pub(crate) fn prepare(self, live: Live<'_>, fresh: &Remote) -> Result<Prepared, Error> {
        live.check(self.bound)?;
        if !fresh.valid() || fresh != &self.expected {
            return Err(Error::Changed);
        }
        Ok(Prepared {
            bound: self.bound,
            owner: live.owner,
            body: self.local,
        })
    }
}

/// Current worker facts, supplied by the owning ordered actor. Owner is the
/// actual authenticated user, never a UI-provided auth identifier.
#[derive(Clone, Copy)]
pub struct Live<'a> {
    pub current: Current,
    pub owner: i64,
    pub ordered: bool,
    pub rights: bool,
    pub ticket: &'a Weak<()>,
}
impl Live<'_> {
    pub(crate) fn check(self, expected: Current) -> Result<(), Error> {
        if !self.current.valid()
            || self.current != expected
            || self.owner != expected.key.owner
            || !self.ordered
            || self.ticket.strong_count() == 0
        {
            return Err(Error::Stale);
        }
        if !self.rights {
            return Err(Error::Denied);
        }
        Ok(())
    }
}

pub(crate) struct Prepared {
    bound: Current,
    owner: i64,
    body: Body,
}
impl Prepared {
    pub(crate) fn take(self, live: Live<'_>) -> Result<Body, Error> {
        live.check(self.bound)?;
        if live.owner != self.owner {
            return Err(Error::Stale);
        }
        Ok(self.body)
    }
}

/// True acknowledges the operation but not permanent cross-device state.
/// Failure/timeout after dispatch is uncertain; never automatically retry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    AcceptedNeedsReadback,
    Unconfirmed,
}
impl Outcome {
    pub fn from_ack(ack: Option<bool>) -> Self {
        match ack {
            Some(true) => Self::AcceptedNeedsReadback,
            _ => Self::Unconfirmed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AccountId;
    use std::sync::Arc;
    fn current() -> Current {
        Current {
            key: Key {
                scope: Scope {
                    account: AccountId(1),
                    generation: 1,
                },
                peer: PeerId(6),
                owner: 7,
            },
            revision: 1,
            ordinary: true,
        }
    }
    fn body(text: &str) -> Body {
        Body::new(text.into()).unwrap()
    }
    fn remote(date: i32, text: &str) -> Remote {
        Remote::Text {
            date,
            body: body(text),
        }
    }
    fn live<'a>(ticket: &'a Weak<()>) -> Live<'a> {
        Live {
            current: current(),
            owner: 7,
            ordered: true,
            rights: true,
            ticket,
        }
    }
    #[test]
    fn exact_bytes_and_bounded_unicode() {
        assert_eq!(body("  Я😀\n").text(), "  Я😀\n");
        assert!(Body::new("😀".repeat(2048)).is_ok());
        assert!(matches!(Body::new("😀".repeat(2049)), Err(Error::Invalid)));
        assert!(matches!(Body::new("bad\0".into()), Err(Error::Invalid)));
        assert!(matches!(
            Body::new("bad\u{202e}".into()),
            Err(Error::Invalid)
        ));
    }
    #[test]
    fn each_difference_requires_explicit_choice_no_date_lww() {
        for (local, cloud, expected) in [
            ("", "", Difference::Same),
            ("local", "", Difference::LocalOnly),
            ("", "cloud", Difference::CloudOnly),
            ("local", "cloud", Difference::Conflict),
        ] {
            let remote = if cloud.is_empty() {
                Remote::Empty(None)
            } else {
                remote(1, cloud)
            };
            let inspect = Inspection::new(current(), body(local), remote).unwrap();
            assert_eq!(inspect.difference(), expected);
            assert_eq!(inspect.texts(current(), &body(local)), Ok((local, cloud)));
        }
        let inspect =
            Inspection::new(current(), body("newer local"), remote(i32::MAX, "cloud")).unwrap();
        assert_eq!(
            inspect
                .use_cloud(current(), &body("newer local"), &remote(i32::MAX, "cloud"))
                .unwrap()
                .text(),
            "cloud"
        );
    }
    #[test]
    fn same_bytes_new_revision_and_transient_cannot_apply() {
        let inspect = Inspection::new(current(), body("local"), remote(2, "cloud")).unwrap();
        assert!(matches!(
            inspect.use_cloud(
                Current {
                    revision: 2,
                    ..current()
                },
                &body("local"),
                &remote(2, "cloud")
            ),
            Err(Error::Stale)
        ));
        let inspect = Inspection::new(current(), body("local"), remote(2, "cloud")).unwrap();
        assert!(matches!(
            inspect.keep_local(
                Current {
                    ordinary: false,
                    ..current()
                },
                &body("local")
            ),
            Err(Error::Stale)
        ));
    }
    #[test]
    fn new_cloud_date_or_text_invalidates_one_shot_upload() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        for fresh in [remote(2, "same"), remote(1, "other"), Remote::Empty(None)] {
            let choice = Inspection::new(current(), body("local"), remote(1, "same"))
                .unwrap()
                .keep_local(current(), &body("local"))
                .unwrap();
            assert!(matches!(
                choice.prepare(live(&weak), &fresh),
                Err(Error::Changed)
            ));
        }
    }
    #[test]
    fn exact_scope_and_live_lease_required_through_dispatch() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let upload = || {
            Inspection::new(current(), body(""), remote(9, "cloud"))
                .unwrap()
                .keep_local(current(), &body(""))
                .unwrap()
        };
        assert!(matches!(
            upload().prepare(
                Live {
                    owner: 6,
                    ..live(&weak)
                },
                &remote(9, "cloud")
            ),
            Err(Error::Stale)
        ));
        assert!(matches!(
            upload().prepare(
                Live {
                    ordered: false,
                    ..live(&weak)
                },
                &remote(9, "cloud")
            ),
            Err(Error::Stale)
        ));
        assert!(matches!(
            upload().prepare(
                Live {
                    rights: false,
                    ..live(&weak)
                },
                &remote(9, "cloud")
            ),
            Err(Error::Denied)
        ));
        assert_eq!(upload().current(), current());
        let prepared = upload().prepare(live(&weak), &remote(9, "cloud")).unwrap();
        drop(lease);
        assert!(matches!(prepared.take(live(&weak)), Err(Error::Stale)));
    }
    #[test]
    fn owner_is_part_of_each_inspection_and_upload_witness() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let previous = current();
        let other = Current {
            key: Key {
                owner: 17,
                ..previous.key
            },
            ..previous
        };
        let local = body("private local");
        let observed = || remote(3, "same cloud");
        let inspection = || Inspection::new(previous, body(local.text()), observed()).unwrap();
        assert!(matches!(
            inspection().texts(other, &local),
            Err(Error::Stale)
        ));
        assert!(matches!(
            inspection().use_cloud(other, &local, &observed()),
            Err(Error::Stale)
        ));
        assert!(matches!(
            inspection().keep_local(other, &local),
            Err(Error::Stale)
        ));
        let choice = || inspection().keep_local(previous, &local).unwrap();
        assert!(matches!(
            choice().prepare(
                Live {
                    owner: 17,
                    ..live(&weak)
                },
                &observed()
            ),
            Err(Error::Stale)
        ));
        assert!(matches!(
            choice().prepare(
                Live {
                    current: other,
                    owner: 17,
                    ..live(&weak)
                },
                &observed()
            ),
            Err(Error::Stale)
        ));
        let prepared = choice().prepare(live(&weak), &observed()).unwrap();
        assert!(matches!(
            prepared.take(Live {
                owner: 17,
                ..live(&weak)
            }),
            Err(Error::Stale)
        ));
        for owner in [0, -17, previous.key.peer.0] {
            let invalid = Current {
                key: Key {
                    owner,
                    ..previous.key
                },
                ..previous
            };
            assert!(matches!(
                Inspection::new(invalid, body(local.text()), observed()),
                Err(Error::Invalid)
            ));
        }
    }

    #[test]
    fn explicit_remote_clear_and_uncertain_ack_are_distinct() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let upload = Inspection::new(current(), body(""), remote(3, "cloud"))
            .unwrap()
            .keep_local(current(), &body(""))
            .unwrap();
        let prepared = upload.prepare(live(&weak), &remote(3, "cloud")).unwrap();
        assert!(prepared.take(live(&weak)).unwrap().empty());
        assert_eq!(
            Outcome::from_ack(Some(true)),
            Outcome::AcceptedNeedsReadback
        );
        assert_eq!(Outcome::from_ack(Some(false)), Outcome::Unconfirmed);
        assert_eq!(Outcome::from_ack(None), Outcome::Unconfirmed);
    }
}
