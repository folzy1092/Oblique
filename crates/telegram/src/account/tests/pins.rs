// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic worker tests. Any unexpected RPC panics.
use super::*;

const USER: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;
const SEARCH: u32 = f::messages::Search::CONSTRUCTOR_ID;
const S: Scope = Scope {
    account: AccountId(2),
    generation: 1,
};

fn open(pane: u8, request: u64, lease: &Arc<()>) -> Command {
    Command::ReadPins {
        scope: S,
        pane,
        request,
        peer: PeerId(6),
        ticket: Arc::downgrade(lease),
    }
}
fn page(ids: &[i32]) -> Vec<u8> {
    shot::batch(ids.iter().map(|&id| text(id)).collect())
}
fn read(ids: &[i32]) -> Vec<(u32, Result<Vec<u8>, RpcFailure>)> {
    vec![
        (USER, Ok(documents::full(false))),
        (SEARCH, Ok(page(ids))),
        (USER, Ok(documents::full(false))),
    ]
}
fn snapshot(
    events: &mut mpsc::Receiver<Event>,
    pane: u8,
    request: u64,
    ids: Option<&[i32]>,
    complete: bool,
    refresh: bool,
) {
    let event = loop {
        let event = events.try_recv().expect("expected pinned snapshot");
        if !matches!(&event, Event::Sharing(_)) {
            break event;
        }
    };
    let Event::Pins {
        scope,
        pane: got_pane,
        request: got_request,
        peer,
        ids: got,
        rows,
        complete: full,
        needs_refresh,
        deferred,
    } = event
    else {
        panic!("unexpected pin event")
    };
    assert_eq!(
        (scope, got_pane, got_request, peer),
        (S, pane, request, PeerId(6))
    );
    assert_eq!(
        got,
        ids.map(|ids| ids.iter().copied().map(MessageId).collect())
    );
    assert_eq!((full, needs_refresh), (complete, refresh));
    assert!(!deferred);
    assert!(
        rows.iter()
            .all(|row| got.as_ref().is_some_and(|ids| ids.contains(&row.id))
                && row.text.chars().count() <= 160)
    );
}

fn pending(events: &mut mpsc::Receiver<Event>, pane: u8, request: u64) {
    assert!(
        matches!(events.try_recv().unwrap(),Event::Pins{scope:S,pane:p,request:r,ids:None,rows,complete:false,needs_refresh:true,deferred:true,..} if p==pane && r==request && rows.is_empty())
    );
}

fn pin(pinned: bool, ids: Vec<i32>) -> e::Update {
    t::UpdatePinnedMessages {
        pinned,
        peer: peer(),
        messages: ids,
        pts: 2,
        pts_count: 1,
    }
    .into()
}

