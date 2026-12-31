//! Exercise the worker, TL request bytes and local presentation events together.
//! Each script fails on unexpected calls and has no live transport fallback.
use super::*;
use grammers_session::types::{ChannelKind, PeerAuth};

pub(super) const PEER: PeerId = PeerId(6);
pub(super) const ID: MessageId = MessageId(43);
const CHANNEL: PeerId = PeerId(-1_000_000_000_099);

pub(super) fn own() -> t::Message {
    let mut m = text(ID.0);
    m.out = true;
    m
}

pub(super) fn edit(peer: PeerId) -> Command {
    Command::Edit {
        request: 17,
        peer,
        id: ID,
        expected: "test".into(),
        text: "changed".into(),
    }
}

fn check_edit(peer: PeerId, handle: &Arc<()>) -> Command {
    Command::CheckEdit {
        request: 18,
        peer,
        id: ID,
        expected: "test".into(),
        ticket: Arc::downgrade(handle),
    }
}

pub(super) fn delete(peer: PeerId, expected: &str) -> Command {
    Command::DeleteForMe {
        peer,
        id: ID,
        expected: expected.into(),
    }
}

pub(super) fn rows(messages: Vec<t::Message>) -> Vec<u8> {
    e::messages::Messages::Messages(t::messages::Messages {
        messages: messages.into_iter().map(Into::into).collect(),
        chats: vec![],
        topics: vec![],
        users: vec![],
    })
    .to_bytes()
}

fn update(update: e::Update) -> Vec<u8> {
    e::Updates::UpdateShort(t::UpdateShort { update, date: 124 }).to_bytes()
}

pub(super) fn edited(m: t::Message) -> Vec<u8> {
    update(
        t::UpdateEditMessage {
            message: m.into(),
            pts: 11,
            pts_count: 1,
        }
        .into(),
    )
}

pub(super) fn affected(pts_count: i32) -> Vec<u8> {
    e::messages::AffectedMessages::Messages(t::messages::AffectedMessages { pts: 12, pts_count })
        .to_bytes()
}

pub(super) type Calls = Rc<RefCell<Vec<Vec<u8>>>>;

pub(super) fn trace(script: Vec<(u32, Result<Vec<u8>, RpcFailure>)>) -> (Script, Calls) {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let log = calls.clone();
    let inner = scripted(script);
    (
        Box::new(move |bytes| {
            log.borrow_mut().push(bytes.clone());
            inner(bytes)
        }),
        calls,
    )
}

