// SPDX-License-Identifier: GPL-3.0-or-later
//! Scoped read-only pin-bar worker adapter.
//! The caller owns the current authenticated Scope, the ordered update stream,
//! the known restrictions and the desktop's visibility policy. Never hold a
//! strong view ticket across an await and never mark history as read.
//! Only bounded admitted text previews, no raw totals, media or mutation RPCs leave
//! this adapter. A visible panel may explicitly refresh after a delta/failure.

use super::{
    Delta, Key, Kind, Pins, Snapshot, UpdateKind,
    wire::{self, Pages, Step},
};
use crate::{
    Failure, GroupAction, GroupInfo, GroupKind, MessageId, PeerId, PinPreview, Scope, chats,
    content::Restriction,
    wire::{CheckedReadError, Wire},
};
use grammers_client::tl::{enums as e, functions as f};
use grammers_session::types::PeerInfo;
use std::{sync::Weak, time::Duration};

const READ_BUDGET: Duration = Duration::from_secs(12);

pub(crate) struct Actor {
    scope: Scope,
    peer: PeerId,
    owner: i64,
    ticket: Weak<()>,
    pins: Pins,
    previews: Vec<PinPreview>,
}

pub(crate) fn key(scope: Scope, peer: PeerId) -> Option<Key> {
    let kind = if peer.0 > 0 {
        Kind::User
    } else if peer.0 > -1_000_000_000_000 {
        Kind::BasicGroup
    } else {
        Kind::Channel
    };
    Key::new(scope.account.0, scope.generation, peer.0, kind)
}

// An unsupported or unverified payload belongs to this read, not to the
// connection. Transport/auth failures keep their original classification.
fn read_error(error: CheckedReadError) -> Failure {
    match error {
        CheckedReadError::Transport(error) => error,
        CheckedReadError::Payload(_) => Failure::Unconfirmed,
    }
}

fn semantic(error: Failure) -> Failure {
    if error == Failure::Protocol {
        Failure::Unconfirmed
    } else {
        error
    }
}

fn preview(
    raw: &e::Message,
    peer: PeerId,
    known: &chats::PrivateRestrictions,
) -> Option<PinPreview> {
    let e::Message::Message(m) = raw else {
        return None;
    };
    if !visible(raw, known) || chats::peer_id(&m.peer_id).ok()? != peer {
        return None;
    }
    // Never reveal hidden text (including spoiler captions). A media-only
    // pin receives the normal generic label and remains navigable by its ID.
    let hidden = m.media.is_some()
        || m.entities.as_ref().is_some_and(|entities| {
            entities
                .iter()
                .any(|e| matches!(e, e::MessageEntity::Spoiler(_)))
        });
    let text = if hidden {
        String::new()
    } else {
        crate::authors::one_line(&m.message, 160)
    };
    Some(PinPreview {
        id: MessageId(m.id),
        text,
    })
}

fn transient(error: &Failure) -> bool {
    matches!(
        error,
        Failure::Timeout | Failure::Slow | Failure::FloodWait(_)
    )
}

fn allowed_user(raw: &e::User, peer: PeerId) -> bool {
    matches!(raw, e::User::User(u)
        if u.id == peer.0 && !u.is_self && !u.bot && !u.min && !u.deleted
        && !u.restricted && u.restriction_reason.is_none()
        && !u.contact_require_premium && u.send_paid_messages_stars.is_none())
}

fn readable_group(raw: &e::Chat, kind: Kind) -> bool {
    let GroupInfo::Active(g) = GroupInfo::project(raw) else {
        return false;
    };
    let expected_kind = match kind {
        Kind::User => false,
        Kind::BasicGroup => g.kind == GroupKind::Group,
        Kind::Channel => matches!(
            g.kind,
            GroupKind::Supergroup | GroupKind::Broadcast | GroupKind::Gigagroup
        ),
    };
    expected_kind
        && !g.protected
        && !g.community
        && g.role.is_some()
        && [&g.personal, &g.defaults]
            .into_iter()
            .flatten()
            .all(|limits| !limits.actions.contains(&GroupAction::ViewMessages))
}

