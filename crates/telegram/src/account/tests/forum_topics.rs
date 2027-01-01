// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic actor tests. No real account data or Telegram connection.
use super::*;
use crate::forum_topics::{PageKey, TopicCursor};

const RAW: i64 = 128;
const PEER: PeerId = PeerId(-1_000_000_000_128);

fn key() -> PageKey {
    PageKey {
        scope: Scope {
            account: AccountId(2),
            generation: 3,
        },
        peer: PEER,
        request: 1,
        cursor: TopicCursor::default(),
    }
}

fn forum_channel(protected: bool) -> t::Channel {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&RAW.to_le_bytes());
    bare.extend_from_slice(&"Test forum".to_owned().to_bytes());
    bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
    bare.extend_from_slice(&1_i32.to_le_bytes());
    let mut chat = t::Channel::from_bytes(&bare).unwrap();
    chat.megagroup = true;
    chat.forum = true;
    chat.noforwards = protected;
    chat.access_hash = Some(7);
    chat
}

fn forum_dialog(protected: bool) -> Vec<u8> {
    let mut p = paging::slice(1..=1);
    let chat = forum_channel(protected);
    p.chats.push(chat.into());
    let e::Dialog::Dialog(dialog) = &mut p.dialogs[0] else {
        panic!()
    };
    dialog.peer = t::PeerChannel { channel_id: RAW }.into();
    let e::Message::Message(message) = &mut p.messages[0] else {
        panic!()
    };
    message.peer_id = dialog.peer.clone();
    e::messages::Dialogs::Slice(p).to_bytes()
}

fn empty_topics(count: i32) -> Vec<u8> {
    e::messages::ForumTopics::Topics(t::messages::ForumTopics {
        count,
        order_by_create_date: false,
        topics: vec![],
        messages: vec![],
        chats: vec![forum_channel(false).into()],
        users: vec![],
        pts: 1,
    })
    .to_bytes()
}

#[tokio::test]
async fn loaded_forum_dispatches_to_its_own_scope_without_read_or_send() {
    let (mut owner, mut events) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let script = scripted(vec![
        (
            f::messages::GetDialogs::CONSTRUCTOR_ID,
            Ok(forum_dialog(false)),
        ),
        (
            f::messages::GetForumTopics::CONSTRUCTOR_ID,
            Ok(empty_topics(10)),
        ),
        (
            f::messages::GetForumTopics::CONSTRUCTOR_ID,
            Ok(empty_topics(0)),
        ),
        (
            f::messages::GetDialogs::CONSTRUCTOR_ID,
            Ok(forum_dialog(true)),
        ),
    ]);
    let mut c = active_read_fixture(&owner, script).await;
    let token = Arc::new(());
    let command = |key| Command::ForumTopics {
        key,
        ticket: Arc::downgrade(&token),
    };
    let k = key();
    // Shape-valid peer is not sufficient until a forum is positively loaded.
    assert_eq!(c.command(command(k)).await, Err(Failure::Denied));
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Event::Dialogs { dialogs, .. }) if dialogs.len() == 1 && dialogs[0].peer == PEER)
    );
    let bad = PageKey {
        scope: Scope {
            generation: 4,
            ..k.scope
        },
        ..k
    };
    assert_eq!(c.command(command(bad)).await, Err(Failure::Stale));
    // Busy forum changed: unable to verify continuation, not a fatal protocol error.
    assert_eq!(c.command(command(k)).await, Err(Failure::Changed));
    assert_eq!(c.auth, Auth::Authorized);
    c.command(command(k)).await.unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Event::ForumTopics { key, result: Ok(page) }) if key == k && page.items.is_empty() && page.continuation.is_none())
    );
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert_eq!(c.command(command(k)).await, Err(Failure::Denied));
    // Any unintended history, read, write or additional RPC would exhaust the script.
}

