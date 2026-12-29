//! All fixtures are encoded locally. Only the explicit gap test permits an
//! RPC, and its only response is a scripted updates.getDifference result.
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
