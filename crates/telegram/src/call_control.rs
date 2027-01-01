// SPDX-License-Identifier: GPL-3.0-or-later
//! Ordinary one-to-one call control, owned by a single authenticated worker.
//!
//! No media device, RPC, DH secret or key can enter this state machine. Before
//! integrating a transport the worker must obtain a fresh direct-peer proof,
//! validate TL call participants and retain the InputPhoneCall/access hash and
//! cryptographic transcript privately. See https://core.telegram.org/api/calls.
//! A negotiation lease is an ownership fence, NOT evidence of a shared key.
//! This slice deliberately has no "connected" or successful-media transition.
// Keep the pure control separate from typed TL projection: the standalone
// strict native DH probe can compile it without a Grammers dependency. The
// registered worker uses only incoming decline until native gates pass.
use std::collections::VecDeque;
use std::sync::{Arc, Weak};

pub(crate) const RING_MS: u64 = 30_000;
const NEGOTIATE_MS: u64 = 30_000;
const ACTION_MS: u64 = 15_000;
const REPLAY_MS: u64 = 60_000;
const MAX_RECENT: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(crate) slot: u64,
    pub(crate) generation: u64,
    pub(crate) owner: i64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    OrdinaryDirect,
    Unknown,
    Denied,
}

#[derive(Clone, Copy)]
/// Fresh authoritative admission belongs to the authenticated adapter.
/// This type is not proof by itself and cannot be built from a saved UI card.
pub(crate) struct PeerProof {
    pub(crate) scope: Scope,
    pub(crate) peer: i64,
    pub(crate) admission: Admission,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Direction {
    Incoming,
    Outgoing,
}

/// Construct from authenticated TL participants, not from a UI selection.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Binding {
    scope: Scope,
    id: i64,
    peer: i64,
    direction: Direction,
}
impl Binding {
    pub(crate) fn from_participants(
        scope: Scope,
        id: i64,
        admin: i64,
        participant: i64,
    ) -> Result<Self, Error> {
        if !valid_scope(scope) || id == 0 || admin <= 0 || participant <= 0 || admin == participant
        {
            return Err(Error::Denied);
        }
        let (peer, direction) = if admin == scope.owner {
            (participant, Direction::Outgoing)
        } else if participant == scope.owner {
            (admin, Direction::Incoming)
        } else {
            return Err(Error::Denied);
        };
        Ok(Self {
            scope,
            id,
            peer,
            direction,
        })
    }

    pub(crate) fn id(self) -> i64 {
        self.id
    }

