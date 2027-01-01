// SPDX-License-Identifier: GPL-3.0-or-later
//! Actual Grammers typed constructors with synthetic payload literals only.
//! No network, user account, audio backend or MTProto credentials.
#[allow(dead_code)]
#[path = "../src/call_control.rs"]
mod call_control;
#[allow(dead_code)]
#[path = "../src/call_control/signalling.rs"]
mod signalling;
#[path = "../src/call_control/signalling_update.rs"]
mod signalling_update;

use call_control::{Admission, Binding, Control, PeerProof, Scope};
use grammers_client::tl::{Deserializable, Serializable, enums as e, types as t};
use signalling::{Error, MAX_BYTES, MAX_FRAME, Observation, Route, Routes, Signalling};
use signalling_update::{Outcome, PeerIngress};

const A: Scope = Scope {
    slot: 1,
    generation: 1,
    owner: 10,
};
const B: Scope = Scope {
    slot: 2,
    generation: 1,
    owner: 20,
};

fn pending(scope: Scope, id: i64, peer: i64) -> (Control, Observation, Signalling, Routes) {
    let mut control = Control::new(scope, 100).unwrap();
    let proof = PeerProof {
        scope,
        peer,
        admission: Admission::OrdinaryDirect,
    };
    let ticket = control.outgoing(proof, 100).unwrap();
    control.claim_dispatch(proof, &ticket, 101).unwrap();
    let binding = Binding::from_participants(scope, id, scope.owner, peer).unwrap();
    control.waiting(scope, &ticket, binding, 102).unwrap();
    control.accepted(scope, binding, None, 103).unwrap();
    let lease = control.negotiation(scope, binding, 104).unwrap();
    let seen = Observation {
        scope,
        binding,
        now_ms: 105,
    };
    let (queue, routes) = Signalling::new(&mut control, seen, lease).unwrap();
    (control, seen, queue, routes)
}

fn start(
    scope: Scope,
    id: i64,
    peer: i64,
) -> (Control, Observation, Signalling, PeerIngress, Route) {
    let (control, seen, queue, routes) = pending(scope, id, peer);
    let (ingress, engine) = PeerIngress::new(seen.scope, seen.binding, routes).unwrap();
    (control, seen, queue, ingress, engine)
}

fn signal(id: i64, bytes: &[u8]) -> e::Update {
    t::UpdatePhoneCallSignalingData {
        phone_call_id: id,
        data: bytes.to_vec(),
    }
    .into()
}

fn empty(update: &e::Update) {
    assert!(matches!(update, e::Update::PhoneCallSignalingData(signal) if signal.data.is_empty()));
}

#[test]
fn actual_tl_roundtrip_routes_exact_bytes_once_to_the_engine() {
    let (mut control, seen, mut queue, ingress, engine) = start(A, 55, 30);
    let payload = b"synthetic telegram signal";
    let boxed = signal(55, payload).to_bytes();
    let mut decoded = e::Update::from_bytes(&boxed).unwrap();
    assert!(ingress.matches_update(&decoded));
    assert_eq!(
        ingress.receive(&mut control, &mut queue, seen, 1, &mut decoded),
        Ok(Outcome::Queued)
    );
    empty(&decoded);
    assert_eq!(
        queue.with_next(&mut control, seen, &engine, |serial, bytes| {
            assert_eq!((serial, bytes), (1, payload.as_slice()));
            Ok(())
        }),
        Ok(Some(1))
    );
    assert_eq!(
        queue.with_next(&mut control, seen, &engine, |_, _| panic!()),
        Ok(None)
    );
}

