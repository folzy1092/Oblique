//! All fixtures are encoded locally. Gap recovery and the explicitly
//! authorized decline path use only scripted RPCs; no actual call or network.
use super::*;

fn protocol() -> e::PhoneCallProtocol {
    t::PhoneCallProtocol {
        udp_p2p: false,
        udp_reflector: false,
        min_layer: 0,
        max_layer: 0,
        library_versions: vec![],
    }
    .into()
}

fn request(id: i64) -> t::PhoneCallRequested {
    t::PhoneCallRequested {
        video: false,
        id,
        access_hash: 0,
        date: SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .try_into()
            .unwrap(),
        admin_id: 6,
        participant_id: 5,
        g_a_hash: vec![],
        protocol: protocol(),
    }
}

fn discard(id: i64) -> t::PhoneCallDiscarded {
    t::PhoneCallDiscarded {
        id,
        need_rating: true,
        need_debug: true,
        video: false,
        reason: None,
        duration: None,
    }
}

fn update(call: impl Into<e::PhoneCall>) -> e::Update {
    t::UpdatePhoneCall {
        phone_call: call.into(),
    }
    .into()
}

fn incoming(updates: Vec<e::Update>) -> Input {
    let raw = e::Updates::Updates(t::Updates {
        updates,
        users: vec![],
        chats: vec![],
        date: state().date,
        seq: 0,
    });
    Input::Update(Box::new(UpdatesLike::from_bytes(&raw.to_bytes()).unwrap()))
}

#[tokio::test]
async fn incoming_request_projects_once_without_rpc_or_persisted_call_data() {
    let vault = Arc::new(TestVault::default());
    let (account, mut events) = account(vault.clone());
    let mut c = authorized_fixture(&account, scripted(vec![])).await;
    let snapshot = vault.records.lock().unwrap().clone();
    let id = 70;
    let mut req = request(id);
    req.date -= 10;
    req.video = true;
    c.process(incoming(vec![update(req)])).await.unwrap();
    let Event::IncomingCall(Some(hint)) = events.try_recv().unwrap() else {
        panic!()
    };
    assert!(hint.video && !hint.remaining().is_zero());
    assert!(hint.remaining() <= Duration::from_secs(20));
    c.process(incoming(vec![
        update(request(id)),
        update(discard(id + 1)),
        t::UpdatePhoneCallSignalingData {
            phone_call_id: id,
            data: vec![],
        }
        .into(),
    ]))
    .await
    .unwrap();
    assert!(events.try_recv().is_err());
    c.flush().await.unwrap();
    assert!(*vault.records.lock().unwrap() == snapshot);
    c.process(incoming(vec![update(discard(id))]))
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::IncomingCall(None))));
    c.process(incoming(vec![update(discard(id)), update(request(id))]))
        .await
        .unwrap();
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn only_fresh_requests_for_this_owner_in_an_authorized_connection_are_visible() {
    let (account, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&account, scripted(vec![])).await;
    c.process(incoming(vec![
        update(request(0)),
        update(t::PhoneCallRequested {
            participant_id: 9,
            ..request(1)
        }),
        update(t::PhoneCallRequested {
            admin_id: 5,
            ..request(2)
        }),
        update(t::PhoneCallRequested {
            admin_id: i64::MAX,
            ..request(3)
        }),
        update(t::PhoneCallRequested {
            date: -1,
            ..request(4)
        }),
        update(t::PhoneCallRequested {
            date: i32::MAX,
            ..request(5)
        }),
        update(t::PhoneCallRequested {
            date: request(6).date - 30,
            ..request(6)
        }),
        update(t::PhoneCallWaiting {
            id: 7,
            video: false,
            admin_id: 5,
            participant_id: 6,
            date: request(7).date,
            access_hash: 0,
            protocol: protocol(),
            receive_date: None,
        }),
    ]))
    .await
    .unwrap();
    assert!(events.try_recv().is_err());
    let valid = || incoming(vec![update(request(8))]);
    c.process(valid()).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::IncomingCall(Some(h))) if !h.video));
    c.transition(Auth::Login).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Login))));
    c.process(valid()).await.unwrap();
    assert!(events.try_recv().is_err());
    c.transition(Auth::Authorized).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Auth(Auth::Authorized))
    ));
    c.process(valid()).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::IncomingCall(Some(_)))
    ));
}

