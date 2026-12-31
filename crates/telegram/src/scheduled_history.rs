// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only scheduled-message directory (TL layer 233).
//! Scheduled IDs are not ordinary history IDs and must never be passed to
//! History, Read, DeleteMessages, or navigation. This module is not registered
//! in the worker or desktop yet. A caller must own the current scope, ordered
//! update stream, current rights and screen visibility; see integration notes.

use crate::{
    Failure, GroupAction, GroupInfo, GroupKind, PeerId, Scope, chats, content::Restriction,
    wire::Wire,
};
use grammers_client::tl::{enums as e, functions as f};
use grammers_session::types::PeerInfo;
use std::{collections::BTreeMap, sync::Weak, time::Duration};

const MAX_ROWS: usize = 200;
const MAX_METADATA: usize = 10_000;
const READ_BUDGET: Duration = Duration::from_secs(12);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    User,
    Basic,
    Channel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    peer: PeerId,
    kind: Kind,
}

impl Target {
    fn new(peer: PeerId, owner: i64) -> Option<Self> {
        // Only ordinary direct chats and current ordinary groups; saved
        // reminders, secret chats, forum topics and paid channels are separate.
        if owner <= 0 || owner > 0xffffffffff || owner == peer.0 {
            return None;
        }
        let kind = if (1..=0xffffffffff).contains(&peer.0) {
            Kind::User
        } else if (-999_999_999_999..=-1).contains(&peer.0) {
            Kind::Basic
        } else if (-1_000_000_000_000 - 0xffffffffff..=-1_000_000_000_001).contains(&peer.0) {
            Kind::Channel
        } else {
            return None;
        };
        Some(Self { peer, kind })
    }

    fn request(self, input: e::InputPeer) -> Result<f::messages::GetScheduledHistory, Failure> {
        let matches = match (&input, self.kind) {
            (e::InputPeer::User(u), Kind::User) => u.user_id == self.peer.0,
            (e::InputPeer::Chat(c), Kind::Basic) => Some(c.chat_id) == self.peer.0.checked_neg(),
            (e::InputPeer::Channel(c), Kind::Channel) => {
                Some(c.channel_id)
                    == self
                        .peer
                        .0
                        .checked_neg()
                        .and_then(|id| id.checked_sub(1_000_000_000_000))
            }
            _ => false,
        };
        if !matches {
            return Err(Failure::UnknownPeer);
        }
        // There is no offset or limit in this TL function. Hash zero always
        // requests a full snapshot; NotModified is not an authoritative empty.
        Ok(f::messages::GetScheduledHistory {
            peer: input,
            hash: 0,
        })
    }
}

/// A distinct type; never use a scheduled ID for history or a read receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScheduledId(i32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) id: ScheduledId,
    pub(crate) date: i32,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) rows: Vec<Row>,
    // False means some rows were withheld, duplicated or not returned.
    // No raw count is exposed because it can disclose withheld entries.
    pub(crate) complete: bool,
}

fn allowed_user(raw: &e::User, peer: PeerId) -> bool {
    matches!(raw, e::User::User(u) if u.id == peer.0 && !u.is_self && !u.bot && !u.min && !u.deleted
        && !u.restricted && u.restriction_reason.is_none()
        && !u.contact_require_premium && u.send_paid_messages_stars.is_none())
}