#[test]
fn non_call_and_wrong_id_are_filtered_without_advancing_the_local_sequence() {
    let (mut control, seen, mut queue, ingress, engine) = start(A, 55, 30);
    let mut unrelated = e::Update::PtsChanged;
    let before = unrelated.to_bytes();
    assert!(!ingress.matches_update(&unrelated));
    assert_eq!(
        ingress.receive(&mut control, &mut queue, seen, 99, &mut unrelated),
        Ok(Outcome::OtherUpdate)
    );
    assert_eq!(unrelated.to_bytes(), before);
    for id in [54, 56, 0] {
        let mut other = signal(id, b"other call");
        assert!(!ingress.matches_update(&other));
        assert_eq!(
            ingress.receive(&mut control, &mut queue, seen, 99, &mut other),
            Ok(Outcome::DifferentCall)
        );
        empty(&other);
    }
    assert_eq!(
        queue.with_next(&mut control, seen, &engine, |_, _| panic!()),
        Ok(None)
    );
    let mut current = signal(55, b"first");
    assert_eq!(
        ingress.receive(&mut control, &mut queue, seen, 1, &mut current),
        Ok(Outcome::Queued)
    );
    assert_eq!(
        queue.with_next(&mut control, seen, &engine, |serial, _| {
            assert_eq!(serial, 1);
            Ok(())
        }),
        Ok(Some(1))
    );
}

#[test]
fn the_same_numeric_id_in_another_account_or_peer_cannot_enter_the_queue() {
    let (mut control, seen, mut queue, ingress, engine) = start(A, 55, 30);
    let (_other_control, elsewhere, _other_queue, other, _other_engine) = start(B, 55, 30);
    let mut account_signal = signal(55, b"not ours");
    assert!(other.matches_update(&account_signal));
    assert_eq!(
        other.receive(&mut control, &mut queue, elsewhere, 1, &mut account_signal),
        Err(Error::Foreign)
    );
    empty(&account_signal);
    let wrong_binding = Observation {
        binding: Binding::from_participants(A, 55, A.owner, 31).unwrap(),
        ..seen
    };
    let mut other_peer = signal(55, b"wrong peer");
    assert_eq!(
        ingress.receive(&mut control, &mut queue, wrong_binding, 1, &mut other_peer),
        Err(Error::Foreign)
    );
    empty(&other_peer);
    assert_eq!(
        queue.with_next(&mut control, seen, &engine, |_, _| panic!()),
        Ok(None)
    );
    let mut correct = signal(55, b"ours");
    assert_eq!(
        ingress.receive(&mut control, &mut queue, seen, 1, &mut correct),
        Ok(Outcome::Queued)
    );
    assert_eq!(
        queue.with_next(&mut control, seen, &engine, |_, b| {
            assert_eq!(b, b"ours");
            Ok(())
        }),
        Ok(Some(1))
    );
}

#[test]
fn callbacks_with_repeated_local_serial_are_consumed_not_reemitted() {
    let (mut control, seen, mut queue, ingress, engine) = start(A, 55, 30);
    for (serial, expected) in [
        (1, Ok(Outcome::Queued)),
        (1, Err(Error::Repeated)),
        (2, Ok(Outcome::Queued)),
    ] {
        let mut msg = signal(55, b"same bytes");
        assert_eq!(
            ingress.receive(&mut control, &mut queue, seen, serial, &mut msg),
            expected
        );
        empty(&msg);
    }
    for i in [1, 2] {
        assert_eq!(
            queue.with_next(&mut control, seen, &engine, |serial, bytes| {
                assert_eq!(serial, i);
                assert_eq!(bytes, b"same bytes");
                Ok(())
            }),
            Ok(Some(i))
        );
    }
    assert_eq!(
        queue.with_next(&mut control, seen, &engine, |_, _| panic!()),
        Ok(None)
    );
}

#[test]
fn malformed_matching_payload_closes_and_erases_queued_messages() {
    for size in [0, MAX_FRAME + 1] {
        let (mut control, seen, mut queue, ingress, engine) = start(A, 55, 30);
        let mut first = signal(55, b"waiting");
        assert_eq!(
            ingress.receive(&mut control, &mut queue, seen, 1, &mut first),
            Ok(Outcome::Queued)
        );
        let mut invalid = signal(55, &vec![1; size]);
        assert_eq!(
            ingress.receive(&mut control, &mut queue, seen, 2, &mut invalid),
            Err(Error::InvalidFrameSize)
        );
        empty(&invalid);
        assert_eq!(
            queue.with_next(&mut control, seen, &engine, |_, _| panic!()),
            Err(Error::Closed)
        );
        let mut late = signal(55, b"late");
        assert_eq!(
            ingress.receive(&mut control, &mut queue, seen, 3, &mut late),
            Err(Error::Closed)
        );
        empty(&late);
    }
}