fn exact_group(chats: &[e::Chat], peer: PeerId, kind: Kind) -> Result<&e::Chat, Failure> {
    if chats.len() > 10_000 {
        return Err(Failure::Protocol);
    }
    let mut matched = chats
        .iter()
        .filter(|c| PeerInfo::from(*c).id().bot_api_dialog_id() == Some(peer.0));
    let raw = matched.next().ok_or(Failure::Unconfirmed)?;
    if matched.next().is_some() {
        return Err(Failure::Unconfirmed);
    }
    if !readable_group(raw, kind) {
        return Err(Failure::Denied);
    }
    Ok(raw)
}

pub(crate) fn visible(raw: &e::Message, known: &chats::PrivateRestrictions) -> bool {
    let e::Message::Message(m) = raw else {
        return false;
    };
    let Ok(peer) = chats::peer_id(&m.peer_id) else {
        return false;
    };
    m.id > 0
        && m.date >= 0
        && !m.offline
        && !m.from_scheduled
        && m.saved_peer_id.is_none()
        && m.paid_message_stars.is_none()
        && !Restriction::of_any(raw).any()
        && !known.get(&(peer.0, m.id)).is_some_and(|(_, r)| r.any())
}

/// A page can revoke evidence, but missing participants do not grant rights.
/// A full rights read is still required before and after the bounded search.
fn page_rights(response: &e::messages::Messages, peer: PeerId, kind: Kind) -> Result<(), Failure> {
    let (users, chats) = match response {
        e::messages::Messages::Messages(p) => (&p.users, &p.chats),
        e::messages::Messages::Slice(p) => (&p.users, &p.chats),
        e::messages::Messages::ChannelMessages(p) if kind == Kind::Channel => (&p.users, &p.chats),
        _ => return Err(Failure::Protocol),
    };
    if users.len().saturating_add(chats.len()) > 10_000 {
        return Err(Failure::Protocol);
    }
    if kind == Kind::User {
        let mut matching = users.iter().filter(|u| u.id() == peer.0);
        if let Some(raw) = matching.next() {
            if matching.next().is_some() {
                return Err(Failure::Unconfirmed);
            }
            if !allowed_user(raw, peer) {
                return Err(Failure::Denied);
            }
        }
    } else {
        let mut matching = chats
            .iter()
            .filter(|c| PeerInfo::from(*c).id().bot_api_dialog_id() == Some(peer.0));
        if let Some(raw) = matching.next() {
            if matching.next().is_some() {
                return Err(Failure::Unconfirmed);
            }
            if !readable_group(raw, kind) {
                return Err(Failure::Denied);
            }
        }
    }
    Ok(())
}

impl Actor {
    pub(crate) fn new(scope: Scope, peer: PeerId, owner: i64, ticket: Weak<()>) -> Option<Self> {
        if owner <= 0 || owner > 0xffffffffff || ticket.strong_count() == 0 || owner == peer.0 {
            return None;
        }
        Some(Self {
            scope,
            peer,
            owner,
            ticket,
            pins: Pins::new(key(scope, peer)?),
            previews: Vec::new(),
        })
    }

    fn admitted(&self, current: Scope, admitted: bool) -> bool {
        current == self.scope && admitted && self.ticket.strong_count() > 0
    }

    fn observed(
        &self,
        current: Scope,
        admitted: bool,
        owner: Option<i64>,
        waiting: usize,
    ) -> Result<(), Failure> {
        if !self.admitted(current, admitted) || owner != Some(self.owner) || waiting != 0 {
            return Err(Failure::Stale);
        }
        Ok(())
    }

    /// The ordered worker owns the queue. Do not publish provisional IDs over
    /// an incoming deletion, protection or auth update which has not run yet.
    /// The caller also rejects unresolved difference/history-reset barriers.
    async fn gate(&self, wire: &Wire, current: Scope, admitted: bool) -> Result<(), Failure> {
        tokio::task::yield_now().await;
        self.observed(current, admitted, wire.session.owner()?, wire.waiting())
    }