fn readable_group(raw: &e::Chat, kind: Kind) -> bool {
    let GroupInfo::Active(g) = GroupInfo::project(raw) else {
        return false;
    };
    let expected_kind = match kind {
        Kind::Basic => g.kind == GroupKind::Group,
        Kind::Channel => matches!(
            g.kind,
            GroupKind::Supergroup | GroupKind::Broadcast | GroupKind::Gigagroup
        ),
        Kind::User => false,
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

fn exact_group(chats: &[e::Chat], target: Target) -> Result<&e::Chat, Failure> {
    if chats.len() > MAX_METADATA {
        return Err(Failure::Unsupported);
    }
    let mut matched = chats
        .iter()
        .filter(|c| PeerInfo::from(*c).id().bot_api_dialog_id() == Some(target.peer.0));
    let raw = matched.next().ok_or(Failure::Denied)?;
    if matched.next().is_some() || !readable_group(raw, target.kind) {
        return Err(Failure::Denied);
    }
    Ok(raw)
}

fn page_rights(users: &[e::User], groups: &[e::Chat], target: Target) -> Result<(), Failure> {
    if users.len().saturating_add(groups.len()) > MAX_METADATA {
        return Err(Failure::Unsupported);
    }
    // A reply may revoke previous rights, but absence of metadata cannot grant
    // them. The actor requires a full identity-matched proof before and after.
    if target.kind == Kind::User {
        let mut matched = users.iter().filter(|u| u.id() == target.peer.0);
        if let Some(raw) = matched.next()
            && (matched.next().is_some() || !allowed_user(raw, target.peer))
        {
            return Err(Failure::Denied);
        }
    } else {
        let mut matched = groups
            .iter()
            .filter(|c| PeerInfo::from(*c).id().bot_api_dialog_id() == Some(target.peer.0));
        if let Some(raw) = matched.next()
            && (matched.next().is_some() || !readable_group(raw, target.kind))
        {
            return Err(Failure::Denied);
        }
    }
    Ok(())
}

fn project(
    target: Target,
    response: &e::messages::Messages,
    known: &chats::PrivateRestrictions,
) -> Result<Snapshot, Failure> {
    let (rows, users, groups, mut complete) = match response {
        e::messages::Messages::Messages(p) if p.topics.is_empty() => {
            (&p.messages, &p.users, &p.chats, true)
        }
        e::messages::Messages::Slice(p) if p.topics.is_empty() && p.count >= 0 => (
            &p.messages,
            &p.users,
            &p.chats,
            !p.inexact
                && usize::try_from(p.count).ok() == Some(p.messages.len())
                && p.next_rate.is_none()
                && p.offset_id_offset.is_none()
                && p.search_flood.is_none(),
        ),
        _ => return Err(Failure::Unsupported),
    };
    page_rights(users, groups, target)?;
    if rows.len() > MAX_ROWS {
        // Do not truncate before checking duplicates: an unexamined stricter
        // copy could otherwise authorize a visible entry.
        return Ok(Snapshot {
            rows: Vec::new(),
            complete: false,
        });
    }
    let mut unique = BTreeMap::<i32, Option<Row>>::new();
    for raw in rows {
        let (peer, id) = chats::row_key(raw);
        // Any nameless/cross-peer/malformed row invalidates the response; never
        // reinterpret IDs into the requested conversation.
        if peer.and_then(|p| chats::peer_id(p).ok()) != Some(target.peer) || id <= 0 {
            return Err(Failure::Unsupported);
        }
        let row = match raw {
            e::Message::Message(m)
                if m.out
                    && m.date > 0
                    && !m.from_scheduled
                    && !m.offline
                    && !m.video_processing_pending
                    && m.saved_peer_id.is_none()
                    && m.paid_message_stars.is_none()
                    && m.suggested_post.is_none()
                    && !m.paid_suggested_post_stars
                    && !m.paid_suggested_post_ton
                    && m.restriction_reason.is_none()
                    && m.schedule_repeat_period.is_none()
                    && !Restriction::of_any(raw).any()
                    && !known
                        .get(&(target.peer.0, id))
                        .is_some_and(|(_, r)| r.any()) =>
            {
                Some(Row {
                    id: ScheduledId(id),
                    date: m.date,
                })
            }
            _ => None,
        };
        if row.is_none() {
            complete = false;
        }
        match unique.entry(id) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(row);
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                // Duplicate IDs are ambiguous even if both copies look ordinary.
                slot.insert(None);
                complete = false;
            }
        }
    }
    let mut rows: Vec<_> = unique.into_values().flatten().collect();
    rows.sort_unstable_by_key(|r| (r.date, r.id.0));
    Ok(Snapshot { rows, complete })
}