async fn channel(c: &Connected<'_>, kind: ChannelKind) {
    c.wire
        .session
        .cache_peer(PeerInfo::Channel {
            id: 99,
            auth: Some(PeerAuth::default()),
            kind: Some(kind),
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn edit_deadline_reports_only_that_request_and_never_replays_the_write() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(4);
    let (_socket, updates) = mpsc::channel(4);
    let (ready, mut restored) = mpsc::channel(1);
    let mut updates = Some(updates);
    let worker = a.run_with_transport(commands, move |session, _, _| {
        let rpc = scripted(vec![
            (
                f::users::GetUsers::CONSTRUCTOR_ID,
                Ok(vec![user(5, true)].to_bytes()),
            ),
            (
                f::updates::GetDifference::CONSTRUCTOR_ID,
                Ok(
                    e::updates::Difference::Empty(t::updates::DifferenceEmpty { date: 6, seq: 3 })
                        .to_bytes(),
                ),
            ),
            (
                f::messages::GetHistory::CONSTRUCTOR_ID,
                Ok(rows(vec![own()])),
            ),
            (
                f::messages::GetMessages::CONSTRUCTOR_ID,
                Ok(rows(vec![own()])),
            ),
            (
                f::messages::EditMessage::CONSTRUCTOR_ID,
                Err(RpcFailure::Other(Failure::Timeout)),
            ),
        ]);
        let ready = ready.clone();
        Wire::fixture_with(
            session,
            Box::new(move |bytes| {
                if bytes[..4] == f::updates::GetDifference::CONSTRUCTOR_ID.to_le_bytes() {
                    ready.try_send(()).unwrap();
                }
                rpc(bytes)
            }),
            updates.take().unwrap(),
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        assert!(matches!(
            events.recv().await,
            Some(Event::Auth(Auth::Offline))
        ));
        assert!(matches!(
            events.recv().await,
            Some(Event::Auth(Auth::Authorized))
        ));
        restored.recv().await.unwrap();
        tx.send(Dispatch {
            observed: 1,
            history_seen: 0,
            command: Command::History {
                peer: PEER,
                request: 1,
                before: None,
            },
        })
        .await
        .unwrap();
        assert!(matches!(
            events.recv().await,
            Some(Event::History { peer: PEER, .. })
        ));
        for (observed, expected) in [
            (0, Failure::Stale),
            (1, Failure::Timeout),
            (1, Failure::Changed),
        ] {
            tx.send(Dispatch {
                observed,
                history_seen: 0,
                command: edit(PEER),
            })
            .await
            .unwrap();
            assert!(matches!(events.recv().await, Some(Event::EditFailed {
                peer: PEER, id: ID, request: 17, error,
            }) if error == expected));
        }
        assert!(events.try_recv().is_err());
    };
    tokio::select! {
        result = worker => panic!("actor stopped early: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(8), ui) => result.unwrap()
    }
}

#[tokio::test]
async fn one_edit_and_one_private_delete_use_the_selected_revision_only_once() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut changed = own();
    changed.message = "changed".into();
    changed.edit_date = Some(124);
    let (rpc, calls) = trace(vec![
        (
            f::messages::GetHistory::CONSTRUCTOR_ID,
            Ok(rows(vec![own()])),
        ),
        (
            f::messages::GetMessages::CONSTRUCTOR_ID,
            Ok(rows(vec![own()])),
        ),
        (
            f::messages::EditMessage::CONSTRUCTOR_ID,
            Ok(edited(changed.clone())),
        ),
        (
            f::messages::GetMessages::CONSTRUCTOR_ID,
            Ok(rows(vec![changed])),
        ),
        (f::messages::DeleteMessages::CONSTRUCTOR_ID, Ok(affected(1))),
    ]);
    let mut c = authorized_fixture(&a, rpc).await;
    c.command(Command::History {
        request: 1,
        peer: PEER,
        before: None,
    })
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::History { peer: PEER, .. })
    ));
    c.command(edit(PEER)).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Message(m))
        if m.id == ID && m.peer == PEER && m.outgoing && m.edited && m.text == "changed"));
    assert_eq!(c.command(edit(PEER)).await, Err(Failure::Changed));
    assert_eq!(c.command(delete(PEER, "test")).await, Err(Failure::Changed));
    c.command(delete(PEER, "changed")).await.unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Event::Deleted { peer: Some(PEER), ids }) if ids == [ID])
    );
    assert_eq!(
        c.command(delete(PEER, "changed")).await,
        Err(Failure::Changed)
    );
    assert!(events.try_recv().is_err());
    let log = calls.borrow();
    assert_eq!(log.len(), 5);
    for index in [1, 3] {
        let get = f::messages::GetMessages::from_boxed_bytes(&log[index]).unwrap();
        assert!(matches!(get.id.as_slice(), [e::InputMessage::Id(i)] if i.id == ID.0));
    }
    let edit = f::messages::EditMessage::from_boxed_bytes(&log[2]).unwrap();
    assert!(matches!(edit.peer, e::InputPeer::User(user) if user.user_id == PEER.0));
    assert_eq!(edit.id, ID.0);
    assert_eq!(edit.message.as_deref(), Some("changed"));
    assert!(!edit.no_webpage && edit.schedule_date.is_none() && edit.media.is_none());
    let delete = f::messages::DeleteMessages::from_boxed_bytes(&log[4]).unwrap();
    assert_eq!(delete.id, [ID.0]);
    assert!(!delete.revoke);
}

#[tokio::test]
async fn unsupported_or_unobserved_messages_fail_before_any_rpc() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    for command in [edit(PEER), delete(PEER, "test")] {
        assert_eq!(c.command(command).await, Err(Failure::Changed));
    }
    for variant in 0..11 {
        let mut m = own();
        match variant {
            0 => m.out = false,
            1 => m.from_id = Some(peer()),
            2 => m.noforwards = true,
            3 => m.ttl_period = Some(60),
            4 => m.via_bot_id = Some(2),
            5 => m.paid_message_stars = Some(1),
            6 => m.post = true,
            7 => m.media = Some(e::MessageMedia::Empty),
            8 => {
                m.entities = Some(vec![
                    t::MessageEntityBold {
                        offset: 0,
                        length: 1,
                    }
                    .into(),
                ])
            }
            9 => m.restriction_reason = Some(vec![]),
            _ => m.pinned = true,
        }
        c.targets.observe(&own().into(), 5).unwrap();
        // Both incoming and outgoing plain text can use local shortcuts.
        // Author checks remain independent for mutations. A protected, an
        // expiring and a withheld row are shown, but never as plain text.
        let projected = chats::project(m.clone().into(), None).unwrap().unwrap();
        let expected = match variant {
            0 | 1 => crate::TextKind::Plain,
            8 => crate::TextKind::Formatted,
            _ => crate::TextKind::Other,
        };
        assert_eq!(projected.text_kind, expected);
        assert_eq!(projected.extra.protected, matches!(variant, 2 | 9));
        assert_eq!(projected.text.is_empty(), variant == 9);
        c.targets.observe(&m.into(), 5).unwrap();
        assert_eq!(c.command(edit(PEER)).await, Err(Failure::Changed));
        if expected != crate::TextKind::Formatted {
            assert_eq!(c.command(delete(PEER, "test")).await, Err(Failure::Changed));
        }
    }
    c.targets.observe(&own().into(), 5).unwrap();
    assert_eq!(
        c.command(delete(PeerId(5), "test")).await,
        Err(Failure::Unsupported)
    );
    channel(&c, ChannelKind::Broadcast).await;
    assert_eq!(c.command(edit(CHANNEL)).await, Err(Failure::Unsupported));
    assert_eq!(
        c.command(delete(CHANNEL, "test")).await,
        Err(Failure::Unsupported)
    );
    assert_eq!(c.command(edit(PeerId(7))).await, Err(Failure::UnknownPeer));
    assert_eq!(
        c.command(delete(PeerId(7), "test")).await,
        Err(Failure::UnknownPeer)
    );
    for invalid in [
        Command::Edit {
            request: 0,
            peer: PEER,
            id: ID,
            expected: "test".into(),
            text: "changed".into(),
        },
        Command::Edit {
            request: 1,
            peer: PEER,
            id: ID,
            expected: "test".into(),
            text: "test".into(),
        },
        Command::Edit {
            request: 2,
            peer: PEER,
            id: ID,
            expected: "test".into(),
            text: "🙂".repeat(2049),
        },
        Command::DeleteForMe {
            peer: PEER,
            id: MessageId(0),
            expected: "test".into(),
        },
        delete(PEER, "   "),
    ] {
        assert_eq!(c.command(invalid).await, Err(Failure::Input));
    }
    c.transition(Auth::Login).await.unwrap();
    for command in [
        edit(PEER),
        delete(PEER, "test"),
        Command::PinDialog {
            peer: PEER,
            pinned: true,
        },
        Command::Archive {
            peer: PEER,
            archived: true,
        },
    ] {
        assert_eq!(c.command(command).await, Err(Failure::State));
    }
    c.auth = Auth::Authorized;
    assert_eq!(c.command(edit(PEER)).await, Err(Failure::Changed));
}

