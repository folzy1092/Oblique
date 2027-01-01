// SPDX-License-Identifier: GPL-3.0-or-later
//! Typed ingress for Telegram's updatePhoneCallSignalingData (layer 233).
//!
//! A numeric call ID is not account authorization. Only the authenticated
//! worker may call this adapter, supplying a current observation from the
//! active participant binding and its private Signalling routes. This module
//! cannot authenticate an MTProto envelope or approve a media/key handshake.
//! Source: https://core.telegram.org/constructor/updatePhoneCallSignalingData.
//!
//! The TL object has no sequence number. The worker assigns a local
//! monotonically increasing callback serial, once, to each matching signal
//! before scheduling it. This adapter does not invent a serial from the
//! payload or consume one for unrelated updates.
//!
//! The surrounding worker still must bound decoded TL input sizes and close
//! the queue immediately on call/generation revocation or logout, even with no
//! future callbacks. No network request, audio flow or Connected event here.

use super::signalling::{Error, Observation, Route, Routes, Signalling};
use crate::call_control::{Binding, Control, Scope};
use grammers_client::tl::enums as e;
use zeroize::Zeroizing;

/// One worker's typed entrance from Telegram, pinned to its peer route. The
/// engine route is returned separately; the caller cannot make this adapter
/// inject a signal in the reverse direction by supplying an arbitrary route.
pub(crate) struct PeerIngress {
    peer: Route,
    scope: Scope,
    binding: Binding,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Outcome {
    OtherUpdate,
    DifferentCall,
    Queued,
}

impl PeerIngress {
    pub(crate) fn new(
        scope: Scope,
        binding: Binding,
        routes: Routes,
    ) -> Result<(Self, Route), Error> {
        let Routes { peer, engine } = routes.validated()?;
        Ok((
            Self {
                peer,
                scope,
                binding,
            },
            engine,
        ))
    }

    /// The caller can filter nonmatching updates before it allocates a local
    /// serial. This is purely a discriminator; not a current lease check.
    pub(crate) fn matches_update(&self, update: &e::Update) -> bool {
        matches!(update, e::Update::PhoneCallSignalingData(signal)
            if signal.phone_call_id == self.binding.id())
    }

    /// Consume only the opaque signaling payload from a typed, authenticated
    /// update. Other typed updates remain intact for their existing handlers.
    /// On any outcome of a signaling update, the former Vec is owned by a
    /// zeroizing guard and the original update no longer carries those bytes.
    /// Only a live, exactly bound admission gets a bounded queue copy.
    pub(crate) fn receive(
        &self,
        control: &mut Control,
        queue: &mut Signalling,
        seen: Observation,
        serial: u64,
        update: &mut e::Update,
    ) -> Result<Outcome, Error> {
        let e::Update::PhoneCallSignalingData(signal) = update else {
            return Ok(Outcome::OtherUpdate);
        };
        let bytes = Zeroizing::new(std::mem::take(&mut signal.data));
        if signal.phone_call_id != self.binding.id() {
            return Ok(Outcome::DifferentCall);
        }
        // A caller cannot bind one queue's route to another call's locator
        // and then inject an unrelated typed ID using that route.
        if self.scope != seen.scope || self.binding != seen.binding {
            return Err(Error::Foreign);
        }
        queue.enqueue(control, seen, &self.peer, serial, &bytes)?;
        Ok(Outcome::Queued)
    }
}
