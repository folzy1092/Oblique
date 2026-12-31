// SPDX-License-Identifier: GPL-3.0-or-later
//! Two explicit weakly-leased pinned bars. Ordered IDs and bounded previews.
use super::Connected;
use crate::pinned_state::actor::{self, Actor};
use crate::{Event, Failure, GroupAction, GroupInfo, GroupKind, MessageId, PeerId, Scope, chats};
use grammers_client::tl::enums as e;
use std::{
    sync::Weak,
    time::{Duration, Instant},
};

pub(super) struct ActivePins {
    scope: Scope,
    pane: u8,
    request: u64,
    peer: PeerId,
    lease: Weak<()>,
    state: Actor,
    // One bounded revalidation after an ordered gap for this explicit open.
    recoverable: bool,
}

pub(super) struct PinIntent {
    scope: Scope,
    pane: u8,
    request: u64,
    peer: PeerId,
    lease: Weak<()>,
    deadline: Instant,
    retried: bool,
}
impl PinIntent {
    #[cfg(test)]
    pub(super) fn set_deadline(&mut self, deadline: Instant) {
        self.deadline = deadline;
    }
    fn matching(&self, scope: Scope, peer: PeerId, ticket: &Weak<()>) -> bool {
        self.scope == scope && self.peer == peer && Weak::ptr_eq(&self.lease, ticket)
    }
    fn unknown(&self, refresh: bool, deferred: bool) -> Event {
        Event::Pins {
            scope: self.scope,
            pane: self.pane,
            request: self.request,
            peer: self.peer,
            ids: None,
            rows: Vec::new(),
            complete: false,
            needs_refresh: refresh,
            deferred,
        }
    }
}

fn allowed_group(info: &GroupInfo) -> bool {
    matches!(info, GroupInfo::Active(g) if !g.protected && !g.community && g.role.is_some()
        && matches!(g.kind, GroupKind::Group | GroupKind::Supergroup | GroupKind::Broadcast | GroupKind::Gigagroup)
        && [&g.personal, &g.defaults].into_iter().flatten().all(|l| !l.actions.contains(&GroupAction::ViewMessages)))
}

impl ActivePins {
    fn matching(&self, scope: Scope, peer: PeerId, ticket: &Weak<()>) -> bool {
        self.scope == scope && self.peer == peer && Weak::ptr_eq(&self.lease, ticket)
    }

    fn snapshot(&mut self) -> Event {
        let (ids, complete) = self
            .state
            .snapshot(self.scope, true)
            .map_or((None, false), |s| {
                (
                    Some(s.ids().iter().copied().map(MessageId).collect::<Vec<_>>()),
                    s.complete(),
                )
            });
        let rows = ids
            .as_deref()
            .map_or_else(Vec::new, |ids| self.state.previews(ids));
        Event::Pins {
            scope: self.scope,
            pane: self.pane,
            request: self.request,
            peer: self.peer,
            ids,
            rows,
            complete,
            needs_refresh: self.state.needs_refresh(),
            deferred: false,
        }
    }

    fn footprint(&mut self) -> (Option<Vec<i32>>, bool, bool) {
        let (ids, complete) = self
            .state
            .snapshot(self.scope, true)
            .map_or((None, false), |s| (Some(s.ids().to_vec()), s.complete()));
        (ids, complete, self.state.needs_refresh())
    }

    fn close(&mut self, request: u64) -> Event {
        self.state.revoke();
        Event::Pins {
            scope: self.scope,
            pane: self.pane,
            request,
            peer: self.peer,
            ids: None,
            rows: Vec::new(),
            complete: false,
            needs_refresh: false,
            deferred: false,
        }
    }
}