#[tokio::test]
async fn rejected_edit_requires_a_read_only_refresh_then_an_independent_preflight() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let get = || {
        (
            f::messages::GetMessages::CONSTRUCTOR_ID,
            Ok(rows(vec![own()])),
        )
    };
    let write = f::messages::EditMessage::CONSTRUCTOR_ID;
    for reason in [Failure::Denied, Failure::Timeout] {
        let mut changed = own();
        changed.message = "changed".into();
        let (rpc, calls) = trace(vec![
            get(),
            (write, Err(RpcFailure::Other(reason))),
            get(),
            get(),
            (write, Ok(edited(changed))),
        ]);
        let mut c = authorized_fixture(&a, rpc).await;
        let handle = Arc::new(());
        assert_eq!(
            c.command(check_edit(PEER, &handle)).await,
            Err(Failure::Changed)
        );
        c.targets.observe(&own().into(), 5).unwrap();
        assert_eq!(c.command(edit(PEER)).await, Err(reason));
        assert_eq!(c.command(edit(PEER)).await, Err(Failure::Changed));
        assert_eq!(c.command(delete(PEER, "test")).await, Err(Failure::Changed));
        assert_eq!(calls.borrow().len(), 2);
        c.command(check_edit(PEER, &handle)).await.unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::EditChecked {
                peer: PEER,
                id: ID,
                request: 18
            })
        ));
        assert_eq!(calls.borrow().len(), 3);
        assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
        c.command(edit(PEER)).await.unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Message(row)) if row.text == "changed"));
        let log = calls.borrow();
        assert_eq!(log.len(), 5);
        for i in [0, 2, 3] {
            let request = f::messages::GetMessages::from_boxed_bytes(&log[i]).unwrap();
            assert!(matches!(request.id.as_slice(), [e::InputMessage::Id(id)] if id.id == ID.0));
        }
    }
}

#[tokio::test]
async fn edit_changed_between_check_and_retry_is_never_written() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut changed = own();
    changed.message.push('!');
    let get = f::messages::GetMessages::CONSTRUCTOR_ID;
    let (rpc, calls) = trace(vec![
        (get, Ok(rows(vec![own()]))),
        (
            f::messages::EditMessage::CONSTRUCTOR_ID,
            Err(RpcFailure::Other(Failure::Timeout)),
        ),
        (get, Ok(rows(vec![own()]))),
        (get, Ok(rows(vec![changed]))),
    ]);
    let mut c = authorized_fixture(&a, rpc).await;
    c.targets.observe(&own().into(), 5).unwrap();
    let handle = Arc::new(());
    assert_eq!(c.command(edit(PEER)).await, Err(Failure::Timeout));
    c.command(check_edit(PEER, &handle)).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::EditChecked { .. })));
    assert_eq!(c.command(edit(PEER)).await, Err(Failure::Changed));
    assert_eq!(
        c.command(check_edit(PEER, &handle)).await,
        Err(Failure::Changed)
    );
    assert!(events.try_recv().is_err());
    assert_eq!(calls.borrow().len(), 4);
}