#[tokio::test]
async fn accepted_established_and_empty_updates_only_clear_the_matching_notice() {
    let (account, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&account, scripted(vec![])).await;
    let accepted = |id, participant_id| t::PhoneCallAccepted {
        video: false,
        id,
        access_hash: 0,
        date: request(id).date,
        admin_id: 6,
        participant_id,
        g_b: vec![],
        protocol: protocol(),
    };
    for end in [
        e::PhoneCall::Accepted(accepted(1, 5)),
        e::PhoneCall::Call(t::PhoneCall {
            id: 2,
            p2p_allowed: false,
            video: false,
            conference_supported: false,
            access_hash: 0,
            date: request(2).date,
            admin_id: 6,
            participant_id: 5,
            g_a_or_b: vec![],
            key_fingerprint: 0,
            protocol: protocol(),
            connections: vec![],
            start_date: 0,
            custom_parameters: None,
        }),
        e::PhoneCall::Empty(t::PhoneCallEmpty { id: 3 }),
    ] {
        let id = end.id();
        c.process(incoming(vec![update(request(id))]))
            .await
            .unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::IncomingCall(Some(_)))
        ));
        c.process(incoming(vec![update(accepted(id, 9)), update(discard(40))]))
            .await
            .unwrap();
        assert!(events.try_recv().is_err());
        c.process(incoming(vec![update(end)])).await.unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::IncomingCall(None))));
        c.process(incoming(vec![update(request(id))]))
            .await
            .unwrap();
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn replayed_and_completed_requests_do_not_flash_or_swallow_other_updates() {
    let (account, mut events) = account(Arc::new(TestVault::default()));
    let diff = e::updates::Difference::Difference(t::updates::Difference {
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: vec![
            update(request(1)),
            update(discard(1)),
            update(discard(2)),
            update(request(2)),
            update(request(3)),
        ],
        chats: vec![],
        users: vec![],
        state: state().into(),
    });
    let script = scripted(vec![(
        f::updates::GetDifference::CONSTRUCTOR_ID,
        Ok(diff.to_bytes()),
    )]);
    let mut c = authorized_fixture(&account, script).await;
    c.process(incoming(vec![update(request(3))])).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::IncomingCall(Some(_)))
    ));
    c.process(incoming(vec![update(discard(3))])).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::IncomingCall(None))));
    c.process(Input::Update(Box::new(UpdatesLike::Updates(
        e::Updates::TooLong,
    ))))
    .await
    .unwrap();
    c.process(Input::Deadline).await.unwrap();
    assert!(c.boxes.get_difference().is_none());
    assert!(events.try_recv().is_err());
    c.process(incoming(vec![
        update(request(4)),
        t::UpdateDeleteMessages {
            messages: vec![21],
            pts: 11,
            pts_count: 1,
        }
        .into(),
        update(discard(4)),
    ]))
    .await
    .unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Event::Deleted { peer: None, ids }) if ids == [MessageId(21)])
    );
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn saturation_suppresses_replays_but_cannot_block_a_terminal_update() {
    let (account, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&account, scripted(vec![])).await;
    c.process(incoming(vec![update(request(1))])).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::IncomingCall(Some(_)))
    ));
    c.process(incoming((2..=200).map(|id| update(discard(id))).collect()))
        .await
        .unwrap();
    c.process(incoming(vec![update(discard(1))])).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::IncomingCall(None))));
    c.process(incoming(vec![update(request(1)), update(request(201))]))
        .await
        .unwrap();
    assert!(events.try_recv().is_err());
}

