// SPDX-License-Identifier: GPL-3.0-or-later
//! CR-T3: one memory vault, encoded fixtures and no external transport.
use super::*;

fn participant(id: i64) -> PeerInfo {
    PeerInfo::from(user(id, false))
}

async fn known(session: &AccountSession, id: i64) -> bool {
    session
        .peer_ref(Id::user(id).unwrap())
        .await
        .unwrap()
        .is_some()
}

async fn saved(vault: &TestVault, account: AccountId) -> AccountSession {
    let bytes = vault.load(account, Record::Session).unwrap().unwrap();
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let len = value["peers"].as_object().unwrap().len();
    assert_eq!(len, 40_000);
    assert_eq!(value["version"], 1);
    assert!(value.get("retention").is_none());
    assert!(bytes.len() <= crate::session::MAX_RECORD);
    println!("v1 snapshot: {len} peers, {} bytes", bytes.len());
    let restored = AccountSession::open(vault, account, 1).unwrap();
    assert_eq!(restored.owner().unwrap(), Some(5));
    assert!(known(&restored, 5).await);
    restored
}

#[tokio::test]
async fn channel_recovery_survives_participant_churn_before_and_after_first_flush() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.wire
        .session
        .cache_peer(PeerInfo::Channel {
            id: 42,
            auth: Some(grammers_session::types::PeerAuth::from_hash(17)),
            kind: None,
        })
        .await
        .unwrap();
    c.boxes.try_set_channel_state(42, 500);
    // At this point only MessageBoxes has the cursor, not the snapshot.
    assert!(
        c.wire
            .session
            .updates_state()
            .await
            .unwrap()
            .channels
            .is_empty()
    );
    c.wire
        .session
        .cache_peers((1_000_000..1_040_000).map(participant).collect())
        .await
        .unwrap();
    c.dirty = true;
    c.flush().await.unwrap();
    drop(c);
    let session = Arc::new(saved(&vault, a.id).await);
    let checkpoint = session.updates_state().await.unwrap();
    assert_eq!(checkpoint.channels.len(), 1);
    assert_eq!(checkpoint.channels[0].pts, 500);
    session
        .cache_peers((2_000_000..2_040_000).map(participant).collect())
        .await
        .unwrap();
    let asked = Rc::new(std::cell::Cell::new(0));
    let trace = asked.clone();
    let wire = Wire::fixture(
        session,
        Box::new(
            move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                f::updates::GetDifference::CONSTRUCTOR_ID => {
                    Ok(e::updates::Difference::Empty(t::updates::DifferenceEmpty {
                        date: 6,
                        seq: 3,
                    })
                    .to_bytes())
                }
                f::updates::GetChannelDifference::CONSTRUCTOR_ID => {
                    let request =
                        f::updates::GetChannelDifference::from_boxed_bytes(&bytes).unwrap();
                    let e::InputChannel::Channel(channel) = request.channel else {
                        panic!()
                    };
                    assert_eq!(
                        (channel.channel_id, channel.access_hash, request.pts),
                        (42, 17, 500)
                    );
                    trace.set(trace.get() + 1);
                    Ok(
                        e::updates::ChannelDifference::Empty(t::updates::ChannelDifferenceEmpty {
                            r#final: true,
                            pts: 501,
                            timeout: None,
                        })
                        .to_bytes(),
                    )
                }
                _ => panic!("unexpected RPC"),
            },
        ),
    );
    let mut c = Connected::new(&a, wire, Outbox::open(vault.clone(), a.id).unwrap());
    c.auth = Auth::Authorized;
    c.boxes = MessageBoxes::load(checkpoint);
    // Drive both RPCs directly, without the 250 ms worker pacing.
    c.recover().await.unwrap();
    c.recover().await.unwrap();
    assert_eq!(asked.get(), 1);
    assert!(events.try_recv().is_err());
    c.flush().await.unwrap();
    let session = saved(&vault, a.id).await;
    assert_eq!(session.updates_state().await.unwrap().channels[0].pts, 501);
    assert!(
        session
            .peer_ref(channel_id(42).unwrap())
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn full_cache_keeps_processing_and_checkpointing_after_100k_distinct_participants() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.wire
        .session
        .cache_peers(
            (0..39_998)
                .map(|i| participant(1_000_000_000 + i))
                .collect(),
        )
        .await
        .unwrap();
    c.dirty = true;
    c.flush().await.unwrap();

    // Original r3 packet: an existing private chat and one unseen user.
    // Keep pushing real batches through MessageBoxes after the first eviction.
    for batch in 0..=50 {
        let users = if batch == 0 {
            vec![user(6, false), user(777, false)]
        } else {
            let from = 2_000_000_000 + i64::from(batch - 1) * 2000;
            (from..from + 2000).map(|i| user(i, false)).collect()
        };
        let packet = UpdatesLike::Updates(e::Updates::Updates(t::Updates {
            updates: vec![
                t::UpdateNewMessage {
                    message: text(50 + batch).into(),
                    pts: 11 + batch,
                    pts_count: 1,
                }
                .into(),
            ],
            users,
            chats: vec![],
            date: 77 + batch,
            seq: 0,
        }));
        c.process(Input::Update(Box::new(packet))).await.unwrap();
        assert!(matches!(events.try_recv(),Ok(Event::Message(m)) if m.id==MessageId(50+batch)));
        if batch == 0 {
            assert!(known(&c.wire.session, 777).await);
        }
    }
    assert_eq!(c.auth, Auth::Authorized);
    c.flush().await.unwrap();
    let restored = saved(&vault, a.id).await;
    assert_eq!(restored.updates_state().await.unwrap().pts, 61);
    assert!(!known(&restored, 777).await);
    assert!(known(&restored, 2_000_099_999).await);
    assert_eq!(
        restored.cache_peer(PeerInfo::from(user(7, true))).await,
        Err(VaultError::Corrupt)
    );
    assert_eq!(
        restored.cache_peer(PeerInfo::Chat { id: i64::MIN }).await,
        Err(VaultError::Corrupt)
    );
    assert_eq!(
        restored
            .cache_peer(PeerInfo::Channel {
                id: i64::MAX,
                auth: None,
                kind: None
            })
            .await,
        Err(VaultError::Corrupt)
    );
    restored.cache_peer(participant(5)).await.unwrap();
    assert_eq!(restored.owner().unwrap(), Some(5));
}