#[tokio::test]
async fn edit_check_cancellation_before_and_after_the_read_never_grants_a_write() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let (rpc, calls) = trace(vec![(
        f::messages::GetMessages::CONSTRUCTOR_ID,
        Ok(rows(vec![own()])),
    )]);
    let mut c = authorized_fixture(&a, rpc).await;
    c.targets.observe(&own().into(), 5).unwrap();
    let expired = check_edit(PEER, &Arc::new(()));
    assert_eq!(c.command(expired).await, Err(Failure::Stale));
    assert!(calls.borrow().is_empty());
    let handle = Arc::new(());
    {
        let mut check = std::pin::pin!(c.command(check_edit(PEER, &handle)));
        tokio::select! {
            biased;
            _ = &mut check => panic!("must yield after lookup"),
            _ = std::future::ready(()) => (),
        }
        assert_eq!(calls.borrow().len(), 1);
        drop(handle);
        assert_eq!(check.await, Err(Failure::Stale));
    }
    assert_eq!(c.command(edit(PEER)).await, Err(Failure::Changed));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn lost_edit_access_forgets_the_consumed_revision_before_another_read() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    for case in 0..5 {
        let mut c = authorized_fixture(
            &a,
            scripted(vec![
                (
                    f::messages::GetMessages::CONSTRUCTOR_ID,
                    Ok(rows(vec![own()])),
                ),
                (
                    f::messages::EditMessage::CONSTRUCTOR_ID,
                    Err(RpcFailure::Other(Failure::Denied)),
                ),
            ]),
        )
        .await;
        c.targets.observe(&own().into(), 5).unwrap();
        assert_eq!(c.command(edit(PEER)).await, Err(Failure::Denied));
        match case {
            0 => c.targets.deleted(None, &[ID.0]),
            1 => c.targets.deleted(Some(PEER), &[ID.0]),
            2 => {
                let mut changed = own();
                changed.message.push('!');
                c.targets.observe(&changed.into(), 5).unwrap();
            }
            3 => c.targets.edit_permissions(&Event::Groups(vec![(
                PEER,
                crate::GroupInfo::Unavailable.into(),
            )])),
            _ => {
                c.transition(Auth::Login).await.unwrap();
                c.auth = Auth::Authorized;
            }
        }
        let handle = Arc::new(());
        assert_eq!(
            c.command(check_edit(PEER, &handle)).await,
            Err(Failure::Changed)
        );
    }
}

