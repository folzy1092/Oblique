// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded opaque signaling relay during the one-shot call negotiation.
//!
//! The authenticated worker binds both ingress routes to its real call lease.
//! It assigns each source a consecutive local serial *before* scheduling a
//! callback. This is not a Telegram packet sequence or proof of authenticity.
//! The caller derives observations from the worker/API, never from a UI card.
//!
//! Limits here are conservative lab budgets, not a negotiated engine limit.
//! No sockets, backend, key establishment, call acceptance or Connected event.
//! The lifecycle ends with this negotiation; it is not an active-call relay.
//! Dispatch callbacks are synchronous and must not reopen this queue. Any
//! downstream asynchronous work needs its own fresh lease/lifetime checks.

use crate::call_control::{Binding, Control, NegotiationLease, Scope};
use std::{
    collections::VecDeque,
    sync::{Arc, Weak},
};
use zeroize::Zeroizing;

pub(crate) const MAX_FRAME: usize = 16 * 1024;
pub(crate) const MAX_BYTES: usize = 256 * 1024;
pub(crate) const MAX_FRAMES: usize = 64;

#[derive(Clone, Copy)]
enum Side {
    Peer,
    Engine,
}
impl Side {
    fn index(self) -> usize {
        match self {
            Self::Peer => 0,
            Self::Engine => 1,
        }
    }

    fn other(self) -> usize {
        1 - self.index()
    }
}

/// Opaque capability pinned to a single queue and source role. A scheduled
/// callback can clone its route, but cannot create another queue or source.
#[derive(Clone)]
pub(crate) struct Route {
    owner: Weak<()>,
    source: Side,
}

pub(crate) struct Routes {
    pub(crate) peer: Route,
    pub(crate) engine: Route,
}

impl Routes {
    /// A typed adapter may only take the original role pair from one live
    /// queue. Reject mixed or exchanged routes before it is constructed.
    pub(crate) fn validated(self) -> Result<Self, Error> {
        if !matches!(self.peer.source, Side::Peer)
            || !matches!(self.engine.source, Side::Engine)
            || !Weak::ptr_eq(&self.peer.owner, &self.engine.owner)
        {
            return Err(Error::Foreign);
        }
        if self.peer.owner.strong_count() == 0 {
            return Err(Error::Closed);
        }
        Ok(self)
    }
}

/// Trusted adapter observation, freshly bound to authenticated participants.
/// Serial numbers are independent per route; a duplicate callback cannot
/// replay a previously admitted message. Equal bytes at a new serial ARE a
/// distinct message; the underlying protocol may legitimately retransmit.
#[derive(Clone, Copy)]
pub(crate) struct Observation {
    pub(crate) scope: Scope,
    pub(crate) binding: Binding,
    pub(crate) now_ms: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Error {
    Foreign,
    Stale,
    Closed,
    Repeated,
    Gap,
    InvalidFrameSize,
    Budget,
    Memory,
    DispatchFailed,
}

struct Frame {
    serial: u64,
    bytes: Zeroizing<Vec<u8>>,
}

struct Lane {
    next: u64,
    frames: VecDeque<Frame>,
}
impl Default for Lane {
    fn default() -> Self {
        Self {
            next: 1,
            frames: VecDeque::new(),
        }
    }
}

/// Only the worker owns the queue. No raw bytes or labels are Debug/Clone.
/// Each direction is FIFO. Overflow, a gap, revocation or a dispatch failure
/// ends this queue and erases both directions; no retry or resumption follows.
pub(crate) struct Signalling {
    token: Option<Arc<()>>,
    lease: NegotiationLease,
    scope: Scope,
    binding: Binding,
    lanes: [Lane; 2],
    bytes: usize,
    count: usize,
}

impl Signalling {
    pub(crate) fn new(
        control: &mut Control,
        seen: Observation,
        lease: NegotiationLease,
    ) -> Result<(Self, Routes), Error> {
        if lease.binding() != seen.binding {
            return Err(Error::Foreign);
        }
        control
            .live_negotiation(seen.scope, &lease, seen.now_ms)
            .map_err(|_| Error::Stale)?;
        let token = Arc::new(());
        let route = |source| Route {
            owner: Arc::downgrade(&token),
            source,
        };
        let routes = Routes {
            peer: route(Side::Peer),
            engine: route(Side::Engine),
        }
        .validated()?;
        Ok((
            Self {
                token: Some(token),
                lease,
                scope: seen.scope,
                binding: seen.binding,
                lanes: Default::default(),
                bytes: 0,
                count: 0,
            },
            routes,
        ))
    }

