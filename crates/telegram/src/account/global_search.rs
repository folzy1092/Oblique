// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit, weakly-leased global-search lifetime in the authorized worker.
//! The actor supplies only bounded IDs. No search payload becomes a cached
//! message, read receipt, action target, or general-purpose peer reference.
use super::Connected;
use crate::global_search::wire::{Area, Status, WireSearch, actor};
use crate::{
    Event, Failure, GlobalSearchStatus, GroupInfo, GroupKind, MessageId, PeerId, Scope, chats,
};
use grammers_client::tl::enums as e;
use std::collections::BTreeSet;
use std::sync::Weak;

pub(super) struct ActiveGlobalSearch {
    scope: Scope,
    search: u64,
    request: u64,
    lease: Weak<()>,
    state: WireSearch,
}

fn status(state: Status) -> GlobalSearchStatus {
    match state {
        Status::Idle => GlobalSearchStatus::Idle,
        Status::Loading => GlobalSearchStatus::Loading,
        Status::More => GlobalSearchStatus::More,
        Status::Complete => GlobalSearchStatus::Complete,
        Status::Partial => GlobalSearchStatus::Partial,
        Status::Failed => GlobalSearchStatus::Failed,
        Status::Retryable => GlobalSearchStatus::Retryable,
        Status::Cancelled => GlobalSearchStatus::Cancelled,
    }
}

fn group_allowed(info: &GroupInfo) -> bool {
    matches!(info, GroupInfo::Active(g) if !g.protected && g.role.is_some()
        && matches!(g.kind, GroupKind::Group | GroupKind::Supergroup | GroupKind::Broadcast | GroupKind::Gigagroup))
}

impl ActiveGlobalSearch {
    fn matching(&self, scope: Scope, search: u64, request: u64, ticket: &Weak<()>) -> bool {
        self.scope == scope
            && self.search == search
            && request > self.request
            && Weak::ptr_eq(&self.lease, ticket)
    }

    fn snapshot(&self) -> Event {
        Event::GlobalSearch {
            scope: self.scope,
            search: self.search,
            request: self.request,
            status: status(self.state.status()),
            hits: self
                .state
                .hits(self.scope)
                .iter()
                .map(|hit| (PeerId(hit.peer()), MessageId(hit.id())))
                .collect(),
        }
    }

    fn footprint(&self) -> (usize, Status) {
        (self.state.hits(self.scope).len(), self.state.status())
    }
}

