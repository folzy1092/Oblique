// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic TL worker fixtures. No network or real account.
use super::*;
use crate::folder_projection::{FolderBook, Kind, TabId, Ticket};

fn ticket(slot: u64) -> Ticket {
    let scope = Scope {
        account: AccountId(slot),
        generation: 1,
    };
    let mut book = FolderBook::default();
    assert!(book.activate(scope));
    book.begin(scope).unwrap()
}

fn chats_answer(page: t::messages::DialogsSlice) -> Vec<u8> {
    let answer = t::messages::PeerDialogs {
        dialogs: page.dialogs,
        messages: page.messages,
        users: page.users,
        chats: page.chats,
        state: state().into(),
    };
    e::messages::PeerDialogs::from(answer).to_bytes()
}

/// The people of one request, in its order.
fn asked_people(bytes: &[u8]) -> Vec<i64> {
    let request = f::messages::GetPeerDialogs::from_boxed_bytes(bytes).unwrap();
    let person = |peer| match peer {
        e::InputDialogPeer::Peer(t::InputDialogPeer {
            peer: e::InputPeer::User(user),
        }) => user.user_id,
        _ => panic!("expected people only"),
    };
    request.peers.into_iter().map(person).collect()
}

fn live(update: impl Into<e::Update>, users: Vec<e::User>) -> Input {
    Input::Update(Box::new(UpdatesLike::Updates(
        t::Updates {
            updates: vec![update.into()],
            users,
            chats: vec![],
            date: 60_000,
            seq: 0,
        }
        .into(),
    )))
}

fn filters() -> Vec<u8> {
    e::messages::DialogFilters::Filters(t::messages::DialogFilters {
        tags_enabled: false,
        filters: vec![
            e::DialogFilter::Default,
            e::DialogFilter::Filter(t::DialogFilter {
                contacts: true,
                non_contacts: false,
                groups: false,
                broadcasts: false,
                bots: false,
                exclude_muted: true,
                exclude_read: false,
                exclude_archived: false,
                title_noanimate: false,
                id: 2,
                title: e::TextWithEntities::Entities(t::TextWithEntities {
                    text: "Синтетика".into(),
                    entities: vec![],
                }),
                emoticon: None,
                color: None,
                pinned_peers: vec![e::InputPeer::User(t::InputPeerUser {
                    user_id: 100_001,
                    access_hash: 0,
                })],
                include_peers: vec![],
                exclude_peers: vec![],
            }),
        ],
    })
    .to_bytes()
}

