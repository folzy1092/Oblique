// SPDX-License-Identifier: GPL-3.0-or-later
//! Direct-peer ordinary reaction mutation. UI chooses an absolute set; the
//! wire preflight proves the current own selection before any write.
use std::{sync::Weak, time::Duration};

use grammers_client::tl::{Identifiable, enums as e, functions as f, types as t};
use grammers_session::{
    Session,
    types::{PeerId as Id, PeerInfo},
};

use crate::{
    Failure, MessageId, PeerId, chats,
    reaction_counts::ORDINARY_REACTIONS,
    wire::{CheckedReadError, RpcFailure, Wire},
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Canonical ordinary chips (display spelling, count, mine).
    pub chips: Vec<(&'static str, i32, bool)>,
    /// Complete, known own set. Never inferred from a min or unsupported row.
    pub editable: bool,
}

impl Snapshot {
    pub fn own(&self) -> Vec<&'static str> {
        self.chips
            .iter()
            .filter_map(|&(emoji, _, mine)| mine.then_some(emoji))
            .collect()
    }
}

fn known(text: &str) -> Option<&'static str> {
    let text = if text == "❤" { "❤️" } else { text };
    ORDINARY_REACTIONS
        .iter()
        .copied()
        .find(|&emoji| emoji == text)
}

fn snapshot(raw: Option<&e::MessageReactions>) -> Snapshot {
    let Some(e::MessageReactions::Reactions(raw)) = raw else {
        return Snapshot {
            editable: true,
            ..Snapshot::default()
        };
    };
    if raw.min || raw.reactions_as_tags || raw.top_reactors.is_some() || raw.results.len() > 64 {
        return Snapshot::default();
    }
    let mut result = Snapshot {
        editable: true,
        ..Snapshot::default()
    };
    let mut orders = Vec::new();
    for e::ReactionCount::Count(entry) in &raw.results {
        let e::Reaction::Emoji(emoji) = &entry.reaction else {
            result.editable = false;
            continue;
        };
        let Some(name) = known(&emoji.emoticon) else {
            result.editable = false;
            continue;
        };
        if !(1..=2).contains(&entry.count) || result.chips.iter().any(|&(old, _, _)| old == name) {
            return Snapshot::default();
        }
        let mine = entry.chosen_order.is_some();
        if let Some(order) = entry.chosen_order {
            if order < 0 || orders.contains(&order) {
                return Snapshot::default();
            }
            orders.push(order);
        }
        result.chips.push((name, entry.count, mine));
    }
    result
}

/// Exact UI selection is a complete own set, not just an emoji count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Intent {
    shown: Vec<&'static str>,
    desired: Vec<&'static str>,
}

impl Intent {
    /// Only a toggle of a single ordinary emoji may produce a mutation.
    /// At the ordinary limit of one an unselected emoji replaces the old one.
    /// With more than one own reaction, only removing an existing one is safe.
    pub fn new(shown: &[&str], wanted: &str) -> Option<Self> {
        let wanted = known(wanted)?;
        if shown.len() > ORDINARY_REACTIONS.len() {
            return None;
        }
        let mut current = Vec::with_capacity(shown.len());
        for item in shown {
            let item = known(item)?;
            if current.contains(&item) {
                return None;
            }
            current.push(item);
        }
        let desired = if current.contains(&wanted) {
            current
                .iter()
                .copied()
                .filter(|&emoji| emoji != wanted)
                .collect()
        } else if current.len() <= 1 {
            vec![wanted]
        } else {
            return None;
        };
        Some(Self {
            shown: current,
            desired,
        })
    }

    pub(crate) fn matches(&self, snapshot: &Snapshot) -> bool {
        snapshot.editable && set_eq(&snapshot.own(), &self.shown)
    }
}

fn set_eq(left: &[&str], right: &[&str]) -> bool {
    left.len() == right.len() && left.iter().all(|emoji| right.contains(emoji))
}

fn eligible(raw: &t::Message, peer: PeerId, id: MessageId, owner: i64) -> bool {
    let sender = if raw.out { owner } else { peer.0 };
    matches!(&raw.peer_id, e::Peer::User(user) if user.user_id == peer.0)
        && raw.id == id.0
        && raw.id > 0
        && raw.date > 0
        && peer.0 != owner
        && !raw.post
        && !raw.from_scheduled
        && !raw.offline
        && !raw.legacy
        && raw.saved_peer_id.is_none()
        && !raw.paid_suggested_post_stars
        && !raw.paid_suggested_post_ton
        && raw.paid_message_stars.is_none()
        && raw.suggested_post.is_none()
        && raw.quick_reply_shortcut_id.is_none()
        && raw.schedule_repeat_period.is_none()
        && !chats::restricted(raw)
        && !raw.media_unread
        && raw.report_delivery_until_date.is_none()
        && !raw.entities.as_ref().is_some_and(|entities| {
            entities
                .iter()
                .any(|e| matches!(e, e::MessageEntity::Spoiler(_)))
        })
        && raw.reply_to.is_none()
        && crate::actions::text_kind(raw).ordinary()
        && raw
            .from_id
            .as_ref()
            .is_none_or(|id| matches!(id, e::Peer::User(user) if user.user_id == sender))
}

