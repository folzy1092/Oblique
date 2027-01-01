// SPDX-License-Identifier: GPL-3.0-or-later
//! Observe incoming requests. Only an explicit, exact ordinary voice decline
//! may leave this adapter. No accept, dial, signaling, media or key handling.
use std::{
    sync::{
        Arc, Weak,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use grammers_client::tl::{enums as e, functions as f};
use grammers_session::types::PeerId;
use grammers_session::updates::UpdateAndPeers;

use crate::call_control::{
    self as control, Admission, Control, Operation, PeerProof, Ticket, View,
};
use crate::call_control_wire::{self as call_wire, Locator, Projection};
use crate::{Event, Failure, Scope};

// Local display limit (not Telegram's server ring timeout).
const DISPLAY: Duration = Duration::from_secs(30);
const MAX_RECENT: usize = 64;

/// Only a bounded caller label and an opaque action tied to one active
/// ordinary voice request cross into the UI, never raw IDs/access hashes.
#[derive(Clone)]
pub struct IncomingCall {
    pub video: bool,
    pub expires: SystemTime,
    pub deadline: Instant,
    offer: Option<Offer>,
    spent: bool,
}
#[derive(Clone)]
struct Offer {
    scope: Scope,
    owner: i64,
    view: View,
    label: Arc<str>,
}

/// UI-owned cancellation/claim fence. A command has only a weak copy,
/// so dismissing the current foreground revokes it before dispatch.
pub struct DeclineConsent(Arc<AtomicU8>);
impl Drop for DeclineConsent {
    fn drop(&mut self) {
        self.0.store(2, Ordering::SeqCst);
    }
}
pub struct DeclineIntent {
    offer: Offer,
    consent: Weak<AtomicU8>,
}
impl DeclineIntent {
    fn pending(&self) -> bool {
        self.consent
            .upgrade()
            .is_some_and(|c| c.load(Ordering::SeqCst) == 0)
    }
    fn claim(&self) -> bool {
        self.consent.upgrade().is_some_and(|c| {
            c.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        })
    }
    pub fn scope(&self) -> Scope {
        self.offer.scope
    }
    fn bound_for(&self, scope: Scope, owner: i64) -> bool {
        self.offer.scope == scope && self.offer.owner == owner
    }
    pub(crate) fn claimed_for(&self, scope: Scope, owner: i64) -> bool {
        self.bound_for(scope, owner)
            && self
                .consent
                .upgrade()
                .is_some_and(|c| c.load(Ordering::SeqCst) == 1)
    }
    pub fn matches_consent(&self, consent: &DeclineConsent) -> bool {
        self.consent.ptr_eq(&Arc::downgrade(&consent.0)) && self.pending()
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeclineOutcome {
    Confirmed,
    Unconfirmed,
}

impl IncomingCall {
    /// A notice alone grants no action.
    pub fn notice_only(video: bool, expires: SystemTime, deadline: Instant) -> Self {
        Self {
            video,
            expires,
            deadline,
            offer: None,
            spent: false,
        }
    }

    /// Synthetic-only desktop UI fixture. Its private Control is dropped
    /// before return, so this offer can never match an actual live worker.
    #[cfg(feature = "lab")]
    pub fn lab_decline_hint(scope: Scope, owner: i64) -> Option<Self> {
        let peer = if owner == 6 { 7 } else { 6 };
        let inner = control::Scope {
            slot: scope.account.0,
            generation: scope.generation,
            owner,
        };
        let binding = control::Binding::from_participants(inner, 55, peer, owner).ok()?;
        let mut ctl = Control::new(inner, 0).ok()?;
        ctl.incoming(
            PeerProof {
                scope: inner,
                peer,
                admission: Admission::OrdinaryDirect,
            },
            binding,
            0,
            0,
        )
        .ok()?;
        let view = ctl.view(inner, 0).ok()??;
        let mut hint = Self::notice_only(
            false,
            SystemTime::now().checked_add(DISPLAY)?,
            Instant::now().checked_add(DISPLAY)?,
        );
        hint.offer = Some(Offer {
            scope,
            owner,
            view,
            label: Arc::from("Проверенный тестовый контакт"),
        });
        Some(hint)
    }

    pub fn remaining(&self) -> Duration {
        self.expires
            .duration_since(SystemTime::now())
            .unwrap_or_default()
            .min(self.deadline.saturating_duration_since(Instant::now()))
    }

    pub fn spent(&self) -> bool {
        self.spent
    }

    pub fn caller(&self) -> Option<&str> {
        self.offer.as_ref().map(|o| &*o.label)
    }

    pub fn belongs_to(&self, scope: Scope, owner: i64) -> bool {
        self.offer
            .as_ref()
            .is_some_and(|offer| offer.scope == scope && offer.owner == owner)
    }

    pub fn same_action(&self, other: &Self) -> bool {
        self.offer
            .as_ref()
            .zip(other.offer.as_ref())
            .is_some_and(|(a, b)| {
                a.scope == b.scope && a.owner == b.owner && a.view.same_instance(&b.view)
            })
    }

    /// The caller must retain consent only while this exact foreground action
    /// stays admissible. The worker separately revalidates the private offer.
    pub fn prepare_decline(&self) -> Option<(DeclineConsent, DeclineIntent)> {
        if self.video || self.spent || self.remaining().is_zero() {
            return None;
        }
        let offer = self.offer.clone()?;
        let consent = DeclineConsent(Arc::new(AtomicU8::new(0)));
        let intent = DeclineIntent {
            offer,
            consent: Arc::downgrade(&consent.0),
        };
        Some((consent, intent))
    }

    fn request(video: bool, date: i32) -> Option<Self> {
        let start = UNIX_EPOCH.checked_add(Duration::from_secs(date.try_into().ok()?))?;
        let now = SystemTime::now();
        let age = now.duration_since(start).ok()?;
        if age >= DISPLAY {
            return None;
        }
        Some(Self::notice_only(
            video,
            start.checked_add(DISPLAY)?,
            Instant::now().checked_add(DISPLAY - age)?,
        ))
    }
}

struct Voice {
    control: Control,
    locator: Locator,
    scope: control::Scope,
    peer: i64,
}
struct Active {
    id: i64,
    owner: i64,
    hint: IncomingCall,
    voice: Option<Voice>,
}

/// A claimed operation's private, one-use dispatch metadata.
pub(crate) struct Dispatch {
    pub(crate) request: f::phone::DiscardCall,
    scope: control::Scope,
    ticket: Ticket,
    id: i64,
}
impl Dispatch {
    /// Require exactly one matching discarded update in a complete response.
    /// An Empty, Accepted, unrelated or ambiguous reply cannot confirm it.
    pub(crate) fn terminal_reply(&self, answer: &e::Updates) -> bool {
        let updates: &[e::Update] = match answer {
            e::Updates::UpdateShort(short) if short.date > 0 => std::slice::from_ref(&short.update),
            e::Updates::Updates(batch) if batch.date > 0 && batch.updates.len() <= 1000 => {
                &batch.updates
            }
            e::Updates::Combined(batch) if batch.date > 0 && batch.updates.len() <= 1000 => {
                &batch.updates
            }
            _ => return false,
        };
        let mut matched = updates.iter().filter_map(|u| match u {
            e::Update::PhoneCall(u) if u.phone_call.id() == self.id => Some(&u.phone_call),
            _ => None,
        });
        matches!(matched.next(),Some(e::PhoneCall::Discarded(c))
            if !c.video && matches!(c.reason,Some(e::PhoneCallDiscardReason::Busy)))
            && matched.next().is_none()
    }
}

pub(crate) struct Monitor {
    active: Option<Active>,
    recent: Vec<i64>,
    forget_after: Option<Instant>,
    epoch: Instant,
}
impl Default for Monitor {
    fn default() -> Self {
        Self {
            active: None,
            recent: Vec::new(),
            forget_after: None,
            epoch: Instant::now(),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct AdmissionContext {
    pub(crate) scope: Scope,
    pub(crate) server_now: i32,
}
impl Monitor {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    pub(crate) fn changes(
        &mut self,
        batch: &mut UpdateAndPeers,
        owner: i64,
        admission: Option<AdmissionContext>,
    ) -> Option<Event> {
        let before = self.active.as_ref().map(|a| a.id);
        // Keep only transient private locator for a freshly authenticated
        // ordinary caller; strip raw call/signaling objects from generic lanes.
        let users = &batch.1;
        batch.0.retain(|(update, _)| match update {
            e::Update::PhoneCall(update) => {
                self.observe(&update.phone_call, owner, admission, users);
                false
            }
            e::Update::PhoneCallSignalingData(_) => false,
            _ => true,
        });
        // A request already closed in this batch must not briefly flash.
        (self.active.as_ref().map(|a| a.id) != before)
            .then(|| Event::IncomingCall(self.active.as_ref().map(|a| a.hint.clone())))
    }

    pub(crate) fn hint(&self) -> Option<IncomingCall> {
        self.active.as_ref().map(|a| a.hint.clone())
    }

    pub(crate) fn offered_peer(&self) -> Option<i64> {
        self.active.as_ref()?.voice.as_ref().map(|voice| voice.peer)
    }

    pub(crate) fn notice_current(&self, scope: Scope, owner: i64) -> bool {
        self.active.as_ref().is_none_or(|active| {
            active.owner == owner
                && active
                    .hint
                    .offer
                    .as_ref()
                    .is_none_or(|offer| offer.scope == scope && offer.owner == owner)
        })
    }

    pub(crate) fn clear_hint(&mut self) {
        self.active = None;
    }

    /// Before publishing a new hint after output backpressure, revoke actionable
    /// metadata if the input transport is no longer clear. Notice-only survives.
    pub(crate) fn revoke_offer(&mut self) {
        if let Some(active) = &mut self.active {
            active.hint.offer = None;
            active.voice = None;
        }
    }

    fn observe(
        &mut self,
        call: &e::PhoneCall,
        owner: i64,
        admission: Option<AdmissionContext>,
        users: &[e::User],
    ) {
        let id = call.id();
        let incoming = |from, to| from != owner && to == owner && PeerId::user(from).is_some();
        let request = match call {
            e::PhoneCall::Requested(c) if incoming(c.admin_id, c.participant_id) => Some(c),
            e::PhoneCall::Accepted(c) if incoming(c.admin_id, c.participant_id) => None,
            e::PhoneCall::Call(c) if incoming(c.admin_id, c.participant_id) => None,
            e::PhoneCall::Empty(_) | e::PhoneCall::Discarded(_) => None,
            _ => return,
        };
        if id == 0 {
            return;
        }
        let now = Instant::now();
        if self.forget_after.is_some_and(|until| until <= now) {
            self.recent.clear();
        }
        self.forget_after = Some(now + DISPLAY);
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.hint.remaining().is_zero() || (request.is_none() && a.id == id))
        {
            self.active = None;
        }
        if self.recent.len() == MAX_RECENT || self.recent.contains(&id) {
            return;
        }
        self.recent.push(id);
        if self.active.is_some() {
            return;
        }
        let Some(c) = request else { return };
        let Some(mut hint) = IncomingCall::request(c.video, c.date) else {
            return;
        };
        // Video or an incomplete/untrusted caller remains a notice, never a
        // button. No network lookup is done merely because somebody called.
        let voice = admission.and_then(|admission| {
            let label = caller_label(users, c.admin_id, owner)?;
            let scope = control::Scope {
                slot: admission.scope.account.0,
                generation: admission.scope.generation,
                owner,
            };
            let Projection::Incoming {
                locator, age_ms, ..
            } = call_wire::project(scope, call.clone(), admission.server_now).ok()?
            else {
                return None;
            };
            let now_ms = self.now_ms();
            let proof = PeerProof {
                scope,
                peer: c.admin_id,
                admission: Admission::OrdinaryDirect,
            };
            let mut ctl = Control::new(scope, now_ms).ok()?;
            ctl.incoming(proof, locator.binding(), age_ms, now_ms)
                .ok()?;
            let view = ctl.view(scope, now_ms).ok()??;
            hint.offer = Some(Offer {
                scope: admission.scope,
                owner,
                view,
                label: Arc::from(label),
            });
            Some(Voice {
                control: ctl,
                locator,
                scope,
                peer: c.admin_id,
            })
        });
        self.active = Some(Active {
            id,
            owner,
            hint,
            voice,
        });
    }

    /// Returns only the peer from the *worker's* exact offered action, not an
    /// ID supplied independently by a UI command.
    pub(crate) fn eligible_peer(
        &self,
        scope: Scope,
        owner: i64,
        intent: &DeclineIntent,
    ) -> Option<i64> {
        let active = self.active.as_ref()?;
        let offered = active.hint.offer.as_ref()?;
        let voice = active.voice.as_ref()?;
        (scope == offered.scope
            && owner == offered.owner
            && scope == intent.offer.scope
            && owner == intent.offer.owner
            && offered.view.same_instance(&intent.offer.view)
            && !active.hint.spent
            && !active.hint.remaining().is_zero()
            && intent.pending())
        .then_some(voice.peer)
    }

    /// Must be called after a fresh ordinary-peer/session/transport check,
    /// with no await before the single typed invocation.
    pub(crate) fn begin_decline(
        &mut self,
        scope: Scope,
        owner: i64,
        peer: i64,
        intent: &DeclineIntent,
    ) -> Result<Dispatch, Failure> {
        if self.eligible_peer(scope, owner, intent) != Some(peer) {
            return Err(Failure::Stale);
        }
        let now_ms = self.now_ms();
        let active = self.active.as_mut().ok_or(Failure::Stale)?;
        let voice = active.voice.as_mut().ok_or(Failure::Stale)?;
        let proof = PeerProof {
            scope: voice.scope,
            peer,
            admission: Admission::OrdinaryDirect,
        };
        // Cancellation/claim is atomic. If it wins after this point the
        // action was already authorized for dispatch; never retry the packet.
        if !intent.claim() {
            return Err(Failure::Stale);
        }
        let ticket = voice
            .control
            .act(proof, &intent.offer.view, Operation::Decline, now_ms)
            .map_err(|_| Failure::Stale)?;
        voice
            .control
            .claim_dispatch(proof, &ticket, now_ms)
            .map_err(|_| Failure::Stale)?;
        let request = f::phone::DiscardCall {
            video: false,
            peer: voice.locator.input().into(),
            duration: 0,
            // Telegram Desktop (MawGram calls_call.cpp:727-730) uses Busy
            // for deliberate incoming decline before any call is established.
            reason: e::PhoneCallDiscardReason::Busy,
            connection_id: 0,
        };
        active.hint.spent = true;
        Ok(Dispatch {
            request,
            scope: voice.scope,
            ticket,
            id: active.id,
        })
    }

    /// A response may be uncertain. Never re-open a spent offer. The ordinary
    /// authenticated update path still owns any server-side call changes.
    pub(crate) fn finish_decline(&mut self, dispatch: &Dispatch, terminal: bool) -> DeclineOutcome {
        let now_ms = self.now_ms();
        let Some(active) = self.active.as_mut().filter(|a| a.id == dispatch.id) else {
            return DeclineOutcome::Unconfirmed;
        };
        let Some(voice) = active.voice.as_mut() else {
            return DeclineOutcome::Unconfirmed;
        };
        if voice.scope != dispatch.scope
            || voice
                .control
                .live_ticket(voice.scope, &dispatch.ticket, now_ms)
                .is_err()
        {
            return DeclineOutcome::Unconfirmed;
        }
        if terminal
            && voice
                .control
                .terminal(voice.scope, dispatch.id, now_ms)
                .is_ok()
        {
            self.active = None;
            DeclineOutcome::Confirmed
        } else {
            let _ = voice
                .control
                .uncertain(voice.scope, &dispatch.ticket, now_ms);
            DeclineOutcome::Unconfirmed
        }
    }
}

fn caller_label(users: &[e::User], peer: i64, owner: i64) -> Option<String> {
    let mut matched = users.iter().filter(|u| u.id() == peer);
    let Some(e::User::User(user)) = matched.next() else {
        return None;
    };
    if matched.next().is_some()
        || peer == owner
        || user.is_self
        || user.bot
        || user.min
        || user.deleted
        || user.restricted
        || user.restriction_reason.is_some()
        || user.access_hash.is_none()
    {
        return None;
    }
    let first = user.first_name.as_deref().unwrap_or_default();
    let last = user.last_name.as_deref().unwrap_or_default();
    let name = format!("{first} {last}");
    let name = name.trim();
    if name.is_empty() || name.len()>256 || name.chars().any(|c|c.is_control() ||
        matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')) {
        return None;
    }
    Some(name.to_owned())
}
