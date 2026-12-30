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
