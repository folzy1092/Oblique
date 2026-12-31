// SPDX-License-Identifier: GPL-3.0-or-later
//! Actor-side global search transport. No background invocation, peer-cache
//! learning, message projection, read receipt, or text leaves this function.
//! The caller owns authorization, the exact scope/weak screen lease and
//! current cached peer rights; unknown current rights must return false.
//! A newer update waiting for dispatch is incompatible with a current-rights
//! decision: cancel instead of admitting possibly stale results.
use super::{Status, WireSearch, scope_key};
use crate::{
    Failure, GroupInfo, GroupKind, PeerId, Scope, chats,
    wire::{CheckedReadError, Wire},
};
use grammers_client::tl::enums as e;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Weak;
use zeroize::Zeroize;

fn gate(wire: &Wire, owner: i64, ticket: &Weak<()>) -> Result<(), Failure> {
    if ticket.strong_count() == 0 || wire.session.owner()? != Some(owner) || owner <= 0 {
        return Err(Failure::Stale);
    }
    if wire.waiting() != 0 {
        return Err(Failure::Stale);
    }
    Ok(())
}

fn key(raw: &e::Message) -> Result<(i64, i32), Failure> {
    let (peer, id) = chats::row_key(raw);
    let peer = chats::peer_id(peer.ok_or(Failure::Protocol)?)?;
    if id <= 0 {
        return Err(Failure::Protocol);
    }
    Ok((peer.0, id))
}

pub(crate) fn ordinary(raw: &e::Message) -> bool {
    let e::Message::Message(m) = raw else {
        return false;
    };
    m.date > 0
        && !m.from_scheduled
        && !m.offline
        && !m.video_processing_pending
        && !m.noforwards
        && m.ttl_period.is_none()
        && m.restriction_reason.is_none()
        && chats::visible(m)
}

fn user_access(owner: i64, peer: PeerId, users: &[e::User]) -> bool {
    let mut matching = users.iter().filter(|u| u.id() == peer.0);
    let Some(e::User::User(u)) = matching.next() else {
        return false;
    };
    matching.next().is_none()
        && !u.min
        && !u.bot
        && !u.deleted
        && !u.restricted
        && u.restriction_reason.is_none()
        && u.is_self == (peer.0 == owner)
        && u.send_paid_messages_stars.is_none()
}

fn group_access(raw: &e::Message, chats: &[e::Chat]) -> bool {
    let (Some(peer), _) = chats::row_key(raw) else {
        return false;
    };
    let mut matching = chats.iter().filter(|c| match (peer, c) {
        (e::Peer::Chat(p), e::Chat::Chat(c)) => p.chat_id == c.id,
        (e::Peer::Chat(p), e::Chat::Empty(c)) => p.chat_id == c.id,
        (e::Peer::Chat(p), e::Chat::Forbidden(c)) => p.chat_id == c.id,
        (e::Peer::Channel(p), e::Chat::Channel(c)) => p.channel_id == c.id,
        (e::Peer::Channel(p), e::Chat::ChannelForbidden(c)) => p.channel_id == c.id,
        _ => false,
    });
    let Some(chat) = matching.next() else {
        return false;
    };
    if matching.next().is_some() {
        return false;
    }
    let explicit = match chat {
        e::Chat::Chat(c) => !c
            .default_banned_rights
            .as_ref()
            .is_some_and(|e::ChatBannedRights::Rights(r)| r.view_messages),
        e::Chat::Channel(c) => !c
            .default_banned_rights
            .as_ref()
            .is_some_and(|e::ChatBannedRights::Rights(r)| r.view_messages),
        _ => false,
    };
    explicit
        && matches!(GroupInfo::project(chat), GroupInfo::Active(g)
            if !g.protected
                && g.role.is_some()
                && matches!(g.kind, GroupKind::Group | GroupKind::Supergroup | GroupKind::Broadcast | GroupKind::Gigagroup))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PageError {
    Scoped(Failure),
    Account(Failure),
}

impl PageError {
    fn request(error: Failure) -> Self {
        match error {
            Failure::Busy
            | Failure::Timeout
            | Failure::Slow
            | Failure::Denied
            | Failure::UnknownPeer
            | Failure::Changed
            | Failure::Unsupported
            | Failure::Server => Self::Scoped(error),
            // Preserve raw transport Protocol, offline/proxy, auth/identity,
            // vault, and FloodWait handling in the account worker.
            _ => Self::Account(error),
        }
    }
}

pub(crate) struct PageRequest<'a> {
    pub(crate) scope: Scope,
    pub(crate) owner: i64,
    pub(crate) ticket: &'a Weak<()>,
    pub(crate) retry: bool,
}