#[tokio::test]
async fn only_returned_dialogs_and_open_histories_survive_incidental_peers() {
    let mut page = paging::slice(1..=2);
    let e::Dialog::Dialog(second) = &mut page.dialogs[1] else {
        panic!()
    };
    second.folder_id = Some(1);
    page.users.push(user(123_456, false));
    let history = e::messages::Messages::Messages(t::messages::Messages {
        messages: vec![],
        topics: vec![],
        users: vec![],
        chats: vec![],
    });
    let vault = Arc::new(TestVault::default());
    let (a, _events) = account(vault.clone());
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            (
                f::messages::GetDialogs::CONSTRUCTOR_ID,
                Ok(e::messages::Dialogs::Slice(page).to_bytes()),
            ),
            (
                f::messages::GetHistory::CONSTRUCTOR_ID,
                Ok(history.to_bytes()),
            ),
        ]),
    )
    .await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    c.command(Command::History {
        request: 1,
        peer: PeerId(6),
        before: None,
    })
    .await
    .unwrap();
    c.wire
        .session
        .cache_peers((0..50_000).map(|i| participant(2_000_000 + i)).collect())
        .await
        .unwrap();
    c.wire.session.checkpoint(vault.as_ref()).unwrap();
    let restored = saved(&vault, a.id).await;
    for id in [6, 100_001] {
        assert!(known(&restored, id).await);
    }
    for id in [100_002, 123_456] {
        assert!(!known(&restored, id).await);
    }
}