// New production-registered decline fixtures. Every write is intercepted by
// the account's real scripted Wire; no call or network leaves this process.
fn voice(id: i64) -> t::PhoneCallRequested {
    t::PhoneCallRequested {
        access_hash: 1901,
        g_a_hash: vec![7; 32],
        protocol: t::PhoneCallProtocol {
            udp_p2p: false,
            udp_reflector: true,
            min_layer: 65,
            max_layer: 92,
            library_versions: vec!["13.0.0".into()],
        }
        .into(),
        ..request(id)
    }
}
fn live_incoming(req: t::PhoneCallRequested, users: Vec<e::User>) -> Input {
    let date = request(999).date;
    Input::Update(Box::new(UpdatesLike::Updates(e::Updates::Updates(
        t::Updates {
            updates: vec![update(req)],
            users,
            chats: vec![],
            date,
            seq: 0,
        },
    ))))
}
fn finished_call(id: i64, reason: e::PhoneCallDiscardReason) -> Vec<u8> {
    let row = t::PhoneCallDiscarded {
        reason: Some(reason),
        ..discard(id)
    };
    e::Updates::Updates(t::Updates {
        updates: vec![update(row)],
        users: vec![],
        chats: vec![],
        date: request(999).date,
        seq: 0,
    })
    .to_bytes()
}
fn action_hint(events: &mut mpsc::Receiver<Event>) -> crate::IncomingCall {
    loop {
        if let Event::IncomingCall(Some(hint)) = events.try_recv().expect("incoming call event") {
            return hint;
        }
    }
}
fn result(
    events: &mut mpsc::Receiver<Event>,
    request: u64,
) -> Result<crate::DeclineOutcome, Failure> {
    loop {
        match events.try_recv().expect("decline result event") {
            Event::CallDeclined { request: r, result } if r == request => return result,
            _ => (),
        }
    }
}
fn assert_rights(bytes: &[u8]) {
    let read = f::users::GetFullUser::from_boxed_bytes(bytes).unwrap();
    let e::InputUser::User(peer) = read.id else {
        panic!("expected direct caller")
    };
    assert_eq!(peer.user_id, 6);
}
fn rights_request(bytes: &[u8]) -> bool {
    u32::from_le_bytes(bytes[..4].try_into().unwrap()) == f::users::GetFullUser::CONSTRUCTOR_ID
}
fn assert_decline(bytes: &[u8], id: i64) {
    let call = f::phone::DiscardCall::from_boxed_bytes(bytes).unwrap();
    let e::InputPhoneCall::Call(peer) = call.peer;
    assert_eq!((peer.id, peer.access_hash), (id, 1901));
    assert!(!call.video);
    assert_eq!(call.duration, 0);
    assert_eq!(call.connection_id, 0);
    assert!(matches!(call.reason, e::PhoneCallDiscardReason::Busy));
}

#[tokio::test]
async fn ordinary_visible_decline_dispatches_exactly_once_and_requires_terminal() {
    let (mut owner, mut events) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let id = 77711;
    let writes = std::rc::Rc::new(std::cell::Cell::new(0));
    let counted = writes.clone();
    let script: Script = Box::new(move |bytes| {
        if rights_request(&bytes) {
            assert_rights(&bytes);
            return Ok(documents::full(false));
        }
        assert_decline(&bytes, id);
        counted.set(counted.get() + 1);
        Ok(finished_call(id, e::PhoneCallDiscardReason::Busy))
    });
    let mut c = active_read_fixture(&owner, script).await;
    c.process(live_incoming(voice(id), vec![user(6, false)]))
        .await
        .unwrap();
    let hint = action_hint(&mut events);
    assert_eq!(hint.caller(), Some("Local fixture"));
    assert!(!owner.sharing.knows(PeerId(6)));
    assert!(!owner.sharing.search_allowed(PeerId(6)));
    let (consent, intent) = hint.prepare_decline().expect("ordinary verified voice");
    let (_later, duplicate) = hint.prepare_decline().unwrap();
    c.command(Command::DeclineIncoming { request: 1, intent })
        .await
        .unwrap();
    assert_eq!(result(&mut events, 1), Ok(crate::DeclineOutcome::Confirmed));
    drop(consent);
    c.command(Command::DeclineIncoming {
        request: 2,
        intent: duplicate,
    })
    .await
    .unwrap();
    assert_eq!(result(&mut events, 2), Err(Failure::Stale));
    assert_eq!(writes.get(), 1);
    assert!(c.outbox.pending().is_empty());
}

