// SPDX-License-Identifier: GPL-3.0-or-later
//! Telegram layer 233 read-only GetReplies for an exact ordinary forum topic.
//! https://core.telegram.org/api/forum and https://core.telegram.org/api/threads
//! Explicit topic metadata checks before and after each page. No getHistory,
//! cache writes, generic Message events, read ACKs, pts changes or mutations.
use crate::forum_history::{PAGE_SIZE, Page, PageKey, Row, Target, valid_body};
use crate::{
    Failure, GroupAction, GroupInfo, GroupKind, PeerId, Scope, actions, chats,
    wire::{CheckedReadError, Wire},
};
use grammers_client::tl::{enums as e, functions as f, types as t};
use std::{sync::Weak, time::Duration};
use zeroize::Zeroize;

const AUX_LIMIT: usize = 512;
fn active(ticket: &Weak<()>) -> Result<(), Failure> {
    (ticket.strong_count() > 0)
        .then_some(())
        .ok_or(Failure::Stale)
}

async fn gate(wire: &Wire, owner: i64, ticket: &Weak<()>) -> Result<(), Failure> {
    tokio::task::yield_now().await;
    active(ticket)?;
    if wire.session.owner()? != Some(owner) || !wire.mutation_clear() {
        return Err(Failure::Stale);
    }
    Ok(())
}

pub(crate) fn allowed(info: &GroupInfo) -> bool {
    matches!(info, GroupInfo::Active(g) if g.kind == GroupKind::Forum && g.role.is_some() && !g.protected && !g.community
        && ![g.personal.as_ref(),g.defaults.as_ref()].into_iter().flatten()
            .any(|l| l.actions.contains(&GroupAction::ViewMessages)))
}

/// Every contradictory matching object, including a duplicate, is a
/// scoped denial. A page may omit incidental group metadata; preflight
/// requires one fresh affirmative channel object before revealing text.
fn group_evidence(groups: &[e::Chat], channel: i64) -> Result<bool, Failure> {
    if groups.len() > AUX_LIMIT {
        return Err(Failure::Changed);
    }
    let mut matched = false;
    let mut duplicate = false;
    for object in groups {
        let same = match object {
            e::Chat::Channel(c) => c.id == channel,
            e::Chat::ChannelForbidden(c) => c.id == channel,
            e::Chat::Community(c) => c.id == channel,
            e::Chat::CommunityForbidden(c) => c.id == channel,
            _ => false,
        };
        if same {
            if !matches!(object, e::Chat::Channel(_)) || !allowed(&GroupInfo::project(object)) {
                return Err(Failure::Denied);
            }
            duplicate |= matched;
            matched = true;
        }
    }
    if duplicate {
        return Err(Failure::Changed);
    }
    Ok(matched)
}

fn verify_topic(target: Target, found: &t::messages::ForumTopics) -> Result<(), Failure> {
    let channel = crate::forum_topics::ordinary_channel_id(target.peer).ok_or(Failure::Input)?;
    if !group_evidence(&found.chats, channel)? {
        return Err(Failure::Changed);
    }
    if found.count < 1 || found.messages.len() > AUX_LIMIT || found.users.len() > AUX_LIMIT {
        return Err(Failure::Changed);
    }
    let [e::ForumTopic::Topic(topic)] = found.topics.as_slice() else {
        return Err(Failure::Changed);
    };
    if topic.id != target.topic
        || topic.short
        || topic.hidden
        || topic.title_missing
        || topic.date <= 0
        || topic.top_message < topic.id
        || chats::peer_id(&topic.peer)? != target.peer
    {
        return Err(Failure::Changed);
    }
    // Closed is valid history, not send authorization. No title/draft copied.
    Ok(())
}