#[tokio::test]
async fn stale_epoch_and_failure_receipts_retain_page_identity() {
    let (owner, mut events) = account(Arc::new(TestVault::default()));
    let mut c = active_read_fixture(&owner, scripted(vec![])).await;
    let token = Arc::new(());
    let cmd = Command::ForumTopics {
        key: key(),
        ticket: Arc::downgrade(&token),
    };
    let failure = cmd.failure_scope();
    assert!(
        matches!(failure.failed(Failure::Offline),Event::ForumTopics { key: k, result: Err(Failure::Offline) } if k == key())
    );
    c.process(Input::Stale(failure)).await.unwrap();
    assert!(
        matches!(events.try_recv(),Ok(Event::ForumTopics { key: k, result: Err(Failure::Stale) }) if k == key())
    );
    assert_eq!(c.command(cmd).await, Err(Failure::Stale)); // unbound actor, no inherited generation
}

#[tokio::test]
async fn later_request_cannot_use_an_old_forum_grant_after_contradictory_evidence() {
    let (mut owner, _) = account(Arc::new(TestVault::default()));
    // Keep an event receiver alive so an emitted result is observable.
    let (out, mut events) = mpsc::channel(64);
    owner.events = out;
    owner.generation = Some(3);
    let get = f::messages::GetDialogs::CONSTRUCTOR_ID;
    let lookup = f::messages::GetForumTopics::CONSTRUCTOR_ID;
    let mut deny = t::messages::ForumTopics {
        count: 0,
        order_by_create_date: false,
        topics: vec![],
        messages: vec![],
        users: vec![],
        chats: vec![],
        pts: 1,
    };
    deny.chats.push(
        t::CommunityForbidden {
            id: RAW,
            access_hash: None,
            title: "fixture".into(),
        }
        .into(),
    );
    let dialog = |top: i32, is_forum: bool| {
        let mut reply = e::messages::Dialogs::from_bytes(&forum_dialog(false)).unwrap();
        let e::messages::Dialogs::Slice(p) = &mut reply else {
            panic!()
        };
        let e::Chat::Channel(c) = &mut p.chats[0] else {
            panic!()
        };
        c.forum = is_forum;
        let e::Dialog::Dialog(d) = &mut p.dialogs[0] else {
            panic!()
        };
        d.top_message = top;
        let e::Message::Message(m) = &mut p.messages[0] else {
            panic!()
        };
        m.id = top;
        reply.to_bytes()
    };
    let script = scripted(vec![
        (get, Ok(dialog(20, true))),
        (
            lookup,
            Ok(e::messages::ForumTopics::Topics(deny).to_bytes()),
        ),
        // Retry with prior grant must be locally denied before any RPC.
        (get, Ok(dialog(19, true))),
        (lookup, Ok(empty_topics(0))),
        (get, Ok(dialog(18, false))),
        // Same ID changed to a non-forum; no RPC until authoritative refresh.
        (get, Ok(dialog(17, true))),
        (lookup, Ok(empty_topics(0))),
    ]);
    let mut c = active_read_fixture(&owner, script).await;
    let list = || Command::Dialogs { archived: false };
    let ticket = Arc::new(());
    let topics = || Command::ForumTopics {
        key: key(),
        ticket: Arc::downgrade(&ticket),
    };
    c.command(list()).await.unwrap();
    assert_eq!(c.command(topics()).await, Err(Failure::Denied));
    assert_eq!(c.command(topics()).await, Err(Failure::Denied));
    c.command(list()).await.unwrap();
    c.command(topics()).await.unwrap();
    c.command(list()).await.unwrap();
    assert_eq!(c.command(topics()).await, Err(Failure::Denied));
    c.command(list()).await.unwrap();
    c.command(topics()).await.unwrap();
    let mut accepted = 0;
    while let Ok(event) = events.try_recv() {
        if matches!(event, Event::ForumTopics { result: Ok(_), .. }) {
            accepted += 1;
        }
    }
    assert_eq!(accepted, 2);
}

