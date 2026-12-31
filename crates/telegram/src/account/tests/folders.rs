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
async fn explicit_refresh_reconciles_loaded_mentions_kind_and_activity() {
    use crate::folder_projection::DialogMetadata;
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
    let mut refreshed = paging::slice(1..=1);
    let e::User::User(user) = &mut refreshed.users[0] else {
        panic!()
    };
    user.contact = false;
    user.bot = false;
    user.min = false;
    let e::Dialog::Dialog(row) = &mut refreshed.dialogs[0] else {
        panic!()
    };
    row.unread_mentions_count = 0;
    row.top_message = 2;
    let e::Message::Message(message) = &mut refreshed.messages[0] else {
        panic!()
    };
    message.id = 2;
    message.date = 50_000;
    let response: e::messages::PeerDialogs = t::messages::PeerDialogs {
        dialogs: refreshed.dialogs,
        messages: refreshed.messages,
        users: refreshed.users,
        chats: refreshed.chats,
        state: state().into(),
    }
    .into();
    let script = scripted(vec![
        (
            f::messages::GetDialogs::CONSTRUCTOR_ID,
            Ok(e::messages::Dialogs::Slice(page).to_bytes()),
        ),
        (f::messages::GetDialogFilters::CONSTRUCTOR_ID, Ok(filters())),
        (f::messages::GetDialogFilters::CONSTRUCTOR_ID, Ok(filters())),
        (
            f::messages::GetPeerDialogs::CONSTRUCTOR_ID,
            Ok(response.to_bytes()),
        ),
    ]);
    let script = Box::new(move |bytes: Vec<u8>| {
        if u32::from_le_bytes(bytes[..4].try_into().unwrap())
            == f::messages::GetPeerDialogs::CONSTRUCTOR_ID
        {
            let request = f::messages::GetPeerDialogs::from_boxed_bytes(&bytes).unwrap();
            assert_eq!(request.peers.len(), 1);
            assert!(
                matches!(&request.peers[0], e::InputDialogPeer::Peer(p) if matches!(&p.peer,e::InputPeer::User(u) if u.user_id==100_001))
            );
        }
        script(bytes)
    });
    let mut c = authorized_fixture(&a, script).await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
    let scope = Scope {
        account: AccountId(2),
        generation: 1,
    };
    let mut book = FolderBook::default();
    book.activate(scope);
    let first = book.begin(scope).unwrap();
    c.command(Command::Folders { ticket: first }).await.unwrap();
    let Event::Folders { metadata, .. } = events.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(metadata.len(), 1);
    assert_eq!(metadata[0].has_unread_mention, Some(true));
    let mut m = text(2);
    m.peer_id = t::PeerUser { user_id: 100_001 }.into();
    m.date = 50_000;
    m.mentioned = false;
    m.media_unread = false;
    m.out = false;
    let update = e::Update::NewMessage(t::UpdateNewMessage {
        message: m.into(),
        pts: 11,
        pts_count: 1,
    });
    let (changed, _) = c.folder_metadata.observe(&[], [&update]);
    assert_eq!(changed[0].activity, Some((2, 50_000)));
    assert_eq!(changed[0].has_unread_mention, Some(true));
    let user_update = e::Update::User(t::UpdateUser { user_id: 100_001 });
    c.folder_metadata.observe(&[], [&user_update]);
    assert_eq!(c.folder_metadata.snapshot()[0].kind, Kind::Contact);
    let read = e::Update::ReadMessagesContents(t::UpdateReadMessagesContents {
        messages: vec![2],
        pts: 12,
        pts_count: 1,
        date: None,
    });
    c.folder_metadata.observe(&[], [&read]);
    assert_eq!(c.folder_metadata.snapshot()[0].has_unread_mention, None);
    let refresh = book.begin(scope).unwrap();
    c.command(Command::Folders { ticket: refresh })
        .await
        .unwrap();
    // The folders do not wait for the uncertain facts.
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Folders { ticket, result: Ok(_), metadata })
            if ticket == refresh && metadata[0].has_unread_mention.is_none()
    ));
    let Event::FolderMetadata(metadata) = events.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(metadata.len(), 1);
    let DialogMetadata {
        peer,
        kind,
        has_unread_mention,
        activity,
    } = metadata[0];
    assert_eq!(peer, PeerId(100_001));
    assert_eq!(kind, Kind::NonContact);
    assert_eq!(has_unread_mention, Some(false));
    assert_eq!(activity, Some((2, 50_000)));
    c.folder_metadata.observe(&[], [&read]);
    assert_eq!(
        c.folder_metadata.snapshot()[0].has_unread_mention,
        Some(false)
    );
    let mut mention = text(3);
    mention.peer_id = t::PeerUser { user_id: 100_001 }.into();
    mention.date = 50_001;
    mention.mentioned = true;
    mention.media_unread = true;
    mention.out = false;
    let update = e::Update::NewMessage(t::UpdateNewMessage {
        message: mention.into(),
        pts: 13,
        pts_count: 1,
    });
    let (changed, _) = c.folder_metadata.observe(&[], [&update]);
    assert_eq!(changed[0].has_unread_mention, Some(true));
    assert_eq!(changed[0].activity, Some((3, 50_001)));
    assert!(events.try_recv().is_err());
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
/// again, and a refusal of the second request keeps the folders.
#[tokio::test]
async fn trouble_with_the_folders_costs_neither_the_connection_nor_the_folders() {
    let refused = |failure| Err(RpcFailure::Other(failure));
    let definitions = f::messages::GetDialogFilters::CONSTRUCTOR_ID;
    let facts = f::messages::GetPeerDialogs::CONSTRUCTOR_ID;
    let transient = [
        Failure::Server,
        Failure::Timeout,
        Failure::Offline,
        Failure::Proxy,
        Failure::Unsupported,
    ];
    let mut page = paging::slice(1..=1);
    let e::Dialog::Dialog(row) = &mut page.dialogs[0] else {
        panic!()
    };
    // Unknown until it is read again.
    row.unread_mentions_count = -1;
    let mut script = vec![(
        f::messages::GetDialogs::CONSTRUCTOR_ID,
        Ok(e::messages::Dialogs::Slice(page).to_bytes()),
    )];
    script.extend(transient.map(|failure| (definitions, refused(failure))));
    script.push((definitions, Ok(filters())));
    for failure in transient.into_iter().chain([Failure::Denied]) {
        script.push((definitions, Ok(filters())));
        script.push((facts, refused(failure)));
    }
    script.push((definitions, Ok(filters())));
    script.push((facts, refused(Failure::FloodWait(30))));
    script.push((definitions, Ok(filters())));
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(script)).await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
    let scope = Scope {
        account: AccountId(2),
        generation: 1,
    };
    let mut book = FolderBook::default();
    book.activate(scope);
    let mut ask = async || {
        let ticket = book.begin(scope).unwrap();
        let result = c.command(Command::Folders { ticket }).await;
        let Ok(Event::Folders {
            result: folders, ..
        }) = events.try_recv()
        else {
            panic!("expected the folders or their failure")
        };
        assert!(events.try_recv().is_err());
        (result, folders.map(|set| set.tabs().len()))
    };
    for failure in transient {
        assert_eq!(ask().await, (Ok(()), Err(failure)));
    }
    for _ in 0..transient.len() + 2 {
        assert_eq!(ask().await, (Ok(()), Ok(2)));
    }
    // Only a wait goes on to the account, which holds back the next request.
    assert_eq!(ask().await, (Err(Failure::FloodWait(30)), Ok(2)));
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
