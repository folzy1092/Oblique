// SPDX-License-Identifier: GPL-3.0-or-later
//! Scripted typed RPC only; never native accounts, chats, network or Read.
use super::*;
use crate::{
    GroupDetails, GroupInfo, GroupKind, GroupRole,
    forum_history::{PAGE_SIZE, PageKey, Target},
};
use std::cell::Cell;
const RAW: i64 = 128;
const PEER: PeerId = PeerId(-1_000_000_000_128);
const TOPIC: i32 = 7;
const META: u32 = f::messages::GetForumTopicsById::CONSTRUCTOR_ID;
const HISTORY: u32 = f::messages::GetReplies::CONSTRUCTOR_ID;
fn key() -> PageKey {
    PageKey {
        target: Target {
            scope: Scope {
                account: AccountId(2),
                generation: 3,
            },
            peer: PEER,
            topic: TOPIC,
        },
        serial: 1,
        before: 0,
    }
}
fn forum() -> GroupInfo {
    GroupInfo::Active(GroupDetails {
        kind: GroupKind::Forum,
        members: Some(2),
        role: Some(GroupRole::Member),
        protected: false,
        admin: Box::new([]),
        personal: None,
        defaults: None,
        community: false,
    })
}
fn peer(id: i64) -> e::Peer {
    t::PeerChannel { channel_id: id }.into()
}
fn channel() -> t::Channel {
    let mut bytes = vec![0; 8];
    bytes.extend_from_slice(&RAW.to_le_bytes());
    bytes.extend_from_slice(&"Synthetic forum".to_owned().to_bytes());
    bytes.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
    bytes.extend_from_slice(&1_i32.to_le_bytes());
    let mut c = t::Channel::from_bytes(&bytes).unwrap();
    c.megagroup = true;
    c.forum = true;
    c.access_hash = Some(7);
    c
}
fn topic() -> t::ForumTopic {
    t::ForumTopic {
        my: false,
        closed: false,
        pinned: false,
        short: false,
        hidden: false,
        title_missing: false,
        id: TOPIC,
        date: 101,
        peer: peer(RAW),
        title: "Synthetic topic".into(),
        icon_color: 0,
        icon_emoji_id: None,
        top_message: 99,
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
fn meta(t: e::ForumTopic, ch: e::Chat) -> Vec<u8> {
    e::messages::ForumTopics::Topics(t::messages::ForumTopics {
        order_by_create_date: false,
        count: 1,
        topics: vec![t],
        messages: vec![],
        chats: vec![ch],
        users: vec![],
        pts: 1,
    })
    .to_bytes()
}
fn good_meta() -> Vec<u8> {
    meta(topic().into(), channel().into())
}
fn row(id: i32, root: i32) -> t::Message {
    let mut m = text(id);
    m.peer_id = peer(RAW);
    m.date = 200;
    let mut reply = t::MessageReplyHeader::from_bytes(&[0; 4]).unwrap();
    reply.forum_topic = true;
    reply.reply_to_msg_id = Some(root);
    reply.reply_to_top_id = Some(root);
    m.reply_to = Some(reply.into());
    m
}
fn history(rows: Vec<e::Message>, count: i32) -> Vec<u8> {
    e::messages::Messages::Slice(t::messages::MessagesSlice {
        inexact: false,
        count,
        next_rate: None,
        offset_id_offset: None,
        search_flood: None,
        messages: rows,
        topics: vec![],
        chats: vec![channel().into()],
        users: vec![],
    })
    .to_bytes()
}
async fn live(a: &Account, rpc: Script) -> Connected<'_> {
    let c = active_read_fixture(a, rpc).await;
    c.wire
        .session
        .cache_peers(vec![PeerInfo::from(e::Chat::Channel(channel()))])
        .await
        .unwrap();
    c
}
#[tokio::test]
async fn exact_typed_reads_scope_and_raw_omitted_cursor() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let k = PageKey {
        before: 30,
        ..key()
    };
    let calls = Rc::new(Cell::new(0));
    let n = calls.clone();
    let rpc = Box::new(move |bytes: Vec<u8>| {
        let at = n.get();
        n.set(at + 1);
        if at == 1 {
            let q = f::messages::GetReplies::from_boxed_bytes(&bytes).unwrap();
            assert!(matches!(q.peer,e::InputPeer::Channel(ch) if ch.channel_id==RAW));
            assert_eq!(
                (
                    q.msg_id,
                    q.offset_id,
                    q.offset_date,
                    q.add_offset,
                    q.limit,
                    q.max_id,
                    q.min_id,
                    q.hash
                ),
                (TOPIC, 30, 0, 0, PAGE_SIZE as i32, 0, 0, 0)
            );
            let mut hidden = row(27, TOPIC);
            hidden.noforwards = true;
            Ok(history(vec![row(29, TOPIC).into(), hidden.into()], 14))
        } else {
            assert!(at == 0 || at == 2);
            let q = f::messages::GetForumTopicsById::from_boxed_bytes(&bytes).unwrap();
            assert!(matches!(q.peer,e::InputPeer::Channel(ch) if ch.channel_id==RAW));
            assert_eq!(q.topics, vec![TOPIC]);
            Ok(good_meta())
        }
    });
    let c = live(&a, rpc).await;
    let token = Arc::new(());
    let p = crate::forum_history_wire::fetch(
        &c.wire,
        k.target.scope,
        k,
        (PEER, &forum()),
        &Arc::downgrade(&token),
    )
    .await
    .unwrap();
    assert_eq!(calls.get(), 3);
    assert_eq!(p.rows.len(), 1);
    assert_eq!(p.rows[0].id, 29);
    assert_eq!(p.omitted, 1);
    assert_eq!(p.next, Some(27));
}
#[tokio::test]
async fn wrong_peer_topic_order_and_duplicate_never_publish() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let token = Arc::new(());
    let k = key();
    for bad in [
        vec![row(29, TOPIC + 1).into()],
        {
            let mut m = row(29, TOPIC);
            m.peer_id = peer(RAW + 1);
            vec![m.into()]
        },
        vec![row(27, TOPIC).into(), row(29, TOPIC).into()],
        vec![row(29, TOPIC).into(), row(29, TOPIC).into()],
        {
            let mut m = row(29, TOPIC);
            m.reply_to = None;
            vec![m.into()]
        },
    ] {
        let c = live(
            &a,
            scripted(vec![
                (META, Ok(good_meta())),
                (HISTORY, Ok(history(bad, 5))),
            ]),
        )
        .await;
        assert!(matches!(
            crate::forum_history_wire::fetch(
                &c.wire,
                k.target.scope,
                k,
                (PEER, &forum()),
                &Arc::downgrade(&token)
            )
            .await,
            Err(Failure::Changed)
        ));
    }
}
#[tokio::test]
async fn deleted_or_denied_topic_before_and_after_read_withholds_page() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let token = Arc::new(());
    let k = key();
    let deleted = || meta(t::ForumTopicDeleted { id: TOPIC }.into(), channel().into());
    let blocked = || {
        let mut ch = channel();
        ch.noforwards = true;
        meta(topic().into(), ch.into())
    };
    for (response, expected) in [(deleted(), Failure::Changed), (blocked(), Failure::Denied)] {
        let c = live(&a, scripted(vec![(META, Ok(response.clone()))])).await;
        assert!(
            matches!(crate::forum_history_wire::fetch(&c.wire,k.target.scope,k,(PEER,&forum()),&Arc::downgrade(&token)).await,Err(e) if e==expected)
        );
        let c = live(
            &a,
            scripted(vec![
                (META, Ok(good_meta())),
                (HISTORY, Ok(history(vec![row(29, TOPIC).into()], 1))),
                (META, Ok(response)),
            ]),
        )
        .await;
        assert!(
            matches!(crate::forum_history_wire::fetch(&c.wire,k.target.scope,k,(PEER,&forum()),&Arc::downgrade(&token)).await,Err(e) if e==expected)
        );
    }
}
#[tokio::test]
async fn invalid_scope_general_and_dead_ticket_issue_no_rpc() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let token = Arc::new(());
    let k = key();
    let c = live(&a, scripted(vec![])).await;
    let mut bad = k;
    bad.target.topic = 1;
    assert!(matches!(
        crate::forum_history_wire::fetch(
            &c.wire,
            k.target.scope,
            bad,
            (PEER, &forum()),
            &Arc::downgrade(&token)
        )
        .await,
        Err(Failure::Input)
    ));
    assert!(matches!(
        crate::forum_history_wire::fetch(
            &c.wire,
            Scope {
                generation: 4,
                ..k.target.scope
            },
            k,
            (PEER, &forum()),
            &Arc::downgrade(&token)
        )
        .await,
        Err(Failure::Stale)
    ));
    assert!(matches!(
        crate::forum_history_wire::fetch(
            &c.wire,
            k.target.scope,
            k,
            (PEER, &GroupInfo::Partial),
            &Arc::downgrade(&token)
        )
        .await,
        Err(Failure::Denied)
    ));
    let expired = {
        let strong = Arc::new(());
        Arc::downgrade(&strong)
    };
    assert!(matches!(
        crate::forum_history_wire::fetch(&c.wire, k.target.scope, k, (PEER, &forum()), &expired)
            .await,
        Err(Failure::Stale)
    ));
}
#[tokio::test]
async fn dropping_ticket_during_reply_prevents_aftercheck_and_result() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let token = Arc::new(());
    let weak = Arc::downgrade(&token);
    let holder = RefCell::new(Some(token));
    let step = Cell::new(0);
    let k = key();
    let rpc = Box::new(move |bytes: Vec<u8>| {
        let at = step.get();
        step.set(at + 1);
        if at == 0 {
            assert_eq!(u32::from_le_bytes(bytes[..4].try_into().unwrap()), META);
            Ok(good_meta())
        } else {
            assert_eq!(at, 1);
            assert_eq!(u32::from_le_bytes(bytes[..4].try_into().unwrap()), HISTORY);
            holder.borrow_mut().take();
            Ok(history(vec![row(29, TOPIC).into()], 1))
        }
    });
    let c = live(&a, rpc).await;
    assert!(matches!(
        crate::forum_history_wire::fetch(&c.wire, k.target.scope, k, (PEER, &forum()), &weak).await,
        Err(Failure::Stale)
    ));
}

