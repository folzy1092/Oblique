// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic account-worker tests; an unexpected RPC panics.
use super::*;
use crate::GlobalSearchStatus as Status;

const SEARCH: u32 = f::messages::SearchGlobal::CONSTRUCTOR_ID;
const S: Scope = Scope {
    account: AccountId(2),
    generation: 1,
};

fn row(peer: i64, id: i32) -> t::Message {
    let mut item = text(id);
    item.peer_id = t::PeerUser { user_id: peer }.into();
    item
}

fn reply(rows: Vec<e::Message>, rate: Option<i32>) -> Vec<u8> {
    let count = rows.len() as i32;
    e::messages::Messages::Slice(t::messages::MessagesSlice {
        inexact: false,
        count,
        next_rate: rate,
        offset_id_offset: None,
        search_flood: None,
        messages: rows,
        topics: vec![],
        chats: vec![],
        users: vec![user(5, true), user(6, false)],
    })
    .to_bytes()
}

fn start(search: u64, request: u64, lease: &Arc<()>) -> Command {
    Command::StartGlobalSearch {
        scope: S,
        search,
        request,
        query: "fixture".into(),
        include_archive: false,
        ticket: Arc::downgrade(lease),
    }
}

fn next(search: u64, request: u64, retry: bool, lease: &Arc<()>) -> Command {
    Command::ContinueGlobalSearch {
        scope: S,
        search,
        request,
        retry,
        ticket: Arc::downgrade(lease),
    }
}

fn snapshot(
    events: &mut mpsc::Receiver<Event>,
    search: u64,
    request: u64,
    status: Status,
    hits: &[(PeerId, MessageId)],
) {
    let Event::GlobalSearch {
        scope,
        search: observed,
        request: req,
        status: got,
        hits: ids,
    } = events.try_recv().unwrap()
    else {
        panic!("expected scoped global search snapshot")
    };
    assert_eq!(scope, S);
    assert_eq!((observed, req), (search, request));
    assert_eq!(got, status);
    assert_eq!(ids, hits);
}

#[tokio::test]
async fn global_search_only_ids_current_rights_and_deletion_survive_late_page() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut protected = row(5, 12);
    protected.noforwards = true;
    let first = reply(
        vec![row(6, 11).into(), protected.into(), row(5, 10).into()],
        Some(7),
    );
    let second = reply(vec![row(5, 10).into(), row(5, 9).into()], None);
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(SEARCH, Ok(first)), (SEARCH, Ok(second))]),
    )
    .await;
    let lease = Arc::new(());
    c.execute(start(1, 1, &lease)).await.unwrap();
    // Peer 6 has no positively known direct sharing policy. Protected row 12
    // also never admits. Saved Messages are positively known to this account.
    snapshot(
        &mut events,
        1,
        1,
        Status::More,
        &[(PeerId(5), MessageId(10))],
    );
    c.deleted(None, vec![10]).await.unwrap();
    snapshot(&mut events, 1, 1, Status::More, &[]);
    assert!(matches!(events.try_recv().unwrap(), Event::Deleted { .. }));
    c.execute(next(1, 2, false, &lease)).await.unwrap();
    snapshot(
        &mut events,
        1,
        2,
        Status::Partial,
        &[(PeerId(5), MessageId(9))],
    );
    c.reset_history(None).await.unwrap();
    snapshot(&mut events, 1, 2, Status::Cancelled, &[]);
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::HistoryReset { .. }
    ));
    assert_eq!(
        c.execute(next(1, 3, false, &lease)).await,
        Err(Failure::Stale)
    );
}

#[tokio::test]
async fn global_search_retry_requires_new_exact_request_and_same_lease() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let response = reply(vec![row(5, 10).into()], None);
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            (SEARCH, Err(RpcFailure::Other(Failure::Timeout))),
            (SEARCH, Ok(response)),
        ]),
    )
    .await;
    let lease = Arc::new(());
    c.execute(start(1, 1, &lease)).await.unwrap();
    snapshot(&mut events, 1, 1, Status::Retryable, &[]);
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::GlobalSearchFailed {
            scope: S,
            search: 1,
            request: 1,
            error: Failure::Timeout,
            retryable: true
        }
    ));
    let stranger = Arc::new(());
    assert_eq!(
        c.execute(next(1, 2, true, &stranger)).await,
        Err(Failure::Stale)
    );
    assert_eq!(
        c.execute(next(1, 1, true, &lease)).await,
        Err(Failure::Stale)
    );
    c.execute(next(1, 2, false, &lease)).await.unwrap();
    snapshot(&mut events, 1, 2, Status::Retryable, &[]);
    c.execute(next(1, 3, true, &lease)).await.unwrap();
    snapshot(
        &mut events,
        1,
        3,
        Status::Complete,
        &[(PeerId(5), MessageId(10))],
    );
    assert_eq!(c.execute(start(1, 4, &lease)).await, Err(Failure::Stale));
}