async fn preflight(
    wire: &Wire,
    input: e::InputPeer,
    target: Target,
    owner: i64,
    ticket: &Weak<()>,
) -> Result<(), Failure> {
    gate(wire, owner, ticket).await?;
    let e::messages::ForumTopics::Topics(found) = wire
        .checked_read_origin(&f::messages::GetForumTopicsById {
            peer: input,
            topics: vec![target.topic],
        })
        .await
        .map_err(|error| match error {
            CheckedReadError::Transport(error) => error,
            CheckedReadError::Payload(_) => Failure::Changed,
        })?;
    // Known restriction remains binding even if the initiating panel closed.
    verify_topic(target, &found).map_err(|e| {
        if e == Failure::Protocol {
            Failure::Changed
        } else {
            e
        }
    })?;
    gate(wire, owner, ticket).await
}

fn belongs(reply: Option<&e::MessageReplyHeader>, peer: PeerId, topic: i32) -> bool {
    let Some(e::MessageReplyHeader::Header(header)) = reply else {
        return false;
    };
    header.forum_topic
        && !header.reply_to_scheduled
        && !header.reply_to_ephemeral
        && header
            .reply_to_peer_id
            .as_ref()
            .is_none_or(|p| chats::peer_id(p).ok() == Some(peer))
        && header.reply_to_msg_id.is_some_and(|id| id >= topic)
        && header.reply_to_top_id.or(header.reply_to_msg_id) == Some(topic)
}

fn project(key: PageKey, channel: i64, found: e::messages::Messages) -> Result<Page, Failure> {
    let (messages, topics, groups, users, total) = match found {
        e::messages::Messages::Messages(m) => (m.messages, m.topics, m.chats, m.users, None),
        e::messages::Messages::Slice(m) => (
            m.messages,
            m.topics,
            m.chats,
            m.users,
            Some((m.count, m.inexact)),
        ),
        e::messages::Messages::ChannelMessages(m) => (
            m.messages,
            m.topics,
            m.chats,
            m.users,
            Some((m.count, m.inexact)),
        ),
        e::messages::Messages::NotModified(_) => return Err(Failure::Changed),
    };
    let _ = group_evidence(&groups, channel)?;
    let root_included = messages.last().is_some_and(|m| matches!(m, e::Message::Service(s) if s.id == key.target.topic && matches!(&s.action, e::MessageAction::TopicCreate(_))));
    if messages.len() > PAGE_SIZE
        || topics.len() > AUX_LIMIT
        || users.len() > AUX_LIMIT
        || total.is_some_and(|(count, inexact)| {
            count < 0 || (!inexact && count < (messages.len() - usize::from(root_included)) as i32)
        })
        || (key.before == 0 && messages.is_empty() && total.is_some_and(|(count, _)| count > 0))
    {
        return Err(Failure::Changed);
    }
    // Any matching topic tombstone/contradiction is restrictive. Other topic
    // metadata is incidental, never used to project a row or authorize access.
    let mut matching = false;
    for topic in &topics {
        match topic {
            e::ForumTopic::Deleted(t) if t.id == key.target.topic => return Err(Failure::Changed),
            e::ForumTopic::Topic(t) if t.id == key.target.topic => {
                if matching
                    || t.short
                    || t.hidden
                    || t.title_missing
                    || chats::peer_id(&t.peer)? != key.target.peer
                {
                    return Err(Failure::Changed);
                }
                matching = true;
            }
            _ => {}
        }
    }
    let raw_count = messages.len();
    let mut rows = Vec::with_capacity(raw_count);
    let mut omitted = 0;
    let mut oldest = None;
    for raw in messages {
        let (source, id) = chats::row_key(&raw);
        if source.map(chats::peer_id).transpose()? != Some(key.target.peer)
            || id < key.target.topic
            || (key.before > 0 && id >= key.before)
            || oldest.is_some_and(|prior| prior <= id)
        {
            return Err(Failure::Changed);
        }
        oldest = Some(id);
        match raw {
            e::Message::Message(mut m) if id > key.target.topic => {
                if !belongs(m.reply_to.as_ref(), key.target.peer, key.target.topic) {
                    m.message.zeroize();
                    return Err(Failure::Changed);
                }
                // Preserve the original strict text-only subset: the newer TextKind
                // can mark ordinary link cards as Plain, so explicitly exclude them
                // and every entity, not just formatting that changes rendering.
                if m.date > 0
                    && m.media.is_none()
                    && m.entities.as_ref().is_none_or(Vec::is_empty)
                    && actions::text_kind(&m) == crate::TextKind::Plain
                    && valid_body(&m.message)
                {
                    rows.push(Row {
                        id,
                        date: m.date,
                        outgoing: m.out,
                        text: m.message,
                    });
                } else {
                    m.message.zeroize();
                    omitted += 1;
                }
            }
            e::Message::Service(m)
                if id == key.target.topic
                    && matches!(m.action, e::MessageAction::TopicCreate(_)) =>
            {
                omitted += 1;
            }
            e::Message::Service(m)
                if id > key.target.topic
                    && belongs(m.reply_to.as_ref(), key.target.peer, key.target.topic) =>
            {
                omitted += 1;
            }
            _ => return Err(Failure::Changed), // empty/missing or unrelated rows have no topic proof
        }
    }
    let possible_more = total.is_some_and(|(count, inexact)| inexact || count > raw_count as i32);
    let next = oldest.filter(|id| *id > key.target.topic && possible_more);
    Ok(Page {
        rows,
        omitted,
        next,
    })
}