#[tokio::test]
async fn overflow_dialogs_remain_resolvable_and_pending_survives_reopen_until_abort() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(
            f::messages::SendMessage::CONSTRUCTOR_ID,
            Err(RpcFailure::Other(Failure::Timeout)),
        )]),
    )
    .await;
    // Simulate 100k independently projected rows in bounded page sizes.
    for n in 0..100 {
        let from = 100_000 + n * 1000;
        let ids = from..from + 1000;
        c.wire
            .session
            .cache_dialogs(ids.clone().map(participant).collect(), ids.map(PeerId))
            .unwrap();
    }
    c.wire.session.checkpoint(vault.as_ref()).unwrap();
    let pending = 199_999;
    c.wire.session.protect_open(PeerId(199_998)).unwrap();
    let send = || Command::Send {
        request: 1,
        peer: PeerId(pending),
        text: "synthetic".into(),
        reply_to: None,
        options: Default::default(),
        draft: None,
    };
    vault.reject.store(true, Ordering::Relaxed);
    assert_eq!(
        c.command(send()).await,
        Err(Failure::Vault(VaultError::Unavailable))
    );
    assert!(c.outbox.pending().is_empty() && events.try_recv().is_err());
    vault.reject.store(false, Ordering::Relaxed);
    assert_eq!(c.command(send()).await, Err(Failure::Timeout));
    let Event::Pending { random_id, .. } = events.try_recv().unwrap() else {
        panic!()
    };
    c.wire
        .session
        .cache_peer(participant(222_222))
        .await
        .unwrap();
    assert!(!known(&c.wire.session, 222_222).await);
    for id in 100_000..200_000 {
        assert!(known(&c.wire.session, id).await);
    }
    // A timeout can drop the connection immediately, without a final flush.
    let restored = saved(&vault, a.id).await;
    assert!(known(&restored, pending).await);
    assert!(known(&restored, 199_998).await);
    drop(c);

    let mut c = a
        .connect(|session, _, _| {
            Wire::fixture(
                session,
                scripted(vec![(
                    f::users::GetUsers::CONSTRUCTOR_ID,
                    Ok(vec![user(5, true)].to_bytes()),
                )]),
            )
        })
        .await
        .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Auth(Auth::Authorized))
    ));
    assert!(matches!(events.try_recv(),Ok(Event::Pending{peer,..}) if peer==PeerId(pending)));
    c.wire
        .session
        .cache_peers((300_000..345_000).map(participant).collect())
        .await
        .unwrap();
    assert!(known(&c.wire.session, pending).await);
    c.command(Command::Abort(random_id)).await.unwrap();
    c.wire
        .session
        .cache_peers((400_000..445_000).map(participant).collect())
        .await
        .unwrap();
    assert!(!known(&c.wire.session, pending).await);
    assert_eq!(c.auth, Auth::Authorized);
}

/// The stored session is still good, so the connection goes on.
#[tokio::test]
async fn impossible_people_in_a_history_are_only_a_fault_of_its_answer() {
    let page = |users, chats| {
        let mut row = text(9);
        row.peer_id = t::PeerUser { user_id: 6 }.into();
        let page = t::messages::Messages {
            messages: vec![row.into()],
            topics: vec![],
            chats,
            users,
        };
        let page = e::messages::Messages::Messages(page).to_bytes();
        (f::messages::GetHistory::CONSTRUCTOR_ID, Ok(page))
    };
    let own = || vec![user(5, true), user(6, false)];
    let mut twice = own();
    twice.push(user(7, true));
    let bad = t::ChatForbidden {
        id: i64::MIN,
        title: String::new(),
    };
    let script = vec![
        page(twice, vec![]),
        page(own(), vec![bad.into()]),
        page(own(), vec![]),
    ];
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(script)).await;
    let refused = Err(Failure::Unsupported);
    for result in [refused, refused, Ok(())] {
        let history = Command::History {
            request: 1,
            peer: PeerId(6),
            before: None,
        };
        assert_eq!(c.command(history).await, result);
    }
    assert_eq!(c.wire.session.owner().unwrap(), Some(5));
}

#[tokio::test]
async fn invalid_or_empty_pages_cannot_reserve_peers_or_replace_the_owner() {
    let mut invalid = paging::slice(1..=1);
    let e::Dialog::Dialog(d) = &mut invalid.dialogs[0] else {
        panic!()
    };
    d.unread_count = -1;
    let mut empty = paging::slice(1..=1);
    empty.dialogs.clear();
    let mut foreign = paging::slice(2..=2);
    foreign.users.push(user(7, true));
    let bad_id = t::ChatForbidden {
        id: i64::MIN,
        title: String::new(),
    };
    let mut bad = paging::slice(3..=3);
    bad.chats.push(bad_id.into());
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(
            [invalid, foreign, bad, empty]
                .into_iter()
                .map(|page| {
                    (
                        f::messages::GetDialogs::CONSTRUCTOR_ID,
                        Ok(e::messages::Dialogs::Slice(page).to_bytes()),
                    )
                })
                .collect(),
        ),
    )
    .await;
    for failure in [
        Failure::Protocol,
        Failure::Vault(VaultError::Corrupt),
        Failure::Vault(VaultError::Corrupt),
    ] {
        assert_eq!(
            c.command(Command::Dialogs { archived: false }).await,
            Err(failure)
        );
    }
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    c.wire
        .session
        .cache_peers((500_000..545_000).map(participant).collect())
        .await
        .unwrap();
    assert!(!known(&c.wire.session, 100_001).await);
    assert_eq!(c.wire.session.owner().unwrap(), Some(5));
}

