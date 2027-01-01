// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only ordinary-supergroup topic directory (Telegram layer 233).
//! Protocol reference: https://core.telegram.org/constructor/messages.forumTopics.
//! The wire mapping was checked against Oxigram (MIT), core/src/chats.rs
//! at 4c0445b14c6d3fb0b205690aef258637c3e23508. No source was copied.
//! Do not return or cache messages, users, chats, access hashes, drafts or pts.
use std::collections::BTreeSet;
use std::{sync::Weak, time::Duration};

use grammers_client::tl::{enums as e, functions as f, types as t};

use crate::chats;
use crate::forum_topics::{
    MAX_PAGE_ROWS, PageKey, TopicCursor, TopicItem, TopicPage, TopicRow, ordinary_channel_id,
};
use crate::wire::{CheckedReadError, Wire};
use crate::{Failure, GroupAction, GroupInfo, GroupKind, PeerId, Scope};

const AUX_LIMIT: usize = 512;

fn active(ticket: &Weak<()>) -> Result<(), Failure> {
    // An upgraded strong reference must never be retained across an await.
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
    matches!(info, GroupInfo::Active(g) if g.kind == GroupKind::Forum
        && g.role.is_some() && !g.protected && !g.community
        && ![g.personal.as_ref(), g.defaults.as_ref()].into_iter().flatten()
            .any(|limits| limits.actions.contains(&GroupAction::ViewMessages)))
}

/// `grant` must be the current *actor's* peer-keyed membership snapshot,
/// not a UI-supplied permission. Dispatch must also validate the auth epoch.
/// The receiver must recheck the selected peer, scope, ticket and permission
/// before rendering: an already sent read-only request cannot be unsent.
pub(crate) async fn fetch(
    wire: &Wire,
    worker_scope: Scope,
    key: PageKey,
    grant: (PeerId, &GroupInfo),
    ticket: &Weak<()>,
) -> Result<TopicPage, Failure> {
    active(ticket)?;
    if key.scope != worker_scope || key.peer != grant.0 {
        return Err(Failure::Stale);
    }
    if key.request == 0 || (key.cursor != TopicCursor::default() && !key.cursor.valid_after()) {
        return Err(Failure::Input);
    }
    if !allowed(grant.1) {
        return Err(Failure::Denied);
    }
    let raw = ordinary_channel_id(key.peer).ok_or(Failure::UnknownPeer)?;
    let owner = wire.session.owner()?.ok_or(Failure::Identity)?;
    wire.within(Duration::from_secs(20), async {
        gate(wire, owner, ticket).await?;
        let input: e::InputPeer = chats::resolve(wire, key.peer).await?.into();
        gate(wire, owner, ticket).await?;
        if !matches!(&input, e::InputPeer::Channel(ch) if ch.channel_id == raw) {
            return Err(Failure::UnknownPeer);
        }
        let e::messages::ForumTopics::Topics(found) = wire
            .checked_read_origin(&f::messages::GetForumTopics {
                peer: input,
                q: None,
                offset_date: key.cursor.offset_date,
                offset_id: key.cursor.offset_id,
                offset_topic: key.cursor.offset_topic,
                limit: MAX_PAGE_ROWS as i32,
            })
            .await
            .map_err(|error| match error {
                CheckedReadError::Transport(error) => error,
                CheckedReadError::Payload(_) => Failure::Changed,
            })?;
        // Negative evidence is binding even if the initiating panel closed.
        // Never publish titles over an unprocessed update or changed owner.
        if found.chats.len() <= AUX_LIMIT {
            check_evidence(&found.chats, raw)?;
        }
        gate(wire, owner, ticket).await?;
        let page = project(key, raw, found).map_err(|error| match error {
            Failure::Protocol => Failure::Changed,
            other => other,
        })?;
        gate(wire, owner, ticket).await?;
        Ok(page)
    })
    .await
}