#[tokio::test]
async fn read_only_folders_use_exact_rpc_and_loaded_metadata() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut page = paging::slice(1..=1);
    let e::User::User(user) = &mut page.users[0] else {
        panic!()
    };
    user.contact = true;
    user.bot = false;
    user.min = false;
    let e::Dialog::Dialog(row) = &mut page.dialogs[0] else {
        panic!()
    };
    row.unread_mentions_count = 1;
    let script = scripted(vec![
        (
            f::messages::GetDialogs::CONSTRUCTOR_ID,
            Ok(e::messages::Dialogs::Slice(page).to_bytes()),
        ),
        (f::messages::GetDialogFilters::CONSTRUCTOR_ID, Ok(filters())),
        (
            f::messages::GetDialogs::CONSTRUCTOR_ID,
            Ok(e::messages::Dialogs::Slice(paging::slice(2..=2)).to_bytes()),
        ),
    ]);
    let mut c = authorized_fixture(&a, script).await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
    assert!(events.try_recv().is_err());
    let request = ticket(2);
    c.command(Command::Folders { ticket: request })
        .await
        .unwrap();
    let Event::Folders {
        ticket,
        result: Ok(set),
        metadata,
    } = events.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(ticket, request);
    assert_eq!(
        set.tabs().iter().map(|t| t.id()).collect::<Vec<_>>(),
        vec![TabId::All, TabId::Folder(2)]
    );
    let metadata = metadata[0];
    assert_eq!(metadata.peer, PeerId(100_001));
    assert_eq!(metadata.kind, Kind::Contact);
    assert_eq!(metadata.has_unread_mention, Some(true));
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    let Event::FolderMetadata(rows) = events.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].peer, PeerId(100_002));
    assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn offline_and_wrong_account_cannot_fetch_folders() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let request = ticket(2);
    let (tx, commands) = mpsc::channel(1);
    tx.try_send(disconnected(Command::Folders { ticket: request }))
        .unwrap();
    drop(tx);
    a.run(commands).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Offline))));
    assert!(
        matches!(events.try_recv(), Ok(Event::Folders { ticket, result: Err(Failure::Offline), .. }) if ticket == request)
    );
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    assert!(matches!(
        c.command(Command::Folders { ticket: ticket(3) }).await,
        Err(Failure::Stale)
    ));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn malformed_folder_reply_is_scoped_and_account_remains_authorized() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let malformed = e::messages::DialogFilters::Filters(t::messages::DialogFilters {
        tags_enabled: false,
        filters: vec![e::DialogFilter::Default, e::DialogFilter::Default],
    })
    .to_bytes();
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            (f::messages::GetDialogFilters::CONSTRUCTOR_ID, Ok(malformed)),
            (
                f::messages::GetDialogFilters::CONSTRUCTOR_ID,
                Ok(vec![0; 4]),
            ),
            (f::messages::GetDialogFilters::CONSTRUCTOR_ID, Ok(filters())),
        ]),
    )
    .await;
    let scope = Scope {
        account: AccountId(2),
        generation: 1,
    };
    let mut book = FolderBook::default();
    book.activate(scope);
    for _ in 0..2 {
        let request = book.begin(scope).unwrap();
        c.command(Command::Folders { ticket: request })
            .await
            .unwrap();
        assert_eq!(c.auth, Auth::Authorized);
        assert!(
            matches!(events.try_recv(), Ok(Event::Folders { ticket, result: Err(Failure::Protocol), .. }) if ticket == request)
        );
    }
    let request = book.begin(scope).unwrap();
    c.command(Command::Folders { ticket: request })
        .await
        .unwrap();
    assert_eq!(c.auth, Auth::Authorized);
    assert!(
        matches!(events.try_recv(), Ok(Event::Folders { ticket, result: Ok(_), .. }) if ticket == request)
    );
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn an_answer_about_loaded_chats_settles_their_doubtful_facts() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let page = |contact, mentions, head| {
        let mut page = paging::slice(1..=1);
        let e::User::User(user) = &mut page.users[0] else {
            panic!()
        };
        user.contact = contact;
        let e::Dialog::Dialog(row) = &mut page.dialogs[0] else {
            panic!()
        };
        (row.unread_mentions_count, row.top_message) = (mentions, head);
        let e::Message::Message(message) = &mut page.messages[0] else {
            panic!()
        };
        (message.id, message.date) = (head, 50_000 + head);
        page
    };
    let script = scripted(vec![
        (
            f::messages::GetDialogs::CONSTRUCTOR_ID,
            Ok(e::messages::Dialogs::Slice(page(true, 1, 3)).to_bytes()),
        ),
        (
            f::messages::GetPeerDialogs::CONSTRUCTOR_ID,
            Ok(chats_answer(page(false, 0, 2))),
        ),
    ]);
    let mut c = authorized_fixture(&a, script).await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    let person = PeerId(100_001);
    let gone = e::Update::DeleteMessages(t::UpdateDeleteMessages {
        messages: vec![3],
        pts: 11,
        pts_count: 1,
    });
    let (changed, _) = c.folder_metadata.observe(&[], [&gone]);
    // What is left, only Telegram knows.
    assert!(changed[0].activity.is_none() && changed[0].has_unread_mention.is_none());
    while events.try_recv().is_ok() {}
    let ticket = ticket(2);
    let peers = vec![person];
    c.command(Command::FolderChats { ticket, peers })
        .await
        .unwrap();
    let Ok(Event::FolderChats {
        ticket: answered,
        result: Ok((_, metadata)),
    }) = events.try_recv()
    else {
        panic!("expected the chat")
    };
    let settled = crate::folder_projection::DialogMetadata {
        peer: person,
        kind: Kind::NonContact,
        has_unread_mention: Some(false),
        activity: Some((2, 50_002)),
    };
    assert!(answered == ticket && metadata == [settled]);
    assert!(c.folder_metadata.snapshot() == [settled]);
    assert!(events.try_recv().is_err());
}

/// Telegram gives no details of such a group, but it still says what it is.
#[tokio::test]
async fn a_group_without_access_keeps_its_type() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut page = paging::slice(1..=3);
    let peers: [e::Peer; 3] = [
        t::PeerChat { chat_id: 11 }.into(),
        t::PeerChannel { channel_id: 12 }.into(),
        t::PeerChannel { channel_id: 13 }.into(),
    ];
    for (i, peer) in peers.into_iter().enumerate() {
        let (e::Dialog::Dialog(row), e::Message::Message(message)) =
            (&mut page.dialogs[i], &mut page.messages[i])
        else {
            panic!()
        };
        (row.peer, message.peer_id) = (peer.clone(), peer);
    }
    let title = || "Синтетика".to_owned();
    let channel = |id, broadcast| t::ChannelForbidden {
        id,
        access_hash: 0,
        title: title(),
        broadcast,
        megagroup: !broadcast,
        monoforum: false,
        until_date: None,
    };
    let group = t::ChatForbidden {
        id: 11,
        title: title(),
    };
    page.chats = vec![
        group.into(),
        channel(12, true).into(),
        channel(13, false).into(),
    ];
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(
            f::messages::GetDialogs::CONSTRUCTOR_ID,
            Ok(e::messages::Dialogs::Slice(page).to_bytes()),
        )]),
    )
    .await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    let Ok(Event::Dialogs { dialogs, .. }) = events.try_recv() else {
        panic!("expected the chats")
    };
    let unavailable = |row: &crate::Dialog| {
        let group = row.group.as_deref();
        matches!(group, Some(crate::GroupInfo::Unavailable))
    };
    assert!(dialogs.iter().all(unavailable));
    let mut known: Vec<_> = c.folder_metadata.snapshot();
    known.sort_by_key(|row| std::cmp::Reverse(row.peer.0));
    let kinds: Vec<_> = known.iter().map(|row| row.kind).collect();
    assert_eq!(kinds, [Kind::Group, Kind::Channel, Kind::Group]);
}