/// Current data for the exact target. No peer cache changes, no body retention.
fn direct_user(user: &t::User) -> Result<(), Failure> {
    if user.min {
        return Err(Failure::Unconfirmed);
    }
    if user.is_self
        || user.bot
        || user.deleted
        || user.restricted
        || user.restriction_reason.is_some()
        || user.contact_require_premium
        || user.send_paid_messages_stars.is_some()
    {
        return Err(Failure::Denied);
    }
    Ok(())
}

fn direct_rights(response: &e::users::UserFull, peer: PeerId) -> Result<(), Failure> {
    let e::users::UserFull::Full(full) = response;
    let e::UserFull::Full(info) = &full.full_user;
    if info.id != peer.0 || full.users.len().saturating_add(full.chats.len()) > 10_000 {
        return Err(Failure::Unconfirmed);
    }
    let mut matched = full.users.iter().filter(|u| u.id() == peer.0);
    let Some(e::User::User(user)) = matched.next() else {
        return Err(Failure::Unconfirmed);
    };
    if matched.next().is_some() {
        return Err(Failure::Unconfirmed);
    }
    direct_user(user)?;
    let e::PeerSettings::Settings(settings) = &info.settings;
    if info.blocked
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
    Ok(())
}

fn fresh(
    response: e::messages::Messages,
    peer: PeerId,
    id: MessageId,
    owner: i64,
) -> Result<Snapshot, Failure> {
    let e::messages::Messages::Messages(mut batch) = response else {
        return Err(Failure::Changed);
    };
    if batch.messages.len() != 1
        || batch
            .users
            .len()
            .saturating_add(batch.chats.len())
            .saturating_add(batch.topics.len())
            > 10_000
    {
        return Err(Failure::Changed);
    }
    let mut matched = batch.users.iter().filter(|u| u.id() == peer.0);
    if let Some(user) = matched.next() {
        if matched.next().is_some() {
            return Err(Failure::Unconfirmed);
        }
        let e::User::User(user) = user else {
            return Err(Failure::Unconfirmed);
        };
        direct_user(user)?;
    }
    let Some(e::Message::Message(row)) = batch.messages.pop() else {
        return Err(Failure::Changed);
    };
    if !eligible(&row, peer, id, owner) {
        return Err(Failure::Changed);
    }
    Ok(snapshot(row.reactions.as_ref()))
}

fn read_error(error: CheckedReadError) -> Failure {
    match error {
        CheckedReadError::Transport(error) => error,
        CheckedReadError::Payload(Failure::Unsupported) => Failure::Unsupported,
        CheckedReadError::Payload(_) => Failure::Unconfirmed,
    }
}