#[tokio::test]
async fn unverified_or_video_caller_never_gets_a_decline_capability() {
    for case in 0..5 {
        let (mut owner, mut events) = account(Arc::new(TestVault::default()));
        owner.generation = Some(3);
        let mut c = active_read_fixture(&owner, scripted(vec![])).await;
        let mut req = voice(77800 + case);
        let mut users = vec![user(6, false)];
        match case {
            0 => users.clear(),
            1 => req.video = true,
            2 => {
                if let e::User::User(ref mut u) = users[0] {
                    u.bot = true
                }
            }
            3 => users.push(user(6, false)),
            4 => req.access_hash = 0,
            _ => unreachable!(),
        }
        c.process(live_incoming(req, users)).await.unwrap();
        let hint = action_hint(&mut events);
        assert!(hint.prepare_decline().is_none());
        assert!(hint.caller().is_none());
    }
}

#[tokio::test]
async fn revoked_consent_terminal_or_owner_change_prevent_mutation() {
    for case in 0..3 {
        let (mut owner, mut events) = account(Arc::new(TestVault::default()));
        owner.generation = Some(3);
        let mut c = active_read_fixture(&owner, scripted(vec![])).await;
        let id = 77810 + case;
        c.process(live_incoming(voice(id), vec![user(6, false)]))
            .await
            .unwrap();
        let hint = action_hint(&mut events);
        let (consent, intent) = hint.prepare_decline().unwrap();
        let mut consent = Some(consent);
        match case {
            0 => drop(consent.take()),
            1 => c
                .process(incoming(vec![update(discard(id))]))
                .await
                .unwrap(),
            2 => c.wire.session.replace_owner(77),
            _ => unreachable!(),
        }
        c.command(Command::DeclineIncoming { request: 1, intent })
            .await
            .unwrap();
        assert_eq!(result(&mut events, 1), Err(Failure::Stale));
        if case == 2 {
            assert!(matches!(events.try_recv(), Ok(Event::IncomingCall(None))));
        }
    }
}

#[tokio::test]
async fn pending_raw_recovery_before_decline_blocks_the_actual_rpc() {
    let (mut owner, mut events) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let (raw, updates) = mpsc::channel(2);
    let mut c = authorized_fixture(&owner, scripted(vec![])).await;
    c.wire = Wire::fixture_with(c.wire.session.clone(), scripted(vec![]), updates);
    c.process(live_incoming(voice(77820), vec![user(6, false)]))
        .await
        .unwrap();
    let hint = action_hint(&mut events);
    let (_consent, intent) = hint.prepare_decline().unwrap();
    raw.try_send(UpdatesLike::Updates(e::Updates::TooLong))
        .unwrap();
    c.command(Command::DeclineIncoming { request: 1, intent })
        .await
        .unwrap();
    assert_eq!(result(&mut events, 1), Err(Failure::Stale));
    assert_eq!(c.wire.waiting(), 1);
}

#[tokio::test]
async fn timeout_unrelated_or_nonmatching_reply_never_reopens_a_decline() {
    for case in 0..3 {
        let (mut owner, mut events) = account(Arc::new(TestVault::default()));
        owner.generation = Some(3);
        let id = 77830 + case;
        let once = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = once.clone();
        let script: Script = Box::new(move |bytes| {
            if rights_request(&bytes) {
                assert_rights(&bytes);
                return Ok(documents::full(false));
            }
            assert_decline(&bytes, id);
            counted.set(counted.get() + 1);
            match case {
                0 => Err(RpcFailure::Other(Failure::Timeout)),
                1 => Ok(finished_call(id + 1, e::PhoneCallDiscardReason::Busy)),
                _ => Ok(finished_call(id, e::PhoneCallDiscardReason::Hangup)),
            }
        });
        let mut c = active_read_fixture(&owner, script).await;
        c.process(live_incoming(voice(id), vec![user(6, false)]))
            .await
            .unwrap();
        let hint = action_hint(&mut events);
        let (_consent, intent) = hint.prepare_decline().unwrap();
        let (_later, duplicate) = hint.prepare_decline().unwrap();
        c.command(Command::DeclineIncoming { request: 1, intent })
            .await
            .unwrap();
        assert_eq!(
            result(&mut events, 1),
            Ok(crate::DeclineOutcome::Unconfirmed)
        );
        c.command(Command::DeclineIncoming {
            request: 2,
            intent: duplicate,
        })
        .await
        .unwrap();
        assert_eq!(result(&mut events, 2), Err(Failure::Stale));
        assert_eq!(once.get(), 1);
        assert!(c.outbox.pending().is_empty());
    }
}