    pub(crate) fn revoke(&mut self) {
        self.pins.revoke();
        self.previews.clear();
    }

    pub(crate) fn previews(&self, ids: &[MessageId]) -> Vec<PinPreview> {
        ids.iter()
            .filter_map(|id| self.previews.iter().find(|r| r.id == *id).cloned())
            .collect()
    }

    pub(crate) fn snapshot(&mut self, current: Scope, admitted: bool) -> Option<&Snapshot> {
        let allowed = self.admitted(current, admitted);
        let key = self.pins.key;
        self.pins.shown(key, allowed)
    }

    pub(crate) fn needs_refresh(&self) -> bool {
        self.pins.needs_refresh()
    }

    /// The caller passes only ordered, authenticated updates. Grammers uses an
    /// empty delete update for pts accounting; it must not invalidate pins.
    pub(crate) fn update(
        &mut self,
        current: Scope,
        admitted: bool,
        raw: &e::Update,
    ) -> Result<bool, Failure> {
        if !self.admitted(current, admitted) {
            self.revoke();
            return Ok(false);
        }
        if matches!(raw, e::Update::DeleteMessages(u) if u.messages.is_empty())
            || matches!(raw, e::Update::DeleteChannelMessages(u) if u.messages.is_empty())
        {
            return Ok(false);
        }
        let result = wire::update(
            &mut self.pins,
            key(current, self.peer).ok_or(Failure::Stale)?,
            true,
            raw,
        );
        self.prune_previews();
        result
    }

    fn prune_previews(&mut self) {
        let key = self.pins.key;
        if let Some(snapshot) = self.pins.shown(key, true) {
            self.previews
                .retain(|row| snapshot.ids().contains(&row.id.0));
        } else {
            self.previews.clear();
        }
    }

    /// The account already processed and validated ordered deletion events.
    /// No peer on an ordinary delete means account-wide ordinary IDs, NOT channels.
    pub(crate) fn deleted(
        &mut self,
        current: Scope,
        admitted: bool,
        peer: Option<PeerId>,
        ids: &[i32],
    ) -> bool {
        if !self.admitted(current, admitted) {
            self.revoke();
            return false;
        }
        if ids.is_empty()
            || peer.is_some_and(|p| p != self.peer)
            || peer.is_none() && self.pins.key.kind == Kind::Channel
        {
            return false;
        }
        let key = self.pins.key;
        let kind = if key.kind == Kind::Channel {
            UpdateKind::Channel
        } else {
            UpdateKind::Ordinary
        };
        let changed = self.pins.apply_delta(key, kind, Delta::Delete, ids);
        self.prune_previews();
        changed
    }

    /// A known newly hidden/withdrawn/protected row must disappear immediately.
    /// The caller supplies the exact authenticated peer and positive ID.
    pub(crate) fn redact(&mut self, current: Scope, admitted: bool, peer: PeerId, id: i32) -> bool {
        if !self.admitted(current, admitted) {
            self.revoke();
            return false;
        }
        if peer != self.peer {
            return false;
        }
        let kind = if self.pins.key.kind == Kind::Channel {
            UpdateKind::Channel
        } else {
            UpdateKind::Ordinary
        };
        let key = self.pins.key;
        let changed = self.pins.apply_delta(key, kind, Delta::Delete, &[id]);
        self.prune_previews();
        changed
    }