#[tokio::test]
async fn chats_named_by_the_folders_are_read_without_their_pages() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    // Telegram adds a chat which nobody has asked for and repeats one.
    let mut page = paging::slice(1..=2);
    page.dialogs.push(page.dialogs[0].clone());
    let e::Dialog::Dialog(row) = &mut page.dialogs[0] else {
        panic!()
    };
    row.folder_id = Some(1);
    let answer = chats_answer(page);
    let script = Box::new(move |bytes: Vec<u8>| {
        let constructor = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        if constructor == f::messages::GetDialogFilters::CONSTRUCTOR_ID {
            return Ok(filters());
        }
        assert_eq!(constructor, f::messages::GetPeerDialogs::CONSTRUCTOR_ID);
        assert_eq!(asked_people(&bytes), [100_001]);
        Ok(answer.clone())
    });
    let mut c = authorized_fixture(&a, script).await;
    let ticket = ticket(2);
    let named = PeerId(100_001);
    // Nothing says how to ask for a chat before the folders are known.
    for known in [false, true] {
        if known {
            c.command(Command::Folders { ticket }).await.unwrap();
            assert!(matches!(events.try_recv(), Ok(Event::Folders { .. })));
        }
        let peers = vec![PeerId(100_077), named];
        c.command(Command::FolderChats { ticket, peers })
            .await
            .unwrap();
        let Ok(Event::FolderChats {
            result: Ok((dialogs, metadata)),
            ..
        }) = events.try_recv()
        else {
            panic!("expected the chats")
        };
        let rows: Vec<_> = dialogs.iter().map(|row| (row.peer, row.archived)).collect();
        let expected = if known { vec![(named, true)] } else { vec![] };
        assert_eq!(rows, expected);
        assert_eq!(metadata.len(), expected.len());
    }
    // From now on it is a chat like any other.
    assert!(chats::resolve(&c.wire, named).await.is_ok());
    assert!(c.folder_metadata.snapshot()[0].peer == named);
    for peers in [vec![], vec![named; crate::FOLDER_CHATS + 1]] {
        let refused = c.command(Command::FolderChats { ticket, peers }).await;
        assert_eq!(refused, Err(Failure::Input));
    }
}

#[tokio::test]
async fn a_page_for_a_folder_is_larger_and_its_trouble_keeps_the_connection() {
    let slice = |range| Ok(e::messages::Dialogs::Slice(paging::slice(range)).to_bytes());
    let refused = |failure| Err(RpcFailure::Other(failure));
    // Every page continues where the last one ended, whoever asked for it.
    let mut script = VecDeque::from([
        ((50, 0), slice(1..=2)),
        ((100, 2), refused(Failure::Timeout)),
        ((100, 2), Ok(vec![0; 4])),
        ((100, 2), slice(3..=4)),
        ((50, 4), slice(5..=6)),
        ((100, 6), refused(Failure::FloodWait(30))),
    ]);
    let script = std::cell::RefCell::new(move |bytes: Vec<u8>| {
        let q = f::messages::GetDialogs::from_boxed_bytes(&bytes).unwrap();
        let (place, reply) = script.pop_front().expect("unexpected RPC");
        assert_eq!((q.limit, q.offset_id), place);
        reply
    });
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, Box::new(move |bytes| script.borrow_mut()(bytes))).await;
    for (folder, expected) in [
        (false, Ok(2)),
        (true, Err(Failure::Timeout)),
        (true, Err(Failure::Protocol)),
        (true, Ok(2)),
        (false, Ok(2)),
    ] {
        let archived = false;
        let page = if folder {
            Command::FolderPage { archived }
        } else {
            Command::Dialogs { archived }
        };
        c.command(page).await.unwrap();
        let result = match events.try_recv() {
            Ok(Event::Dialogs { dialogs, .. }) => Ok(dialogs.len()),
            Ok(Event::DialogsFailed {
                archived: false,
                error,
            }) => Err(error),
            _ => panic!("expected a page or its failure"),
        };
        assert_eq!(result, expected);
    }
    // A wait goes on to the account, which holds back the next request.
    let page = Command::FolderPage { archived: true };
    let scope = page.failure_scope();
    assert!(matches!(scope, crate::FailureScope::Dialogs(true)));
    let page = Command::FolderPage { archived: false };
    assert_eq!(c.command(page).await, Err(Failure::FloodWait(30)));
    assert!(events.try_recv().is_err());
}