#[tokio::test]
async fn pinned_read_only_exact_filter_delta_and_empty_pts() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = scripted(read(&[9, 7]));
    let rpc: Script = Box::new(move |bytes| {
        let id = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        if id == SEARCH {
            let req = f::messages::Search::from_boxed_bytes(&bytes).unwrap();
            assert!(matches!(req.peer, e::InputPeer::User(u) if u.user_id == 6));
            assert!(matches!(
                req.filter,
                e::MessagesFilter::InputMessagesFilterPinned
            ));
            assert_eq!(req.offset_id, 0);
            assert_eq!(req.limit, 50);
            assert!(req.q.is_empty() && req.hash == 0 && req.top_msg_id.is_none());
        }
        script(bytes)
    });
    let mut c = authorized_fixture(&a, rpc).await;
    let lease = Arc::new(());
    c.execute(open(0, 1, &lease)).await.unwrap();
    snapshot(&mut events, 0, 1, Some(&[9, 7]), true, false);
    c.deleted(None, vec![]).await.unwrap();
    let empty: e::Update = t::UpdateDeleteMessages {
        messages: vec![],
        pts: 3,
        pts_count: 1,
    }
    .into();
    c.pins_updates([&empty].into_iter()).await.unwrap();
    assert!(events.try_recv().is_err());
    c.pins_updates([&pin(false, vec![7]), &pin(true, vec![11])].into_iter())
        .await
        .unwrap();
    snapshot(&mut events, 0, 1, Some(&[9]), false, true);
    c.deleted(None, vec![9]).await.unwrap();
    snapshot(&mut events, 0, 1, Some(&[]), false, true);
    assert!(matches!(events.try_recv().unwrap(), Event::Deleted { .. }));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn pinned_failed_refresh_revokes_previous_ids_and_never_retries() {
    for failure in [Failure::Timeout, Failure::Slow, Failure::FloodWait(4)] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut script = read(&[9, 7]);
        script.extend([
            (USER, Ok(documents::full(false))),
            (SEARCH, Err(RpcFailure::Other(failure.clone()))),
        ]);
        let mut c = authorized_fixture(&a, scripted(script)).await;
        let lease = Arc::new(());
        c.execute(open(0, 1, &lease)).await.unwrap();
        snapshot(&mut events, 0, 1, Some(&[9, 7]), true, false);
        let result = c.execute(open(0, 2, &lease)).await;
        snapshot(&mut events, 0, 2, None, false, true);
        if matches!(failure, Failure::FloodWait(_)) {
            assert_eq!(result, Err(failure));
        } else {
            assert_eq!(result, Ok(()));
            assert!(
                matches!(events.try_recv().unwrap(), Event::PinsFailed{scope:S,pane:0, request:2, error,..} if error==failure)
            );
        }
        assert_eq!(c.execute(open(0, 2, &lease)).await, Err(Failure::Stale));
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn pinned_final_rights_revocation_never_exposes_provisional_ids() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = scripted(vec![
        (USER, Ok(documents::full(false))),
        (SEARCH, Ok(page(&[9]))),
        (USER, Ok(documents::full(true))),
    ]);
    let mut c = authorized_fixture(&a, script).await;
    let lease = Arc::new(());
    assert_eq!(c.execute(open(0, 1, &lease)).await, Err(Failure::Denied));
    snapshot(&mut events, 0, 1, None, false, true);
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn pinned_fresh_closed_rights_revoke_both_panes() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut script = read(&[9]);
    let global_reply = e::messages::Messages::Slice(t::messages::MessagesSlice {
        inexact: false,
        count: 1,
        next_rate: None,
        offset_id_offset: None,
        search_flood: None,
        messages: vec![text(20).into()],
        topics: vec![],
        chats: vec![],
        users: vec![user(6, false)],
    })
    .to_bytes();
    script.push((f::messages::SearchGlobal::CONSTRUCTOR_ID, Ok(global_reply)));
    script.extend(read(&[7]));
    script.extend([
        (USER, Ok(documents::full(false))),
        (SEARCH, Ok(page(&[8]))),
        (USER, Ok(documents::full(true))),
    ]);
    let mut c = authorized_fixture(&a, scripted(script)).await;
    let left = Arc::new(());
    let right = Arc::new(());
    let global = Arc::new(());
    c.execute(open(0, 1, &left)).await.unwrap();
    snapshot(&mut events, 0, 1, Some(&[9]), true, false);
    c.execute(Command::StartGlobalSearch {
        scope: S,
        search: 1,
        request: 1,
        query: "fixture".into(),
        include_archive: false,
        ticket: Arc::downgrade(&global),
    })
    .await
    .unwrap();
    assert!(matches!(events.try_recv().unwrap(), Event::GlobalSearch {
        scope:S, search:1, request:1, status:crate::GlobalSearchStatus::Complete, hits,
    } if hits == vec![(PeerId(6), MessageId(20))]));
    c.execute(open(1, 1, &right)).await.unwrap();
    snapshot(&mut events, 1, 1, Some(&[7]), true, false);
    assert_eq!(c.execute(open(0, 2, &left)).await, Err(Failure::Denied));
    assert!(matches!(events.try_recv().unwrap(), Event::GlobalSearch {
        scope:S, search:1, request:1, status:crate::GlobalSearchStatus::Partial, hits,
    } if hits.is_empty()));
    snapshot(&mut events, 1, 1, None, false, true);
    assert!(matches!(events.try_recv().unwrap(), Event::Sharing(rows)
        if rows == vec![(PeerId(6), true)]));
    snapshot(&mut events, 0, 2, None, false, true);
    assert!(!c.account.sharing.search_allowed(PeerId(6)));
    assert!(events.try_recv().is_err());
}

