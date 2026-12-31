// SPDX-License-Identifier: GPL-3.0-or-later
//! Two explicit weakly-leased pinned bars. Ordered worker data, IDs only.
use super::Connected;
use crate::pinned_state::actor::{self, Actor};
use crate::{Event, Failure, GroupAction, GroupInfo, GroupKind, MessageId, PeerId, Scope, chats};
use grammers_client::tl::enums as e;
use std::sync::Weak;

pub(super) struct ActivePins {
    scope: Scope,
    pane: u8,
    request: u64,
    peer: PeerId,
    lease: Weak<()>,
    state: Actor,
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
                    Some(s.ids().iter().copied().map(MessageId).collect()),
                    s.complete(),
                )
            });
        Event::Pins {
            scope: self.scope,
            pane: self.pane,
            request: self.request,
            peer: self.peer,
            ids,
            complete,
            needs_refresh: self.state.needs_refresh(),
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
            complete: false,
            needs_refresh: false,
        }
    }
}

impl Connected<'_> {
    fn pins_peer_allowed(&self, owner: i64, peer: PeerId, _confirmed: bool) -> bool {
        if owner <= 0 || peer.0 == owner {
            return false;
        }
        if peer.0 > 0 {
            self.typing.allows(peer.0)
                // Second trial: the freshness of the search is not asked for.
                && self
                    .account
                    .sharing
                    .earlier
                    .lock()
                    .is_ok_and(|closed| !closed.contains(&peer))
        } else {
            self.groups.get(peer).is_some_and(allowed_group)
        }
    }

    #[allow(dead_code)]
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
        // Second trial: a gap says nothing about a list which is known.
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
        let owner = self.wire.session.owner()?.ok_or(Failure::Identity)?;
        let old = self.pins[index].take();
        self.pins_serial[index] = Some((scope, request));
        if !self.pins_peer_allowed(owner, peer, false) {
            self.pins_reset(Some(peer)).await?;
            self.account
                .emit(Event::Pins {
                    scope,
                    pane,
                    request,
                    peer,
                    ids: None,
                    complete: false,
                    needs_refresh: true,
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
            }
        };
        active.request = request;

        // Allocate the nested TL read sequence only for this command instead
        // of reserving its maximum future in every Connected::execute frame.
        let mut result = Box::pin(active.state.refresh(
            &self.wire,
            scope,
            true,
            &self.restrictions,
        ))
        .await;
        // Full direct rights reads contribute sharing evidence. Its normal
        // account event path consumes it before the pinned IDs can be emitted.
        self.sharing().await?;
        // A refusal of current peer/row rights is also a revocation for the
        // other pane, even if its own previously validated snapshot survived.
        if matches!(
            &result,
            Err(Failure::Denied
                | Failure::UnknownPeer
                | Failure::Changed
                | Failure::Unsupported
                | Failure::Protocol
                | Failure::Revoked)
        ) {
            // Second trial: a refusal of the bar says nothing about the search.
            self.pins_reset(Some(peer)).await?;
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
        let current = active.lease.strong_count() != 0
            && self.auth == crate::Auth::Authorized
            && self.wire.session.owner()? == Some(owner)
            && self.pins_peer_allowed(owner, peer, true);
        if !current {
            active.state.revoke();
            if result.is_ok() {
                result = Err(Failure::Stale);
            }
        }
        // Only a new, fully authorized pin proof clears this peer's fence.
        if current && result.is_ok() {
            self.pin_search_denied.remove(&peer);
        }
        let positive_lease = active.lease.strong_count() != 0;
        let (raw, users, people) = active.state.take_rows();
        if positive_lease {
            permit.send(active.snapshot());
            self.account.notify();
            self.pins[index] = Some(active);
            if result.is_ok() {
                // Second trial: the words of the pinned messages themselves.
                chats::cache(&self.wire, &users, &people).await?;
                self.targets.names.learn(&users, &people);
                let names = &self.targets.names;
                let rows = raw
                    .into_iter()
                    .filter_map(|raw| crate::content::row(raw, None, names, owner).ok()?)
                    .collect();
                self.account
                    .emit(Event::PinRows {
                        scope,
                        pane,
                        request,
                        peer,
                        rows,
                    })
                    .await?;
            }
        } else {
            drop(permit);
        }
        match result {
            Ok(()) => Ok(()),
            Err(error @ (Failure::Busy | Failure::Timeout | Failure::Slow | Failure::Protocol)) => {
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
                let (before, changed_before) = (active.footprint(), changed[i]);
                match update {
                    e::Update::PinnedMessages(_)
                    | e::Update::PinnedChannelMessages(_)
                    | e::Update::DeleteMessages(_)
                    | e::Update::DeleteChannelMessages(_) => {
                        match active.state.update(active.scope, true, update) {
                            Ok(was) => changed[i] |= was,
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
                        if !actor::visible(raw, &self.restrictions) {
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
                changed[i] &= active.footprint() != before || changed_before;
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