fn check_evidence(chats: &[e::Chat], channel: i64) -> Result<bool, Failure> {
    // Incidental objects from other peers never grant or revoke access here;
    // a conflicting/min/protected target cannot be used to publish old grants.
    let mut matched = false;
    let mut duplicate = false;
    for object in chats {
        match object {
            e::Chat::Channel(c) if c.id == channel => {
                if !allowed(&GroupInfo::project(object)) {
                    return Err(Failure::Denied);
                }
                duplicate |= matched;
                matched = true;
            }
            e::Chat::ChannelForbidden(c) if c.id == channel => return Err(Failure::Denied),
            // Community variants share the channel peer namespace; a matching
            // object contradicts the ordinary-forum grant regardless of role.
            e::Chat::Community(c) if c.id == channel => return Err(Failure::Denied),
            e::Chat::CommunityForbidden(c) if c.id == channel => return Err(Failure::Denied),
            _ => {}
        }
    }
    if duplicate {
        return Err(Failure::Changed);
    }
    Ok(matched)
}

fn tail_cursor(
    tail: &e::ForumTopic,
    by_creation: bool,
    messages: &[e::Message],
    peer: PeerId,
) -> Result<TopicCursor, Failure> {
    let e::ForumTopic::Topic(t) = tail else {
        return Err(Failure::Protocol);
    };
    if t.short || t.id <= 0 || t.top_message <= 0 || chats::peer_id(&t.peer)? != peer {
        return Err(Failure::Protocol);
    }
    let date = if by_creation {
        t.date
    } else {
        let mut matched = None;
        for message in messages {
            let (origin, id) = chats::row_key(message);
            if id != t.top_message || origin.map(chats::peer_id).transpose()? != Some(peer) {
                continue;
            }
            let date = match message {
                e::Message::Message(m) => m.date,
                e::Message::Service(m) => m.date,
                e::Message::Empty(_) => return Err(Failure::Protocol),
            };
            if matched.replace(date).is_some() {
                return Err(Failure::Protocol);
            }
        }
        matched.ok_or(Failure::Protocol)?
    };
    let cursor = TopicCursor {
        offset_date: date,
        offset_id: t.top_message,
        offset_topic: t.id,
        order_by_create_date: by_creation,
    };
    cursor
        .valid_after()
        .then_some(cursor)
        .ok_or(Failure::Protocol)
}