fn global_page(id: i32) -> Vec<u8> {
    e::messages::Messages::Slice(t::messages::MessagesSlice {
        inexact: false,
        count: 1,
        next_rate: None,
        offset_id_offset: None,
        search_flood: None,
        messages: vec![text(id).into()],
        topics: vec![],
        chats: vec![],
        users: vec![user(6, false)],
    })
    .to_bytes()
}

#[tokio::test]
async fn pinned_blocked_full_fences_future_global_until_fresh_authorized_proof() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let e::users::UserFull::Full(mut full) =
        e::users::UserFull::from_bytes(&documents::full(false)).unwrap();
    let e::UserFull::Full(info) = &mut full.full_user;
    info.blocked = true; // Sharing itself remains open: no noforwards flag.
    let blocked = e::users::UserFull::Full(full).to_bytes();
    let search = f::messages::SearchGlobal::CONSTRUCTOR_ID;
    let mut script = read(&[9]);
    script.extend([
        (search, Ok(global_page(20))),
        (USER, Ok(blocked)),
        (search, Ok(global_page(20))),
    ]);
    script.extend(read(&[8]));
    script.push((search, Ok(global_page(20))));
    let mut c = authorized_fixture(&a, scripted(script)).await;
    let lease = Arc::new(());
    let global = Arc::new(());
    let query = |search| Command::StartGlobalSearch {
        scope: S,
        search,
        request: 1,
        query: "fixture".into(),
        include_archive: false,
        ticket: Arc::downgrade(&global),
    };
    c.execute(open(0, 1, &lease)).await.unwrap();
    snapshot(&mut events, 0, 1, Some(&[9]), true, false);
    c.execute(query(1)).await.unwrap();
    assert!(matches!(events.try_recv().unwrap(), Event::GlobalSearch {
        search:1, status:crate::GlobalSearchStatus::Complete, hits, ..
    } if hits == vec![(PeerId(6), MessageId(20))]));
    assert_eq!(c.execute(open(0, 2, &lease)).await, Err(Failure::Denied));
    assert!(matches!(events.try_recv().unwrap(), Event::GlobalSearch {
        search:1, status:crate::GlobalSearchStatus::Partial, hits, ..
    } if hits.is_empty()));
    snapshot(&mut events, 0, 2, None, false, true);
    assert!(c.account.sharing.knows(PeerId(6)));
    assert!(!c.account.sharing.search_allowed(PeerId(6)));
    // A gap removes sharing freshness, but not the cache's peer entry. An
    // unrelated denial must not prune this fence, and an ordinary profile
    // observation without the pin actor's full rights proof cannot clear it.
    c.account.sharing.missed();
    c.invalidate_pin_search_authority(PeerId(7));
    assert!(c.pin_search_denied.contains(&PeerId(6)));
    let e::users::UserFull::Full(fresh) =
        e::users::UserFull::from_bytes(&documents::full(false)).unwrap();
    let e::UserFull::Full(info) = fresh.full_user;
    c.wire.sharing.full(&info);
    c.sharing().await.unwrap();
    assert!(c.account.sharing.search_allowed(PeerId(6)));
    c.execute(query(2)).await.unwrap();
    assert!(matches!(events.try_recv().unwrap(), Event::GlobalSearch {
        search:2, status:crate::GlobalSearchStatus::Partial, hits, ..
    } if hits.is_empty()));
    c.execute(open(0, 3, &lease)).await.unwrap();
    snapshot(&mut events, 0, 3, Some(&[8]), true, false);
    c.execute(query(3)).await.unwrap();
    assert!(matches!(events.try_recv().unwrap(), Event::GlobalSearch {
        search:3, status:crate::GlobalSearchStatus::Complete, hits, ..
    } if hits == vec![(PeerId(6), MessageId(20))]));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn pinned_split_scopes_close_and_history_gap() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut script = read(&[9]);
    script.extend(read(&[7]));
    script.extend(read(&[6]));
    let mut c = authorized_fixture(&a, scripted(script)).await;
    let left = Arc::new(());
    let right = Arc::new(());
    c.execute(open(0, 1, &left)).await.unwrap();
    snapshot(&mut events, 0, 1, Some(&[9]), true, false);
    c.execute(open(1, 1, &right)).await.unwrap();
    snapshot(&mut events, 1, 1, Some(&[7]), true, false);
    let wrong = Command::ClosePins {
        scope: S,
        pane: 0,
        request: 2,
        peer: PeerId(6),
        ticket: Arc::downgrade(&right),
    };
    assert_eq!(c.execute(wrong).await, Err(Failure::Stale));
    let close = Command::ClosePins {
        scope: S,
        pane: 0,
        request: 2,
        peer: PeerId(6),
        ticket: Arc::downgrade(&left),
    };
    c.execute(close).await.unwrap();
    snapshot(&mut events, 0, 2, None, false, false);
    c.recovery.missing_seq = true;
    c.pins_sync_barrier().await.unwrap();
    pending(&mut events, 1, 1);
    c.execute(open(1, 2, &right)).await.unwrap();
    pending(&mut events, 1, 2);
    assert!(events.try_recv().is_err());
    c.recovery.missing_seq = false;
    c.resume_pins().await.unwrap();
    snapshot(&mut events, 1, 2, Some(&[6]), true, false);
}