/// The caller supplies its current actor's forum grant, never a UI permission.
/// Caller must also invalidate the peer grant on scoped Denied and fence
/// HistoryReset/Deleted/Groups/Auth/route changes before forwarding success.
pub(crate) async fn fetch(
    wire: &Wire,
    worker_scope: Scope,
    key: PageKey,
    grant: (PeerId, &GroupInfo),
    ticket: &Weak<()>,
) -> Result<Page, Failure> {
    active(ticket)?;
    if key.target.scope != worker_scope || key.target.peer != grant.0 {
        return Err(Failure::Stale);
    }
    if !key.valid() {
        return Err(Failure::Input);
    }
    if !allowed(grant.1) {
        return Err(Failure::Denied);
    }
    let owner = wire.session.owner()?.ok_or(Failure::Identity)?;
    let channel =
        crate::forum_topics::ordinary_channel_id(key.target.peer).ok_or(Failure::Input)?;
    wire.within(Duration::from_secs(20), async {
        gate(wire, owner, ticket).await?;
        let input: e::InputPeer = chats::resolve(wire, key.target.peer).await?.into();
        gate(wire, owner, ticket).await?;
        if !matches!(&input,e::InputPeer::Channel(ch) if ch.channel_id==channel) {
            return Err(Failure::UnknownPeer);
        }
        preflight(wire, input.clone(), key.target, owner, ticket).await?;
        gate(wire, owner, ticket).await?;
        let found = wire
            .checked_read_origin(&f::messages::GetReplies {
                peer: input.clone(),
                msg_id: key.target.topic,
                offset_id: key.before,
                offset_date: 0,
                add_offset: 0,
                limit: PAGE_SIZE as i32,
                max_id: 0,
                min_id: 0,
                hash: 0,
            })
            .await
            .map_err(|error| match error {
                CheckedReadError::Transport(error) => error,
                CheckedReadError::Payload(_) => Failure::Changed,
            })?;
        // Validate restrictions on returned channel evidence even for a dead ticket.
        let page = project(key, channel, found).map_err(|e| {
            if e == Failure::Protocol {
                Failure::Changed
            } else {
                e
            }
        })?;
        gate(wire, owner, ticket).await?;
        preflight(wire, input, key.target, owner, ticket).await?;
        gate(wire, owner, ticket).await?;
        Ok(page)
    })
    .await
}