/// Neither may hold a message of the user for longer.
#[tokio::test]
async fn a_silent_server_does_not_hold_the_queue_for_long() {
    let silent = async |command: Command| {
        let (a, _events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![])).await;
        let person = e::InputPeer::User(t::InputPeerUser {
            user_id: 7,
            access_hash: 0,
        });
        c.folder_references.insert(PeerId(7), person);
        let (started, _wait) = tokio::sync::oneshot::channel();
        c.wire = Wire::fixture_pending(c.wire.session.clone(), started);
        let before = Instant::now();
        c.command(command).await.unwrap();
        before.elapsed()
    };
    let chats = Command::FolderChats {
        ticket: ticket(2),
        peers: vec![PeerId(7)],
    };
    let answered = Command::Answered {
        request: 1,
        peer: PeerId(6),
        ids: vec![MessageId(3)],
    };
    let (page, chats, answered) = tokio::join!(
        silent(Command::FolderPage { archived: false }),
        silent(chats),
        silent(answered)
    );
    assert!(page < Duration::from_secs(20), "{page:?}");
    assert!(answered < Duration::from_millis(7_500), "{answered:?}");
    assert!(chats < Duration::from_millis(7_500), "{chats:?}");
}

#[tokio::test]
async fn commands_of_the_user_go_before_what_the_window_reads_by_itself() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let (started, _wait) = tokio::sync::oneshot::channel();
    c.wire = Wire::fixture_pending(c.wire.session.clone(), started);
    let (tx, mut queue) = mpsc::channel(8);
    let (ticket, peers) = (ticket(2), vec![PeerId(7)]);
    for command in [
        Command::FolderPage { archived: false },
        Command::Folders { ticket },
        Command::Answered {
            request: 1,
            peer: PeerId(6),
            ids: vec![MessageId(3)],
        },
        Command::Contacts { request: 1 },
        Command::FolderChats { ticket, peers },
        Command::Contacts { request: 2 },
    ] {
        tx.try_send(disconnected(command)).unwrap();
    }
    let mut order = vec![];
    for _ in 0..6 {
        order.push(match c.next(&mut queue, 0).await.unwrap() {
            Input::Command(Command::Contacts { .. }) => "user",
            Input::Command(Command::FolderPage { .. }) => "page",
            Input::Command(Command::Folders { .. }) => "folders",
            Input::Command(Command::FolderChats { .. }) => "chats",
            Input::Command(Command::Answered { .. }) => "answered",
            _ => panic!("expected the commands"),
        });
    }
    let own = ["user", "user"];
    assert_eq!(order[..2], own);
    assert_eq!(order[2..], ["page", "folders", "answered", "chats"]);
}

#[tokio::test]
async fn a_change_on_another_device_is_announced_and_premium_orders_the_folders() {
    let folder = |raw: Vec<u8>| {
        let e::messages::DialogFilters::Filters(mut filters) =
            e::messages::DialogFilters::from_bytes(&raw).unwrap();
        filters.filters.reverse();
        e::messages::DialogFilters::Filters(filters).to_bytes()
    };
    let definitions = f::messages::GetDialogFilters::CONSTRUCTOR_ID;
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = scripted(vec![
        (definitions, Ok(folder(filters()))),
        (definitions, Ok(folder(filters()))),
    ]);
    let mut c = authorized_fixture(&a, script).await;
    let own = |premium| {
        let e::User::User(mut own) = user(5, true) else {
            panic!()
        };
        own.premium = premium;
        e::User::User(own)
    };
    let changed = || live(e::Update::DialogFilters, vec![]);
    // Before the first request nobody has old folders.
    c.process(changed()).await.unwrap();
    assert!(events.try_recv().is_err());
    let ticket = ticket(2);
    for (premium, order) in [
        (false, [TabId::All, TabId::Folder(2)]),
        (true, [TabId::Folder(2), TabId::All]),
    ] {
        c.process(live(e::Update::ContactsReset, vec![own(premium)]))
            .await
            .unwrap();
        let mut announced = 0;
        while let Ok(event) = events.try_recv() {
            announced += usize::from(matches!(event, Event::FoldersInvalidated));
        }
        assert_eq!(announced, usize::from(premium));
        c.command(Command::Folders { ticket }).await.unwrap();
        let Ok(Event::Folders {
            result: Ok(set), ..
        }) = events.try_recv()
        else {
            panic!("expected the folders")
        };
        let ids: Vec<_> = set.tabs().iter().map(|tab| tab.id()).collect();
        assert_eq!(ids, order);
    }
    c.process(changed()).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::FoldersInvalidated)));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn the_login_tells_whether_the_account_has_premium() {
    for premium in [false, true] {
        let e::User::User(mut own) = user(5, true) else {
            panic!()
        };
        own.premium = premium;
        let own = vec![e::User::User(own)].to_bytes();
        let state = e::updates::State::State(state()).to_bytes();
        let script = scripted(vec![
            (f::users::GetUsers::CONSTRUCTOR_ID, Ok(own)),
            (f::updates::GetState::CONSTRUCTOR_ID, Ok(state)),
        ]);
        let (a, _events) = account(Arc::new(TestVault::default()));
        let mut c = prepared_fixture(&a, 5, script).await;
        c.authorize(Proof::SignedIn(5)).await.unwrap();
        assert_eq!(c.premium, premium);
    }
}