    pub(crate) fn direction(self) -> Direction {
        self.direction
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Phase {
    Incoming,
    Requesting,
    Ringing,
    Accepting,
    Negotiating,
    Ending,
    Uncertain,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Operation {
    Request,
    Accept,
    Decline,
    Hangup,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Error {
    Busy,
    Denied,
    Stale,
    Expired,
    Changed,
    Uncertain,
    Clock,
}

/// Safe transient UI projection. No server call ID, access hash or DH bytes.
/// Control actions require its exact opaque instance and current phase.
#[derive(Clone)]
pub(crate) struct View {
    token: Weak<()>,
    phase: Phase,
    pub(crate) peer: i64,
    pub(crate) direction: Direction,
    pub(crate) expires_ms: u64,
}
impl View {
    pub(crate) fn same_instance(&self, other: &Self) -> bool {
        self.token.ptr_eq(&other.token) && self.phase == other.phase
    }
    pub(crate) fn phase(&self) -> Phase {
        self.phase
    }
}

/// One explicit dispatch capability. Never serialize or retry automatically.
#[derive(Clone)]
pub(crate) struct Ticket {
    token: Weak<()>,
    serial: u32,
    scope: Scope,
    operation: Operation,
    binding: Option<Binding>,
}
impl Ticket {
    pub(crate) fn operation(&self) -> Operation {
        self.operation
    }
    pub(crate) fn binding(&self) -> Option<Binding> {
        self.binding
    }
}

/// One non-cloneable transcript ownership capability. It does not certify
/// DH validation or fingerprint equality. The future worker's verified
/// crypto/media adapter may consume it only while its call remains current.
pub(crate) struct NegotiationLease {
    token: Weak<()>,
    scope: Scope,
    binding: Binding,
    direction: Direction,
}
impl NegotiationLease {
    pub(crate) fn binding(&self) -> Binding {
        self.binding
    }
    pub(crate) fn direction(&self) -> Direction {
        self.direction
    }
}

struct Call {
    token: Arc<()>,
    peer: i64,
    direction: Direction,
    phase: Phase,
    expires_ms: u64,
    binding: Option<Binding>,
    serial: u32,
    pending: Option<Operation>,
    dispatched: bool,
    leased: bool,
}

impl Call {
    fn new(peer: i64, direction: Direction, phase: Phase, expires_ms: u64) -> Self {
        Self {
            token: Arc::new(()),
            peer,
            direction,
            phase,
            expires_ms,
            binding: None,
            serial: 0,
            pending: None,
            dispatched: false,
            leased: false,
        }
    }

    fn issue(&mut self, scope: Scope, operation: Operation) -> Result<Ticket, Error> {
        if self.pending.is_some() {
            return Err(Error::Busy);
        }
        self.serial = self.serial.checked_add(1).ok_or(Error::Uncertain)?;
        self.pending = Some(operation);
        self.dispatched = false;
        Ok(Ticket {
            token: Arc::downgrade(&self.token),
            serial: self.serial,
            scope,
            operation,
            binding: self.binding,
        })
    }

    fn matches(&self, ticket: &Ticket, scope: Scope) -> bool {
        ticket.scope == scope
            && Weak::ptr_eq(&ticket.token, &Arc::downgrade(&self.token))
            && ticket.serial == self.serial
            && self.pending == Some(ticket.operation)
            && self.binding == ticket.binding
    }

    fn fence(&mut self) {
        self.pending = None;
        self.dispatched = false;
        self.leased = false;
        self.token = Arc::new(());
        self.phase = Phase::Uncertain;
    }
}

pub(crate) fn valid_scope(s: Scope) -> bool {
    (1..=100).contains(&s.slot) && s.generation > 0 && s.owner > 0
}

/// One active call and a bounded replay guard per authorized worker. Never
/// evict an unexpired terminal ID to admit a new request. An ambiguous call
/// outcome blocks new actions; only verified matching terminal evidence or
/// a separately implemented authoritative reconciliation can resolve it.
pub(crate) struct Control {
    scope: Scope,
    now: u64,
    current: Option<Call>,
    recent: VecDeque<(i64, u64)>,
}

impl Control {
    pub(crate) fn new(scope: Scope, now_ms: u64) -> Result<Self, Error> {
        if !valid_scope(scope) {
            return Err(Error::Denied);
        }
        Ok(Self {
            scope,
            now: now_ms,
            current: None,
            recent: VecDeque::new(),
        })
    }

    fn tick(&mut self, scope: Scope, now_ms: u64) -> Result<(), Error> {
        if scope != self.scope {
            return Err(Error::Stale);
        }
        if now_ms < self.now {
            return Err(Error::Clock);
        }
        self.now = now_ms;
        let active_id = self.current.as_ref().and_then(|c| c.binding).map(|b| b.id);
        // Keep the active call's tombstone reserved even through a long
        // uncertainty period; unrelated terminals cannot fill its slot.
        self.recent
            .retain(|(id, until)| *until > now_ms || Some(*id) == active_id);
        if let Some(c) = &mut self.current
            && c.phase != Phase::Uncertain
            && now_ms >= c.expires_ms
        {
            // Merely displayed incoming requests can expire locally without
            // having issued an RPC. Every other timeout is ambiguous.
            if c.phase == Phase::Incoming {
                self.current = None;
            } else {
                c.fence();
            }
        }
        Ok(())
    }

    fn proof(&mut self, proof: PeerProof, now_ms: u64) -> Result<(), Error> {
        self.tick(proof.scope, now_ms)?;
        if proof.peer <= 0
            || proof.peer == self.scope.owner
            || proof.admission != Admission::OrdinaryDirect
        {
            return Err(Error::Denied);
        }
        Ok(())
    }

    fn remember(&mut self, id: i64) -> Result<(), Error> {
        if self.recent.iter().any(|(old, _)| *old == id) {
            return Err(Error::Stale);
        }
        if self.recent.len() >= MAX_RECENT {
            return Err(Error::Busy);
        }
        let until = self.now.checked_add(REPLAY_MS).ok_or(Error::Clock)?;
        self.recent.push_back((id, until));
        Ok(())
    }

    pub(crate) fn view(&mut self, scope: Scope, now_ms: u64) -> Result<Option<View>, Error> {
        self.tick(scope, now_ms)?;
        Ok(self.current.as_ref().map(|c| View {
            token: Arc::downgrade(&c.token),
            peer: c.peer,
            direction: c.direction,
            phase: c.phase,
            expires_ms: c.expires_ms,
        }))
    }

    /// The adapter must independently verify a requested server timestamp
    /// using authenticated server time; age_ms is that proven nonnegative age.
    /// No receipt or accept RPC is issued merely by observing the request.
    pub(crate) fn incoming(
        &mut self,
        proof: PeerProof,
        binding: Binding,
        age_ms: u64,
        now_ms: u64,
    ) -> Result<(), Error> {
        self.proof(proof, now_ms)?;
        if binding.scope != proof.scope
            || binding.direction != Direction::Incoming
            || binding.peer != proof.peer
        {
            return Err(Error::Denied);
        }
        if age_ms >= RING_MS {
            return Err(Error::Expired);
        }
        if self.current.is_some() {
            return Err(Error::Busy);
        }
        let expires = now_ms.checked_add(RING_MS - age_ms).ok_or(Error::Clock)?;
        self.remember(binding.id)?;
        let mut c = Call::new(proof.peer, Direction::Incoming, Phase::Incoming, expires);
        c.binding = Some(binding);
        self.current = Some(c);
        Ok(())
    }

    /// Called only from an explicit outgoing UI action with fresh admission.
    pub(crate) fn outgoing(&mut self, proof: PeerProof, now_ms: u64) -> Result<Ticket, Error> {
        self.proof(proof, now_ms)?;
        if self.current.is_some() || self.recent.len() >= MAX_RECENT {
            return Err(Error::Busy);
        }
        let expires = now_ms.checked_add(ACTION_MS).ok_or(Error::Clock)?;
        let mut c = Call::new(proof.peer, Direction::Outgoing, Phase::Requesting, expires);
        let ticket = c.issue(self.scope, Operation::Request)?;
        self.current = Some(c);
        Ok(ticket)
    }

    /// Action against the exact currently displayed call, with fresh admission.
    pub(crate) fn act(
        &mut self,
        proof: PeerProof,
        shown: &View,
        operation: Operation,
        now_ms: u64,
    ) -> Result<Ticket, Error> {
        self.proof(proof, now_ms)?;
        let c = self.current.as_mut().ok_or(Error::Stale)?;
        if !Weak::ptr_eq(&Arc::downgrade(&c.token), &shown.token)
            || c.phase != shown.phase
            || proof.peer != c.peer
        {
            return Err(Error::Stale);
        }
        let next = match (c.phase, operation) {
            (Phase::Incoming, Operation::Accept) => Phase::Accepting,
            (Phase::Incoming, Operation::Decline)
            | (Phase::Ringing | Phase::Negotiating, Operation::Hangup) => Phase::Ending,
            (Phase::Uncertain, _) => return Err(Error::Uncertain),
            _ => return Err(Error::Busy),
        };
        let expires = now_ms.checked_add(ACTION_MS).ok_or(Error::Clock)?;
        if c.binding.is_none() {
            return Err(Error::Changed);
        }
        let ticket = c.issue(self.scope, operation)?;
        c.phase = next;
        c.expires_ms = expires;
        c.leased = false;
        Ok(ticket)
    }

    /// Consume this exact dispatch opportunity immediately before the single
    /// RPC. Clones cannot claim it twice; checking a response never reopens it.
    pub(crate) fn claim_dispatch(
        &mut self,
        proof: PeerProof,
        ticket: &Ticket,
        now_ms: u64,
    ) -> Result<(), Error> {
        self.proof(proof, now_ms)?;
        let c = self.current.as_mut().ok_or(Error::Stale)?;
        if proof.peer != c.peer || !c.matches(ticket, proof.scope) || c.dispatched {
            return Err(Error::Stale);
        }
        c.dispatched = true;
        Ok(())
    }

    /// Check a previously claimed dispatch after an await, not a permission
    /// for another send. No strong UI ticket extends the call's lifetime.
    pub(crate) fn live_ticket(
        &mut self,
        scope: Scope,
        ticket: &Ticket,
        now_ms: u64,
    ) -> Result<(), Error> {
        self.tick(scope, now_ms)?;
        if self
            .current
            .as_ref()
            .is_some_and(|c| c.dispatched && c.matches(ticket, scope))
        {
            Ok(())
        } else {
            Err(Error::Stale)
        }
    }

    /// Exact authenticated requestCall response. The wire must independently
    /// validate protocol capabilities and preserve its private locator.
    pub(crate) fn waiting(
        &mut self,
        scope: Scope,
        ticket: &Ticket,
        binding: Binding,
        now_ms: u64,
    ) -> Result<(), Error> {
        self.live_ticket(scope, ticket, now_ms)?;
        let valid = self.current.as_ref().is_some_and(|c| {
            ticket.operation == Operation::Request
                && c.phase == Phase::Requesting
                && binding.scope == scope
                && binding.direction == Direction::Outgoing
                && binding.peer == c.peer
        });
        if !valid {
            self.current.as_mut().unwrap().fence();
            return Err(Error::Changed);
        }
        let Some(expires) = now_ms.checked_add(RING_MS) else {
            self.current.as_mut().unwrap().fence();
            return Err(Error::Clock);
        };
        if let Err(error) = self.remember(binding.id) {
            self.current.as_mut().unwrap().fence();
            return Err(error);
        }
        let c = self.current.as_mut().unwrap();
        c.pending = None;
        c.dispatched = false;
        c.binding = Some(binding);
        c.phase = Phase::Ringing;
        c.expires_ms = expires;
        Ok(())
    }

    /// acceptCall response for incoming or PhoneCallAccepted update for
    /// outgoing. Only the exact existing call can enter negotiation.
    pub(crate) fn accepted(
        &mut self,
        scope: Scope,
        binding: Binding,
        ticket: Option<&Ticket>,
        now_ms: u64,
    ) -> Result<(), Error> {
        self.tick(scope, now_ms)?;
        let c = self.current.as_mut().ok_or(Error::Stale)?;
        if c.binding != Some(binding) {
            return Err(Error::Stale);
        }
        match (c.phase, binding.direction, ticket) {
            (Phase::Accepting, Direction::Incoming, Some(t))
                if t.operation == Operation::Accept && c.dispatched && c.matches(t, scope) => {}
            (Phase::Ringing, Direction::Outgoing, None) => {}
            _ => return Err(Error::Stale),
        }
        let expires = now_ms.checked_add(NEGOTIATE_MS).ok_or(Error::Clock)?;
        c.pending = None;
        c.dispatched = false;
        c.phase = Phase::Negotiating;
        c.expires_ms = expires;
        Ok(())
    }

    /// A single private transcript owner. No replay or reallocation on an
    /// unsolicited duplicate PhoneCallAccepted or on reconnect.
    pub(crate) fn negotiation(
        &mut self,
        scope: Scope,
        binding: Binding,
        now_ms: u64,
    ) -> Result<NegotiationLease, Error> {
        self.tick(scope, now_ms)?;
        let c = self.current.as_mut().ok_or(Error::Stale)?;
        if c.phase != Phase::Negotiating || c.binding != Some(binding) || c.leased {
            return Err(Error::Stale);
        }
        c.leased = true;
        Ok(NegotiationLease {
            token: Arc::downgrade(&c.token),
            scope,
            binding,
            direction: c.direction,
        })
    }

    pub(crate) fn live_negotiation(
        &mut self,
        scope: Scope,
        lease: &NegotiationLease,
        now_ms: u64,
    ) -> Result<(), Error> {
        self.tick(scope, now_ms)?;
        if self.current.as_ref().is_some_and(|c| {
            lease.scope == scope
                && Weak::ptr_eq(&Arc::downgrade(&c.token), &lease.token)
                && c.phase == Phase::Negotiating
                && c.binding == Some(lease.binding)
                && c.leased
        }) {
            Ok(())
        } else {
            Err(Error::Stale)
        }
    }

    /// No transport error is proof of no side effect. Never retry a call
    /// request/accept/end after a timeout, disconnect or uncertain outcome.
    pub(crate) fn uncertain(
        &mut self,
        scope: Scope,
        ticket: &Ticket,
        now_ms: u64,
    ) -> Result<(), Error> {
        self.live_ticket(scope, ticket, now_ms)?;
        self.current.as_mut().unwrap().fence();
        Ok(())
    }

    /// User-local cancellation: observing an incoming hint needs no RPC.
    /// Cancellation of a command after issuance fences rather than guessing
    /// what happened on the server. An explicit decline/hangup is separate.
    pub(crate) fn cancel_local(
        &mut self,
        scope: Scope,
        shown: &View,
        now_ms: u64,
    ) -> Result<(), Error> {
        self.tick(scope, now_ms)?;
        let c = self.current.as_mut().ok_or(Error::Stale)?;
        if !Weak::ptr_eq(&Arc::downgrade(&c.token), &shown.token) || c.phase != shown.phase {
            return Err(Error::Stale);
        }
        if c.phase == Phase::Incoming {
            self.current = None;
        } else {
            c.fence();
        }
        Ok(())
    }

    /// Same-account reconnect only. No old command or lease survives the
    /// generation change. A possibly existing server call remains fenced.
    pub(crate) fn reconnect(&mut self, scope: Scope, now_ms: u64) -> Result<(), Error> {
        if !valid_scope(scope)
            || scope.slot != self.scope.slot
            || scope.owner != self.scope.owner
            || scope.generation <= self.scope.generation
        {
            return Err(Error::Denied);
        }
        self.tick(self.scope, now_ms)?;
        if let Some(c) = &mut self.current {
            if c.phase == Phase::Incoming {
                self.current = None;
            } else {
                c.fence();
            }
        }
        self.scope = scope;
        Ok(())
    }

    /// An authenticated exact-ID terminal update can settle a known call,
    /// including an end command whose result was lost. Unrelated or unknown
    /// IDs cannot clear an ambiguous outgoing request without a binding.
    pub(crate) fn terminal(
        &mut self,
        scope: Scope,
        call_id: i64,
        now_ms: u64,
    ) -> Result<(), Error> {
        self.tick(scope, now_ms)?;
        if call_id == 0 {
            return Err(Error::Denied);
        }
        if self
            .current
            .as_ref()
            .and_then(|c| c.binding)
            .is_some_and(|b| b.id == call_id)
        {
            // Refresh the tombstone without eviction. If it aged out while
            // the call was held, failure to reserve still keeps us fenced.
            if let Some((_, until)) = self.recent.iter_mut().find(|(id, _)| *id == call_id) {
                *until = now_ms.checked_add(REPLAY_MS).ok_or(Error::Clock)?;
            } else {
                self.remember(call_id)?;
            }
            self.current = None;
            return Ok(());
        }
        // Terminal may precede requestCall's response. Remember it so a
        // delayed Waiting cannot revive that ID, but never clear a different call.
        self.remember(call_id)?;
        Err(Error::Stale)
    }
}