#[test]
fn old_generation_signal_is_rejected_after_the_authenticated_worker_reconnects() {
    let (mut control, mut seen, mut queue, ingress, engine) = start(A, 55, 30);
    let mut first = signal(55, b"pending");
    assert_eq!(
        ingress.receive(&mut control, &mut queue, seen, 1, &mut first),
        Ok(Outcome::Queued)
    );
    control
        .reconnect(Scope { generation: 2, ..A }, 106)
        .unwrap();
    seen.now_ms = 107;
    let mut late = signal(55, b"late");
    assert_eq!(
        ingress.receive(&mut control, &mut queue, seen, 2, &mut late),
        Err(Error::Stale)
    );
    empty(&late);
    assert_eq!(
        queue.with_next(&mut control, seen, &engine, |_, _| panic!()),
        Err(Error::Closed)
    );
}

#[test]
fn a_mismatched_ingress_constructor_cannot_make_a_different_call_route_its_own() {
    let (mut control, seen, mut queue, routes) = pending(A, 55, 30);
    // Deliberately attach the queue's real routes to the wrong locator.
    let wrong = Binding::from_participants(A, 56, A.owner, 30).unwrap();
    let (bad_ingress, engine) = PeerIngress::new(A, wrong, routes).unwrap();
    let mut spoof = signal(56, b"other binding");
    assert_eq!(
        bad_ingress.receive(&mut control, &mut queue, seen, 1, &mut spoof),
        Err(Error::Foreign)
    );
    empty(&spoof);
    let wrong_seen = Observation {
        binding: wrong,
        ..seen
    };
    let mut spoof = signal(56, b"other binding");
    assert_eq!(
        bad_ingress.receive(&mut control, &mut queue, wrong_seen, 1, &mut spoof),
        Err(Error::Foreign)
    );
    empty(&spoof);
    assert_eq!(
        queue.with_next(&mut control, seen, &engine, |_, _| panic!()),
        Ok(None)
    );
}

#[test]
fn the_matching_typed_ingress_can_never_exceed_the_queue_budget() {
    let (mut control, seen, mut queue, ingress, engine) = start(A, 55, 30);
    let data = vec![42; MAX_FRAME];
    for serial in 1..=(MAX_BYTES / MAX_FRAME) as u64 {
        let mut msg = signal(55, &data);
        assert_eq!(
            ingress.receive(&mut control, &mut queue, seen, serial, &mut msg),
            Ok(Outcome::Queued)
        );
        empty(&msg);
    }
    let mut overflow = signal(55, b"overflow");
    assert_eq!(
        ingress.receive(
            &mut control,
            &mut queue,
            seen,
            (MAX_BYTES / MAX_FRAME + 1) as u64,
            &mut overflow
        ),
        Err(Error::Budget)
    );
    empty(&overflow);
    assert_eq!(
        queue.with_next(&mut control, seen, &engine, |_, _| panic!()),
        Err(Error::Closed)
    );
}

#[test]
fn exchanged_mixed_or_cancelled_route_pairs_cannot_construct_ingress() {
    let (_c, seen, _q, routes) = pending(A, 55, 30);
    let exchanged = Routes {
        peer: routes.engine,
        engine: routes.peer,
    };
    assert!(matches!(
        PeerIngress::new(A, seen.binding, exchanged),
        Err(Error::Foreign)
    ));
    let (_c, seen, _q, one) = pending(A, 55, 30);
    let (_c2, _, _q2, two) = pending(A, 55, 30);
    let mixed = Routes {
        peer: one.peer,
        engine: two.engine,
    };
    assert!(matches!(
        PeerIngress::new(A, seen.binding, mixed),
        Err(Error::Foreign)
    ));
    let (_c, seen, mut closed, routes) = pending(A, 55, 30);
    closed.cancel();
    assert!(matches!(
        PeerIngress::new(A, seen.binding, routes),
        Err(Error::Closed)
    ));
}