impl Connected<'_> {
    pub(super) fn search_sync_uncertain(&self) -> bool {
        self.recovery.search_uncertain()
            || self.boxes.get_difference().is_some()
            || self.boxes.get_channel_difference().is_some()
    }

    pub(super) async fn global_search_sync_barrier(&mut self) -> Result<(), Failure> {
        if self.search_sync_uncertain() {
            self.account.sharing.invalidate_search_freshness();
            self.global_search_reset().await?;
        }
        Ok(())
    }
    fn global_search_peer_allowed(&self, owner: i64, peer: PeerId) -> bool {
        if self.pin_search_denied.contains(&peer) {
            return false;
        }
        if peer.0 == owner {
            owner > 0
        } else if peer.0 > 0 {
            self.typing.allows(peer.0) && self.account.sharing.search_allowed(peer)
        } else {
            self.groups.get(peer).is_some_and(group_allowed)
        }
    }

    fn prune_search(&self, owner: i64, active: &mut ActiveGlobalSearch) {
        let peers: BTreeSet<_> = active
            .state
            .hits(active.scope)
            .iter()
            .map(|hit| hit.peer())
            .filter(|id| !self.global_search_peer_allowed(owner, PeerId(*id)))
            .collect();
        for id in peers {
            active.state.revoke_peer(active.scope, PeerId(id));
        }
    }

    pub(super) async fn start_global_search(
        &mut self,
        scope: Scope,
        search: u64,
        request: u64,
        query: &str,
        include_archive: bool,
        ticket: &Weak<()>,
    ) -> Result<(), Failure> {
        self.global_search_sync_barrier().await?;
        if self.search_sync_uncertain() {
            return Err(Failure::Busy);
        }
        if scope.account != self.account.id
            || ticket.strong_count() == 0
            || self
                .global_search_serial
                .is_some_and(|(previous, id)| previous == scope && search <= id)
        {
            return Err(Failure::Stale);
        }
        let state = if include_archive {
            WireSearch::new_in(scope, query, Area::IncludingArchive)
        } else {
            WireSearch::new(scope, query)
        }
        .ok_or(Failure::Input)?;
        if let Some(mut old) = self.global_search.take() {
            old.state.cancel();
        }
        self.global_search_serial = Some((scope, search));
        self.run_global_page(
            ActiveGlobalSearch {
                scope,
                search,
                request,
                lease: ticket.clone(),
                state,
            },
            false,
        )
        .await
    }

    pub(super) async fn continue_global_search(
        &mut self,
        scope: Scope,
        search: u64,
        request: u64,
        retry: bool,
        ticket: &Weak<()>,
    ) -> Result<(), Failure> {
        self.global_search_sync_barrier().await?;
        if self.search_sync_uncertain() {
            return Err(Failure::Busy);
        }
        let Some(mut active) = self.global_search.take() else {
            return Err(Failure::Stale);
        };
        if !active.matching(scope, search, request, ticket) {
            self.global_search = Some(active);
            return Err(Failure::Stale);
        }
        if active.lease.strong_count() == 0 {
            active.state.cancel();
            return Err(Failure::Stale);
        }
        active.request = request;
        self.run_global_page(active, retry).await
    }

    async fn run_global_page(
        &mut self,
        mut active: ActiveGlobalSearch,
        retry: bool,
    ) -> Result<(), Failure> {
        let owner = self.wire.session.owner()?.ok_or(Failure::Identity)?;
        self.prune_search(owner, &mut active);
        let scope = active.scope;
        let result = actor::page(
            &mut active.state,
            &self.wire,
            actor::PageRequest {
                scope,
                owner,
                ticket: &active.lease,
                retry,
            },
            &self.restrictions,
            |peer, _| self.global_search_peer_allowed(owner, peer),
        )
        .await;

        if active.lease.strong_count() == 0 {
            active.state.cancel();
            return Err(Failure::Stale);
        }
        self.prune_search(owner, &mut active);
        let retryable = active.state.status() == Status::Retryable;
        let cancelled = active.state.status() == Status::Cancelled;
        let snapshot = active.snapshot();
        let search = active.search;
        let request = active.request;
        if !cancelled {
            self.global_search = Some(active);
        }
        match result {
            Ok(_) => self.account.emit(snapshot).await,
            // A certified failed read may be retried only by an explicit new
            // request. Returning Timeout to the outer account loop would
            // tear down the worker (even after a terminal manual retry).
            Err(error @ (Failure::Busy | Failure::Timeout | Failure::Slow)) => {
                self.account.emit(snapshot).await?;
                self.account
                    .emit(Event::GlobalSearchFailed {
                        scope,
                        search,
                        request,
                        error,
                        retryable,
                    })
                    .await
            }
            Err(error) => {
                if cancelled {
                    self.account.emit(snapshot).await?;
                }
                // FloodWait and hard auth/protocol failures keep the existing
                // account-wide error/deadline policy. No implicit retry.
                Err(error)
            }
        }
    }

    pub(super) async fn cancel_global_search(
        &mut self,
        scope: Scope,
        search: u64,
        request: u64,
        ticket: &Weak<()>,
    ) -> Result<(), Failure> {
        let Some(mut active) = self.global_search.take() else {
            return Err(Failure::Stale);
        };
        if !active.matching(scope, search, request, ticket) {
            self.global_search = Some(active);
            return Err(Failure::Stale);
        }
        active.request = request;
        active.state.cancel();
        self.account.emit(active.snapshot()).await
    }

    pub(super) async fn global_search_reset(&mut self) -> Result<(), Failure> {
        let Some(mut active) = self.global_search.take() else {
            return Ok(());
        };
        active.state.cancel();
        if active.lease.strong_count() != 0 {
            self.account.emit(active.snapshot()).await?;
        }
        Ok(())
    }

    /// Keep a single update bounded and preserve exact search/request identity.
    async fn global_search_changed(&mut self, before: (usize, Status)) -> Result<(), Failure> {
        let Some(active) = self.global_search.as_ref() else {
            return Ok(());
        };
        if active.lease.strong_count() == 0 {
            self.global_search = None;
            return Ok(());
        }
        if active.footprint() != before {
            self.account.emit(active.snapshot()).await?;
        }
        if self
            .global_search
            .as_ref()
            .is_some_and(|a| a.state.status() == Status::Cancelled)
        {
            self.global_search = None;
        }
        Ok(())
    }

    pub(super) async fn global_search_deleted(
        &mut self,
        peer: Option<PeerId>,
        ids: &[i32],
    ) -> Result<(), Failure> {
        let Some(active) = self.global_search.as_mut() else {
            return Ok(());
        };
        let before = active.footprint();
        active.state.deleted(active.scope, peer, ids);
        self.global_search_changed(before).await
    }

    pub(super) async fn global_search_revoke_peer(&mut self, peer: PeerId) -> Result<(), Failure> {
        let Some(active) = self.global_search.as_mut() else {
            return Ok(());
        };
        let before = active.footprint();
        active.state.revoke_peer(active.scope, peer);
        self.global_search_changed(before).await
    }

    pub(super) async fn global_search_peer_event(&mut self, event: &Event) -> Result<(), Failure> {
        let Some(active) = self.global_search.as_mut() else {
            return Ok(());
        };
        let before = active.footprint();
        match event {
            Event::Sharing(rows) => {
                for (peer, closed) in rows {
                    if *closed {
                        active.state.revoke_peer(active.scope, *peer);
                    }
                }
            }
            Event::Groups(rows) => {
                for (peer, info) in rows {
                    if !group_allowed(info) {
                        active.state.revoke_peer(active.scope, *peer);
                    }
                }
            }
            _ => return Ok(()),
        }
        self.global_search_changed(before).await
    }

    pub(super) async fn global_search_recheck(&mut self, owner: i64) -> Result<(), Failure> {
        let Some(mut active) = self.global_search.take() else {
            return Ok(());
        };
        let before = active.footprint();
        self.prune_search(owner, &mut active);
        self.global_search = Some(active);
        self.global_search_changed(before).await
    }

    /// Apply stricter/newly withheld message observations after the common
    /// restriction overlay. A late global page cannot revive those row IDs.
    pub(super) async fn global_search_restrictions<'a>(
        &mut self,
        updates: impl Iterator<Item = &'a e::Update>,
    ) -> Result<(), Failure> {
        let Some(active) = self.global_search.as_mut() else {
            return Ok(());
        };
        let before = active.footprint();
        for update in updates {
            let raw = match update {
                e::Update::NewMessage(u) => &u.message,
                e::Update::EditMessage(u) => &u.message,
                e::Update::NewChannelMessage(u) => &u.message,
                e::Update::EditChannelMessage(u) => &u.message,
                _ => continue,
            };
            if !actor::ordinary(raw) {
                let (peer, id) = chats::row_key(raw);
                let Some(peer) = peer else {
                    active.state.cancel();
                    break;
                };
                let peer = chats::peer_id(peer)?;
                if id <= 0 {
                    active.state.cancel();
                    break;
                }
                active.state.deleted(active.scope, Some(peer), &[id]);
            }
        }
        self.global_search_changed(before).await
    }
}