#[tokio::test]
async fn authoritative_recheck_rejects_cross_peer_stale_and_ambiguous_rows() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    for variant in 0..10 {
        let mut m = own();
        match variant {
            0 => m.peer_id = t::PeerUser { user_id: 7 }.into(),
            1 => m.id += 1,
            2 => m.message.push('!'),
            3 => m.from_id = Some(peer()),
            4 => m.ttl_period = Some(30),
            5 => m.out = false,
            8 => m.media = Some(e::MessageMedia::Empty),
            9 => m.noforwards = true,
            _ => (),
        }
        let reply = rows(match variant {
            6 => vec![],
            7 => vec![m, own()],
            _ => vec![m],
        });
        let handle = Arc::new(());
        for command in [edit(PEER), delete(PEER, "test"), check_edit(PEER, &handle)] {
            let rpc = scripted(vec![(
                f::messages::GetMessages::CONSTRUCTOR_ID,
                Ok(reply.clone()),
            )]);
            let mut c = authorized_fixture(&a, rpc).await;
            c.targets.observe(&own().into(), 5).unwrap();
            assert_eq!(c.command(command).await, Err(Failure::Changed));
            assert_eq!(c.command(edit(PEER)).await, Err(Failure::Changed));
            assert_eq!(
                c.command(check_edit(PEER, &handle)).await,
                Err(Failure::Changed)
            );
        }
    }
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn an_acknowledged_send_still_needs_an_authoritative_plain_text_check() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    for command in [edit(PEER), delete(PEER, "test")] {
        let mut caption = own();
        caption.media = Some(e::MessageMedia::Empty);
        let (rpc, calls) = trace(vec![(
            f::messages::GetMessages::CONSTRUCTOR_ID,
            Ok(rows(vec![caption])),
        )]);
        let mut c = authorized_fixture(&a, rpc).await;
        let random_id = c
            .outbox
            .stage(PEER, "test".into(), None, SendOptions::default(), None)
            .unwrap();
        c.ack(random_id, ID).await.unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::Sent {
                peer: PEER,
                id: ID,
                ..
            })
        ));
        assert_eq!(c.command(command).await, Err(Failure::Changed));
        assert_eq!(calls.borrow().len(), 1);
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn cancellation_after_lookup_has_no_write_or_echo() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    for command in [edit(PEER), delete(PEER, "test")] {
        let (rpc, calls) = trace(vec![(
            f::messages::GetMessages::CONSTRUCTOR_ID,
            Ok(rows(vec![own()])),
        )]);
        let mut c = authorized_fixture(&a, rpc).await;
        c.targets.observe(&own().into(), 5).unwrap();
        tokio::select! {
            biased;
            _ = c.command(command) => panic!("must yield before writing"),
            _ = std::future::ready(()) => (),
        }
        assert_eq!(calls.borrow().len(), 1);
        assert_eq!(c.command(edit(PEER)).await, Err(Failure::Changed));
    }
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn wrong_edit_ack_or_ambiguous_deletion_does_not_change_the_view_or_replay() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    for variant in 0..8 {
        let mut changed = own();
        changed.message = "changed".into();
        match variant {
            0 => changed.peer_id = t::PeerUser { user_id: 7 }.into(),
            1 => changed.id += 1,
            2 => changed.message.push('!'),
            3 => changed.from_id = Some(peer()),
            4 => changed.noforwards = true,
            _ => (),
        }
        let (command, constructor, reply, expected) = match variant {
            5 | 6 => (
                delete(PEER, "test"),
                f::messages::DeleteMessages::CONSTRUCTOR_ID,
                Ok(affected(if variant == 5 { 0 } else { 2 })),
                Failure::Unconfirmed,
            ),
            7 => (
                delete(PEER, "test"),
                f::messages::DeleteMessages::CONSTRUCTOR_ID,
                Err(RpcFailure::Other(Failure::Timeout)),
                Failure::Timeout,
            ),
            _ => (
                edit(PEER),
                f::messages::EditMessage::CONSTRUCTOR_ID,
                Ok(edited(changed)),
                Failure::Unconfirmed,
            ),
        };
        let rpc = scripted(vec![
            (
                f::messages::GetMessages::CONSTRUCTOR_ID,
                Ok(rows(vec![own()])),
            ),
            (constructor, reply),
        ]);
        let mut c = authorized_fixture(&a, rpc).await;
        c.targets.observe(&own().into(), 5).unwrap();
        assert_eq!(c.command(command).await, Err(expected));
        assert_eq!(c.command(delete(PEER, "test")).await, Err(Failure::Changed));
        assert!(c.outbox.pending().is_empty());
    }
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn megagroup_uses_channel_lookup_and_private_deletion_never_aliases_its_id() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut m = own();
    m.peer_id = t::PeerChannel { channel_id: 99 }.into();
    m.from_id = Some(t::PeerUser { user_id: 5 }.into());
    let mut changed = m.clone();
    changed.message = "changed".into();
    let ack = update(
        t::UpdateEditChannelMessage {
            message: changed.into(),
            pts: 2,
            pts_count: 1,
        }
        .into(),
    );
    let (rpc, calls) = trace(vec![
        (
            f::channels::GetMessages::CONSTRUCTOR_ID,
            Ok(rows(vec![m.clone()])),
        ),
        (
            f::channels::GetMessages::CONSTRUCTOR_ID,
            Ok(rows(vec![m.clone()])),
        ),
        (f::messages::EditMessage::CONSTRUCTOR_ID, Ok(ack)),
    ]);
    let mut c = authorized_fixture(&a, rpc).await;
    channel(&c, ChannelKind::Megagroup).await;
    c.targets.observe(&own().into(), 5).unwrap();
    c.targets.observe(&m.into(), 5).unwrap();
    c.deleted(None, vec![ID.0]).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Deleted { peer: None, .. })
    ));
    assert_eq!(c.command(edit(PEER)).await, Err(Failure::Changed));
    assert_eq!(
        c.command(delete(CHANNEL, "test")).await,
        Err(Failure::Unsupported)
    );
    let handle = Arc::new(());
    c.command(check_edit(CHANNEL, &handle)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::EditChecked {
            peer: CHANNEL,
            id: ID,
            ..
        })
    ));
    c.command(edit(CHANNEL)).await.unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Event::Message(m)) if m.peer == CHANNEL && m.text == "changed")
    );
    c.deleted(Some(CHANNEL), vec![ID.0]).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Deleted {
            peer: Some(CHANNEL),
            ..
        })
    ));
    let log = calls.borrow();
    let get = f::channels::GetMessages::from_boxed_bytes(&log[0]).unwrap();
    assert!(matches!(get.channel, e::InputChannel::Channel(ch) if ch.channel_id == 99));
    let edit = f::messages::EditMessage::from_boxed_bytes(&log[2]).unwrap();
    assert!(matches!(edit.peer, e::InputPeer::Channel(ch) if ch.channel_id == 99));
}

fn folder(user_id: i64, folder_id: i32) -> e::Update {
    t::UpdateFolderPeers {
        folder_peers: vec![
            t::FolderPeer {
                peer: t::PeerUser { user_id }.into(),
                folder_id,
            }
            .into(),
        ],
        pts: 11,
        pts_count: 1,
    }
    .into()
}