#[tokio::test]
async fn nonforum_metadata_in_history_revokes_topic_panel_not_the_chat() {
    let (mut owner, mut events) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let mut reply = e::messages::Dialogs::from_bytes(&forum_dialog(false)).unwrap();
    let e::messages::Dialogs::Slice(p) = &mut reply else {
        panic!()
    };
    let e::Chat::Channel(c) = &mut p.chats[0] else {
        panic!()
    };
    c.forum = false;
    let history = e::messages::Messages::Messages(t::messages::Messages {
        messages: vec![],
        topics: vec![],
        users: vec![],
        chats: std::mem::take(&mut p.chats),
    })
    .to_bytes();
    let mut worker = active_read_fixture(
        &owner,
        scripted(vec![
            (
                f::messages::GetDialogs::CONSTRUCTOR_ID,
                Ok(forum_dialog(false)),
            ),
            (f::messages::GetHistory::CONSTRUCTOR_ID, Ok(history)),
        ]),
    )
    .await;
    worker
        .command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
    worker
        .command(Command::History {
            peer: PEER,
            request: 7,
            before: None,
        })
        .await
        .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::ForumUnavailable(PEER))
    ));
    assert!(matches!(
        events.try_recv(),
        Ok(Event::History {
            peer: PEER,
            request: 7,
            ..
        })
    ));
    assert!(!worker.groups.unavailable(PEER));
    let ticket = Arc::new(());
    let result = worker
        .command(Command::ForumTopics {
            key: key(),
            ticket: Arc::downgrade(&ticket),
        })
        .await;
    assert_eq!(result, Err(Failure::Denied)); // no extra RPC
}

#[tokio::test]
async fn cancelled_lookup_keeps_only_same_forum_negative_evidence() {
    // RPC refusal and forbidden same-target metadata both take precedence over
    // loss of the UI ticket. Adjacent restrictions and successful payloads do not.
    for case in 0..4 {
        let (mut owner, mut events) = account(Arc::new(TestVault::default()));
        owner.generation = Some(3);
        let token = Arc::new(());
        let cancelled = Arc::downgrade(&token);
        let lease = RefCell::new(Some(token));
        let calls = Rc::new(std::cell::Cell::new(0));
        let count = calls.clone();
        let mut worker = active_read_fixture(
            &owner,
            Box::new(move |bytes| {
                let at = count.get();
                count.set(at + 1);
                let method = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                if at == 0 {
                    assert_eq!(method, f::messages::GetDialogs::CONSTRUCTOR_ID);
                    return Ok(forum_dialog(false));
                }
                assert_eq!(method, f::messages::GetForumTopics::CONSTRUCTOR_ID);
                if at == 1 {
                    drop(lease.borrow_mut().take());
                    if case == 0 {
                        return Err(RpcFailure::Other(Failure::Denied));
                    }
                    let mut r = t::messages::ForumTopics {
                        topics: vec![],
                        messages: vec![],
                        users: vec![],
                        chats: vec![],
                        count: if case == 1 { -1 } else { 0 },
                        pts: 1,
                        order_by_create_date: false,
                    };
                    if case == 1 || case == 2 {
                        r.chats.push(
                            t::CommunityForbidden {
                                id: if case == 1 { RAW } else { RAW + 1 },
                                access_hash: None,
                                title: "fixture".into(),
                            }
                            .into(),
                        );
                    }
                    return Ok(e::messages::ForumTopics::Topics(r).to_bytes());
                }
                assert!(
                    case >= 2 && at == 2,
                    "stale grant caused an extra directory read"
                );
                Ok(empty_topics(0))
            }),
        )
        .await;
        worker
            .command(Command::Dialogs { archived: false })
            .await
            .unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
        let old = worker
            .command(Command::ForumTopics {
                key: key(),
                ticket: cancelled,
            })
            .await;
        let fresh = Arc::new(());
        let next = Command::ForumTopics {
            key: PageKey {
                request: 2,
                ..key()
            },
            ticket: Arc::downgrade(&fresh),
        };
        if case < 2 {
            assert_eq!(old, Err(Failure::Denied));
            assert!(matches!(
                events.try_recv(),
                Ok(Event::ForumUnavailable(PEER))
            ));
            assert_eq!(worker.command(next).await, Err(Failure::Denied));
            assert_eq!(calls.get(), 2);
        } else {
            assert_eq!(old, Err(Failure::Stale));
            assert!(events.try_recv().is_err());
            worker.command(next).await.unwrap();
            assert!(matches!(
                events.try_recv(),
                Ok(Event::ForumTopics { result: Ok(_), .. })
            ));
            assert_eq!(calls.get(), 3);
        }
    }
}