#[tokio::test]
async fn the_facts_of_the_folders_end_with_the_session() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let script = scripted(vec![
        (
            f::messages::GetDialogs::CONSTRUCTOR_ID,
            Ok(e::messages::Dialogs::Slice(paging::slice(1..=2)).to_bytes()),
        ),
        (f::messages::GetDialogFilters::CONSTRUCTOR_ID, Ok(filters())),
    ]);
    let mut c = authorized_fixture(&a, script).await;
    let page = Command::Dialogs { archived: false };
    c.command(page).await.unwrap();
    let ticket = ticket(2);
    c.command(Command::Folders { ticket }).await.unwrap();
    assert_eq!(c.folder_metadata.snapshot().len(), 2);
    assert!(c.folders_requested && !c.folder_references.is_empty());
    c.transition(Auth::Login).await.unwrap();
    assert!(c.folder_metadata.snapshot().is_empty());
    assert!(!c.folders_requested && c.folder_references.is_empty());
}

/// They move the chat like a text, and its row comes before the date.
#[tokio::test]
async fn a_photo_and_a_service_message_date_the_loaded_chat() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.folders_requested = true;
    c.folder_metadata
        .page(vec![crate::folder_projection::DialogMetadata {
            peer: PeerId(6),
            kind: Kind::Contact,
            has_unread_mention: Some(false),
            activity: Some((1, 100)),
        }]);
    let mut photo = text(50);
    photo.message = String::new();
    photo.media = Some(
        t::MessageMediaPhoto {
            spoiler: false,
            live_photo: false,
            photo: None,
            ttl_seconds: None,
            video: None,
        }
        .into(),
    );
    let mut service = vec![0; 4];
    service.extend_from_slice(&51i32.to_le_bytes());
    service.extend_from_slice(&peer().to_bytes());
    service.extend_from_slice(&124i32.to_le_bytes());
    service.extend_from_slice(&e::MessageAction::PinMessage.to_bytes());
    let service = t::MessageService::from_bytes(&service).unwrap();
    for (pts, message, date) in [
        (11, e::Message::from(photo), (50, 123)),
        (12, service.into(), (51, 124)),
    ] {
        let update = t::UpdateNewMessage {
            message,
            pts,
            pts_count: 1,
        };
        c.process(live(update, vec![])).await.unwrap();
        let mut told = Vec::new();
        while let Ok(event) = events.try_recv() {
            match event {
                Event::FolderMetadata(rows) => told.extend(rows[0].activity),
                Event::Message(row) => told.push((row.id.0, 0)),
                _ => {}
            }
        }
        assert_eq!(told, [(date.0, 0), date]);
    }
}

#[tokio::test]
async fn acknowledged_short_send_reports_only_confirmed_loaded_folder_activity() {
    use crate::folder_projection::DialogMetadata;
    for (loaded, old_id, requested, advanced) in [
        (true, 20, true, true),
        (true, 90, true, false),
        (false, 20, true, false),
        (true, 20, false, true),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let peer = PeerId(7);
        let short = t::UpdateShortSentMessage {
            out: true,
            id: 81,
            pts: 11,
            pts_count: 1,
            date: 50,
            media: None,
            entities: None,
            ttl_period: None,
        };
        let mut c = authorized_fixture(
            &a,
            scripted(vec![(
                f::messages::SendMessage::CONSTRUCTOR_ID,
                Ok(e::Updates::UpdateShortSentMessage(short).to_bytes()),
            )]),
        )
        .await;
        chats::cache(&c.wire, &[user(7, false)], &[]).await.unwrap();
        c.targets.names.learn(&[user(7, false)], &[]);
        let loaded_peer = if loaded { peer } else { PeerId(8) };
        let row = DialogMetadata {
            peer: loaded_peer,
            kind: Kind::Contact,
            has_unread_mention: Some(false),
            activity: Some((old_id, 10)),
        };
        c.folder_metadata.page(vec![row]);
        c.folders_requested = requested;
        c.command(Command::Send {
            request: 1,
            peer,
            text: "synthetic".into(),
            reply_to: None,
            options: SendOptions::default(),
            draft: None,
        })
        .await
        .unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Pending { peer: p, .. }) if p == peer));
        assert!(
            matches!(events.try_recv(), Ok(Event::Sent { peer: p, id: MessageId(81), .. }) if p == peer)
        );
        assert!(
            matches!(events.try_recv(), Ok(Event::SentAt { peer: p, id: MessageId(81), date: 50, .. }) if p == peer)
        );
        if requested && advanced {
            let Ok(Event::FolderMetadata(rows)) = events.try_recv() else {
                panic!("expected folder activity")
            };
            assert!(
                rows == vec![DialogMetadata {
                    activity: Some((81, 50)),
                    ..row
                }]
            );
        }
        assert!(events.try_recv().is_err());
        let snapshot = c.folder_metadata.snapshot();
        let activity = if advanced {
            Some((81, 50))
        } else {
            row.activity
        };
        assert!(snapshot == vec![DialogMetadata { activity, ..row }]);
    }
}