#[tokio::test]
async fn pinned_revoked_view_and_wrong_scope_do_not_dispatch() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let lease = Arc::new(());
    let cmd = open(0, 1, &lease);
    drop(lease);
    assert_eq!(c.execute(cmd).await, Err(Failure::Stale));
    let lease = Arc::new(());
    let mut cmd = open(1, 1, &lease);
    if let Command::ReadPins { scope, .. } = &mut cmd {
        scope.account = AccountId(3);
    }
    assert_eq!(c.execute(cmd).await, Err(Failure::Stale));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn pinned_unloaded_previews_are_admitted_atomically_and_never_leak_hidden_rows() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut visible = text(9);
    visible.message = "old pinned message".into();
    let mut protected = text(8);
    protected.message = "hidden fixture".into();
    protected.noforwards = true;
    let mut spoof = text(7);
    spoof.message = "second visible".into();
    let mut spoiler = text(6);
    spoiler.message = "secret spoiler".into();
    spoiler.entities = Some(vec![
        t::MessageEntitySpoiler {
            offset: 0,
            length: 6,
        }
        .into(),
    ]);
    let mut ttl = text(5);
    ttl.ttl_period = Some(60);
    let mut controls = text(4);
    controls.message = "a\u{061c}b".into();
    let raw = shot::batch(vec![visible, protected, spoof, spoiler, ttl, controls]);
    let script = scripted(vec![
        (USER, Ok(documents::full(false))),
        (SEARCH, Ok(raw)),
        (USER, Ok(documents::full(false))),
    ]);
    let mut c = authorized_fixture(&a, script).await;
    let lease = Arc::new(());
    c.execute(open(0, 1, &lease)).await.unwrap();
    let event = loop {
        let e = events.try_recv().unwrap();
        if !matches!(&e, Event::Sharing(_)) {
            break e;
        }
    };
    let Event::Pins {
        ids: Some(ids),
        rows,
        complete,
        ..
    } = event
    else {
        panic!("expected admitted pin snapshot")
    };
    assert_eq!(
        ids,
        [MessageId(9), MessageId(7), MessageId(6), MessageId(4)]
    );
    assert!(!complete);
    assert_eq!(
        rows.iter()
            .map(|r| (r.id, r.text.as_str()))
            .collect::<Vec<_>>(),
        [
            (MessageId(9), "old pinned message"),
            (MessageId(7), "second visible"),
            (MessageId(6), ""),
            (MessageId(4), "ab")
        ]
    );
    c.deleted(None, vec![123]).await.unwrap();
    assert!(matches!(events.try_recv().unwrap(), Event::Deleted { .. }));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn pinned_malformed_page_is_scoped_failure_and_account_stays_authorized() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut script = vec![
        (USER, Ok(documents::full(false))),
        (SEARCH, Ok(page(&[9, 9]))),
    ];
    script.extend(read(&[7]));
    let mut c = authorized_fixture(&a, scripted(script)).await;
    let lease = Arc::new(());
    c.execute(open(0, 1, &lease)).await.unwrap();
    snapshot(&mut events, 0, 1, None, false, true);
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::PinsFailed {
            error: Failure::Unconfirmed,
            ..
        }
    ));
    assert_eq!(c.auth, Auth::Authorized);
    c.execute(open(0, 2, &lease)).await.unwrap();
    snapshot(&mut events, 0, 2, Some(&[7]), true, false);
}