#[tokio::test]
async fn missing_fresh_channel_proof_and_restriction_do_not_use_cached_grant() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let token = Arc::new(());
    let k = key();
    let missing = e::messages::ForumTopics::Topics(t::messages::ForumTopics {
        count: 1,
        order_by_create_date: false,
        topics: vec![topic().into()],
        messages: vec![],
        chats: vec![],
        users: vec![],
        pts: 1,
    })
    .to_bytes();
    let c = live(&a, scripted(vec![(META, Ok(missing))])).await;
    assert!(matches!(
        crate::forum_history_wire::fetch(
            &c.wire,
            k.target.scope,
            k,
            (PEER, &forum()),
            &Arc::downgrade(&token)
        )
        .await,
        Err(Failure::Changed)
    ));
    let mut blocked = channel();
    let mut rights = t::ChatBannedRights::from_bytes(&[0; 8]).unwrap();
    rights.view_messages = true;
    blocked.default_banned_rights = Some(rights.into());
    let c = live(
        &a,
        scripted(vec![(META, Ok(meta(topic().into(), blocked.into())))]),
    )
    .await;
    assert!(matches!(
        crate::forum_history_wire::fetch(
            &c.wire,
            k.target.scope,
            k,
            (PEER, &forum()),
            &Arc::downgrade(&token)
        )
        .await,
        Err(Failure::Denied)
    ));
}