/// Nobody has asked for the folders, so their trouble is no reason to connect
/// again.
#[tokio::test]
async fn trouble_with_the_folders_does_not_cost_the_connection() {
    let transient = [
        Failure::Server,
        Failure::Timeout,
        Failure::Offline,
        Failure::Proxy,
        Failure::Unsupported,
    ];
    // Only a wait, and a refusal of chats, go on to the account.
    let others = [Failure::FloodWait(30), Failure::Denied];
    let failures = transient.into_iter().chain(others);
    for (failure, chats) in failures.flat_map(|failure| [(failure, false), (failure, true)]) {
        let constructor = if chats {
            f::messages::GetPeerDialogs::CONSTRUCTOR_ID
        } else {
            f::messages::GetDialogFilters::CONSTRUCTOR_ID
        };
        let script = scripted(vec![(constructor, Err(RpcFailure::Other(failure)))]);
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, script).await;
        let ticket = ticket(2);
        let peers = vec![PeerId(6)];
        let result = if chats {
            c.command(Command::FolderChats { ticket, peers }).await
        } else {
            c.command(Command::Folders { ticket }).await
        };
        if others.contains(&failure) {
            assert_eq!(result, Err(failure));
            continue;
        }
        assert_eq!(result, Ok(()));
        let told = match events.try_recv() {
            Ok(Event::Folders { result, .. }) if !chats => result.err(),
            Ok(Event::FolderChats { result, .. }) if chats => result.err(),
            _ => panic!("expected the failure"),
        };
        assert_eq!(told, Some(failure));
    }
}

/// The chat list moves a chat by its message. It has to know at the end that
/// the message is gone again, or the chat would stay above.
#[tokio::test]
async fn the_facts_of_a_batch_follow_its_messages() {
    use crate::folder_projection::DialogMetadata;
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let row = DialogMetadata {
        peer: chats::peer_id(&peer()).unwrap(),
        kind: Kind::Contact,
        has_unread_mention: Some(false),
        activity: Some((3, 100)),
    };
    c.folder_metadata.page(vec![row]);
    c.folders_requested = true;
    let message = t::UpdateNewMessage {
        message: text(4).into(),
        pts: 11,
        pts_count: 1,
    };
    let deletion = t::UpdateDeleteMessages {
        messages: vec![4],
        pts: 12,
        pts_count: 1,
    };
    let packet = e::Updates::Updates(t::Updates {
        updates: vec![message.into(), deletion.into()],
        users: vec![],
        chats: vec![],
        date: 125,
        seq: 0,
    });
    let packet = Input::Update(Box::new(UpdatesLike::Updates(packet)));
    c.process(packet).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(4)));
    assert!(matches!(events.try_recv(), Ok(Event::Deleted { ids, .. }) if ids == [MessageId(4)]));
    let Ok(Event::FolderMetadata(facts)) = events.try_recv() else {
        panic!("expected the facts at the end")
    };
    assert!(
        facts
            == [DialogMetadata {
                activity: None,
                ..row
            }]
    );
    assert!(events.try_recv().is_err());
}

fn known(peer: PeerId, activity: (i32, i32)) -> crate::folder_projection::DialogMetadata {
    crate::folder_projection::DialogMetadata {
        peer,
        kind: Kind::Contact,
        has_unread_mention: Some(true),
        activity: Some(activity),
    }
}

fn told(events: &mut mpsc::Receiver<Event>) -> Vec<Event> {
    std::iter::from_fn(|| events.try_recv().ok()).collect()
}