#[tokio::test]
async fn global_search_cancelled_screen_and_stale_scope_never_dispatch() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let lease = Arc::new(());
    let command = start(1, 1, &lease);
    drop(lease);
    assert_eq!(c.execute(command).await, Err(Failure::Stale));
    assert!(events.try_recv().is_err());
    let lease = Arc::new(());
    let mut command = start(1, 1, &lease);
    if let Command::StartGlobalSearch { scope, .. } = &mut command {
        scope.account = AccountId(3);
    }
    assert_eq!(c.execute(command).await, Err(Failure::Stale));
    assert!(events.try_recv().is_err());
}

fn sharing_line(closed: bool, id: i32) -> e::Message {
    t::MessageService {
        out: false,
        mentioned: false,
        media_unread: false,
        reactions_are_possible: false,
        silent: true,
        post: false,
        legacy: false,
        id,
        from_id: None,
        peer_id: t::PeerUser { user_id: 6 }.into(),
        saved_peer_id: None,
        reply_to: None,
        date: 123,
        action: t::MessageActionNoForwardsToggle {
            prev_value: !closed,
            new_value: closed,
        }
        .into(),
        reactions: None,
        ttl_period: None,
    }
    .into()
}

#[tokio::test]
async fn global_search_private_sharing_revoke_removes_known_open_hit() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let response = reply(vec![row(6, 20).into()], None);
    let mut c = authorized_fixture(&a, scripted(vec![(SEARCH, Ok(response))])).await;
    c.wire.sharing.rows(&[sharing_line(false, 1)]);
    c.sharing().await.unwrap();
    assert!(!c.account.sharing.search_allowed(PeerId(6)));
    c.account.sharing.missed();
    c.wire.sharing.rows(&[sharing_line(false, 2)]);
    c.sharing().await.unwrap();
    assert!(!c.account.sharing.search_allowed(PeerId(6)));
    let live: e::Update = t::UpdateNewMessage {
        message: sharing_line(false, 3),
        pts: 3,
        pts_count: 1,
    }
    .into();
    c.account.sharing.changes([&live].into_iter(), true);
    assert!(c.account.sharing.search_allowed(PeerId(6)));
    let lease = Arc::new(());
    c.execute(start(1, 1, &lease)).await.unwrap();
    snapshot(
        &mut events,
        1,
        1,
        Status::Complete,
        &[(PeerId(6), MessageId(20))],
    );
    c.wire.sharing.rows(&[sharing_line(true, 4)]);
    c.sharing().await.unwrap();
    snapshot(&mut events, 1, 1, Status::Partial, &[]);
    assert!(matches!(events.try_recv().unwrap(), Event::Sharing(_)));
}

#[tokio::test]
async fn global_search_reconnect_and_gap_require_fresh_peer_authority() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let c = authorized_fixture(&a, scripted(vec![])).await;
    let open: e::Update = t::UpdateNewMessage {
        message: sharing_line(false, 1),
        pts: 1,
        pts_count: 1,
    }
    .into();
    c.account.sharing.changes([&open].into_iter(), true);
    assert!(c.account.sharing.search_allowed(PeerId(6)));
    drop(c);
    let response = reply(vec![row(6, 20).into()], None);
    let mut c = authorized_fixture(&a, scripted(vec![(SEARCH, Ok(response))])).await;
    assert!(!c.account.sharing.search_allowed(PeerId(6)));
    let lease = Arc::new(());
    c.execute(start(1, 1, &lease)).await.unwrap();
    snapshot(&mut events, 1, 1, Status::Partial, &[]);
    c.account.sharing.changes([&open].into_iter(), true);
    assert!(c.account.sharing.search_allowed(PeerId(6)));
    c.recovery.missing_seq = true;
    c.global_search_sync_barrier().await.unwrap();
    snapshot(&mut events, 1, 1, Status::Cancelled, &[]);
    assert!(!c.account.sharing.search_allowed(PeerId(6)));
    assert_eq!(c.execute(start(2, 1, &lease)).await, Err(Failure::Busy));
    c.recovery.missing_seq = false;
    assert!(!c.account.sharing.search_allowed(PeerId(6)));
    c.account.sharing.changes([&open].into_iter(), true);
    assert!(c.account.sharing.search_allowed(PeerId(6)));
}