#[test]
fn forum_pages_share_the_scoped_recovery_barrier_without_changing_reads() {
    let token = Arc::new(());
    let k = key();
    let mut barrier = ReadBarrier::default();
    let history = |seen, key| Dispatch {
        observed: 1,
        history_seen: seen,
        command: Command::ForumHistory {
            key,
            ticket: Arc::downgrade(&token),
        },
    };
    let directory = |seen| Dispatch {
        observed: 1,
        history_seen: seen,
        command: Command::ForumTopics {
            key: crate::forum_topics::PageKey {
                scope: k.target.scope,
                peer: k.target.peer,
                request: 1,
                cursor: Default::default(),
            },
            ticket: Arc::downgrade(&token),
        },
    };
    assert!(!barrier.stale(&history(0, k)));
    barrier.reset(Some(PEER)).unwrap();
    assert!(barrier.stale(&history(0, k)) && barrier.stale(&directory(0)));
    let mut other = k;
    other.target.peer = PeerId(PEER.0 - 1);
    assert!(!barrier.stale(&history(0, other)));
    assert!(!barrier.stale(&history(1, k)) && !barrier.stale(&directory(1)));
    barrier.reset(None).unwrap();
    assert!(barrier.stale(&history(1, k)) && barrier.stale(&history(1, other)));
    assert!(!barrier.stale(&history(2, k)));
    assert!(barrier.stale(&history(3, k)));
    barrier.invalidate_forum(PEER).unwrap();
    assert!(barrier.stale(&history(2, k)) && barrier.stale(&directory(2)));
    assert!(!barrier.stale(&history(2, other)));
    assert!(!barrier.stale(&Dispatch {
        observed: 1,
        history_seen: 2,
        command: Command::Read {
            request: 1,
            peer: PEER,
            through: MessageId(12)
        }
    }));
    assert!(!barrier.stale(&history(3, k)) && !barrier.stale(&directory(3)));
}