#[tokio::test]
async fn pin_and_archive_request_a_single_user_and_confirm_the_requested_state() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let (rpc, calls) = trace(vec![
        (
            f::messages::ToggleDialogPin::CONSTRUCTOR_ID,
            Ok(true.to_bytes()),
        ),
        (
            f::messages::ToggleDialogPin::CONSTRUCTOR_ID,
            Ok(false.to_bytes()),
        ),
        (
            f::folders::EditPeerFolders::CONSTRUCTOR_ID,
            Ok(update(folder(6, 1))),
        ),
        (
            f::folders::EditPeerFolders::CONSTRUCTOR_ID,
            Ok(update(folder(7, 0))),
        ),
        (
            f::folders::EditPeerFolders::CONSTRUCTOR_ID,
            Ok(update(folder(6, 1))),
        ),
        (
            f::folders::EditPeerFolders::CONSTRUCTOR_ID,
            Ok(update(folder(6, 0))),
        ),
    ]);
    let mut c = authorized_fixture(&a, rpc).await;
    c.command(Command::PinDialog {
        peer: PEER,
        pinned: true,
    })
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::DialogPinned {
            peer: PEER,
            pinned: true
        })
    ));
    assert_eq!(
        c.command(Command::PinDialog {
            peer: PEER,
            pinned: false
        })
        .await,
        Err(Failure::Denied)
    );
    c.command(Command::Archive {
        peer: PEER,
        archived: true,
    })
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Archived {
            peer: PEER,
            archived: true
        })
    ));
    for _ in 0..2 {
        assert_eq!(
            c.command(Command::Archive {
                peer: PEER,
                archived: false
            })
            .await,
            Err(Failure::Unconfirmed)
        );
        assert!(events.try_recv().is_err());
    }
    c.command(Command::Archive {
        peer: PEER,
        archived: false,
    })
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Archived {
            peer: PEER,
            archived: false
        })
    ));
    let log = calls.borrow();
    for (i, request) in log.iter().take(2).enumerate() {
        let pin = f::messages::ToggleDialogPin::from_boxed_bytes(request).unwrap();
        assert_eq!(pin.pinned, i == 0);
        let e::InputDialogPeer::Peer(p) = pin.peer else {
            panic!()
        };
        assert!(matches!(p.peer, e::InputPeer::User(u) if u.user_id == PEER.0));
    }
    for (i, request) in log.iter().skip(2).enumerate() {
        let archive = f::folders::EditPeerFolders::from_boxed_bytes(request).unwrap();
        let [e::InputFolderPeer::Peer(p)] = archive.folder_peers.as_slice() else {
            panic!()
        };
        assert_eq!(p.folder_id, i32::from(i == 0));
        assert!(matches!(&p.peer, e::InputPeer::User(u) if u.user_id == PEER.0));
    }
}

#[tokio::test]
async fn asynchronous_changes_revoke_targets_and_update_the_dialog() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.targets.observe(&own().into(), 5).unwrap();
    let mut restricted = own();
    restricted.noforwards = true;
    c.process(incoming(folder(6, 1))).await.unwrap();
    c.process(incoming(
        t::UpdateDialogPinned {
            pinned: false,
            folder_id: Some(1),
            peer: t::DialogPeer { peer: peer() }.into(),
        }
        .into(),
    ))
    .await
    .unwrap();
    c.process(incoming(
        t::UpdateEditMessage {
            message: restricted.into(),
            pts: 12,
            pts_count: 1,
        }
        .into(),
    ))
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Archived {
            peer: PEER,
            archived: true
        })
    ));
    assert!(matches!(
        events.try_recv(),
        Ok(Event::DialogPinned {
            peer: PEER,
            pinned: false
        })
    ));
    assert!(
        matches!(events.try_recv(), Ok(Event::Message(m)) if m.peer == PEER && m.id == ID && m.extra.protected)
    );
    assert_eq!(c.command(edit(PEER)).await, Err(Failure::Changed));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn a_new_order_of_the_pins_is_reported_for_its_list() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let pins = |folder_id, order| incoming(t::UpdatePinnedDialogs { folder_id, order }.into());
    let user = |user_id| {
        let peer = t::PeerUser { user_id }.into();
        e::DialogPeer::Peer(t::DialogPeer { peer })
    };
    // The archive and a community have no rows here.
    let other = [
        t::DialogPeerFolder { folder_id: 1 }.into(),
        t::DialogPeerCommunity { community_id: 4 }.into(),
    ];
    let order = [vec![user(9)], other.into(), vec![user(3)]].concat();
    for (folder, list) in [(None, false), (Some(1), true)] {
        c.process(pins(folder, Some(order.clone()))).await.unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::PinnedOrder { archived, peers })
                if archived == list && peers == [PeerId(9), PeerId(3)]
        ));
    }
    // Without the order the update says only that something has changed.
    c.process(pins(None, None)).await.unwrap();
    assert!(events.try_recv().is_err());
    for wrong in [
        pins(Some(2), Some(vec![])),
        pins(None, Some(vec![user(9); 1001])),
    ] {
        assert_eq!(c.process(wrong).await, Err(Failure::Protocol));
    }
}