#[tokio::test]
async fn immediate_timeout_preserves_new_and_refreshed_destinations_without_a_timer_flush() {
    for prior in [None, Some(None), Some(Some(17))] {
        let vault = Arc::new(TestVault::default());
        let (a, mut events) = account(vault.clone());
        let mut c = authorized_fixture(
            &a,
            scripted(vec![(
                f::messages::SendMessage::CONSTRUCTOR_ID,
                Err(RpcFailure::Other(Failure::Timeout)),
            )]),
        )
        .await;
        let peer = PeerId(721);
        if let Some(auth) = prior {
            let e::User::User(mut initial) = user(peer.0, false) else {
                panic!()
            };
            initial.access_hash = auth;
            c.wire
                .session
                .cache_dialogs(
                    vec![PeerInfo::from(e::User::User(initial))],
                    [peer].into_iter(),
                )
                .unwrap();
            c.wire.session.checkpoint(vault.as_ref()).unwrap();
        }
        let packet = UpdatesLike::Updates(e::Updates::Updates(t::Updates {
            users: vec![user(peer.0, false)],
            updates: vec![],
            chats: vec![],
            date: 99,
            seq: 0,
        }));
        c.process(Input::Update(Box::new(packet))).await.unwrap();
        assert!(known(&c.wire.session, peer.0).await);
        assert_eq!(
            c.command(Command::Send {
                request: 1,
                peer,
                text: "synthetic".into(),
                reply_to: None,
                options: Default::default(),
                draft: None,
            })
            .await,
            Err(Failure::Timeout)
        );
        assert!(matches!(events.try_recv(),Ok(Event::Pending{peer:p,..}) if p==peer));
        drop(c);
        let reopened = AccountSession::open(vault.as_ref(), a.id, 1).unwrap();
        assert!(known(&reopened, peer.0).await, "prior={prior:?}");
        assert_eq!(
            reopened.peer(Id::user(peer.0).unwrap()).await.unwrap(),
            Some(participant(peer.0))
        );
        assert_eq!(Outbox::open(vault, a.id).unwrap().pending()[0].peer, peer);
    }
}

#[tokio::test]
async fn recipient_preflight_only_writes_uncommitted_reference_changes() {
    let vault = Arc::new(TestVault::default());
    let (a, _events) = account(vault.clone());
    let c = authorized_fixture(&a, scripted(vec![])).await;
    let session = &c.wire.session;
    session.cache_peer(participant(8)).await.unwrap();
    session.cache_peer(participant(6)).await.unwrap();
    vault.reject.store(true, Ordering::Relaxed);
    // Initial publish covered 6. Neither an identical record nor unrelated
    // churn requires rewriting the whole snapshot for this recipient.
    session
        .prepare_recipient(PeerId(6), vault.as_ref())
        .unwrap();
    assert_eq!(
        session.prepare_recipient(PeerId(8), vault.as_ref()),
        Err(VaultError::Unavailable)
    );
    vault.reject.store(false, Ordering::Relaxed);
    session
        .prepare_recipient(PeerId(8), vault.as_ref())
        .unwrap();
    let reopened = AccountSession::open(vault.as_ref(), a.id, 1).unwrap();
    assert!(known(&reopened, 8).await);
    session.cache_peer(participant(9)).await.unwrap();
    session.checkpoint(vault.as_ref()).unwrap();
    session.cache_peer(participant(10)).await.unwrap();
    vault.reject.store(true, Ordering::Relaxed);
    for id in [6, 8, 9] {
        session
            .prepare_recipient(PeerId(id), vault.as_ref())
            .unwrap();
    }
}
