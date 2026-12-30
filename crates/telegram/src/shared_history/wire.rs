// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration adapter, intentionally not registered until account/lib handoff.
//! No transcript, Targets, cache, reading acknowledgment, or document download.
//! The dispatch owner must additionally check the active panel epoch and
//! currently loaded dialog's may_copy permission; a dropped ticket revokes it.
//!
//! Reference: Oxigram MIT, Timon2306, commit 4c0445b1 core/src/chats.rs:215–251.
//! This is an independent typed mapping of the same public protocol operations.
use crate::{
    Failure, PeerId, Scope, chats, documents,
    shared_history::{Extent, Kind, Label, RawPage, RawRow, Request},
    wire::Wire,
};
use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::Session;
use std::sync::Weak;

async fn active(ticket: &Weak<()>) -> Result<(), Failure> {
    tokio::task::yield_now().await;
    if ticket.strong_count() == 0 {
        Err(Failure::Stale)
    } else {
        Ok(())
    }
}

fn scoped(wire: &Wire, scope: Scope, request: &Request) -> Result<(PeerId, i64), Failure> {
    let key = request.key();
    if key.slot != scope.account.0
        || key.generation != scope.generation
        || key.owner <= 0
        || key.peer <= 0
        || wire.session.owner()? != Some(key.owner)
    {
        return Err(Failure::Stale);
    }
    Ok((PeerId(key.peer), key.owner))
}

/// Only ordinary direct text with no concealed link, spoiler, paid media or
/// forwarded/unknown content is admitted. Explicit Url entities are allowed;
/// TextUrl (hidden destination), media previews and all other entity kinds are
/// withheld in this first conservative slice. No URL is fetched.
fn link_label(message: &t::Message, peer: PeerId, owner: i64) -> Option<Label> {
    let sender = if message.out { owner } else { peer.0 };
    if chats::restricted(message)
        || message.id <= 0
        || message.date <= 0
        || message.message.len() > 16_384
        || message
            .from_id
            .as_ref()
            .is_some_and(|p| !matches!(p, e::Peer::User(u) if u.user_id == sender))
        || message.post
        || message.legacy
        || message.offline
        || message.pinned
        || message.paid_suggested_post_stars
        || message.paid_suggested_post_ton
        || message.paid_message_stars.is_some()
        || message.suggested_post.is_some()
        || message.media.is_some()
        || message.grouped_id.is_some()
        || message.fwd_from.is_some()
        || message.via_bot_id.is_some()
        || message.via_business_bot_id.is_some()
        || message.guestchat_via_from.is_some()
        || message.post_author.is_some()
        || message.reply_markup.is_some()
        || message.rich_message.is_some()
        || message.saved_peer_id.is_some()
        || message.quick_reply_shortcut_id.is_some()
        || message.schedule_repeat_period.is_some()
        || message.from_scheduled
        || message.report_delivery_until_date.is_some()
        || message.entities.as_ref().is_some_and(|entities| {
            entities
                .iter()
                .any(|entity| !matches!(entity, e::MessageEntity::Url(_)))
        })
    {
        return None;
    }
    Label::link(&message.message)
}

pub(crate) async fn fetch(
    wire: &Wire,
    scope: Scope,
    request: &Request,
    ticket: &Weak<()>,
) -> Result<RawPage, Failure> {
    let (peer, owner) = scoped(wire, scope, request)?;
    active(ticket).await?;
    // Same exact current direct-account protection check as explicit documents.
    documents::check_direct(wire, peer, owner).await?;
    active(ticket).await?;
    let input = chats::resolve(wire, peer).await?;
    // Resolving a cached peer still awaits. Never dispatch against a
    // revoked ticket or old scope after that suspension point.
    active(ticket).await?;
    scoped(wire, scope, request)?;
    let filter = match request.kind() {
        Kind::File => e::MessagesFilter::InputMessagesFilterDocument,
        Kind::Link => e::MessagesFilter::InputMessagesFilterUrl,
    };
    let answer = wire
        .checked(&f::messages::Search {
            peer: input.into(),
            q: String::new(),
            from_id: None,
            saved_peer_id: None,
            saved_reaction: None,
            top_msg_id: None,
            filter,
            min_date: 0,
            max_date: 0,
            offset_id: request.offset(),
            add_offset: 0,
            limit: request.limit(),
            max_id: 0,
            min_id: 0,
            hash: 0,
        })
        .await?;
    active(ticket).await?;
    let (messages, extent) = match answer {
        e::messages::Messages::Messages(m) => (m.messages, Extent::Complete),
        e::messages::Messages::Slice(m) => (
            m.messages,
            Extent::Slice {
                count: m.count,
                inexact: m.inexact,
            },
        ),
        e::messages::Messages::ChannelMessages(_) | e::messages::Messages::NotModified(_) => {
            return Err(Failure::Protocol);
        }
    };
    if messages.len() > request.limit() as usize {
        return Err(Failure::Protocol);
    }
    let dc = wire.session.home_dc_id()?;
    let mut rows = Vec::with_capacity(messages.len());
    for raw in messages {
        let (source, id) = chats::row_key(&raw);
        let source = source.map(chats::peer_id).transpose()?;
        if source != Some(peer) || id <= 0 {
            return Err(Failure::Protocol);
        }
        let label = match (request.kind(), &raw) {
            (Kind::File, e::Message::Message(_)) => {
                // New local observation only; never grant a download capability
                // to the account's existing Targets or mutate transcript state.
                let mut selection = documents::Selections::default();
                selection.observe(&raw, owner);
                selection
                    .get(&raw, dc)
                    .and_then(|document| Label::file(document.name()))
            }
            (Kind::Link, e::Message::Message(message)) => link_label(message, peer, owner),
            _ => None,
        };
        rows.push(RawRow {
            peer: source.map(|p| p.0),
            id,
            label,
        });
    }
    // Check peer restrictions again before any labels leave the worker. The
    // consuming page must still verify scope/revision/ticket at render/jump.
    documents::check_direct(wire, peer, owner).await?;
    active(ticket).await?;
    scoped(wire, scope, request)?;
    Ok(RawPage { rows, extent })
}
