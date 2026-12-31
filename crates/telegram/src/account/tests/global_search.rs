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

// Full account-loop regression for the pagination failures reported by
// Claude's W3–W5b probes. No peer-cache learning, no real Telegram.
#[tokio::test]
async fn global_pagination_failures_do_not_disconnect_the_account() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let unknown = reply(vec![row(5, 10).into(), row(777, 9).into()], Some(7));
    let repeated = reply(vec![row(5, 20).into()], Some(8));
    let pages = vec![
        unknown,
        repeated.clone(),
        repeated,
        reply(vec![row(5, 30).into()], Some(9)),
        reply(vec![], Some(10)),
        reply(vec![row(5, 40).into()], Some(11)),
        reply(
            vec![
                t::MessageEmpty {
                    id: 40,
                    peer_id: None,
                }
                .into(),
            ],
            None,
        ),
        reply(vec![row(5, 50).into()], Some(12)),
        vec![1, 2, 3], // malformed payload, NOT a transport error
        reply(vec![row(5, 60).into()], None),
    ];
    let (tx, commands) = mpsc::channel(8);
    let run = a.run_with_transport(commands, move |session, _, _| {
        let answers = RefCell::new(VecDeque::from(pages.clone()));
        Wire::fixture_active(
            session,
            Box::new(move |bytes| {
                let constructor = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                match constructor {
                    f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                    f::updates::GetDifference::CONSTRUCTOR_ID => {
                        Ok(e::updates::Difference::Empty(t::updates::DifferenceEmpty {
                            date: 6,
                            seq: 3,
                        })
                        .to_bytes())
                    }
                    SEARCH => {
                        let request = f::messages::SearchGlobal::from_boxed_bytes(&bytes).unwrap();
                        let n = answers.borrow().len();
                        // The unknown continuation must never send a fabricated RPC.
                        if matches!(n, 10 | 9 | 7 | 5 | 3 | 1) {
                            assert_eq!((request.offset_rate, request.offset_id), (0, 0));
                            assert!(matches!(request.offset_peer, e::InputPeer::Empty));
                        }
                        Ok(answers
                            .borrow_mut()
                            .pop_front()
                            .expect("unexpected extra search"))
                    }
                    _ => panic!("unexpected RPC, no mark-read or other side effects"),
                }
            }),
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        for auth in [Auth::Offline, Auth::Authorized] {
            assert!(matches!(events.recv().await, Some(Event::Auth(actual)) if actual == auth));
        }
        // Allow the existing initial difference to settle, not a new search retry.
        tokio::time::sleep(Duration::from_millis(700)).await;
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(event, Event::Auth(Auth::Offline)));
        }
        async fn send(tx: &mpsc::Sender<Dispatch>, command: Command) {
            tx.send(Dispatch {
                observed: 1,
                history_seen: 0,
                command,
            })
            .await
            .unwrap();
        }
        async fn scoped(events: &mut mpsc::Receiver<Event>) -> Event {
            loop {
                let event = tokio::time::timeout(Duration::from_secs(3), events.recv())
                    .await
                    .expect("foreground search result")
                    .expect("worker alive");
                assert!(
                    !matches!(&event, Event::Auth(Auth::Offline)),
                    "pagination disconnected"
                );
                if matches!(
                    &event,
                    Event::GlobalSearch { .. } | Event::GlobalSearchFailed { .. }
                ) {
                    return event;
                }
            }
        }
        fn check(event: Event, search: u64, request: u64, status: Status, ids: &[i32]) {
            assert!(matches!(event, Event::GlobalSearch {
                scope: S, search: got, request: req, status: actual, hits,
            } if got == search && req == request && actual == status
                && hits == ids.iter().map(|id| (PeerId(5), MessageId(*id))).collect::<Vec<_>>()));
        }
        let lease = Arc::new(());
        for (search, id, status, remaining, failed) in [
            (1, 10, Status::Partial, &[10][..], false),
            (2, 20, Status::Partial, &[][..], false),
            (3, 30, Status::Partial, &[30][..], false),
            (4, 40, Status::Cancelled, &[][..], true),
            (5, 50, Status::Failed, &[50][..], true),
        ] {
            send(&tx, start(search, 1, &lease)).await;
            check(scoped(&mut events).await, search, 1, Status::More, &[id]);
            send(&tx, next(search, 2, false, &lease)).await;
            check(scoped(&mut events).await, search, 2, status, remaining);
            if failed {
                assert!(
                    matches!(scoped(&mut events).await, Event::GlobalSearchFailed {
                    scope: S, search: got, request: 2, error: Failure::Protocol, retryable: false
                } if got == search)
                );
            }
        }
        // Same authorized transport, no reconnection or replay, still usable.
        send(&tx, start(6, 1, &lease)).await;
        check(scoped(&mut events).await, 6, 1, Status::Complete, &[60]);
    };
    tokio::select! {
        biased;
        () = ui => (),
        result = run => panic!("worker ended early: {result:?}"),
    }
}

#[tokio::test]
async fn revoked_retry_boundary_is_terminal_partial_without_rpc() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            (SEARCH, Ok(reply(vec![row(5, 10).into()], Some(7)))),
            (SEARCH, Err(RpcFailure::Other(Failure::Timeout))),
        ]),
    )
    .await;
    let lease = Arc::new(());
    c.execute(start(1, 1, &lease)).await.unwrap();
    snapshot(
        &mut events,
        1,
        1,
        Status::More,
        &[(PeerId(5), MessageId(10))],
    );
    c.execute(next(1, 2, false, &lease)).await.unwrap();
    snapshot(
        &mut events,
        1,
        2,
        Status::Retryable,
        &[(PeerId(5), MessageId(10))],
    );
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::GlobalSearchFailed {
            retryable: true,
            ..
        }
    ));
    c.global_search_revoke_peer(PeerId(5)).await.unwrap();
    snapshot(&mut events, 1, 2, Status::Retryable, &[]);
    c.execute(next(1, 3, true, &lease)).await.unwrap();
    snapshot(&mut events, 1, 3, Status::Partial, &[]);
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn raw_transport_protocol_remains_an_account_failure() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(SEARCH, Err(RpcFailure::Other(Failure::Protocol)))]),
    )
    .await;
    let lease = Arc::new(());
    assert_eq!(c.execute(start(1, 1, &lease)).await, Err(Failure::Protocol));
}

#[tokio::test]
async fn global_denied_continuation_is_scoped_terminal_and_not_retryable() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            (SEARCH, Ok(reply(vec![row(5, 10).into()], Some(7)))),
            (SEARCH, Err(RpcFailure::Other(Failure::Denied))),
        ]),
    )
    .await;
    let lease = Arc::new(());
    c.execute(start(1, 1, &lease)).await.unwrap();
    snapshot(
        &mut events,
        1,
        1,
        Status::More,
        &[(PeerId(5), MessageId(10))],
    );
    c.execute(next(1, 2, false, &lease)).await.unwrap();
    snapshot(&mut events, 1, 2, Status::Failed, &[]);
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::GlobalSearchFailed {
            scope: S,
            search: 1,
            request: 2,
            error: Failure::Denied,
            retryable: false
        }
    ));
    c.execute(next(1, 3, true, &lease)).await.unwrap();
    snapshot(&mut events, 1, 3, Status::Failed, &[]);
    assert!(events.try_recv().is_err());
}