/// A chat below the pages which have been read, a new group and a new channel.
/// Not every such message is shown, but each of them is news.
#[tokio::test]
async fn any_message_names_a_chat_which_no_list_has_brought() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.folders_requested = true;
    c.boxes.try_set_channel_state(12, 500);
    let emptied = PeerId(100_003);
    c.folder_metadata.page(vec![
        known(PeerId(6), (1, 100)),
        crate::folder_projection::DialogMetadata {
            activity: None,
            ..known(emptied, (1, 100))
        },
    ]);
    let person = |id| t::PeerUser { user_id: id }.into();
    let group: e::Peer = t::PeerChat { chat_id: 13 }.into();
    let service = {
        let mut bytes = vec![0; 4];
        bytes.extend_from_slice(&70i32.to_le_bytes());
        bytes.extend_from_slice(&group.to_bytes());
        bytes.extend_from_slice(&124i32.to_le_bytes());
        bytes.extend_from_slice(&e::MessageAction::PinMessage.to_bytes());
        e::Message::from(t::MessageService::from_bytes(&bytes).unwrap())
    };
    let written = |peer: e::Peer, words: &str| {
        let mut message = text(50);
        (message.peer_id, message.message) = (peer, words.into());
        e::Message::from(message)
    };
    let news = [
        (written(person(100_004), "test"), Some(PeerId(100_004))),
        (written(person(100_005), ""), Some(PeerId(100_005))),
        (service, Some(PeerId(-13))),
        // The answer about it held no message, so it has no row either.
        (written(person(emptied.0), "test"), Some(emptied)),
        (written(person(6), "test"), None),
    ];
    for (pts, (message, unlisted)) in (11..).zip(news) {
        let update = t::UpdateNewMessage {
            message,
            pts,
            pts_count: 1,
        };
        c.process(live(update, vec![])).await.unwrap();
        let named = told(&mut events).into_iter().find_map(|event| match event {
            Event::Unlisted(peers) => Some(peers),
            _ => None,
        });
        assert_eq!(named, unlisted.map(|peer| vec![peer]));
    }
    // The account has joined a channel on another device.
    let joined = t::UpdateChannel { channel_id: 12 };
    c.process(live(joined, vec![])).await.unwrap();
    assert!(told(&mut events).iter().any(
        |event| matches!(event, Event::Unlisted(peers) if peers[..] == [PeerId(-1_000_000_000_012)])
    ));
}

/// Such a receipt comes back as a deletion of nothing.
#[tokio::test]
async fn an_own_read_says_nothing_about_mentions_elsewhere() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.folders_requested = true;
    let group = known(PeerId(-11), (9, 100));
    c.folder_metadata.page(vec![group]);
    let receipt = t::messages::AffectedMessages {
        pts: 11,
        pts_count: 1,
    };
    let receipt = UpdatesLike::AffectedMessages(receipt);
    c.process(Input::Update(Box::new(receipt))).await.unwrap();
    assert!(c.folder_metadata.snapshot() == [group]);
    assert!(told(&mut events).is_empty());
}

#[tokio::test]
async fn an_own_deletion_of_the_last_message_is_reported() {
    let peer = PeerId(6);
    let mut own = text(43);
    own.out = true;
    let rows = || {
        let messages = t::messages::Messages {
            messages: vec![own.clone().into()],
            chats: vec![],
            topics: vec![],
            users: vec![],
        };
        Ok(e::messages::Messages::Messages(messages).to_bytes())
    };
    let receipt = t::messages::AffectedMessages {
        pts: 11,
        pts_count: 1,
    };
    let receipt = e::messages::AffectedMessages::Messages(receipt).to_bytes();
    for (last, doubt) in [(43, true), (44, false)] {
        let script = scripted(vec![
            (f::messages::GetHistory::CONSTRUCTOR_ID, rows()),
            (f::messages::GetMessages::CONSTRUCTOR_ID, rows()),
            (
                f::messages::DeleteMessages::CONSTRUCTOR_ID,
                Ok(receipt.clone()),
            ),
        ]);
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, script).await;
        c.folders_requested = true;
        c.folder_metadata.page(vec![known(peer, (last, 123))]);
        c.command(Command::History {
            request: 1,
            peer,
            before: None,
        })
        .await
        .unwrap();
        told(&mut events);
        c.command(Command::DeleteForMe {
            peer,
            id: MessageId(43),
            expected: "test".into(),
        })
        .await
        .unwrap();
        let told = told(&mut events);
        let lost = |event: &Event| matches!(event, Event::FolderMetadata(rows) if rows[0].activity.is_none());
        assert_eq!(told.iter().any(lost), doubt);
        assert_eq!(c.folder_metadata.snapshot()[0].activity.is_none(), doubt);
    }
}