fn request(peer: e::InputPeer, id: MessageId, intent: &Intent) -> f::messages::SendReaction {
    let reaction = (!intent.desired.is_empty()).then(|| {
        intent
            .desired
            .iter()
            .map(|&emoji| {
                t::ReactionEmoji {
                    emoticon: if emoji == "❤️" {
                        "❤".into()
                    } else {
                        emoji.into()
                    },
                }
                .into()
            })
            .collect()
    });
    f::messages::SendReaction {
        big: false,
        add_to_recent: false,
        peer,
        msg_id: id.0,
        reaction,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Identical authoritative state already existed or fresh read changed.
    Changed(Snapshot),
    /// Matching full returned snapshot; only publish after actor authorization.
    Confirmed { snapshot: Snapshot, date: i32 },
    /// Server says same selection already exists. No fabricated counts.
    AlreadySet,
    /// Write reached the uncertainty boundary. Never retransmit automatically.
    Unconfirmed,
}

fn confirm(
    response: e::Updates,
    peer: PeerId,
    id: MessageId,
    owner: i64,
    intent: &Intent,
) -> Outcome {
    let (date, updates) = match response {
        e::Updates::UpdateShort(short) => (short.date, vec![short.update]),
        e::Updates::Updates(batch) => (batch.date, batch.updates),
        e::Updates::Combined(batch) => (batch.date, batch.updates),
        _ => return Outcome::Unconfirmed,
    };
    if date <= 0 || updates.len() > 1000 {
        return Outcome::Unconfirmed;
    }
    let mut found = None;
    for update in updates {
        let candidate = match update {
            e::Update::MessageReactions(update)
                if update.msg_id == id.0
                    && matches!(&update.peer, e::Peer::User(u) if u.user_id == peer.0) =>
            {
                if update.top_msg_id.is_some() || update.saved_peer_id.is_some() {
                    return Outcome::Unconfirmed;
                }
                snapshot(Some(&update.reactions))
            }
            e::Update::EditMessage(update) => {
                let e::Message::Message(row) = update.message else {
                    continue;
                };
                if row.id != id.0
                    || !matches!(&row.peer_id, e::Peer::User(u) if u.user_id == peer.0)
                {
                    continue;
                }
                if !eligible(&row, peer, id, owner) {
                    return Outcome::Unconfirmed;
                }
                snapshot(row.reactions.as_ref())
            }
            _ => continue,
        };
        if found.is_some() || !candidate.editable || !set_eq(&candidate.own(), &intent.desired) {
            return Outcome::Unconfirmed;
        }
        found = Some(candidate);
    }
    match found {
        Some(snapshot) => Outcome::Confirmed { snapshot, date },
        None => Outcome::Unconfirmed,
    }
}

/// Caller holds exact current sharing scope, eligible visible row and an
/// account-wide single in-flight fence; after unknown, deny another mutation
/// until an explicit fresh read. Recheck that scope after ordered recovery.
async fn preflight(
    wire: &Wire,
    peer: PeerId,
    id: MessageId,
    ticket: &Weak<()>,
    current: &impl Fn() -> bool,
) -> Result<(grammers_session::types::PeerRef, i64, Snapshot), Failure> {
    let live = || ticket.strong_count() > 0 && current();
    if !live() || !wire.mutation_clear() {
        return Err(Failure::Stale);
    }
    let owner = wire.session.owner()?.ok_or(Failure::Identity)?;
    let user = Id::user(peer.0).ok_or(Failure::UnknownPeer)?;
    if peer.0 == owner || id.0 <= 0 {
        return Err(Failure::Unsupported);
    }
    if !matches!(wire.session.peer(user).await?, Some(PeerInfo::User {
        id, bot: Some(false), is_self: Some(false), auth: Some(_)
    }) if id == peer.0)
    {
        return Err(Failure::Denied);
    }
    let active = || -> Result<(), Failure> {
        if !live() || !wire.mutation_clear() || wire.session.owner()? != Some(owner) {
            return Err(Failure::Stale);
        }
        Ok(())
    };
    wire.within(Duration::from_secs(12), async {
        let target = chats::resolve(wire, peer).await?;
        active()?;
        if target.id.bot_api_dialog_id() != Some(peer.0) {
            return Err(Failure::Unconfirmed);
        }
        let full = f::users::GetFullUser { id: target.into() };
        let before = wire.checked_read_origin(&full).await.map_err(read_error)?;
        tokio::task::yield_now().await;
        active()?;
        direct_rights(&before, peer)?;
        let response = wire
            .checked_read_origin(&f::messages::GetMessages {
                id: vec![t::InputMessageId { id: id.0 }.into()],
            })
            .await
            .map_err(read_error)?;
        let snapshot = fresh(response, peer, id, owner)?;
        tokio::task::yield_now().await;
        active()?;
        let after = wire.checked_read_origin(&full).await.map_err(read_error)?;
        tokio::task::yield_now().await;
        active()?;
        direct_rights(&after, peer)?;
        Ok((target, owner, snapshot))
    })
    .await
}

/// Explicit picker/read-back request. No read receipt is sent.
pub(crate) async fn inspect(
    wire: &Wire,
    peer: PeerId,
    id: MessageId,
    ticket: &Weak<()>,
    current: impl Fn() -> bool,
) -> Result<Snapshot, Failure> {
    let (_, _, snapshot) = preflight(wire, peer, id, ticket, &current).await?;
    Ok(snapshot)
}

pub(crate) async fn send(
    wire: &Wire,
    peer: PeerId,
    id: MessageId,
    intent: &Intent,
    ticket: &Weak<()>,
    current: impl Fn() -> bool,
) -> Result<Outcome, Failure> {
    wire.limits
        .check(f::messages::SendReaction::CONSTRUCTOR_ID, None)?;
    let (target, owner, snapshot) = preflight(wire, peer, id, ticket, &current).await?;
    let live = || ticket.strong_count() > 0 && current();
    if !intent.matches(&snapshot) {
        return Ok(Outcome::Changed(snapshot));
    }
    if !live() || !wire.mutation_clear() {
        return Err(Failure::Stale);
    }
    // A single write with absolute own selection. No automatic retry.
    let answer = wire.invoke(&request(target.into(), id, intent)).await;
    if !live() {
        return Ok(Outcome::Unconfirmed);
    }
    match answer {
        Ok(reply) => Ok(confirm(reply, peer, id, owner, intent)),
        Err(RpcFailure::NotModified) => Ok(Outcome::AlreadySet),
        Err(error) => {
            let error = Failure::from(error);
            match error {
                Failure::Timeout
                | Failure::Offline
                | Failure::Proxy
                | Failure::Server
                | Failure::Protocol
                | Failure::Unconfirmed => Ok(Outcome::Unconfirmed),
                other => Err(other),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use grammers_client::tl::Serializable;

    fn emoji(name: &str, chosen_order: Option<i32>) -> e::ReactionCount {
        t::ReactionCount {
            chosen_order,
            reaction: t::ReactionEmoji {
                emoticon: name.into(),
            }
            .into(),
            count: 1,
        }
        .into()
    }

    fn summary(results: Vec<e::ReactionCount>) -> e::MessageReactions {
        t::MessageReactions {
            min: false,
            can_see_list: false,
            reactions_as_tags: false,
            results,
            recent_reactions: None,
            top_reactors: None,
        }
        .into()
    }

    #[test]
    fn exact_put_change_remove_flags_and_heart_spelling() {
        let peer: e::InputPeer = t::InputPeerUser {
            user_id: 6,
            access_hash: 1,
        }
        .into();
        for (old, wanted, expected) in [
            (vec![], "❤️", Some("❤")),
            (vec!["👍"], "🔥", Some("🔥")),
            (vec!["❤"], "❤️", None),
        ] {
            let intent = Intent::new(&old, wanted).unwrap();
            let req = request(peer.clone(), MessageId(8), &intent);
            let bytes = req.to_bytes();
            assert_eq!(
                u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
                u32::from(expected.is_some())
            );
            assert!(!req.big && !req.add_to_recent);
            match (req.reaction, expected) {
                (Some(values), Some(expected)) => assert!(
                    matches!(values.as_slice(), [e::Reaction::Emoji(e)] if e.emoticon == expected)
                ),
                (None, None) => {}
                _ => panic!("wrong selection"),
            }
        }
    }

    #[test]
    fn multiple_own_only_remove_and_unsupported_never_edited() {
        assert!(Intent::new(&["👍", "🔥"], "👏").is_none());
        assert_eq!(
            Intent::new(&["👍", "🔥"], "👍").unwrap().desired,
            vec!["🔥"]
        );
        assert!(Intent::new(&["👍", "👍"], "🔥").is_none());
        assert!(Intent::new(&["😀"], "🔥").is_none());
        let ordinary = summary(vec![emoji("❤", Some(0)), emoji("🔥", None)]);
        assert!(
            Intent::new(&["❤️"], "🔥")
                .unwrap()
                .matches(&snapshot(Some(&ordinary)))
        );
        let other = summary(vec![emoji("👍", Some(0)), emoji("😀", Some(1))]);
        let s = snapshot(Some(&other));
        assert_eq!(s.chips, vec![("👍", 1, true)]);
        assert!(!s.editable);
        assert!(!Intent::new(&["👍"], "🔥").unwrap().matches(&s));
        for reaction in [
            e::Reaction::Paid,
            t::ReactionCustomEmoji { document_id: 1 }.into(),
        ] {
            let raw = summary(vec![
                t::ReactionCount {
                    chosen_order: Some(0),
                    reaction,
                    count: 1,
                }
                .into(),
            ]);
            assert!(!snapshot(Some(&raw)).editable);
        }
    }

    fn update(id: i32, name: &str) -> e::Update {
        t::UpdateMessageReactions {
            peer: t::PeerUser { user_id: 6 }.into(),
            msg_id: id,
            top_msg_id: None,
            saved_peer_id: None,
            reactions: summary(vec![emoji(name, Some(0))]),
        }
        .into()
    }

    fn answer(updates: Vec<e::Update>) -> e::Updates {
        t::Updates {
            updates,
            users: vec![],
            chats: vec![],
            date: 30,
            seq: 0,
        }
        .into()
    }

    #[test]
    fn exact_answer_must_contain_one_matching_full_own_set() {
        let intent = Intent::new(&[], "👍").unwrap();
        let check = |updates| confirm(answer(updates), PeerId(6), MessageId(8), 5, &intent);
        assert!(matches!(
            check(vec![update(8, "👍")]),
            Outcome::Confirmed { date: 30, .. }
        ));
        assert_eq!(
            check(vec![update(8, "👍"), update(8, "👍")]),
            Outcome::Unconfirmed
        );
        assert_eq!(check(vec![update(9, "👍")]), Outcome::Unconfirmed);
        assert_eq!(check(vec![update(8, "🔥")]), Outcome::Unconfirmed);
        assert_eq!(check(vec![]), Outcome::Unconfirmed);
    }
}