#[tokio::test]
async fn fresh_blocked_protected_or_wrong_caller_rights_never_dispatch_mutation() {
    for case in 0..7 {
        let (mut owner, mut events) = account(Arc::new(TestVault::default()));
        owner.generation = Some(3);
        let mut reply = e::users::UserFull::from_bytes(&documents::full(false)).unwrap();
        let e::users::UserFull::Full(full) = &mut reply;
        let e::UserFull::Full(info) = &mut full.full_user;
        match case {
            0 => info.blocked = true,
            1 => info.noforwards_peer_enabled = true,
            2 => info.ttl_period = Some(60),
            3 => info.send_paid_messages_stars = Some(1),
            4 => info.id = 7,
            5 => full.users.push(t::UserEmpty { id: 6 }.into()),
            6 => {
                if let e::User::User(user) = &mut full.users[0] {
                    user.restricted = true;
                    user.restriction_reason = Some(vec![]);
                }
            }
            _ => unreachable!(),
        }
        let mut c = active_read_fixture(
            &owner,
            scripted(vec![(
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(reply.to_bytes()),
            )]),
        )
        .await;
        c.process(live_incoming(voice(77840 + case), vec![user(6, false)]))
            .await
            .unwrap();
        let hint = action_hint(&mut events);
        let (_consent, intent) = hint.prepare_decline().unwrap();
        c.command(Command::DeclineIncoming { request: 1, intent })
            .await
            .unwrap();
        assert_eq!(
            result(&mut events, 1),
            Err(if matches!(case, 4 | 5) {
                Failure::Unconfirmed
            } else {
                Failure::Denied
            })
        );
        assert!(c.calls.hint().unwrap().prepare_decline().is_none());
    }
}

#[tokio::test]
async fn late_restricted_caller_revokes_old_offer_before_any_read_or_mutation() {
    let (mut owner, mut events) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let mut c = active_read_fixture(&owner, scripted(vec![])).await;
    c.process(live_incoming(voice(77850), vec![user(6, false)]))
        .await
        .unwrap();
    let hint = action_hint(&mut events);
    let (_consent, intent) = hint.prepare_decline().unwrap();
    let e::User::User(mut restricted) = user(6, false) else {
        panic!()
    };
    restricted.restricted = true;
    restricted.restriction_reason = Some(vec![]);
    c.process(Input::Update(Box::new(UpdatesLike::Updates(
        e::Updates::Updates(t::Updates {
            updates: vec![],
            users: vec![restricted.into()],
            chats: vec![],
            date: request(1).date,
            seq: 0,
        }),
    ))))
    .await
    .unwrap();
    let revised = action_hint(&mut events);
    assert!(revised.caller().is_none());
    assert!(revised.prepare_decline().is_none());
    c.command(Command::DeclineIncoming { request: 1, intent })
        .await
        .unwrap();
    assert_eq!(result(&mut events, 1), Err(Failure::Stale));
}

#[tokio::test]
async fn decline_receipt_rechecks_transport_and_consent_after_event_backpressure() {
    for case in 0..2 {
        use std::{cell::Cell, rc::Rc};
        let (mut owner, _) = account(Arc::new(TestVault::default()));
        owner.generation = Some(3);
        let (tx, mut events) = mpsc::channel(2);
        owner.events = tx;
        let (raw, updates) = mpsc::channel(2);
        let finished = Rc::new(Cell::new(false));
        let observed = finished.clone();
        let id = 77870 + case;
        let script: Script = Box::new(move |bytes| {
            if rights_request(&bytes) {
                assert_rights(&bytes);
                return Ok(documents::full(false));
            }
            assert_decline(&bytes, id);
            assert!(!observed.replace(true));
            Ok(finished_call(id, e::PhoneCallDiscardReason::Busy))
        });
        let mut c = authorized_fixture(&owner, scripted(vec![])).await;
        c.wire = Wire::fixture_with(c.wire.session.clone(), script, updates);
        c.process(live_incoming(voice(id), vec![user(6, false)]))
            .await
            .unwrap();
        let hint = action_hint(&mut events);
        let (consent, intent) = hint.prepare_decline().unwrap();
        owner
            .events
            .try_send(Event::Auth(Auth::Authorized))
            .unwrap();
        owner
            .events
            .try_send(Event::Auth(Auth::Authorized))
            .unwrap();
        let release = async {
            while !finished.get() {
                tokio::task::yield_now().await;
            }
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
            // In one case only consent is revoked; in the other raw recovery
            // arrives while the two-slot publication reservation is blocked.
            let consent = if case == 0 {
                drop(consent);
                None
            } else {
                raw.try_send(UpdatesLike::Updates(e::Updates::TooLong))
                    .unwrap();
                Some(consent)
            };
            assert!(matches!(events.recv().await, Some(Event::Auth(_))));
            assert!(matches!(events.recv().await, Some(Event::Auth(_))));
            consent
        };
        let (sent, _consent) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(
                c.command(Command::DeclineIncoming { request: 1, intent }),
                release
            )
        })
        .await
        .unwrap();
        sent.unwrap();
        assert_eq!(
            result(&mut events, 1),
            Ok(crate::DeclineOutcome::Unconfirmed)
        );
        assert_eq!(c.wire.waiting(), usize::from(case == 1));
    }
}