    async fn rights(
        &self,
        wire: &Wire,
        current: Scope,
        admitted: bool,
    ) -> Result<e::InputPeer, Failure> {
        self.gate(wire, current, admitted).await?;
        let target = chats::resolve(wire, self.peer).await?;
        self.gate(wire, current, admitted).await?;
        let input: e::InputPeer = target.into();
        // Validate the resolved kind & ID even before fetching full rights.
        wire::request(self.pins.key, input.clone(), 0).map_err(semantic)?;
        match self.pins.key.kind {
            Kind::User => {
                let e::users::UserFull::Full(full) = wire
                    .checked_read_origin(&f::users::GetFullUser { id: target.into() })
                    .await
                    .map_err(read_error)?;
                self.gate(wire, current, admitted).await?;
                let e::UserFull::Full(info) = full.full_user;
                let e::PeerSettings::Settings(settings) = &info.settings;
                let mut matching = full.users.iter().filter(|u| u.id() == self.peer.0);
                let matched = matching.next();
                let unique = matching.next().is_none();
                // Publish a positively matched current closed sharing fact
                // even when that fact itself refuses this pinned read. Do not
                // grant open authority from an otherwise inadmissible user.
                if full.users.len() <= 10_000
                    && unique
                    && info.id == self.peer.0
                    && matches!(matched, Some(e::User::User(u)) if !u.min)
                    && (info.noforwards_my_enabled || info.noforwards_peer_enabled)
                {
                    wire.sharing.full(&info);
                }
                if full.users.len() > 10_000
                    || !unique
                    || info.id != self.peer.0
                    || !matches!(matched, Some(e::User::User(u)) if !u.min)
                {
                    return Err(Failure::Unconfirmed);
                }
                if !matched.is_some_and(|u| allowed_user(u, self.peer))
                    || info.blocked
                    || info.bot_info.is_some()
                    || info.contact_require_premium
                    || info.noforwards_my_enabled
                    || info.noforwards_peer_enabled
                    || info.ttl_period.is_some()
                    || info.send_paid_messages_stars.is_some()
                    || settings.charge_paid_message_stars.is_some()
                {
                    return Err(Failure::Denied);
                }
                // Authoritative current sharing fact, consumed by the account
                // before emitting IDs. No content or read receipt is emitted.
                wire.sharing.full(&info);
            }
            Kind::BasicGroup => {
                let chat_id = self.peer.0.checked_neg().ok_or(Failure::Denied)?;
                let e::messages::ChatFull::Full(full) = wire
                    .checked_read_origin(&f::messages::GetFullChat { chat_id })
                    .await
                    .map_err(read_error)?;
                self.gate(wire, current, admitted).await?;
                exact_group(&full.chats, self.peer, Kind::BasicGroup).map_err(semantic)?;
                let e::ChatFull::Full(info) = full.full_chat else {
                    return Err(Failure::Unconfirmed);
                };
                if info.id != chat_id {
                    return Err(Failure::Unconfirmed);
                }
                if info.ttl_period.is_some() {
                    return Err(Failure::Denied);
                }
                let e::ChatParticipants::Participants(participants) = info.participants else {
                    return Err(Failure::Unconfirmed);
                };
                if participants.chat_id != chat_id || participants.participants.len() > 10_000 {
                    return Err(Failure::Unconfirmed);
                }
                let members = participants
                    .participants
                    .iter()
                    .filter(|p| match p {
                        e::ChatParticipant::Participant(p) => p.user_id == self.owner,
                        e::ChatParticipant::Creator(p) => p.user_id == self.owner,
                        e::ChatParticipant::Admin(p) => p.user_id == self.owner,
                    })
                    .count();
                match members {
                    0 => return Err(Failure::Denied),
                    1 => (),
                    _ => return Err(Failure::Unconfirmed),
                }
            }
            Kind::Channel => {
                let channel = target.into();
                let e::messages::ChatFull::Full(full) = wire
                    .checked_read_origin(&f::channels::GetFullChannel { channel })
                    .await
                    .map_err(read_error)?;
                self.gate(wire, current, admitted).await?;
                let e::Chat::Channel(chat) =
                    exact_group(&full.chats, self.peer, Kind::Channel).map_err(semantic)?
                else {
                    return Err(Failure::Unconfirmed);
                };
                let e::ChatFull::ChannelFull(info) = full.full_chat else {
                    return Err(Failure::Unconfirmed);
                };
                if info.id != chat.id {
                    return Err(Failure::Unconfirmed);
                }
                if info.ttl_period.is_some() {
                    return Err(Failure::Denied);
                }
            }
        }
        self.gate(wire, current, admitted).await?;
        Ok(input)
    }

