// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit foreground picker. Unlike the set of visible chats this does
//! not subscribe to visits, history, image downloads or read receipts.
use crate::{MessageId, PeerId, Scope};
use std::sync::{Arc, Mutex, Weak};

pub struct ReactionView {
    scope: Scope,
    peer: PeerId,
    id: MessageId,
    ticket: Weak<()>,
}

impl ReactionView {
    /// The UI owns the only strong ticket, retiring it on close/replacement.
    pub fn new(scope: Scope, peer: PeerId, id: MessageId, ticket: &Arc<()>) -> Self {
        Self {
            scope,
            peer,
            id,
            ticket: Arc::downgrade(ticket),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Foreground(Arc<Mutex<Option<ReactionView>>>);

impl Foreground {
    pub(crate) fn set(&self, scope: Scope, view: Option<ReactionView>) {
        // On poisoning, never admit an action from uncertain UI state.
        if let Ok(mut slot) = self.0.lock() {
            *slot = view.filter(|v| v.scope == scope && v.ticket.strong_count() > 0);
        }
    }

    #[cfg(feature = "lab")]
    pub(crate) fn target(&self) -> Option<(Scope, PeerId, MessageId)> {
        let slot = self.0.lock().ok()?;
        let view = slot.as_ref().filter(|v| v.ticket.strong_count() > 0)?;
        Some((view.scope, view.peer, view.id))
    }

    pub(crate) fn vacant(&self) -> bool {
        self.0
            .lock()
            .is_ok_and(|slot| slot.as_ref().is_none_or(|v| v.ticket.strong_count() == 0))
    }
    pub(crate) fn admits(
        &self,
        scope: Scope,
        peer: PeerId,
        id: MessageId,
        ticket: &Weak<()>,
    ) -> bool {
        self.0.lock().is_ok_and(|slot| {
            slot.as_ref().is_some_and(|v| {
                v.scope == scope
                    && v.peer == peer
                    && v.id == id
                    && ticket.strong_count() > 0
                    && v.ticket.ptr_eq(ticket)
            })
        })
    }
}