fn project(key: PageKey, raw: i64, found: t::messages::ForumTopics) -> Result<TopicPage, Failure> {
    if found.chats.len() > AUX_LIMIT {
        return Err(Failure::Protocol);
    }
    // A definite scoped refusal overrides an unusable count or cursor.
    if !check_evidence(&found.chats, raw)? {
        return Err(Failure::Changed);
    }
    if found.count < 0
        || found.topics.len() > MAX_PAGE_ROWS
        || found.messages.len() > AUX_LIMIT
        || found.users.len() > AUX_LIMIT
    {
        return Err(Failure::Protocol);
    }
    let first = key.cursor == TopicCursor::default();
    if !first && found.order_by_create_date != key.cursor.order_by_create_date {
        return Err(Failure::Protocol);
    }
    let complete_rows = found
        .topics
        .iter()
        .filter(|v| matches!(v, e::ForumTopic::Topic(_)))
        .count();
    if complete_rows > found.count as usize {
        return Err(Failure::Protocol);
    }
    let mut ids = BTreeSet::new();
    for topic in &found.topics {
        let id = match topic {
            e::ForumTopic::Topic(t) => {
                if chats::peer_id(&t.peer)? != key.peer {
                    return Err(Failure::Protocol);
                }
                t.id
            }
            e::ForumTopic::Deleted(t) => t.id,
        };
        if id <= 0 || !ids.insert(id) {
            return Err(Failure::Protocol);
        }
    }
    let continuation = match found.topics.last() {
        None if first && found.count > 0 => return Err(Failure::Protocol),
        None => None,
        Some(_)
            if first
                && usize::try_from(found.count).ok() == Some(found.topics.len())
                && !found
                    .topics
                    .iter()
                    .any(|t| matches!(t, e::ForumTopic::Deleted(_))) =>
        {
            None
        }
        Some(tail) => {
            let next = tail_cursor(tail, found.order_by_create_date, &found.messages, key.peer)?;
            if next == key.cursor {
                return Err(Failure::Protocol);
            }
            Some(next)
        }
    };
    let items = found
        .topics
        .into_iter()
        .map(|topic| match topic {
            e::ForumTopic::Deleted(t) => TopicItem::Unavailable(t.id),
            e::ForumTopic::Topic(t)
                if t.short
                    || t.hidden
                    || t.title_missing
                    || t.title.len() > 4096
                    || t.title.trim().is_empty() =>
            {
                TopicItem::Unavailable(t.id)
            }
            e::ForumTopic::Topic(t) => TopicItem::Visible(TopicRow {
                id: t.id,
                title: t.title,
                closed: t.closed,
                pinned: t.pinned,
            }),
        })
        .collect();
    Ok(TopicPage {
        items,
        continuation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccountId, GroupDetails, GroupRole, session::AccountSession, wire::Script};
    use grammers_client::tl::{Deserializable, Serializable};
    use grammers_session::Session;
    use grammers_session::types::{ChannelKind, PeerAuth, PeerInfo};
    use std::{cell::RefCell, rc::Rc, sync::Arc};

    const RAW: i64 = 128;
    const PEER: PeerId = PeerId(-1_000_000_000_128);

    fn key() -> PageKey {
        PageKey {
            scope: Scope {
                account: AccountId(1),
                generation: 1,
            },
            peer: PEER,
            request: 1,
            cursor: TopicCursor::default(),
        }
    }

    fn forum() -> GroupInfo {
        GroupInfo::Active(GroupDetails {
            kind: GroupKind::Forum,
            members: None,
            role: Some(GroupRole::Member),
            protected: false,
            admin: Box::new([]),
            personal: None,
            defaults: None,
            community: false,
        })
    }

    fn peer(raw: i64) -> e::Peer {
        t::PeerChannel { channel_id: raw }.into()
    }

    fn topic(id: i32) -> t::ForumTopic {
        t::ForumTopic {
            my: false,
            closed: false,
            pinned: false,
            short: false,
            hidden: false,
            title_missing: false,
            id,
            date: 700 + id,
            peer: peer(RAW),
            title: "Test topic".to_owned(),
            icon_color: 0,
            icon_emoji_id: None,
            top_message: 100 + id,
            read_inbox_max_id: 0,
            read_outbox_max_id: 0,
            unread_count: 0,
            unread_mentions_count: 0,
            unread_reactions_count: 0,
            unread_poll_votes_count: 0,
            from_id: t::PeerUser { user_id: 9 }.into(),
            notify_settings: t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap().into(),
            draft: None,
        }
    }

    fn channel() -> e::Chat {
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&RAW.to_le_bytes());
        bare.extend_from_slice(&"fixture forum".to_owned().to_bytes());
        bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
        bare.extend_from_slice(&1_i32.to_le_bytes());
        let mut channel = t::Channel::from_bytes(&bare).unwrap();
        channel.megagroup = true;
        channel.forum = true;
        channel.into()
    }

    fn packet(topics: Vec<e::ForumTopic>) -> t::messages::ForumTopics {
        t::messages::ForumTopics {
            order_by_create_date: false,
            count: 200,
            topics,
            messages: vec![],
            chats: vec![channel()],
            users: vec![],
            pts: 1,
        }
    }

    fn msg(raw: i64, id: i32, date: i32) -> e::Message {
        let mut bare = vec![0; 8]; // no optional flags
        bare.extend_from_slice(&id.to_le_bytes());
        bare.extend_from_slice(&peer(raw).to_bytes());
        bare.extend_from_slice(&date.to_le_bytes());
        bare.extend_from_slice(&"fixture".to_owned().to_bytes());
        t::Message::from_bytes(&bare).unwrap().into()
    }

    #[test]
    fn short_page_uses_last_topic_and_date_of_its_own_top_message() {
        let mut r = packet(vec![topic(2).into(), topic(8).into()]);
        r.messages = vec![
            msg(RAW + 1, 108, 900),
            msg(RAW, 108, 801),
            msg(RAW, 102, 802),
        ];
        let page = project(key(), RAW, r).unwrap();
        assert_eq!(
            page.continuation,
            Some(TopicCursor {
                offset_date: 801,
                offset_id: 108,
                offset_topic: 8,
                order_by_create_date: false,
            })
        );
        assert_eq!(page.items.len(), 2);
    }

    #[test]
    fn creation_order_and_withheld_last_general_title_do_not_lose_cursor() {
        let mut hidden = topic(1);
        hidden.hidden = true;
        let mut r = packet(vec![topic(7).into(), hidden.into()]);
        r.order_by_create_date = true;
        let p = project(key(), RAW, r).unwrap();
        assert!(matches!(p.items[1], TopicItem::Unavailable(1)));
        assert_eq!(p.continuation.unwrap().offset_date, 701);
        assert!(matches!(&p.items[0], TopicItem::Visible(row) if row.id == 7));
    }

    #[test]
    fn foreign_topic_and_ambiguous_or_missing_tail_date_cannot_advance() {
        let mut t = topic(8);
        t.peer = peer(RAW + 1);
        assert!(matches!(
            project(key(), RAW, packet(vec![t.into()])),
            Err(Failure::Protocol)
        ));
        for messages in [
            vec![],
            vec![msg(RAW + 1, 108, 10)],
            vec![msg(RAW, 108, 80), msg(RAW, 108, 81)],
        ] {
            let mut r = packet(vec![topic(8).into()]);
            r.messages = messages;
            assert!(matches!(project(key(), RAW, r), Err(Failure::Protocol)));
        }
        let deleted: e::ForumTopic = t::ForumTopicDeleted { id: 8 }.into();
        assert!(matches!(
            project(key(), RAW, packet(vec![deleted])),
            Err(Failure::Protocol)
        ));
    }

    #[test]
    fn short_metadata_is_withheld_and_closed_topics_remain_readable() {
        let mut short = topic(3);
        short.short = true;
        let mut closed = topic(4);
        closed.closed = true;
        let deleted = t::ForumTopicDeleted { id: 2 }.into();
        let mut r = packet(vec![deleted, short.into(), closed.into()]);
        r.order_by_create_date = true;
        let page = project(key(), RAW, r).unwrap();
        assert!(matches!(page.items[0], TopicItem::Unavailable(2)));
        assert!(matches!(page.items[1], TopicItem::Unavailable(3)));
        assert!(matches!(&page.items[2], TopicItem::Visible(row) if row.closed));
    }

    #[test]
    fn inconsistent_count_or_changed_order_cannot_claim_completion() {
        let mut r = packet(vec![topic(2).into(), topic(8).into()]);
        r.count = 1;
        r.order_by_create_date = true;
        assert!(matches!(project(key(), RAW, r), Err(Failure::Protocol)));
        let mut k = key();
        k.cursor = TopicCursor {
            offset_date: 96,
            offset_id: 17,
            offset_topic: 2,
            order_by_create_date: true,
        };
        let empty = packet(vec![]);
        assert!(matches!(project(k, RAW, empty), Err(Failure::Protocol)));
    }

    #[test]
    fn contradictory_community_closes_access_but_unrelated_groups_do_not() {
        let community = t::Community {
            creator: false,
            left: false,
            min: false,
            collapsed_in_dialogs: false,
            id: RAW,
            access_hash: None,
            title: "fixture".into(),
            photo: e::ChatPhoto::Empty,
            date: 1,
            admin_rights: None,
            default_banned_rights: None,
        }
        .into();
        let forbidden = |id| {
            t::CommunityForbidden {
                id,
                access_hash: None,
                title: "fixture".into(),
            }
            .into()
        };
        for revoked in [community, forbidden(RAW)] {
            let mut r = packet(vec![topic(6).into()]);
            r.count = 1;
            r.chats.push(revoked);
            assert!(matches!(project(key(), RAW, r), Err(Failure::Denied)));
        }
        let basic = t::ChatForbidden {
            id: RAW,
            title: "fixture".into(),
        }
        .into();
        assert_eq!(check_evidence(&[forbidden(RAW + 1), basic], RAW), Ok(false));
    }

    async fn fixture(script: Script) -> Wire {
        let session = Arc::new(AccountSession::fresh(AccountId(1), 1));
        session.replace_owner(77);
        session
            .cache_peer(PeerInfo::Channel {
                id: RAW,
                auth: Some(PeerAuth::from_hash(7)),
                kind: Some(ChannelKind::Megagroup),
            })
            .await
            .unwrap();
        Wire::fixture_active(session, script)
    }

    #[tokio::test]
    async fn actual_rpc_is_bounded_read_only_and_preserves_requested_offsets() {
        let mut k = key();
        k.cursor = TopicCursor {
            offset_date: 91,
            offset_id: 18,
            offset_topic: 3,
            order_by_create_date: false,
        };
        let request_count = Rc::new(std::cell::Cell::new(0));
        let observed = request_count.clone();
        let wire = fixture(Box::new(move |bytes| {
            let q = f::messages::GetForumTopics::from_boxed_bytes(&bytes).unwrap();
            assert!(matches!(q.peer,e::InputPeer::Channel(ch) if ch.channel_id == RAW && ch.access_hash == 7));
            assert!(q.q.is_none());
            assert_eq!((q.offset_date, q.offset_id, q.offset_topic, q.limit),(91,18,3,100));
            observed.set(observed.get()+1);
            Ok(e::messages::ForumTopics::Topics(packet(vec![])).to_bytes())
        })).await;
        let ticket = Arc::new(());
        let page = fetch(
            &wire,
            k.scope,
            k,
            (PEER, &forum()),
            &Arc::downgrade(&ticket),
        )
        .await
        .unwrap();
        assert!(page.items.is_empty() && page.continuation.is_none());
        assert_eq!(request_count.get(), 1);
    }

    #[tokio::test]
    async fn wrong_scope_peer_grant_or_dead_ticket_never_calls_transport() {
        let wire = fixture(Box::new(|_| panic!("unexpected RPC"))).await;
        let k = key();
        let ticket = Arc::new(());
        let weak = Arc::downgrade(&ticket);
        let another = Scope {
            generation: 2,
            ..k.scope
        };
        assert!(matches!(
            fetch(&wire, another, k, (PEER, &forum()), &weak).await,
            Err(Failure::Stale)
        ));
        assert!(matches!(
            fetch(&wire, k.scope, k, (PeerId(7), &forum()), &weak).await,
            Err(Failure::Stale)
        ));
        assert!(matches!(
            fetch(&wire, k.scope, k, (PEER, &GroupInfo::Partial), &weak).await,
            Err(Failure::Denied)
        ));
        let monoforum = PeerId(-2_002_147_483_649);
        let mk = PageKey {
            peer: monoforum,
            ..k
        };
        assert!(matches!(
            fetch(&wire, k.scope, mk, (monoforum, &forum()), &weak).await,
            Err(Failure::UnknownPeer)
        ));
        drop(ticket);
        assert!(matches!(
            fetch(&wire, k.scope, k, (PEER, &forum()), &weak).await,
            Err(Failure::Stale)
        ));
    }

    #[tokio::test]
    async fn close_while_rpc_in_flight_discards_even_a_success_reply() {
        let keep = Arc::new(());
        let weak = Arc::downgrade(&keep);
        let grant = RefCell::new(Some(keep));
        let wire = fixture(Box::new(move |_| {
            drop(grant.borrow_mut().take());
            let mut r = packet(vec![topic(4).into()]);
            r.count = 1;
            Ok(e::messages::ForumTopics::Topics(r).to_bytes())
        }))
        .await;
        let k = key();
        assert!(matches!(
            fetch(&wire, k.scope, k, (PEER, &forum()), &weak).await,
            Err(Failure::Stale)
        ));
    }

    #[tokio::test]
    async fn queued_update_before_result_never_publishes_topic_names() {
        use grammers_session::updates::UpdatesLike;
        let session = Arc::new(AccountSession::fresh(AccountId(1), 1));
        session.replace_owner(77);
        session
            .cache_peer(PeerInfo::Channel {
                id: RAW,
                auth: Some(PeerAuth::from_hash(7)),
                kind: Some(ChannelKind::Megagroup),
            })
            .await
            .unwrap();
        let (tx, updates) = tokio::sync::mpsc::channel(2);
        let wire = Wire::fixture_with(
            session,
            Box::new(move |_| {
                tx.try_send(UpdatesLike::ConnectionClosed).unwrap();
                let mut r = packet(vec![topic(4).into()]);
                r.count = 1;
                Ok(e::messages::ForumTopics::Topics(r).to_bytes())
            }),
            updates,
        );
        let k = key();
        let ticket = Arc::new(());
        assert!(matches!(
            fetch(
                &wire,
                k.scope,
                k,
                (PEER, &forum()),
                &Arc::downgrade(&ticket)
            )
            .await,
            Err(Failure::Stale)
        ));
        assert_eq!(wire.waiting(), 1);
    }
    #[test]
    fn duplicate_positive_forum_metadata_is_scoped_changed() {
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&RAW.to_le_bytes());
        bare.extend_from_slice(&"fixture forum".to_owned().to_bytes());
        bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
        bare.extend_from_slice(&1_i32.to_le_bytes());
        let mut channel = t::Channel::from_bytes(&bare).unwrap();
        channel.megagroup = true;
        channel.forum = true;
        let object: e::Chat = channel.into();
        assert_eq!(check_evidence(std::slice::from_ref(&object), RAW), Ok(true));
        assert_eq!(
            check_evidence(&[object.clone(), object], RAW),
            Err(Failure::Changed)
        );
    }

    #[tokio::test]
    async fn malformed_or_missing_or_duplicate_evidence_never_publishes_topics() {
        use crate::wire::RpcFailure;
        let mut missing = packet(vec![topic(2).into()]);
        missing.count = 1;
        missing.chats.clear();
        let mut duplicate = packet(vec![topic(2).into()]);
        duplicate.count = 1;
        duplicate.chats.push(channel());
        for (response, expected) in [
            (Ok(vec![1, 2, 3]), Failure::Changed),
            (
                Ok(e::messages::ForumTopics::Topics(missing).to_bytes()),
                Failure::Changed,
            ),
            (
                Ok(e::messages::ForumTopics::Topics(duplicate).to_bytes()),
                Failure::Changed,
            ),
            (Err(RpcFailure::Other(Failure::Protocol)), Failure::Protocol),
        ] {
            let response = RefCell::new(Some(response));
            let wire = fixture(Box::new(move |_| {
                response
                    .borrow_mut()
                    .take()
                    .expect("only one directory RPC")
            }))
            .await;
            let k = key();
            let lease = Arc::new(());
            assert!(
                matches!(fetch(&wire, k.scope, k, (PEER, &forum()), &Arc::downgrade(&lease)).await, Err(error) if error == expected)
            );
        }
    }
}