#[tokio::test]
async fn real_actor_requires_loaded_forum_and_emits_only_scoped_history() {
    let (mut owner, mut events) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let mut d = paging::slice(1..=1);
    d.chats.push(channel().into());
    let e::Dialog::Dialog(dialog) = &mut d.dialogs[0] else {
        panic!()
    };
    dialog.peer = peer(RAW);
    let e::Message::Message(message) = &mut d.messages[0] else {
        panic!()
    };
    message.peer_id = dialog.peer.clone();
    let dialogs = e::messages::Dialogs::Slice(d).to_bytes();
    let mut c = active_read_fixture(
        &owner,
        scripted(vec![
            (f::messages::GetDialogs::CONSTRUCTOR_ID, Ok(dialogs)),
            (META, Ok(good_meta())),
            (HISTORY, Ok(history(vec![row(29, TOPIC).into()], 1))),
            (META, Ok(good_meta())),
        ]),
    )
    .await;
    let token = Arc::new(());
    let k = key();
    let command = |key| Command::ForumHistory {
        key,
        ticket: Arc::downgrade(&token),
    };
    assert_eq!(c.command(command(k)).await, Err(Failure::Denied));
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert!(
        matches!(events.try_recv(),Ok(Event::Dialogs{dialogs,..}) if dialogs.len()==1 && dialogs[0].peer==PEER)
    );
    let mut stale = k;
    stale.target.scope.generation += 1;
    assert_eq!(c.command(command(stale)).await, Err(Failure::Stale));
    c.command(command(k)).await.unwrap();
    assert!(
        matches!(events.try_recv(),Ok(Event::ForumHistory{key,result:Ok(page)}) if key==k && page.rows.len()==1 && page.rows[0].id==29)
    );
    assert!(
        matches!(command(k).failure_scope().failed(Failure::Offline),Event::ForumHistory{key,result:Err(Failure::Offline)} if key==k)
    );
}