#[tokio::test]
async fn only_durably_acknowledged_sends_can_be_selected_and_flood_wait_blocks_writes() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let random_id = c
        .outbox
        .stage(PEER, "test".into(), None, SendOptions::default(), None)
        .unwrap();
    vault.reject.store(true, Ordering::Relaxed);
    assert_eq!(
        c.ack(random_id, ID).await,
        Err(Failure::Vault(VaultError::Unavailable))
    );
    assert_eq!(c.command(edit(PEER)).await, Err(Failure::Changed));
    assert!(events.try_recv().is_err());
    vault.reject.store(false, Ordering::Relaxed);
    c.ack(random_id, ID).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Sent {
            peer: PEER,
            id: ID,
            ..
        })
    ));
    c.outbox.defer(60).unwrap();
    for command in [
        edit(PEER),
        delete(PEER, "test"),
        Command::PinDialog {
            peer: PEER,
            pinned: true,
        },
        Command::Archive {
            peer: PEER,
            archived: true,
        },
    ] {
        assert!(matches!(
            c.command(command).await,
            Err(Failure::FloodWait(1..=60))
        ));
    }
}

#[test]
fn stale_generations_cannot_submit_mutations_or_consume_the_previous_event() {
    let scope = Scope {
        account: AccountId(2),
        generation: 9,
    };
    let mut worker = Telegram::new(scope, Arc::new(TestVault::default()), credentials()).unwrap();
    for other in [
        Scope {
            account: AccountId(3),
            ..scope
        },
        Scope {
            generation: 10,
            ..scope
        },
    ] {
        for command in [
            edit(PEER),
            delete(PEER, "test"),
            Command::PinDialog {
                peer: PEER,
                pinned: true,
            },
            Command::Archive {
                peer: PEER,
                archived: true,
            },
        ] {
            assert_eq!(worker.submit(other, command), Err(Failure::Stale));
        }
        assert!(matches!(worker.poll_scoped(other), Err(Failure::Stale)));
    }
    worker.shutdown().unwrap();
}

fn incoming(update: e::Update) -> Input {
    Input::Update(Box::new(UpdatesLike::Updates(e::Updates::UpdateShort(
        t::UpdateShort { update, date: 125 },
    ))))
}

#[tokio::test]
async fn edits_that_lose_their_text_replace_or_purge_the_original_row() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let mut ttl = own();
    ttl.ttl_period = Some(1);
    let mut empty_text = own();
    empty_text.message.clear();
    let service = t::MessageService {
        out: true,
        mentioned: false,
        media_unread: false,
        reactions_are_possible: false,
        silent: false,
        post: false,
        legacy: false,
        id: ID.0,
        from_id: None,
        peer_id: peer(),
        saved_peer_id: None,
        reply_to: None,
        date: 125,
        action: e::MessageAction::Empty,
        reactions: None,
        ttl_period: None,
    };
    let variants = [
        (ttl.into(), Ok("test")),
        (empty_text.into(), Ok("Пустое сообщение")),
        (service.into(), Ok("Служебное сообщение")),
        (
            t::MessageEmpty {
                id: ID.0,
                peer_id: Some(peer()),
            }
            .into(),
            Err(Some(PEER)),
        ),
        (
            t::MessageEmpty {
                id: ID.0,
                peer_id: None,
            }
            .into(),
            Err(None),
        ),
    ];
    for (i, (message, shown)) in variants.into_iter().enumerate() {
        c.targets.observe(&own().into(), 5).unwrap();
        c.process(incoming(
            t::UpdateEditMessage {
                message,
                pts: 11 + i as i32,
                pts_count: 1,
            }
            .into(),
        ))
        .await
        .unwrap();
        match shown {
            Ok(line) => assert!(
                matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == ID && m.preview() == line)
            ),
            Err(expected) => assert!(
                matches!(events.try_recv(), Ok(Event::Deleted { peer, ids }) if peer == expected && ids == [ID])
            ),
        }
        assert!(events.try_recv().is_err());
        assert_eq!(c.command(edit(PEER)).await, Err(Failure::Changed));
    }
    c.process(Input::Update(Box::new(UpdatesLike::AffectedMessages(
        t::messages::AffectedMessages {
            pts: 16,
            pts_count: 1,
        },
    ))))
    .await
    .unwrap();
    assert!(
        events.try_recv().is_err(),
        "read receipts cannot clear previews"
    );
}

#[tokio::test]
async fn channel_edits_cannot_invalidate_account_global_rows() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let empty = |peer_id| t::MessageEmpty { id: ID.0, peer_id }.into();
    let channel_peer = || t::PeerChannel { channel_id: 99 }.into();
    for update in [
        t::UpdateEditMessage {
            message: empty(Some(channel_peer())),
            pts: 11,
            pts_count: 1,
        }
        .into(),
        t::UpdateEditChannelMessage {
            message: empty(None),
            pts: 11,
            pts_count: 1,
        }
        .into(),
        t::UpdateEditChannelMessage {
            message: empty(Some(peer())),
            pts: 11,
            pts_count: 1,
        }
        .into(),
    ] {
        assert_eq!(c.process(incoming(update)).await, Err(Failure::Protocol));
    }
    assert!(events.try_recv().is_err());
    c.boxes.try_set_channel_state(99, 10);
    c.process(incoming(
        t::UpdateEditChannelMessage {
            message: empty(Some(channel_peer())),
            pts: 11,
            pts_count: 1,
        }
        .into(),
    ))
    .await
    .unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Event::Deleted { peer: Some(CHANNEL), ids }) if ids == [ID])
    );
}