#[tokio::test]
async fn anonymous_duplicate_never_keeps_earlier_visible_pin() {
    for late in [false, true] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let empty: e::Message = t::MessageEmpty {
            id: 9,
            peer_id: None,
        }
        .into();
        let slice = |messages: Vec<e::Message>| -> Vec<u8> {
            e::messages::Messages::Slice(t::messages::MessagesSlice {
                inexact: false,
                count: 2,
                next_rate: None,
                offset_id_offset: None,
                search_flood: None,
                messages,
                topics: vec![],
                chats: vec![],
                users: vec![],
            })
            .to_bytes()
        };
        let mut script = vec![(USER, Ok(documents::full(false)))];
        if late {
            script.push((SEARCH, Ok(slice(vec![text(9).into()]))));
            script.push((USER, Ok(documents::full(false))));
            script.push((SEARCH, Ok(slice(vec![empty]))));
        } else {
            script.push((SEARCH, Ok(slice(vec![text(9).into(), empty]))));
        }
        let mut c = authorized_fixture(&a, scripted(script)).await;
        let lease = Arc::new(());
        c.execute(open(0, 1, &lease)).await.unwrap();
        snapshot(&mut events, 0, 1, None, false, true);
        assert!(matches!(
            events.try_recv().unwrap(),
            Event::PinsFailed {
                error: Failure::Unconfirmed,
                ..
            }
        ));
        assert_eq!(c.auth, Auth::Authorized);
    }
}

#[tokio::test]
async fn pin_intent_waits_for_ordered_gap_and_weak_close_cancels() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(read(&[9]))).await;
    c.recovery.missing_seq = true;
    let first = Arc::new(());
    c.execute(open(0, 1, &first)).await.unwrap();
    pending(&mut events, 0, 1);
    assert!(events.try_recv().is_err());
    c.execute(Command::ClosePins {
        scope: S,
        pane: 0,
        request: 2,
        peer: PeerId(6),
        ticket: Arc::downgrade(&first),
    })
    .await
    .unwrap();
    snapshot(&mut events, 0, 2, None, false, false);
    let expired = Arc::new(());
    c.execute(open(0, 3, &expired)).await.unwrap();
    pending(&mut events, 0, 3);
    drop(expired);
    c.recovery.missing_seq = false;
    c.resume_pins().await.unwrap();
    assert!(events.try_recv().is_err());
    let last = Arc::new(());
    c.execute(open(0, 4, &last)).await.unwrap();
    snapshot(&mut events, 0, 4, Some(&[9]), true, false);
}

#[tokio::test]
async fn pin_intent_deadline_expires_with_live_lease_and_without_rpc() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.recovery.missing_seq = true;
    let lease = Arc::new(());
    c.execute(open(0, 1, &lease)).await.unwrap();
    pending(&mut events, 0, 1);
    c.pins_pending[0]
        .as_mut()
        .unwrap()
        .set_deadline(std::time::Instant::now());
    c.recovery.missing_seq = false;
    c.resume_pins().await.unwrap();
    snapshot(&mut events, 0, 1, None, false, true);
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::PinsFailed {
            error: Failure::Busy,
            ..
        }
    ));
    assert!(c.pins_pending[0].is_none());
    assert!(c.pins[0].is_none());
    c.resume_pins().await.unwrap();
    assert!(events.try_recv().is_err());
}