    /// The caller can stop the local queue without a server RPC. No queued
    /// bytes or old route can outlive cancellation through this API.
    pub(crate) fn cancel(&mut self) {
        self.token = None;
        for lane in &mut self.lanes {
            lane.frames.clear();
        }
        self.bytes = 0;
        self.count = 0;
    }

    fn fail<T>(&mut self, error: Error) -> Result<T, Error> {
        self.cancel();
        Err(error)
    }

    fn ensure(
        &mut self,
        control: &mut Control,
        seen: Observation,
        route: &Route,
    ) -> Result<(), Error> {
        let token = self.token.as_ref().ok_or(Error::Closed)?;
        if !Weak::ptr_eq(&route.owner, &Arc::downgrade(token)) {
            return Err(Error::Foreign);
        }
        // Check the *stored* scope against the actual worker. If its
        // generation just changed, a callback carrying that new scope must
        // still drain the old queue instead of leaving bytes pending.
        if control
            .live_negotiation(self.scope, &self.lease, seen.now_ms)
            .is_err()
        {
            return self.fail(Error::Stale);
        }
        if self.scope != seen.scope || self.binding != seen.binding {
            return Err(Error::Foreign);
        }
        Ok(())
    }

    /// Schedule one opaque frame from an authenticated source or an owned
    /// backend callback. No bytes are retained on rejection. A frame's
    /// original data remains the outer adapter's responsibility until copied.
    pub(crate) fn enqueue(
        &mut self,
        control: &mut Control,
        seen: Observation,
        route: &Route,
        serial: u64,
        bytes: &[u8],
    ) -> Result<(), Error> {
        self.ensure(control, seen, route)?;
        let index = route.source.index();
        let wanted = self.lanes[index].next;
        if serial < wanted {
            // Callback replay; never enqueue the same event twice.
            return Err(Error::Repeated);
        }
        if serial != wanted || serial == u64::MAX {
            return self.fail(Error::Gap);
        }
        if bytes.is_empty() || bytes.len() > MAX_FRAME {
            return self.fail(Error::InvalidFrameSize);
        }
        if self.count >= MAX_FRAMES || bytes.len() > MAX_BYTES - self.bytes {
            return self.fail(Error::Budget);
        }
        let mut owned = Zeroizing::new(Vec::new());
        if owned.try_reserve_exact(bytes.len()).is_err()
            || self.lanes[index].frames.try_reserve(1).is_err()
        {
            return self.fail(Error::Memory);
        }
        owned.extend_from_slice(bytes);
        let lane = &mut self.lanes[index];
        lane.frames.push_back(Frame {
            serial,
            bytes: owned,
        });
        lane.next = serial + 1;
        self.bytes += bytes.len();
        self.count += 1;
        Ok(())
    }

    /// Deliver only the *other* source's next frame while the exact live
    /// lease still holds. The callback receives borrowed bytes; they are
    /// erased on drop even when dispatch fails. A successful return records
    /// only synchronous local dispatch, not server delivery or media proof.
    pub(crate) fn with_next(
        &mut self,
        control: &mut Control,
        seen: Observation,
        destination: &Route,
        dispatch: impl FnOnce(u64, &[u8]) -> Result<(), ()>,
    ) -> Result<Option<u64>, Error> {
        self.ensure(control, seen, destination)?;
        let Some(frame) = self.lanes[destination.source.other()].frames.pop_front() else {
            return Ok(None);
        };
        self.bytes -= frame.bytes.len();
        self.count -= 1;
        let mut guard = DispatchGuard {
            queue: self,
            delivered: false,
        };
        dispatch(frame.serial, &frame.bytes).map_err(|_| Error::DispatchFailed)?;
        guard.delivered = true;
        Ok(Some(frame.serial))
    }
}

/// A caller catching a panic in the callback must not continue with pending
/// bytes. This also handles a reported dispatch error, without a second copy.
struct DispatchGuard<'a> {
    queue: &'a mut Signalling,
    delivered: bool,
}
impl Drop for DispatchGuard<'_> {
    fn drop(&mut self) {
        if !self.delivered {
            self.queue.cancel();
        }
    }
}
