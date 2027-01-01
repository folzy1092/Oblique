// SPDX-License-Identifier: GPL-3.0-or-later
//! Account-worker integration of the explicit shared-history and context requests.
//! No transcript, Targets, cache, reading acknowledgment, or document download.
//! The dispatch owner must additionally check the active panel epoch and
//! currently loaded dialog's may_copy permission; a dropped ticket revokes it.
//!
//! Reference: Oxigram MIT, Timon2306, commit 4c0445b1 core/src/chats.rs:215–251.
//! This is an independent typed mapping of the same public protocol operations.
use crate::{
    AccountId, Failure, PeerId, chats, documents,
    shared_history::{Context, Extent, Jump, Key, Kind, Label, RawPage, RawRow, Request},
    wire::{CheckedReadError, Wire},
};
use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::Session;
use std::sync::Weak;

async fn active(wire: &Wire, ticket: &Weak<()>) -> Result<(), Failure> {
    tokio::task::yield_now().await;
    if ticket.strong_count() == 0 || !wire.mutation_clear() {
        Err(Failure::Stale)
    } else {
        Ok(())
    }
}

fn scoped(
    wire: &Wire,
    account: AccountId,
    key: Key,
    expected_owner: Option<i64>,
) -> Result<(PeerId, i64), Failure> {
    // Scope generation was checked by Telegram::submit and the queued
    // authorization epoch by Account dispatch. The actual owner stays in
    // the authenticated worker; no Telegram user ID is supplied by the UI.
    let owner = wire
        .session
        .owner()?
        .filter(|owner| *owner > 0)
        .ok_or(Failure::Identity)?;
    if key.slot != account.0
        || key.peer <= 0
        || expected_owner.is_some_and(|expected| expected != owner)
    {
        return Err(Failure::Stale);
    }
    Ok((PeerId(key.peer), owner))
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

pub(crate) enum ReadError {
    Account(Failure),
    Scoped(Failure),
}

impl From<Failure> for ReadError {
    fn from(error: Failure) -> Self {
        Self::Account(error)
    }
}

impl From<CheckedReadError> for ReadError {
    fn from(error: CheckedReadError) -> Self {
        match error {
            CheckedReadError::Transport(error) => Self::Account(error),
            CheckedReadError::Payload(error) => Self::Scoped(error),
        }
    }
}

async fn check_direct(
    wire: &Wire,
    peer: PeerId,
    owner: i64,
    ticket: &Weak<()>,
) -> Result<(), ReadError> {
    if peer.0 <= 0 || owner <= 0 || wire.session.owner().map_err(Failure::from)? != Some(owner) {
        return Err(Failure::Denied.into());
    }
    active(wire, ticket).await?;
    let input = chats::resolve(wire, peer).await?;
    active(wire, ticket).await?;
    let e::users::UserFull::Full(full) = wire
        .checked_read_origin(&f::users::GetFullUser { id: input.into() })
        .await?;
    active(wire, ticket).await?;
    let e::UserFull::Full(info) = full.full_user;
    let e::PeerSettings::Settings(settings) = &info.settings;
    let mut users = full.users.iter().filter(|u| u.id() == peer.0);
    let Some(e::User::User(user)) = users.next() else {
        return Err(ReadError::Scoped(Failure::Protocol));
    };
    if full.users.len() > 10_000 || info.id != peer.0 || users.next().is_some() {
        return Err(ReadError::Scoped(Failure::Protocol));
    }
    if !user.min && (info.noforwards_my_enabled || info.noforwards_peer_enabled) {
        wire.sharing.full(&info);
    }
    if user.min
        || user.bot
        || user.deleted
        || user.restricted
        || user.restriction_reason.is_some()
        || user.is_self != (peer.0 == owner)
        || info.blocked
        || info.bot_info.is_some()
        || info.contact_require_premium
        || info.noforwards_my_enabled
        || info.noforwards_peer_enabled
        || info.ttl_period.is_some()
        || info.send_paid_messages_stars.is_some()
        || user.send_paid_messages_stars.is_some()
        || settings.charge_paid_message_stars.is_some()
    {
        return Err(Failure::Denied.into());
    }
    wire.sharing.full(&info);
    Ok(())
}

pub(crate) async fn fetch(
    wire: &Wire,
    account: AccountId,
    request: &Request,
    ticket: &Weak<()>,
) -> Result<RawPage, ReadError> {
    let (peer, owner) = scoped(wire, account, request.key(), None)?;
    active(wire, ticket).await?;
    // Same exact current direct-account protection check as explicit documents.
    check_direct(wire, peer, owner, ticket).await?;
    active(wire, ticket).await?;
    let input = chats::resolve(wire, peer).await?;
    // Resolving a cached peer still awaits. Never dispatch against a
    // revoked ticket or old scope after that suspension point.
    active(wire, ticket).await?;
    scoped(wire, account, request.key(), Some(owner))?;
    let filter = match request.kind() {
        Kind::File => e::MessagesFilter::InputMessagesFilterDocument,
        Kind::Link => e::MessagesFilter::InputMessagesFilterUrl,
    };
    let answer = wire
        .checked_read_origin(&f::messages::Search {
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
    active(wire, ticket).await?;
    scoped(wire, account, request.key(), Some(owner))?;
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
            return Err(ReadError::Scoped(Failure::Protocol));
        }
    };
    if messages.len() > request.limit() as usize {
        return Err(ReadError::Scoped(Failure::Protocol));
    }
    let rows = project_rows(wire, peer, owner, request.kind(), messages)?;
    // Check peer restrictions again before any labels leave the worker. The
    // consuming page must still verify scope/revision/ticket at render/jump.
    check_direct(wire, peer, owner, ticket).await?;
    active(wire, ticket).await?;
    scoped(wire, account, request.key(), Some(owner))?;
    Ok(RawPage { rows, extent })
}

fn project_rows(
    wire: &Wire,
    peer: PeerId,
    owner: i64,
    kind: Kind,
    messages: Vec<e::Message>,
) -> Result<Vec<RawRow>, ReadError> {
    let dc = wire.session.home_dc_id().map_err(Failure::from)?;
    let mut rows = Vec::with_capacity(messages.len());
    for raw in messages {
        let (source, id) = chats::row_key(&raw);
        let source = source
            .map(chats::peer_id)
            .transpose()
            .map_err(ReadError::Scoped)?;
        if source != Some(peer) || id <= 0 {
            return Err(ReadError::Scoped(Failure::Protocol));
        }
        let label = match (kind, &raw) {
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
    Ok(rows)
}

/// Explicit click only: one bounded passive history window, target must still
/// be the selected ordinary row with the same safe label. Never mutates the
/// transcript/read state or grants a cached document access capability.
pub(crate) async fn open(
    wire: &Wire,
    account: AccountId,
    jump: &Jump,
    ticket: &Weak<()>,
) -> Result<Context, ReadError> {
    if jump.id() <= 0 {
        return Err(Failure::Input.into());
    }
    let (peer, owner) = scoped(wire, account, jump.key(), None)?;
    active(wire, ticket).await?;
    check_direct(wire, peer, owner, ticket).await?;
    active(wire, ticket).await?;
    let input = chats::resolve(wire, peer).await?;
    active(wire, ticket).await?;
    scoped(wire, account, jump.key(), Some(owner))?;
    let answer = wire
        .checked_read_origin(&f::messages::GetHistory {
            peer: input.into(),
            offset_id: jump.id(),
            offset_date: 0,
            add_offset: -11,
            limit: 21,
            max_id: 0,
            min_id: 0,
            hash: 0,
        })
        .await?;
    active(wire, ticket).await?;
    scoped(wire, account, jump.key(), Some(owner))?;
    let messages = match answer {
        e::messages::Messages::Messages(m) => m.messages,
        e::messages::Messages::Slice(m) if m.count >= 0 => m.messages,
        _ => return Err(ReadError::Scoped(Failure::Protocol)),
    };
    if messages.len() > 21 {
        return Err(ReadError::Scoped(Failure::Protocol));
    }
    let rows = project_rows(wire, peer, owner, jump.kind(), messages)?;
    let context = Context::project(jump, rows)
        .map_err(|error| {
            if error == crate::shared_history::Error::Stale {
                Failure::Changed
            } else {
                Failure::Protocol
            }
        })
        .map_err(|error| {
            if error == Failure::Changed {
                ReadError::Account(error)
            } else {
                ReadError::Scoped(error)
            }
        })?;
    check_direct(wire, peer, owner, ticket).await?;
    active(wire, ticket).await?;
    scoped(wire, account, jump.key(), Some(owner))?;
    Ok(context)
}