/// The dates order the whole list, and a change is worth another attempt.
#[tokio::test]
async fn a_refused_reading_of_the_folders_still_brings_the_dates_and_later_changes() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let filters = f::messages::GetDialogFilters::CONSTRUCTOR_ID;
    let refused = Err(RpcFailure::Other(Failure::Timeout));
    let mut c = authorized_fixture(&a, scripted(vec![(filters, refused)])).await;
    let row = known(PeerId(6), (1, 100));
    c.folder_metadata.page(vec![row]);
    // The window reads the first page and the folders before anything else.
    let mut early = text(49);
    early.peer_id = t::PeerUser { user_id: 100_004 }.into();
    early.message = String::new();
    let update = t::UpdateNewMessage {
        message: early.into(),
        pts: 11,
        pts_count: 1,
    };
    c.process(live(update, vec![])).await.unwrap();
    let named = |event: &Event| matches!(event, Event::Unlisted(_));
    assert!(!told(&mut events).iter().any(named));
    let ticket = ticket(2);
    c.command(Command::Folders { ticket }).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Unlisted(peers)) if peers == [PeerId(100_004)]
    ));
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Folders { result: Err(Failure::Timeout), metadata, .. }) if metadata == [row]
    ));
    c.process(live(e::Update::DialogFilters, vec![]))
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::FoldersInvalidated)));
    let mut photo = text(50);
    photo.message = String::new();
    let update = t::UpdateNewMessage {
        message: photo.into(),
        pts: 12,
        pts_count: 1,
    };
    c.process(live(update, vec![])).await.unwrap();
    assert!(told(&mut events).iter().any(
        |event| matches!(event, Event::FolderMetadata(rows) if rows[0].activity == Some((50, 123)))
    ));
}

/// One of three rows has a counter which cannot be.
#[tokio::test]
async fn an_odd_row_does_not_cost_the_other_chats_of_a_batch() {
    odd_row(|row| row.unread_count = -1).await;
    odd_row(|row| row.read_outbox_max_id = -1).await;
}

async fn odd_row(spoil: fn(&mut t::Dialog)) {
    let mut page = paging::slice(1..=3);
    let e::Dialog::Dialog(row) = &mut page.dialogs[1] else {
        panic!()
    };
    spoil(row);
    let request = f::messages::GetPeerDialogs::CONSTRUCTOR_ID;
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = scripted(vec![(request, Ok(chats_answer(page)))]);
    let mut c = authorized_fixture(&a, script).await;
    let people: Vec<_> = (1..=3).map(|id| user(100_000 + id, false)).collect();
    chats::cache(&c.wire, &people, &[]).await.unwrap();
    let ticket = ticket(2);
    let peers = (1..=3).map(|id| PeerId(100_000 + id)).collect();
    c.command(Command::FolderChats { ticket, peers })
        .await
        .unwrap();
    let Ok(Event::FolderChats {
        result: Ok((rows, _)),
        ..
    }) = events.try_recv()
    else {
        panic!("expected the other chats")
    };
    let rows: Vec<_> = rows.iter().map(|row| row.peer.0).collect();
    assert_eq!(rows, [100_001, 100_003]);
}

/// The answer describes the person only incompletely.
#[tokio::test]
async fn a_chat_of_a_folder_keeps_the_reference_which_has_found_it() {
    let person = PeerId(100_001);
    let mut page = paging::slice(1..=1);
    let e::User::User(record) = &mut page.users[0] else {
        panic!()
    };
    (record.min, record.access_hash) = (true, None);
    let request = f::messages::GetPeerDialogs::CONSTRUCTOR_ID;
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = scripted(vec![(request, Ok(chats_answer(page)))]);
    let mut c = authorized_fixture(&a, script).await;
    let reference = t::InputPeerUser {
        user_id: person.0,
        access_hash: 77,
    };
    c.folder_references.insert(person, reference.into());
    let ticket = ticket(2);
    let peers = vec![person];
    c.command(Command::FolderChats { ticket, peers })
        .await
        .unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Event::FolderChats { result: Ok((rows, _)), .. }) if rows.len() == 1)
    );
    let usable = chats::resolve(&c.wire, person).await.unwrap();
    assert_eq!(usable.auth.hash(), 77);
}

/// An own change without a clear answer, or one on the phone in the second in
/// which the page was read, leaves a doubt. Telegram's word about the chat
/// ends it.
#[tokio::test]
async fn the_answer_about_a_chat_ends_the_doubt_about_its_sound_and_mark() {
    use crate::dialog_mute::DialogMute;
    let person = PeerId(100_001);
    let list = e::messages::Dialogs::Slice(paging::slice(1..=1)).to_bytes();
    let answer = chats_answer(paging::slice(1..=1));
    let script = scripted(vec![
        (f::messages::GetDialogs::CONSTRUCTOR_ID, Ok(list)),
        (f::messages::GetPeerDialogs::CONSTRUCTOR_ID, Ok(answer)),
    ]);
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, script).await;
    c.command(Command::FolderPage { archived: false })
        .await
        .unwrap();
    told(&mut events);
    let stamp = c.mutes.stamp(SystemTime::now(), Instant::now());
    c.mutes.settle(person, DialogMute::Unknown, stamp);
    c.unread_marks.settle(person, None, stamp);
    let ticket = ticket(2);
    let peers = vec![person];
    c.command(Command::FolderChats { ticket, peers })
        .await
        .unwrap();
    let Ok(Event::FolderChats {
        result: Ok((rows, _)),
        ..
    }) = events.try_recv()
    else {
        panic!("expected the chat")
    };
    assert_eq!(rows[0].mute, DialogMute::Inherit);
    assert_eq!(rows[0].unread_mark, Some(false));
}