#[tokio::test]
async fn live_topic_edit_and_create_revoke_only_loaded_forum_without_rpc() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = active_read_fixture(&a, scripted(vec![])).await;
    c.groups.watch(&[crate::Dialog {
        peer: PEER,
        group: Some(Arc::new(forum())),
        title: "Synthetic".into(),
        preview: String::new(),
        head: Default::default(),
        top_message: MessageId(0),
        read_inbox_max_id: MessageId(0),
        unread: 0,
        unread_mark: None,
        pinned: false,
        mute: crate::dialog_mute::DialogMute::Unknown,
        archived: false,
    }]);
    for id in [RAW, RAW + 1] {
        c.boxes.try_set_channel_state(id, 500);
    }
    let create = || {
        t::MessageActionTopicCreate {
            title_missing: false,
            title: "Synthetic topic".into(),
            icon_color: 0,
            icon_emoji_id: None,
        }
        .into()
    };
    let edit = || {
        t::MessageActionTopicEdit {
            title: Some("Synthetic rename".into()),
            icon_emoji_id: None,
            closed: Some(true),
            hidden: Some(true),
        }
        .into()
    };
    for (id, pts, action) in [
        (RAW, 501, create()),
        (RAW + 1, 501, create()),
        (RAW, 502, edit()),
    ] {
        let message = t::MessageService {
            out: false,
            mentioned: false,
            media_unread: false,
            reactions_are_possible: false,
            silent: false,
            post: false,
            legacy: false,
            id: pts,
            from_id: None,
            peer_id: peer(id),
            saved_peer_id: None,
            reply_to: None,
            date: 125,
            action,
            reactions: None,
            ttl_period: None,
        }
        .into();
        let update = t::UpdateNewChannelMessage {
            message,
            pts,
            pts_count: 1,
        }
        .into();
        c.process(Input::Update(Box::new(UpdatesLike::Updates(
            e::Updates::UpdateShort(t::UpdateShort { update, date: 125 }),
        ))))
        .await
        .unwrap();
        if id == RAW {
            assert!(matches!(
                events.try_recv(),
                Ok(Event::ForumTopicsInvalidated(PEER))
            ));
        }
        // Ordinary service-message projection is retained for both loaded and
        // unloaded peers; only the additional forum invalidation is scoped.
        let expected_peer = crate::chats::peer_id(&peer(id)).unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::Message(row)) if row.peer == expected_peer
                && row.id == MessageId(pts)
                && row.text.is_empty()
                && matches!(row.extra.kind, crate::Kind::Service(_))
        ));
        assert!(events.try_recv().is_err());
        assert!(c.groups.eligible_forum(PEER).is_some());
        assert_eq!(
            c.boxes
                .session_state()
                .channels
                .iter()
                .find(|state| state.id == id)
                .unwrap()
                .pts,
            pts
        );
    }
}

#[tokio::test]
async fn malformed_success_is_scoped_but_raw_transport_remains_protocol() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let k = key();
    let lease = Arc::new(());
    for (script, expected) in [
        (vec![(META, Ok(vec![1, 2, 3]))], Failure::Changed),
        (
            vec![(META, Ok(good_meta())), (HISTORY, Ok(vec![1, 2, 3]))],
            Failure::Changed,
        ),
        (
            vec![
                (META, Ok(good_meta())),
                (HISTORY, Ok(history(vec![row(29, TOPIC).into()], 1))),
                (META, Ok(vec![1, 2, 3])),
            ],
            Failure::Changed,
        ),
        (
            vec![(META, Err(RpcFailure::Other(Failure::Protocol)))],
            Failure::Protocol,
        ),
        (
            vec![
                (META, Ok(good_meta())),
                (HISTORY, Err(RpcFailure::Other(Failure::Protocol))),
            ],
            Failure::Protocol,
        ),
    ] {
        let c = live(&a, scripted(script)).await;
        assert!(
            matches!(crate::forum_history_wire::fetch(&c.wire, k.target.scope, k, (PEER, &forum()), &Arc::downgrade(&lease)).await, Err(error) if error == expected)
        );
    }
}

#[tokio::test]
async fn plain_history_projection_excludes_media_entities_and_grouped_rows() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let k = key();
    let lease = Arc::new(());
    let mut media = row(28, TOPIC);
    media.media = Some(e::MessageMedia::Empty);
    let mut formatted = row(27, TOPIC);
    formatted.entities = Some(vec![
        t::MessageEntityBold {
            offset: 0,
            length: 1,
        }
        .into(),
    ]);
    let mut grouped = row(26, TOPIC);
    grouped.grouped_id = Some(42);
    let c = live(
        &a,
        scripted(vec![
            (META, Ok(good_meta())),
            (
                HISTORY,
                Ok(history(
                    vec![
                        row(29, TOPIC).into(),
                        media.into(),
                        formatted.into(),
                        grouped.into(),
                    ],
                    4,
                )),
            ),
            (META, Ok(good_meta())),
        ]),
    )
    .await;
    let page = crate::forum_history_wire::fetch(
        &c.wire,
        k.target.scope,
        k,
        (PEER, &forum()),
        &Arc::downgrade(&lease),
    )
    .await
    .unwrap();
    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.rows[0].id, 29);
    assert_eq!(page.omitted, 3);
}