#[tokio::test]
async fn cancelled_request_does_not_swallow_account_error_or_clear_rpc_backoff() {
    for expected in [
        Failure::Revoked,
        Failure::ConflictingSession,
        Failure::FloodWait(30),
    ] {
        let (mut owner, mut events) = account(Arc::new(TestVault::default()));
        owner.generation = Some(3);
        let token = Arc::new(());
        let ticket = Arc::downgrade(&token);
        let hold = RefCell::new(Some(token));
        let error = expected;
        let mut worker = active_read_fixture(
            &owner,
            Box::new(move |bytes| {
                let method = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                if method == f::messages::GetDialogs::CONSTRUCTOR_ID {
                    return Ok(forum_dialog(false));
                }
                assert_eq!(method, f::messages::GetForumTopics::CONSTRUCTOR_ID);
                drop(hold.borrow_mut().take().expect("only one directory lookup"));
                Err(RpcFailure::Other(error))
            }),
        )
        .await;
        worker
            .command(Command::Dialogs { archived: false })
            .await
            .unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
        assert_eq!(
            worker
                .command(Command::ForumTopics { key: key(), ticket })
                .await,
            Err(expected)
        );
        assert!(events.try_recv().is_err()); // no directory content
        if let Failure::FloodWait(_) = expected {
            assert!(matches!(
                worker
                    .wire
                    .limits
                    .check(f::messages::GetForumTopics::CONSTRUCTOR_ID, None),
                Err(Failure::FloodWait(_))
            ));
        }
    }
}

#[tokio::test]
async fn accepted_forum_update_rejects_min_community_alias_in_either_order() {
    for reverse in [false, true] {
        let (mut owner, mut events) = account(Arc::new(TestVault::default()));
        owner.generation = Some(3);
        let mut worker = active_read_fixture(
            &owner,
            scripted(vec![
                (
                    f::messages::GetDialogs::CONSTRUCTOR_ID,
                    Ok(forum_dialog(false)),
                ),
                (
                    f::messages::GetForumTopics::CONSTRUCTOR_ID,
                    Ok(empty_topics(0)),
                ),
            ]),
        )
        .await;
        worker
            .command(Command::Dialogs { archived: false })
            .await
            .unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
        let e::messages::Dialogs::Slice(mut p) =
            e::messages::Dialogs::from_bytes(&forum_dialog(false)).unwrap()
        else {
            panic!()
        };
        let full = p.chats.pop().unwrap();
        let other_kind: e::Chat = t::Community {
            creator: false,
            left: false,
            min: true,
            collapsed_in_dialogs: false,
            id: RAW,
            access_hash: None,
            title: "Synthetic community".into(),
            photo: e::ChatPhoto::Empty,
            date: 1,
            admin_rights: None,
            default_banned_rights: None,
        }
        .into();
        let mut chats = vec![full.clone(), other_kind];
        if reverse {
            chats.reverse();
        }
        let recv = |seq, chats| {
            let raw = e::Updates::Updates(t::Updates {
                updates: vec![t::UpdateChannel { channel_id: RAW }.into()],
                chats,
                users: vec![],
                date: 10 + seq,
                seq,
            });
            Input::Update(Box::new(UpdatesLike::from_bytes(&raw.to_bytes()).unwrap()))
        };
        worker.process(recv(4, chats)).await.unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::ForumUnavailable(PEER))
        ));
        let lease = Arc::new(());
        let command = || Command::ForumTopics {
            key: key(),
            ticket: Arc::downgrade(&lease),
        };
        assert_eq!(worker.command(command()).await, Err(Failure::Denied));
        worker.process(recv(5, vec![full])).await.unwrap();
        worker.command(command()).await.unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::ForumTopics { result: Ok(_), .. })
        ));
    }
}