pub(crate) struct Directory {
    scope: Scope,
    target: Target,
    owner: i64,
    ticket: Weak<()>,
    snapshot: Option<Snapshot>,
}

impl Directory {
    pub(crate) fn new(scope: Scope, peer: PeerId, owner: i64, ticket: Weak<()>) -> Option<Self> {
        if ticket.strong_count() == 0 {
            return None;
        }
        Some(Self {
            scope,
            target: Target::new(peer, owner)?,
            owner,
            ticket,
            snapshot: None,
        })
    }

    fn admitted(&self, current: Scope, admitted: bool, owner: Option<i64>, waiting: usize) -> bool {
        current == self.scope
            && admitted
            && owner == Some(self.owner)
            && self.ticket.strong_count() > 0
            && waiting == 0
    }

    pub(crate) fn current(
        &mut self,
        current: Scope,
        admitted: bool,
        owner: Option<i64>,
        waiting: usize,
    ) -> Option<&Snapshot> {
        if !self.admitted(current, admitted, owner, waiting) {
            self.snapshot = None;
        }
        self.snapshot.as_ref()
    }

    pub(crate) fn invalidate(&mut self) {
        self.snapshot = None;
    }

    /// The caller validates ordered updates. Only the scheduled namespace
    /// invalidates this directory; ordinary deletions with the same numeric
    /// ID are not scheduled deletions. Missing identity revokes fail-closed.
    pub(crate) fn update(&mut self, update: &e::Update) -> bool {
        let peer = match update {
            e::Update::NewScheduledMessage(u) => chats::row_key(&u.message).0,
            e::Update::DeleteScheduledMessages(u) => Some(&u.peer),
            _ => return false,
        };
        if peer
            .and_then(|p| chats::peer_id(p).ok())
            .is_none_or(|p| p == self.target.peer)
        {
            self.invalidate();
            true
        } else {
            false
        }
    }

    async fn gate(&self, wire: &Wire, current: Scope, admitted: bool) -> Result<(), Failure> {
        tokio::task::yield_now().await;
        if !self.admitted(current, admitted, wire.session.owner()?, wire.waiting()) {
            return Err(Failure::Stale);
        }
        Ok(())
    }

    async fn rights(
        &self,
        wire: &Wire,
        current: Scope,
        admitted: bool,
    ) -> Result<e::InputPeer, Failure> {
        self.gate(wire, current, admitted).await?;
        let target = chats::resolve(wire, self.target.peer).await?;
        self.gate(wire, current, admitted).await?;
        let input: e::InputPeer = target.into();
        self.target.request(input.clone())?;
        match self.target.kind {
            Kind::User => {
                let e::users::UserFull::Full(full) = wire
                    .checked(&f::users::GetFullUser { id: target.into() })
                    .await?;
                self.gate(wire, current, admitted).await?;
                let e::UserFull::Full(info) = full.full_user;
                let e::PeerSettings::Settings(settings) = &info.settings;
                let mut found = full.users.iter().filter(|u| u.id() == self.target.peer.0);
                if full.users.len() > MAX_METADATA
                    || !found
                        .next()
                        .is_some_and(|u| allowed_user(u, self.target.peer))
                    || found.next().is_some()
                    || info.id != self.target.peer.0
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
            }
            Kind::Basic => {
                let chat_id = self.target.peer.0.checked_neg().ok_or(Failure::Denied)?;
                let e::messages::ChatFull::Full(full) =
                    wire.checked(&f::messages::GetFullChat { chat_id }).await?;
                self.gate(wire, current, admitted).await?;
                exact_group(&full.chats, self.target)?;
                let e::ChatFull::Full(info) = full.full_chat else {
                    return Err(Failure::Denied);
                };
                let e::ChatParticipants::Participants(participants) = info.participants else {
                    return Err(Failure::Denied);
                };
                if info.id != chat_id
                    || info.ttl_period.is_some()
                    || participants.chat_id != chat_id
                    || participants.participants.len() > MAX_METADATA
                    || participants
                        .participants
                        .iter()
                        .filter(|p| match p {
                            e::ChatParticipant::Participant(p) => p.user_id == self.owner,
                            e::ChatParticipant::Creator(p) => p.user_id == self.owner,
                            e::ChatParticipant::Admin(p) => p.user_id == self.owner,
                        })
                        .count()
                        != 1
                {
                    return Err(Failure::Denied);
                }
            }
            Kind::Channel => {
                let e::messages::ChatFull::Full(full) = wire
                    .checked(&f::channels::GetFullChannel {
                        channel: target.into(),
                    })
                    .await?;
                self.gate(wire, current, admitted).await?;
                let e::Chat::Channel(chat) = exact_group(&full.chats, self.target)? else {
                    return Err(Failure::Denied);
                };
                let e::ChatFull::ChannelFull(info) = full.full_chat else {
                    return Err(Failure::Denied);
                };
                if info.id != chat.id || info.ttl_period.is_some() {
                    return Err(Failure::Denied);
                }
            }
        }
        self.gate(wire, current, admitted).await?;
        Ok(input)
    }