    /// At most three 50-row typed read-only pages; no retry or read receipt.
    /// The real worker supplies current policy and keeps the weak ticket revocable.
    /// On a transient page failure retain only already admitted IDs, never
    /// expose a new candidate until the final rights check succeeds.
    pub(crate) async fn refresh(
        &mut self,
        wire: &Wire,
        current: Scope,
        admitted: bool,
        known: &chats::PrivateRestrictions,
    ) -> Result<(), Failure> {
        match tokio::time::timeout(
            READ_BUDGET,
            self.refresh_inner(wire, current, admitted, known),
        )
        .await
        {
            Ok(result) => result,
            Err(_) => {
                // A provisional final projection has no pending ticket. Do
                // not expose it if the final rights read exhausted the budget.
                if let Some(ticket) = self.pins.pending
                    && self.gate(wire, current, admitted).await.is_ok()
                {
                    self.pins.fail(ticket);
                    self.prune_previews();
                } else {
                    self.revoke();
                }
                Err(Failure::Timeout)
            }
        }
    }

    async fn refresh_inner(
        &mut self,
        wire: &Wire,
        current: Scope,
        admitted: bool,
        known: &chats::PrivateRestrictions,
    ) -> Result<(), Failure> {
        let input = match self.rights(wire, current, admitted).await {
            Ok(input) => input,
            Err(error) => {
                self.revoke();
                return Err(error);
            }
        };
        let key = self.pins.key;
        let mut pages = Pages::start(&mut self.pins, key, true).ok_or(Failure::Stale)?;
        let mut offset = 0;
        let mut previews = Vec::new();
        loop {
            let result = async {
                self.gate(wire, current, admitted).await?;
                let request = wire::request(key, input.clone(), offset).map_err(semantic)?;
                let response = wire.checked_read_origin(&request).await.map_err(|error| {
                    match read_error(error) {
                        Failure::Denied | Failure::UnknownPeer | Failure::Changed => {
                            Failure::Unconfirmed
                        }
                        other => other,
                    }
                })?;
                self.gate(wire, current, admitted).await?;
                page_rights(&response, self.peer, key.kind).map_err(semantic)?;
                // Accept the validated page before another await, so any
                // newly hidden row is removed from the previous snapshot now.
                let step = pages
                    .accept(&mut self.pins, key, true, offset, &response, |raw| {
                        visible(raw, known)
                    })
                    .map_err(semantic)?;
                let rows = match &response {
                    e::messages::Messages::Messages(p) => &p.messages,
                    e::messages::Messages::Slice(p) => &p.messages,
                    e::messages::Messages::ChannelMessages(p) => &p.messages,
                    _ => return Err(Failure::Unconfirmed),
                };
                previews.extend(
                    rows.iter()
                        .filter_map(|raw| preview(raw, self.peer, known))
                        .filter(|row| pages.admitted(row.id.0)),
                );
                Ok(step)
            }
            .await;
            match result {
                Ok(step) => {
                    // Verify rights again between pages and before returning
                    // the final projection. The worker exclusively borrows
                    // this actor; no provisional final IDs can be emitted.
                    match self.rights(wire, current, admitted).await {
                        Ok(current_input) if current_input == input => (),
                        Ok(_) => {
                            self.revoke();
                            return Err(Failure::Changed);
                        }
                        Err(error) => {
                            if step != Step::Finished
                                && transient(&error)
                                && self.gate(wire, current, admitted).await.is_ok()
                            {
                                pages.fail(&mut self.pins, key, true);
                                self.prune_previews();
                            } else {
                                self.revoke();
                            }
                            return Err(error);
                        }
                    }
                    match step {
                        Step::Continue(next) => offset = next,
                        Step::Finished => {
                            self.previews = previews;
                            self.prune_previews();
                            return Ok(());
                        }
                    }
                }
                Err(error) => {
                    // Only a certified transient read failure under the still
                    // current lease can preserve the last validated snapshot.
                    if transient(&error) && self.gate(wire, current, admitted).await.is_ok() {
                        pages.fail(&mut self.pins, key, true);
                        self.prune_previews();
                    } else {
                        self.revoke();
                    }
                    return Err(error);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AccountId;
    use grammers_client::tl::types as t;
    use std::sync::Arc;
    fn scope(n: u64) -> Scope {
        Scope {
            account: AccountId(1),
            generation: n,
        }
    }
    fn actor(peer: i64) -> (Arc<()>, Actor) {
        let ticket = Arc::new(());
        let mut actor = Actor::new(scope(1), PeerId(peer), 77, Arc::downgrade(&ticket)).unwrap();
        let k = actor.pins.key;
        let t = actor.pins.begin(k, true).unwrap();
        assert!(actor.pins.finish(t, &[9, 7], true));
        (ticket, actor)
    }
    fn remove(ids: Vec<i32>) -> e::Update {
        e::Update::DeleteMessages(t::UpdateDeleteMessages {
            messages: ids,
            pts: 2,
            pts_count: 1,
        })
    }
    #[test]
    fn pts_empty_delete_never_removes_bar_or_requests_refresh() {
        let (_ticket, mut a) = actor(42);
        assert!(!a.update(scope(1), true, &remove(vec![])).unwrap());
        assert_eq!(a.snapshot(scope(1), true).unwrap().ids(), &[9, 7]);
        assert!(!a.needs_refresh());
        assert!(a.update(scope(1), true, &remove(vec![7])).unwrap());
        assert_eq!(a.snapshot(scope(1), true).unwrap().ids(), &[9]);
        assert!(a.needs_refresh());
    }
    #[test]
    fn exact_channel_not_ordinary_and_late_scope_revoke() {
        let (_ticket, mut a) = actor(-1_000_000_000_004);
        assert!(!a.update(scope(1), true, &remove(vec![9])).unwrap());
        let delete = |channel_id| {
            e::Update::DeleteChannelMessages(t::UpdateDeleteChannelMessages {
                channel_id,
                messages: vec![9],
                pts: 3,
                pts_count: 1,
            })
        };
        assert!(!a.update(scope(1), true, &delete(5)).unwrap());
        assert!(a.update(scope(1), true, &delete(4)).unwrap());
        assert_eq!(a.snapshot(scope(1), true).unwrap().ids(), &[7]);
        assert!(a.snapshot(scope(2), true).is_none());
        assert!(a.snapshot(scope(1), true).is_none());
    }
    #[test]
    fn denied_view_dropped_ticket_and_known_redaction() {
        let (ticket, mut a) = actor(42);
        assert!(!a.redact(scope(1), true, PeerId(43), 9));
        assert!(a.redact(scope(1), true, PeerId(42), 9));
        assert_eq!(a.snapshot(scope(1), true).unwrap().ids(), &[7]);
        drop(ticket);
        assert!(!a.update(scope(1), true, &remove(vec![7])).unwrap());
        assert!(a.snapshot(scope(1), true).is_none());
        let (_ticket, mut a) = actor(42);
        assert!(a.snapshot(scope(1), false).is_none());
        assert!(a.snapshot(scope(1), true).is_none());
    }
    #[test]
    fn queued_update_denies_publish_and_transient_retention() {
        let (_ticket, a) = actor(42);
        assert!(a.observed(scope(1), true, Some(77), 0).is_ok());
        // Both normal and transient paths call the same gate; no queued
        // deletion or auth update may be outrun by the provisional result.
        for waiting in [1, 2, usize::MAX] {
            assert!(matches!(
                a.observed(scope(1), true, Some(77), waiting),
                Err(Failure::Stale)
            ));
        }
        assert!(matches!(
            a.observed(scope(1), true, Some(78), 0),
            Err(Failure::Stale)
        ));
    }
    #[test]
    fn rights_unknown_and_nontransient_errors_fail_closed() {
        assert!(!allowed_user(
            &e::User::Empty(t::UserEmpty { id: 42 }),
            PeerId(42)
        ));
        for e in [
            Failure::Denied,
            Failure::Revoked,
            Failure::Protocol,
            Failure::Changed,
            Failure::Server,
            Failure::Offline,
        ] {
            assert!(!transient(&e));
        }
        for e in [Failure::Timeout, Failure::Slow, Failure::FloodWait(4)] {
            assert!(transient(&e));
        }
    }
}