/// Reproduce the command turn winning the select after a real search timeout:
/// the queue has no raw packets, but its ordered connection marker is pending.
#[tokio::test]
async fn timed_out_search_blocks_queued_forum_and_shared_reads_until_recovery() {
    use crate::shared_history::{
        Admission, Current, Extent, Key, Kind, Label, Pager, RawPage, RawRow,
    };
    let (mut owner, mut events) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let common =
        e::updates::Difference::Empty(t::updates::DifferenceEmpty { date: 6, seq: 3 }).to_bytes();
    let rpc = scripted(vec![
        (
            f::messages::GetDialogs::CONSTRUCTOR_ID,
            Ok(forum_dialog(false)),
        ),
        (
            f::messages::SearchGlobal::CONSTRUCTOR_ID,
            Err(RpcFailure::Other(Failure::Timeout)),
        ),
        (f::updates::GetDifference::CONSTRUCTOR_ID, Ok(common)),
        (
            f::messages::GetForumTopics::CONSTRUCTOR_ID,
            Ok(empty_topics(0)),
        ),
    ]);
    let mut c = active_read_fixture(&owner, rpc).await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    let lease = Arc::new(());
    let ticket = || Arc::downgrade(&lease);
    assert_eq!(
        c.command(Command::GlobalSearch {
            request: 1,
            query: "test".into(),
            after: None,
            archive: false,
            ticket: ticket(),
        })
        .await,
        Err(Failure::Slow)
    );
    assert_eq!(c.wire.waiting(), 0);
    assert!(!c.search_sync_uncertain());
    let forum = || Command::ForumTopics {
        key: key(),
        ticket: ticket(),
    };
    let history = || Command::ForumHistory {
        key: crate::forum_history::PageKey {
            target: crate::forum_history::Target {
                scope: key().scope,
                peer: PEER,
                topic: 7,
            },
            serial: 1,
            before: 0,
        },
        ticket: ticket(),
    };
    let state = Current {
        key: Key {
            slot: 2,
            generation: 3,
            peer: 6,
            revision: 1,
        },
        admission: Admission::Allowed,
    };
    let mut pager = Pager::new(state, Kind::Link).unwrap();
    let request = pager.request(state).unwrap().unwrap();
    pager
        .accept(
            &request,
            state,
            RawPage {
                rows: vec![RawRow {
                    peer: Some(6),
                    id: 11,
                    label: Label::link("https://example.test/fixture"),
                }],
                extent: Extent::Complete,
            },
        )
        .unwrap();
    let shared = || Command::SharedHistory {
        id: 7,
        request: request.clone(),
        ticket: ticket(),
    };
    let jump = Command::SharedHistoryOpen {
        id: 8,
        jump: pager.jump(state, 11).unwrap(),
        ticket: ticket(),
    };
    while events.try_recv().is_ok() {}
    for (command, error) in [
        (forum(), Failure::Stale),
        (history(), Failure::Stale),
        (shared(), Failure::Busy),
        (jump, Failure::Busy),
    ] {
        assert_eq!(c.command(command).await, Err(error));
    }
    assert!(events.try_recv().is_err(), "no positive scoped receipt");
    let signal = c.wire.next().await.unwrap();
    assert!(matches!(signal, UpdatesLike::ConnectionClosed));
    c.process(Input::Update(Box::new(signal))).await.unwrap();
    assert!(c.search_sync_uncertain());
    assert_eq!(c.command(forum()).await, Err(Failure::Stale));
    assert_eq!(c.command(shared()).await, Err(Failure::Busy));
    c.recover().await.unwrap();
    assert!(!c.search_sync_uncertain());
    c.command(forum()).await.unwrap();
    assert!(
        std::iter::from_fn(|| events.try_recv().ok())
            .any(|ev| matches!(ev, Event::ForumTopics { result: Ok(_), .. }))
    );
}