#[tokio::test]
async fn older_decline_intent_cannot_remove_a_replacement_call_offer() {
    let (mut owner, mut events) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let mut c = active_read_fixture(&owner, scripted(vec![])).await;
    c.process(live_incoming(voice(77890), vec![user(6, false)]))
        .await
        .unwrap();
    let first = action_hint(&mut events);
    let (_old_consent, old) = first.prepare_decline().unwrap();
    c.process(incoming(vec![update(discard(77890))]))
        .await
        .unwrap();
    c.process(live_incoming(voice(77891), vec![user(6, false)]))
        .await
        .unwrap();
    let replacement = action_hint(&mut events);
    assert!(replacement.prepare_decline().is_some());
    c.command(Command::DeclineIncoming {
        request: 1,
        intent: old,
    })
    .await
    .unwrap();
    assert_eq!(result(&mut events, 1), Err(Failure::Stale));
    let still = action_hint(&mut events);
    assert!(still.same_action(&replacement));
    assert!(still.prepare_decline().is_some());
}

#[tokio::test]
async fn fresh_rights_response_cannot_cross_new_pending_transport_recovery() {
    let (mut owner, mut events) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let (raw, updates) = mpsc::channel(2);
    let script: Script = Box::new(move |bytes| {
        assert_rights(&bytes);
        raw.try_send(UpdatesLike::Updates(e::Updates::TooLong))
            .unwrap();
        Ok(documents::full(false))
    });
    let mut c = authorized_fixture(&owner, scripted(vec![])).await;
    c.wire = Wire::fixture_with(c.wire.session.clone(), script, updates);
    c.process(live_incoming(voice(77895), vec![user(6, false)]))
        .await
        .unwrap();
    let hint = action_hint(&mut events);
    let (_consent, intent) = hint.prepare_decline().unwrap();
    c.command(Command::DeclineIncoming { request: 1, intent })
        .await
        .unwrap();
    assert_eq!(result(&mut events, 1), Err(Failure::Stale));
    assert_eq!(c.wire.waiting(), 1);
    assert!(c.calls.hint().unwrap().prepare_decline().is_none());
}

#[tokio::test]
async fn sync_delay_retires_offered_action_even_after_recovery() {
    let (mut owner, mut events) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let mut c = active_read_fixture(&owner, scripted(vec![])).await;
    c.process(live_incoming(voice(77896), vec![user(6, false)]))
        .await
        .unwrap();
    let hint = action_hint(&mut events);
    let (_consent, intent) = hint.prepare_decline().unwrap();
    c.report_delay(true).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::SyncDelayed(true))));
    c.report_delay(false).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::SyncDelayed(false))));
    assert!(c.calls.hint().unwrap().prepare_decline().is_none());
    c.command(Command::DeclineIncoming { request: 1, intent })
        .await
        .unwrap();
    assert_eq!(result(&mut events, 1), Err(Failure::Stale));
}