impl Connected<'_> {
    fn pins_peer_allowed(&self, owner: i64, peer: PeerId, confirmed: bool) -> bool {
        if owner <= 0 || peer.0 == owner {
            return false;
        }
        if peer.0 > 0 {
            self.typing.allows(peer.0)
                && if confirmed {
                    self.account.sharing.search_allowed(peer)
                } else {
                    // A fresh full read may establish sharing for an unknown
                    // or gap-invalidated direct chat, but not a closed view.
                    self.account
                        .sharing
                        .earlier
                        .lock()
                        .is_ok_and(|closed| !closed.contains(&peer))
                }
        } else {
            self.groups.get(peer).is_some_and(allowed_group)
        }
    }

    pub(super) fn invalidate_pin_search_authority(&mut self, peer: PeerId) {
        // Retain fences only for peers still present in the existing sharing
        // or group authority caches. This cannot grow with arbitrary failed IDs.
        let sharing = &self.account.sharing;
        let groups = &self.groups;
        self.pin_search_denied
            .retain(|p| sharing.has_peer_entry(*p) || groups.get(*p).is_some());
        if sharing.has_peer_entry(peer) || groups.get(peer).is_some() {
            self.pin_search_denied.insert(peer);
        }
        sharing.invalidate_search_peer(peer);
    }

    pub(super) async fn pins_sync_barrier(&mut self) -> Result<(), Failure> {
        if !self.search_sync_uncertain() {
            return Ok(());
        }
        // Never keep positive content across an unresolved update gap. Keep
        // the weak panel's existing intent for at most one fresh revalidation.
        for i in 0..self.pins.len() {
            if let Some(mut active) = self.pins[i].take() {
                active.state.revoke();
                if active.lease.strong_count() != 0 {
                    if active.recoverable && self.pins_pending[i].is_none() {
                        let intent = PinIntent {
                            scope: active.scope,
                            pane: active.pane,
                            request: active.request,
                            peer: active.peer,
                            lease: active.lease.clone(),
                            deadline: Instant::now() + Duration::from_secs(12),
                            retried: true,
                        };
                        let event = intent.unknown(true, true);
                        self.pins_pending[i] = Some(intent);
                        self.account.emit(event).await?;
                    } else {
                        self.account.emit(active.snapshot()).await?;
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn pins_ready_at(&self) -> Option<Instant> {
        if self.auth != crate::Auth::Authorized {
            return None;
        }
        let deadline = self
            .pins_pending
            .iter()
            .flatten()
            .map(|p| p.deadline)
            .min()?;
        if self.wire.waiting() == 0 && !self.search_sync_uncertain() {
            Some(Instant::now())
        } else {
            Some(deadline)
        }
    }

    pub(super) async fn resume_pins(&mut self) -> Result<(), Failure> {
        for index in 0..self.pins_pending.len() {
            let Some(intent) = self.pins_pending[index].take() else {
                continue;
            };
            if intent.lease.strong_count() == 0 || self.auth != crate::Auth::Authorized {
                continue;
            }
            if self.pins_serial[index] != Some((intent.scope, intent.request)) {
                continue;
            }
            if Instant::now() >= intent.deadline {
                self.pins[index] = None;
                self.account.emit(intent.unknown(true, false)).await?;
                self.account
                    .emit(Event::PinsFailed {
                        scope: intent.scope,
                        pane: intent.pane,
                        request: intent.request,
                        peer: intent.peer,
                        error: Failure::Busy,
                    })
                    .await?;
                continue;
            }
            if self.wire.waiting() != 0 || self.search_sync_uncertain() {
                self.pins_pending[index] = Some(intent);
                continue;
            }
            // This is one previously accepted intent, not another UI command,
            // and cannot bypass its weak lease or monotone request serial.
            let (scope, pane, request, peer) =
                (intent.scope, intent.pane, intent.request, intent.peer);
            match Box::pin(self.run_pins(intent)).await {
                Err(
                    error @ (Failure::Denied
                    | Failure::UnknownPeer
                    | Failure::Changed
                    | Failure::Stale
                    | Failure::Unconfirmed),
                ) => {
                    self.account
                        .emit(Event::PinsFailed {
                            scope,
                            pane,
                            request,
                            peer,
                            error,
                        })
                        .await?;
                }
                Err(error @ Failure::FloodWait(seconds)) => {
                    self.scoped_wait(seconds, None)?;
                    self.account
                        .emit(Event::PinsFailed {
                            scope,
                            pane,
                            request,
                            peer,
                            error,
                        })
                        .await?;
                }
                other => other?,
            }
        }
        Ok(())
    }

    pub(super) async fn read_pins(
        &mut self,
        scope: Scope,
        pane: u8,
        request: u64,
        peer: PeerId,
        ticket: &Weak<()>,
    ) -> Result<(), Failure> {
        self.pins_sync_barrier().await?;
        let index = usize::from(pane);
        if index >= self.pins.len()
            || request == 0
            || scope.account != self.account.id
            || ticket.strong_count() == 0
            || actor::key(scope, peer).is_none()
            || self.pins_serial[index]
                .is_some_and(|(previous, id)| previous == scope && request <= id)
        {
            return Err(Failure::Stale);
        }
        self.pins_serial[index] = Some((scope, request));
        self.pins_pending[index] = None;
        let intent = PinIntent {
            scope,
            pane,
            request,
            peer,
            lease: ticket.clone(),
            deadline: Instant::now() + Duration::from_secs(12),
            retried: false,
        };
        if self.wire.waiting() != 0 || self.search_sync_uncertain() {
            self.pins[index] = None;
            let event = intent.unknown(true, true);
            self.pins_pending[index] = Some(intent);
            self.account.emit(event).await?;
            return Ok(());
        }
        Box::pin(self.run_pins(intent)).await
    }

    async fn run_pins(&mut self, intent: PinIntent) -> Result<(), Failure> {
        let PinIntent {
            scope,
            pane,
            request,
            peer,
            lease,
            deadline,
            retried,
        } = intent;
        let index = usize::from(pane);
        let ticket = &lease;
        if ticket.strong_count() == 0
            || self.auth != crate::Auth::Authorized
            || self.pins_serial[index] != Some((scope, request))
        {
            return Err(Failure::Stale);
        }
        let owner = self.wire.session.owner()?.ok_or(Failure::Identity)?;
        let old = self.pins[index].take();
        if !self.pins_peer_allowed(owner, peer, false) {
            self.pins_reset(Some(peer)).await?;
            self.account
                .emit(Event::Pins {
                    scope,
                    pane,
                    request,
                    peer,
                    ids: None,
                    rows: Vec::new(),
                    complete: false,
                    needs_refresh: true,
                    deferred: false,
                })
                .await?;
            return Err(Failure::Denied);
        }
        let mut active = if let Some(active) = old.filter(|a| a.matching(scope, peer, ticket)) {
            active
        } else {
            ActivePins {
                scope,
                pane,
                request,
                peer,
                lease: ticket.clone(),
                state: Actor::new(scope, peer, owner, ticket.clone()).ok_or(Failure::Denied)?,
                recoverable: !retried,
            }
        };
        active.request = request;
        active.recoverable = !retried;

        // Allocate the nested TL read sequence only for this command instead
        // of reserving its maximum future in every Connected::execute frame.
        let mut result = Box::pin(active.state.refresh(
            &self.wire,
            scope,
            true,
            &self.restrictions,
            deadline.saturating_duration_since(Instant::now()),
        ))
        .await;
        // Full direct rights reads contribute sharing evidence. Its normal
        // account event path consumes it before the pinned IDs can be emitted.
        self.sharing().await?;
        // A refusal of current peer/row rights is also a revocation for the
        // other pane, even if its own previously validated snapshot survived.
        if matches!(
            &result,
            Err(Failure::Denied | Failure::UnknownPeer | Failure::Changed | Failure::Revoked)
        ) {
            self.invalidate_pin_search_authority(peer);
            self.pins_reset(Some(peer)).await?;
            self.global_search_revoke_peer(peer).await?;
        }

        // Reserve space first, then yield and revalidate without another await
        // before publication. A congested UI cannot cause a late positive
        // snapshot to overtake an already queued privacy/delete/auth update.
        let permit = self
            .account
            .events
            .reserve()
            .await
            .map_err(|_| Failure::Stopped)?;
        tokio::task::yield_now().await;
        let same = active.lease.strong_count() != 0
            && self.auth == crate::Auth::Authorized
            && self.wire.session.owner()? == Some(owner);
        let pending_updates = self.wire.waiting() != 0 || self.search_sync_uncertain();
        if same
            && pending_updates
            && !retried
            && Instant::now() < deadline
            && matches!(&result, Ok(()) | Err(Failure::Stale))
        {
            // Ordered updates must run before a fresh proof. A single
            // deferred rerun is allowed; do not publish provisional content.
            active.state.revoke();
            let intent = PinIntent {
                scope,
                pane,
                request,
                peer,
                lease: active.lease.clone(),
                deadline,
                retried: true,
            };
            permit.send(intent.unknown(true, true));
            self.account.notify();
            self.pins_pending[index] = Some(intent);
            return Ok(());
        }
        let expired = Instant::now() >= deadline;
        let current =
            same && !expired && !pending_updates && self.pins_peer_allowed(owner, peer, true);
        if !current {
            active.state.revoke();
            if result.is_ok() {
                result = Err(if expired {
                    Failure::Timeout
                } else {
                    Failure::Stale
                });
            }
        }
        // Only a new, fully authorized pin proof clears this peer's fence.
        if current && result.is_ok() {
            self.pin_search_denied.remove(&peer);
        }
        let positive_lease = active.lease.strong_count() != 0;
        if positive_lease {
            permit.send(active.snapshot());
            self.account.notify();
            self.pins[index] = Some(active);
        } else {
            drop(permit);
        }
        match result {
            Ok(()) => Ok(()),
            Err(
                error @ (Failure::Busy | Failure::Timeout | Failure::Slow | Failure::Unconfirmed),
            ) => {
                if positive_lease {
                    self.account
                        .emit(Event::PinsFailed {
                            scope,
                            pane,
                            request,
                            peer,
                            error,
                        })
                        .await?;
                }
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    pub(super) async fn close_pins(
        &mut self,
        scope: Scope,
        pane: u8,
        request: u64,
        peer: PeerId,
        ticket: &Weak<()>,
    ) -> Result<(), Failure> {
        let index = usize::from(pane);
        if index >= self.pins.len() || scope.account != self.account.id {
            return Err(Failure::Stale);
        }
        if self.pins_pending[index]
            .as_ref()
            .is_some_and(|p| p.matching(scope, peer, ticket) && request > p.request)
        {
            self.pins_pending[index] = None;
            self.pins_serial[index] = Some((scope, request));
            if self.pins[index]
                .as_ref()
                .is_some_and(|a| a.matching(scope, peer, ticket))
            {
                self.pins[index] = None;
            }
            return self
                .account
                .emit(Event::Pins {
                    scope,
                    pane,
                    request,
                    peer,
                    ids: None,
                    rows: Vec::new(),
                    complete: false,
                    needs_refresh: false,
                    deferred: false,
                })
                .await;
        }
        let Some(mut active) = self.pins[index].take() else {
            return Err(Failure::Stale);
        };
        if !active.matching(scope, peer, ticket) || request <= active.request {
            self.pins[index] = Some(active);
            return Err(Failure::Stale);
        }
        self.pins_serial[index] = Some((scope, request));
        self.account.emit(active.close(request)).await
    }

    pub(super) async fn pins_reset(&mut self, peer: Option<PeerId>) -> Result<(), Failure> {
        for slot in &mut self.pins_pending {
            if slot
                .as_ref()
                .is_some_and(|p| peer.is_none_or(|peer| peer == p.peer))
            {
                if let Some(intent) = slot.take()
                    && intent.lease.strong_count() != 0
                {
                    self.account.emit(intent.unknown(true, false)).await?;
                }
            }
        }
        for slot in &mut self.pins {
            if slot
                .as_ref()
                .is_some_and(|a| peer.is_none_or(|p| p == a.peer))
                && let Some(mut active) = slot.take()
            {
                active.state.revoke();
                if active.lease.strong_count() != 0 {
                    self.account.emit(active.snapshot()).await?;
                }
            }
        }
        Ok(())
    }

    pub(super) async fn pins_peer_event(&mut self, event: &Event) -> Result<(), Failure> {
        match event {
            Event::Sharing(rows) => {
                for (peer, closed) in rows {
                    if *closed {
                        self.pins_reset(Some(*peer)).await?;
                    }
                }
            }
            Event::Groups(rows) => {
                for (peer, info) in rows {
                    if !allowed_group(info) {
                        self.pins_reset(Some(*peer)).await?;
                    }
                }
            }
            _ => (),
        }
        Ok(())
    }

    pub(super) async fn pins_recheck(&mut self, owner: i64) -> Result<(), Failure> {
        for i in 0..self.pins.len() {
            if let Some(mut active) = self.pins[i].take() {
                if active.lease.strong_count() == 0 {
                    continue;
                }
                if !self.pins_peer_allowed(owner, active.peer, true) {
                    active.state.revoke();
                    self.account.emit(active.snapshot()).await?;
                } else {
                    self.pins[i] = Some(active);
                }
            }
        }
        Ok(())
    }

    /// The deletion hook is also used for a confirmed existing DeleteForMe.
    pub(super) async fn pins_deleted(
        &mut self,
        peer: Option<PeerId>,
        ids: &[i32],
    ) -> Result<(), Failure> {
        if ids.is_empty() {
            return Ok(());
        }
        for slot in &mut self.pins {
            if slot.as_ref().is_some_and(|a| a.lease.strong_count() == 0) {
                *slot = None;
            }
            if let Some(active) = slot {
                let before = active.footprint();
                active.state.deleted(active.scope, true, peer, ids);
                if active.footprint() != before {
                    self.account.emit(active.snapshot()).await?;
                }
            }
        }
        Ok(())
    }

    /// Process already ordered pin changes and the stricter raw message
    /// observations after the common limitations overlay, before the model.
    pub(super) async fn pins_updates<'a>(
        &mut self,
        updates: impl Iterator<Item = &'a e::Update>,
    ) -> Result<(), Failure> {
        let mut changed = [false; 2];
        for update in updates {
            for (i, slot) in self.pins.iter_mut().enumerate() {
                if slot.as_ref().is_some_and(|a| a.lease.strong_count() == 0) {
                    *slot = None;
                }
                let Some(active) = slot else { continue };
                let before = active.footprint();
                match update {
                    e::Update::PinnedMessages(_)
                    | e::Update::PinnedChannelMessages(_)
                    | e::Update::DeleteMessages(_)
                    | e::Update::DeleteChannelMessages(_) => {
                        match active.state.update(active.scope, true, update) {
                            Ok(_) => (),
                            Err(_) => {
                                active.state.revoke();
                                changed[i] = true;
                            }
                        }
                    }
                    _ => {
                        let raw = match update {
                            e::Update::NewMessage(u) => &u.message,
                            e::Update::EditMessage(u) => &u.message,
                            e::Update::NewChannelMessage(u) => &u.message,
                            e::Update::EditChannelMessage(u) => &u.message,
                            _ => continue,
                        };
                        let edited = matches!(
                            update,
                            e::Update::EditMessage(_) | e::Update::EditChannelMessage(_)
                        );
                        if edited || !actor::visible(raw, &self.restrictions) {
                            let (peer, id) = chats::row_key(raw);
                            if let Some(peer) = peer {
                                match chats::peer_id(peer) {
                                    Ok(peer) if id > 0 => {
                                        changed[i] |=
                                            active.state.redact(active.scope, true, peer, id)
                                    }
                                    _ => {
                                        active.state.revoke();
                                        changed[i] = true;
                                    }
                                }
                            } else {
                                active.state.revoke();
                                changed[i] = true;
                            }
                        }
                    }
                }
                changed[i] |= active.footprint() != before;
            }
        }
        for (i, slot) in self.pins.iter_mut().enumerate() {
            if changed[i]
                && let Some(active) = slot
            {
                self.account.emit(active.snapshot()).await?;
            }
        }
        Ok(())
    }
}