    /// Explicit one-shot bounded read; never retries or sends a mutation.
    /// Drop any previous snapshot before awaiting server evidence. Final rights
    /// and queued-update gates are mandatory; the caller must reserve delivery
    /// and recheck the same gate before publishing to the UI.
    pub(crate) async fn refresh(
        &mut self,
        wire: &Wire,
        current: Scope,
        admitted: bool,
        known: &chats::PrivateRestrictions,
    ) -> Result<(), Failure> {
        self.invalidate();
        let snapshot = wire
            .within(READ_BUDGET, self.read(wire, current, admitted, known))
            .await?;
        self.gate(wire, current, admitted).await?;
        self.snapshot = Some(snapshot);
        Ok(())
    }

    async fn read(
        &self,
        wire: &Wire,
        current: Scope,
        admitted: bool,
        known: &chats::PrivateRestrictions,
    ) -> Result<Snapshot, Failure> {
        let input = self.rights(wire, current, admitted).await?;
        let request = self.target.request(input.clone())?;
        let response = wire.checked(&request).await?;
        self.gate(wire, current, admitted).await?;
        let snapshot = project(self.target, &response, known)?;
        if self.rights(wire, current, admitted).await? != input {
            return Err(Failure::Changed);
        }
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AccountId;
    use grammers_client::tl::{Deserializable, Serializable, types as t};
    use std::sync::Arc;
    fn target() -> Target {
        Target::new(PeerId(6), 5).unwrap()
    }
    fn scope(n: u64) -> Scope {
        Scope {
            account: AccountId(1),
            generation: n,
        }
    }
    fn row(id: i32, date: i32) -> t::Message {
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&id.to_le_bytes());
        bare.extend_from_slice(&e::Peer::User(t::PeerUser { user_id: 6 }).to_bytes());
        bare.extend_from_slice(&date.to_le_bytes());
        bare.extend_from_slice(&"fixture".to_owned().to_bytes());
        let mut m = t::Message::from_bytes(&bare).unwrap();
        m.out = true;
        m
    }
    fn page(rows: Vec<e::Message>) -> e::messages::Messages {
        t::messages::Messages {
            messages: rows,
            topics: vec![],
            chats: vec![],
            users: vec![],
        }
        .into()
    }
    #[test]
    fn exact_typed_read_has_no_offset_or_hash_cache() {
        let input = e::InputPeer::User(t::InputPeerUser {
            user_id: 6,
            access_hash: 9,
        });
        let r = target().request(input.clone()).unwrap();
        assert_eq!(r.hash, 0);
        assert_eq!(r.peer, input);
        assert_eq!(
            target().request(t::InputPeerChat { chat_id: 6 }.into()),
            Err(Failure::UnknownPeer)
        );
        assert!(Target::new(PeerId(5), 5).is_none());
        assert!(Target::new(PeerId(0), 5).is_none());
    }
    #[test]
    fn empty_is_distinct_from_unknown_and_over_budget() {
        let s = project(target(), &page(vec![]), &Default::default()).unwrap();
        assert!(s.complete && s.rows.is_empty());
        assert_eq!(
            project(
                target(),
                &t::messages::MessagesNotModified { count: 0 }.into(),
                &Default::default()
            ),
            Err(Failure::Unsupported)
        );
        let s = project(
            target(),
            &page((1..=201).map(|id| row(id, 123).into()).collect()),
            &Default::default(),
        )
        .unwrap();
        assert!(!s.complete && s.rows.is_empty());
    }
    #[test]
    fn duplicate_stricter_paid_ttl_and_foreign_rows_never_admitted() {
        let mut ttl = row(2, 20);
        ttl.ttl_period = Some(1);
        let mut paid = row(3, 10);
        paid.paid_message_stars = Some(1);
        let mut inbound = row(4, 10);
        inbound.out = false;
        let mut protected = row(1, 10);
        protected.noforwards = true;
        let s = project(
            target(),
            &page(vec![
                row(1, 10).into(),
                protected.into(),
                ttl.into(),
                paid.into(),
                inbound.into(),
                row(5, 90).into(),
                row(6, 80).into(),
            ]),
            &Default::default(),
        )
        .unwrap();
        assert!(!s.complete);
        assert_eq!(
            s.rows.iter().map(|r| r.id.0).collect::<Vec<_>>(),
            vec![6, 5]
        );
        let mut foreign = row(7, 10);
        foreign.peer_id = t::PeerUser { user_id: 7 }.into();
        assert_eq!(
            project(target(), &page(vec![foreign.into()]), &Default::default()),
            Err(Failure::Unsupported)
        );
    }
    #[test]
    fn scope_queue_and_weak_ticket_revoke_before_publish() {
        let strong = Arc::new(());
        let mut d = Directory::new(scope(1), PeerId(6), 5, Arc::downgrade(&strong)).unwrap();
        let snapshot = project(
            target(),
            &page(vec![row(7, 10).into()]),
            &Default::default(),
        )
        .unwrap();
        for (s, allowed, owner, waiting) in [
            (scope(2), true, Some(5), 0),
            (scope(1), false, Some(5), 0),
            (scope(1), true, Some(7), 0),
            (scope(1), true, Some(5), 1),
        ] {
            d.snapshot = Some(snapshot.clone());
            assert!(d.current(s, allowed, owner, waiting).is_none());
        }
        d.snapshot = Some(snapshot);
        drop(strong);
        assert!(d.current(scope(1), true, Some(5), 0).is_none());
    }
    #[test]
    fn scheduled_delta_invalidates_only_matching_namespace() {
        let strong = Arc::new(());
        let mut d = Directory::new(scope(1), PeerId(6), 5, Arc::downgrade(&strong)).unwrap();
        d.snapshot = Some(
            project(
                target(),
                &page(vec![row(7, 10).into()]),
                &Default::default(),
            )
            .unwrap(),
        );
        assert!(
            !d.update(
                &t::UpdateDeleteMessages {
                    messages: vec![7],
                    pts: 1,
                    pts_count: 1
                }
                .into()
            )
        );
        assert!(
            !d.update(
                &t::UpdateDeleteScheduledMessages {
                    peer: t::PeerUser { user_id: 7 }.into(),
                    messages: vec![7],
                    sent_messages: None
                }
                .into()
            )
        );
        assert!(d.current(scope(1), true, Some(5), 0).is_some());
        assert!(
            d.update(
                &t::UpdateDeleteScheduledMessages {
                    peer: t::PeerUser { user_id: 6 }.into(),
                    messages: vec![7],
                    sent_messages: None
                }
                .into()
            )
        );
        assert!(d.current(scope(1), true, Some(5), 0).is_none());
    }
}