#[tokio::test]
async fn stale_decline_command_has_scoped_result_and_fatal_reads_or_writes_end_actor() {
    for case in 0..3 {
        let (mut owner, mut events) = account(Arc::new(TestVault::default()));
        owner.generation = Some(3);
        let id = 77897 + case;
        let script: Script = Box::new(move |bytes| {
            if rights_request(&bytes) {
                assert_rights(&bytes);
                assert_ne!(case, 0);
                return if case == 1 {
                    Err(RpcFailure::Other(Failure::Revoked))
                } else {
                    Ok(documents::full(false))
                };
            }
            assert_eq!(case, 2);
            assert_decline(&bytes, id);
            Err(RpcFailure::Other(Failure::Revoked))
        });
        let mut c = active_read_fixture(&owner, script).await;
        c.process(live_incoming(voice(id), vec![user(6, false)]))
            .await
            .unwrap();
        let hint = action_hint(&mut events);
        let (_consent, intent) = hint.prepare_decline().unwrap();
        let (_later, duplicate) = hint.prepare_decline().unwrap();
        let command = Command::DeclineIncoming { request: 1, intent };
        if case == 0 {
            c.process(Input::Stale(command.failure_scope()))
                .await
                .unwrap();
            assert_eq!(result(&mut events, 1), Err(Failure::Stale));
        } else {
            assert_eq!(c.command(command).await, Err(Failure::Revoked));
            if case == 2 {
                assert_eq!(
                    result(&mut events, 1),
                    Ok(crate::DeclineOutcome::Unconfirmed)
                );
                c.command(Command::DeclineIncoming {
                    request: 2,
                    intent: duplicate,
                })
                .await
                .unwrap();
                assert_eq!(result(&mut events, 2), Err(Failure::Stale));
            }
        }
    }
}

#[tokio::test]
async fn new_raw_packet_while_actual_owner_mutex_held_cannot_confirm_receipt() {
    let (mut owner, mut events) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let (raw, updates) = mpsc::channel(2);
    let id = 77899;
    let script: Script = Box::new(move |bytes| {
        if rights_request(&bytes) {
            assert_rights(&bytes);
            return Ok(documents::full(false));
        }
        assert_decline(&bytes, id);
        Ok(finished_call(id, e::PhoneCallDiscardReason::Busy))
    });
    let mut c = authorized_fixture(&owner, scripted(vec![])).await;
    c.wire = Wire::fixture_with(c.wire.session.clone(), script, updates);
    c.process(live_incoming(voice(id), vec![user(6, false)]))
        .await
        .unwrap();
    let hint = action_hint(&mut events);
    let (_consent, intent) = hint.prepare_decline().unwrap();
    assert_eq!(
        c.decline_incoming(&intent).await.unwrap(),
        (crate::DeclineOutcome::Confirmed, None)
    );
    assert_eq!(c.wire.waiting(), 0);
    AccountSession::after_owner_lock_once(move || {
        raw.try_send(UpdatesLike::Updates(e::Updates::TooLong))
            .unwrap();
    });
    // Old order tested transport before the owner lock and would incorrectly
    // return true; the actual final publication gate must see the packet.
    assert_eq!(c.decline_publication(&intent), (false, None));
    assert_eq!(c.wire.waiting(), 1);
}

#[tokio::test]
async fn new_raw_packet_at_batch_hint_owner_mutex_withholds_actionable_notice() {
    let (mut owner, _) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let (tx, mut events) = mpsc::channel(1);
    owner.events = tx;
    let (raw, updates) = mpsc::channel(2);
    let mut c = authorized_fixture(&owner, scripted(vec![])).await;
    c.wire = Wire::fixture_with(c.wire.session.clone(), scripted(vec![]), updates);
    owner
        .events
        .try_send(Event::Auth(Auth::Authorized))
        .unwrap();
    let release = async {
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        AccountSession::after_owner_lock_once(move || {
            raw.try_send(UpdatesLike::Updates(e::Updates::TooLong))
                .unwrap();
        });
        assert!(matches!(events.recv().await, Some(Event::Auth(_))));
    };
    let (processed, ()) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(
            c.process(live_incoming(voice(77900), vec![user(6, false)])),
            release
        )
    })
    .await
    .unwrap();
    processed.unwrap();
    let hint = action_hint(&mut events);
    assert!(hint.caller().is_none());
    assert!(hint.prepare_decline().is_none());
    assert_eq!(c.wire.waiting(), 1);
}
