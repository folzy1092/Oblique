// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-CONTACT-BLOCK-01: an explicit one-person account block/unblock.
//! The caller owns authenticated ordered reads, cancellation and dispatch.
//! No contact deletion, spam reporting, history modification, storage or RPC.
//! Never infer blocking from a missing peer, an error, or a stale chat row.
use crate::{PeerId, Scope};
use std::sync::Weak;

pub(crate) mod wire;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Current {
    pub scope: Scope,
    pub peer: PeerId,
    /// Revision of the explicit visible block confirmation, not a row number.
    pub revision: u64,
}
impl Current {
    fn valid(self) -> bool {
        (1..=100).contains(&self.scope.account.0)
            && self.scope.generation > 0
            && self.peer.0 > 0
            && self.revision > 0
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    Invalid,
    Stale,
    Changed,
    Denied,
    Uncertain,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Standing {
    Open,
    Blocked,
}
impl Standing {
    fn opposite(self) -> Self {
        match self {
            Self::Open => Self::Blocked,
            Self::Blocked => Self::Open,
        }
    }
}
#[derive(Clone, Copy)]
pub struct Live<'a> {
    pub current: Current,
    /// Actual authenticated account owner; never accept an owner supplied by UI.
    pub owner: i64,
    pub admitted: bool,
    /// False while queued updates, recovery or a session change are unresolved.
    pub ordered: bool,
    pub ticket: &'a Weak<()>,
}
impl Live<'_> {
    fn check(self, expected: Current) -> Result<(), Error> {
        if !self.current.valid()
            || self.current != expected
            || self.owner <= 0
            || self.owner == expected.peer.0
            || !self.ordered
            || self.ticket.strong_count() == 0
        {
            return Err(Error::Stale);
        }
        if !self.admitted {
            return Err(Error::Denied);
        }
        Ok(())
    }
}

/// Fresh server evidence for one recipient. No profile fields or access
/// hashes are kept here. Re-observe before a mutation and after its receipt.
pub(crate) struct Observation {
    current: Current,
    owner: i64,
    standing: Standing,
    ticket: Weak<()>,
}
impl Observation {
    pub(crate) fn standing(&self) -> Standing {
        self.standing
    }
    fn check(&self, live: Live<'_>) -> Result<(), Error> {
        live.check(self.current)?;
        if live.owner != self.owner || !self.ticket.ptr_eq(live.ticket) {
            return Err(Error::Stale);
        }
        Ok(())
    }
    /// Explicit confirmed state transition. Never issue an idempotent write
    /// merely because a different device has already made the change.
    pub(crate) fn confirm(self, live: Live<'_>, desired: Standing) -> Result<Consent, Error> {
        self.check(live)?;
        if desired != self.standing.opposite() {
            return Err(Error::Invalid);
        }
        Ok(Consent {
            observed: self,
            desired,
        })
    }
}

/// Unique, non-Clone consent; consumed even if preparation is rejected.
pub(crate) struct Consent {
    observed: Observation,
    desired: Standing,
}
impl Consent {
    fn prepare(self, live: Live<'_>, fresh: &Observation) -> Result<Pending, Error> {
        self.observed.check(live)?;
        fresh.check(live)?;
        if self.observed.standing != fresh.standing {
            return Err(Error::Changed);
        }
        Ok(Pending {
            observed: self.observed,
            desired: self.desired,
        })
    }
}

/// A sent request has no local state-changing effect. Only an accepted
/// reply plus an exact fresh ordered readback can settle the current view.
/// A matching update hint alone cannot be used as proof. Dropping this
/// witness cancels local publication, never claims server undo.
pub(crate) struct Pending {
    observed: Observation,
    desired: Standing,
}
impl Pending {
    pub(crate) fn finish(
        self,
        live: Live<'_>,
        server: Option<bool>,
        fresh: &Observation,
    ) -> Result<Standing, Error> {
        self.observed.check(live)?;
        fresh.check(live)?;
        if receipt(server) != Receipt::AcceptedNeedsReadback || fresh.standing != self.desired {
            return Err(Error::Uncertain);
        }
        Ok(self.desired)
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Receipt {
    /// Bool true says accepted; inspect the exact current user before updating UI.
    AcceptedNeedsReadback,
    /// False, malformed, missing or uncertain response: never auto-retry.
    Unknown,
}
pub(crate) fn receipt(server: Option<bool>) -> Receipt {
    if server == Some(true) {
        Receipt::AcceptedNeedsReadback
    } else {
        Receipt::Unknown
    }
}