/// A single explicitly requested page or user retry. No implicit retry.
/// `current` must check current cached group/direct access and UI policy
/// (including known chat-wide protection); no RPC or side effects in it.
/// Revalidate the exact ID separately at navigation, before showing text.
pub(crate) async fn page(
    state: &mut WireSearch,
    wire: &Wire,
    request: PageRequest<'_>,
    known: &chats::PrivateRestrictions,
    mut current: impl FnMut(PeerId, &e::Message) -> bool,
) -> Result<bool, PageError> {
    let PageRequest {
        scope,
        owner,
        ticket,
        retry,
    } = request;
    if scope_key(scope) != Some(state.search.scope) {
        return Err(PageError::Account(Failure::Stale));
    }
    if !matches!(
        (retry, state.status()),
        (true, Status::Retryable) | (false, Status::Idle | Status::More)
    ) {
        return Ok(false);
    }
    tokio::task::yield_now().await;
    if let Err(error) = gate(wire, owner, ticket) {
        state.cancel();
        return Err(PageError::Account(error));
    }
    let peer = state.search.cursor.map(|c| PeerId(c.boundary().peer()));
    let resolved = match peer {
        Some(peer) if !state.search.revoked_peers.contains(&peer.0) => {
            match chats::resolve(wire, peer).await {
                Ok(resolved) => Some(resolved),
                Err(
                    Failure::UnknownPeer
                    | Failure::Denied
                    | Failure::Changed
                    | Failure::Unsupported,
                ) => None,
                Err(error) => {
                    state.cancel();
                    return Err(PageError::Account(error));
                }
            }
        }
        _ => None,
    };
    tokio::task::yield_now().await;
    if let Err(error) = gate(wire, owner, ticket) {
        state.cancel();
        return Err(PageError::Account(error));
    }
    if let Some(peer) = peer
        && resolved
            .as_ref()
            .is_none_or(|reference| reference.id.bot_api_dialog_id() != Some(peer.0))
    {
        state.revoke_peer(scope, peer);
    }
    let issued = if retry {
        state.retry(scope, |_| resolved)
    } else {
        state.request(scope, |_| resolved)
    };
    let Some((request_ticket, mut request)) = issued.map_err(PageError::Scoped)? else {
        return Ok(false);
    };
    // Stronger than invoke() at this boundary: the generated TL decoder
    // discards unknown flags, but checked() refuses a lossy round trip.
    let response = wire.checked_read_origin(&request).await;
    request.q.zeroize();
    tokio::task::yield_now().await;
    if let Err(error) = gate(wire, owner, ticket) {
        state.cancel();
        return Err(PageError::Account(error));
    }
    let response = match response {
        Ok(response) => response,
        Err(CheckedReadError::Transport(error)) => {
            state.failed_read(request_ticket, error);
            if matches!(
                error,
                Failure::Denied | Failure::UnknownPeer | Failure::Changed
            ) && let Some(peer) = peer
            {
                state.revoke_peer(scope, peer);
            }
            return Err(PageError::request(error));
        }
        Err(CheckedReadError::Payload(error)) => {
            state.fail(request_ticket);
            return Err(PageError::Scoped(error));
        }
    };
    let (rows, users, chats) = match &response {
        e::messages::Messages::Messages(p) => (&p.messages, &p.users, &p.chats),
        e::messages::Messages::Slice(p) => (&p.messages, &p.users, &p.chats),
        _ => {
            state.fail(request_ticket);
            return Err(PageError::Scoped(Failure::Protocol));
        }
    };
    if rows.len() > super::PAGE_SIZE || users.len().saturating_add(chats.len()) > 10_000 {
        state.fail(request_ticket);
        return Err(PageError::Scoped(Failure::Protocol));
    }
    // A milder duplicate is never allowed to admit the stricter copy. A
    // duplicate of an earlier result also invalidates that already shown ID.
    let mut counts = BTreeMap::new();
    let mut repeated = BTreeSet::new();
    for raw in rows {
        let k = match key(raw) {
            Ok(k) => k,
            Err(error) => {
                // A nameless/malformed row can be a deletion of an old hit;
                // there is no trustworthy peer namespace to redact narrowly.
                state.cancel();
                return Err(PageError::Scoped(error));
            }
        };
        let count = counts.entry(k).or_insert(0usize);
        *count += 1;
        if *count > 1 || super::Hit::new(k.0, k.1).is_some_and(|h| state.raw_seen.contains(&h)) {
            repeated.insert(k);
        }
    }
    let accepted = state.accept(scope, request_ticket, &response, |peer, raw| {
        let (_, id) = chats::row_key(raw);
        let k = (peer.0, id);
        !repeated.contains(&k)
            && !known.contains_key(&k)
            && ordinary(raw)
            && (if peer.0 > 0 {
                user_access(owner, peer, users)
            } else {
                group_access(raw, chats)
            })
            && current(peer, raw)
    });
    if accepted.is_err() && !repeated.is_empty() {
        state.cancel();
        return accepted.map_err(PageError::Scoped);
    }
    for (peer, id) in repeated {
        state.deleted(scope, Some(PeerId(peer)), &[id]);
    }
    accepted.map_err(PageError::Scoped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccountId, session::AccountSession};
    use grammers_client::tl::{
        Deserializable, Identifiable, Serializable, functions as f, types as t,
    };
    use grammers_session::updates::UpdatesLike;
    use std::{cell::Cell, rc::Rc, sync::Arc};
    const S: Scope = Scope {
        account: AccountId(1),
        generation: 1,
    };

    fn session() -> Arc<AccountSession> {
        let session = Arc::new(AccountSession::fresh(S.account, 1));
        session.replace_owner(6);
        session
    }
    fn user(id: i64) -> e::User {
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&id.to_le_bytes());
        t::User::from_bytes(&bare).unwrap().into()
    }
    fn row(id: i32) -> t::Message {
        let peer: e::Peer = t::PeerUser { user_id: 7 }.into();
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&id.to_le_bytes());
        bare.extend_from_slice(&peer.to_bytes());
        bare.extend_from_slice(&123i32.to_le_bytes());
        bare.extend_from_slice(&"fixture".to_owned().to_bytes());
        t::Message::from_bytes(&bare).unwrap()
    }
    fn response(rows: Vec<e::Message>) -> Vec<u8> {
        let response: e::messages::Messages = t::messages::MessagesSlice {
            inexact: false,
            count: rows.len() as i32,
            next_rate: None,
            offset_id_offset: None,
            search_flood: None,
            messages: rows,
            topics: vec![],
            chats: vec![],
            users: vec![user(7)],
        }
        .into();
        response.to_bytes()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn exact_tl_request_and_duplicate_protected_rows_never_admit() {
        let mut protected = row(12);
        protected.noforwards = true;
        let reply = response(vec![row(10).into(), row(12).into(), protected.into()]);
        let requests = Rc::new(Cell::new(0));
        let counted = requests.clone();
        let wire = Wire::fixture_active(
            session(),
            Box::new(move |bytes| {
                assert_eq!(
                    u32::from_le_bytes(bytes[..4].try_into().unwrap()),
                    f::messages::SearchGlobal::CONSTRUCTOR_ID
                );
                counted.set(counted.get() + 1);
                Ok(reply.clone())
            }),
        );
        let lease = Arc::new(());
        let ticket = Arc::downgrade(&lease);
        let mut state = WireSearch::new(S, "fixture").unwrap();
        let admitted = Cell::new(0);
        assert!(
            page(
                &mut state,
                &wire,
                PageRequest {
                    scope: S,
                    owner: 6,
                    ticket: &ticket,
                    retry: false
                },
                &Default::default(),
                |p, m| {
                    assert_eq!(p, PeerId(7));
                    assert_eq!(chats::row_key(m).1, 10);
                    admitted.set(admitted.get() + 1);
                    true
                }
            )
            .await
            .unwrap()
        );
        assert_eq!(requests.get(), 1);
        assert_eq!(admitted.get(), 1);
        let hits = state.hits(S);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id(), 10);
        assert!(state.status() == Status::Partial);
        assert!(
            !page(
                &mut state,
                &wire,
                PageRequest {
                    scope: S,
                    owner: 6,
                    ticket: &ticket,
                    retry: false
                },
                &Default::default(),
                |_, _| panic!()
            )
            .await
            .unwrap()
        );
        assert_eq!(requests.get(), 1);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn response_with_queued_update_or_stale_lease_is_never_admitted() {
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let reply = response(vec![row(10).into()]);
        let wire = Wire::fixture_with(
            session(),
            Box::new(move |_| {
                tx.try_send(UpdatesLike::ConnectionClosed).unwrap();
                Ok(reply.clone())
            }),
            rx,
        );
        let lease = Arc::new(());
        let ticket = Arc::downgrade(&lease);
        let mut state = WireSearch::new(S, "fixture").unwrap();
        assert_eq!(
            page(
                &mut state,
                &wire,
                PageRequest {
                    scope: S,
                    owner: 6,
                    ticket: &ticket,
                    retry: false
                },
                &Default::default(),
                |_, _| panic!("queued update cannot admit")
            )
            .await,
            Err(PageError::Account(Failure::Stale))
        );
        assert!(state.hits(S).is_empty() && state.status() == Status::Cancelled);
        let wire = Wire::fixture_active(
            session(),
            Box::new(|_| panic!("stale lease cannot dispatch")),
        );
        let mut state = WireSearch::new(S, "fixture").unwrap();
        drop(lease);
        assert_eq!(
            page(
                &mut state,
                &wire,
                PageRequest {
                    scope: S,
                    owner: 6,
                    ticket: &ticket,
                    retry: false
                },
                &Default::default(),
                |_, _| panic!()
            )
            .await,
            Err(PageError::Account(Failure::Stale))
        );
        assert!(state.hits(S).is_empty());
    }
}