#[tokio::test]
async fn only_successful_receipts_confirm_the_requested_peer_and_visible_id() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let (rpc, calls) = trace(vec![
        (
            f::messages::ReadHistory::CONSTRUCTOR_ID,
            Err(RpcFailure::Other(Failure::Denied)),
        ),
        (f::messages::ReadHistory::CONSTRUCTOR_ID, Ok(affected(-1))),
        (f::messages::ReadHistory::CONSTRUCTOR_ID, Ok(affected(0))),
        (
            f::channels::ReadHistory::CONSTRUCTOR_ID,
            Ok(false.to_bytes()),
        ),
        (
            f::channels::ReadHistory::CONSTRUCTOR_ID,
            Ok(true.to_bytes()),
        ),
    ]);
    let mut c = authorized_fixture(&a, rpc).await;
    channel(&c, ChannelKind::Megagroup).await;
    let read = |peer, request| Command::Read {
        peer,
        request,
        through: ID,
    };
    assert_eq!(c.command(read(PEER, 1)).await, Err(Failure::Denied));
    assert_eq!(c.command(read(PEER, 2)).await, Err(Failure::Unconfirmed));
    assert!(events.try_recv().is_err());
    c.command(read(PEER, 3)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Read {
            peer: PEER,
            through: ID,
            request: 3
        })
    ));
    assert_eq!(c.command(read(CHANNEL, 4)).await, Err(Failure::Denied));
    assert!(events.try_recv().is_err());
    c.command(read(CHANNEL, 5)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Read {
            peer: CHANNEL,
            through: ID,
            request: 5
        })
    ));
    c.transition(Auth::Login).await.unwrap();
    assert_eq!(c.command(read(PEER, 6)).await, Err(Failure::State));
    let calls = calls.borrow();
    assert_eq!(calls.len(), 5);
    for call in &calls[..3] {
        let raw = f::messages::ReadHistory::from_boxed_bytes(call).unwrap();
        assert!(matches!(raw.peer, e::InputPeer::User(u) if u.user_id == PEER.0));
        assert_eq!(raw.max_id, ID.0);
    }
    for call in &calls[3..] {
        let raw = f::channels::ReadHistory::from_boxed_bytes(call).unwrap();
        assert!(matches!(raw.channel, e::InputChannel::Channel(ch) if ch.channel_id == 99));
        assert_eq!(raw.max_id, ID.0);
    }
}

#[tokio::test]
async fn inbox_updates_preserve_counts_and_ignore_thread_receipts() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let read = |pts, top_msg_id, still_unread_count| {
        incoming(
            t::UpdateReadHistoryInbox {
                folder_id: None,
                peer: peer(),
                top_msg_id,
                max_id: ID.0,
                still_unread_count,
                pts,
                pts_count: 1,
            }
            .into(),
        )
    };
    c.process(read(11, None, 7)).await.unwrap();
    c.process(read(11, None, 7)).await.unwrap();
    c.process(read(12, Some(2), 2)).await.unwrap();
    c.process(incoming(
        t::UpdateReadHistoryOutbox {
            peer: peer(),
            max_id: 50,
            pts: 13,
            pts_count: 1,
        }
        .into(),
    ))
    .await
    .unwrap();
    c.boxes.try_set_channel_state(99, 20);
    c.process(incoming(
        t::UpdateReadChannelInbox {
            folder_id: None,
            channel_id: 99,
            max_id: 7,
            still_unread_count: 4,
            pts: 20,
        }
        .into(),
    ))
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Inbox {
            peer: PEER,
            through: ID,
            unread: 7
        })
    ));
    let Ok(Event::Seen(seen)) = events.try_recv() else {
        panic!("somebody else has read the chat");
    };
    assert_eq!(seen, [(PEER, MessageId(50))]);
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Inbox {
            peer: CHANNEL,
            through: MessageId(7),
            unread: 4
        })
    ));
    assert_eq!(c.process(read(14, None, -1)).await, Err(Failure::Protocol));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn offline_queue_rejections_keep_read_and_send_requests_separate() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let (tx, commands) = mpsc::channel(2);
    tx.try_send(disconnected(Command::Read {
        peer: PEER,
        request: 8,
        through: ID,
    }))
    .unwrap();
    tx.try_send(disconnected(Command::Send {
        peer: CHANNEL,
        request: 9,
        text: "fixture".into(),
        reply_to: None,
        options: SendOptions::default(),
        draft: None,
    }))
    .unwrap();
    drop(tx);
    a.run(commands).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Offline))));
    assert!(matches!(
        events.try_recv(),
        Ok(Event::ReadFailed {
            peer: PEER,
            request: 8,
            through: ID,
            error: Failure::Offline
        })
    ));
    assert!(matches!(
        events.try_recv(),
        Ok(Event::SendFailed {
            peer: CHANNEL,
            request: 9,
            error: Failure::Offline
        })
    ));
    assert!(events.try_recv().is_err());
}
