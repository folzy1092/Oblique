// SPDX-License-Identifier: GPL-3.0-or-later
//! Isolated negotiation queue; no media backend, real account or transport.
#[allow(dead_code)]
#[path = "../src/call_control.rs"]
mod call_control;
#[path = "../src/call_control/signalling.rs"]
mod signalling;

use call_control::{Admission, Binding, Control, Operation, PeerProof, Scope};
use signalling::{Error, MAX_BYTES, MAX_FRAME, MAX_FRAMES, Observation, Routes, Signalling};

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
const PEER: i64 = 30;

fn start(scope: Scope, id: i64) -> (Control, Observation, Signalling, Routes) {
    let mut control = Control::new(scope, 100).unwrap();
    let proof = PeerProof {
        scope,
        peer: PEER,
        admission: Admission::OrdinaryDirect,
    };
    let ticket = control.outgoing(proof, 100).unwrap();
    control.claim_dispatch(proof, &ticket, 101).unwrap();
    let binding = Binding::from_participants(scope, id, scope.owner, PEER).unwrap();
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

#[test]
fn each_destination_drains_only_the_opposite_source_in_order() {
    let (mut control, seen, mut queue, routes) = start(A, 55);
    for serial in 1..=3 {
        queue
            .enqueue(&mut control, seen, &routes.peer, serial, &[serial as u8; 3])
            .unwrap();
        queue
            .enqueue(
                &mut control,
                seen,
                &routes.engine,
                serial,
                &[serial as u8 + 10; 2],
            )
            .unwrap();
    }
    for serial in 1..=3 {
        assert_eq!(
            queue.with_next(&mut control, seen, &routes.engine, |stamp, bytes| {
                assert_eq!(stamp, serial);
                assert_eq!(bytes, &[serial as u8; 3]);
                Ok(())
            }),
            Ok(Some(serial))
        );
        assert_eq!(
            queue.with_next(&mut control, seen, &routes.peer, |stamp, bytes| {
                assert_eq!(stamp, serial);
                assert_eq!(bytes, &[serial as u8 + 10; 2]);
                Ok(())
            }),
            Ok(Some(serial))
        );
    }
    for route in [&routes.peer, &routes.engine] {
        assert_eq!(
            queue.with_next(&mut control, seen, route, |_, _| panic!()),
            Ok(None)
        );
    }
}

#[test]
fn a_replayed_serial_is_not_a_second_frame_even_when_it_has_already_drained() {
    let (mut control, seen, mut queue, routes) = start(A, 55);
    let cloned = routes.peer.clone();
    queue
        .enqueue(&mut control, seen, &routes.peer, 1, b"x")
        .unwrap();
    assert_eq!(
        queue.enqueue(&mut control, seen, &cloned, 1, b"wrong"),
        Err(Error::Repeated)
    );
    assert_eq!(
        queue.with_next(&mut control, seen, &routes.engine, |i, b| {
            assert_eq!((i, b), (1, b"x".as_slice()));
            Ok(())
        }),
        Ok(Some(1))
    );
    assert_eq!(
        queue.enqueue(&mut control, seen, &cloned, 1, b"x"),
        Err(Error::Repeated)
    );
    // Same payload with a new callback serial is legitimate, not deduplicated.
    queue
        .enqueue(&mut control, seen, &routes.peer, 2, b"x")
        .unwrap();
    assert_eq!(
        queue.with_next(&mut control, seen, &routes.engine, |i, b| {
            assert_eq!((i, b), (2, b"x".as_slice()));
            Ok(())
        }),
        Ok(Some(2))
    );
    assert_eq!(
        queue.with_next(&mut control, seen, &routes.engine, |_, _| panic!()),
        Ok(None)
    );
}

#[test]
fn foreign_routes_same_scope_replacements_and_wrong_observations_do_not_enter() {
    let (mut control, seen, mut queue, routes) = start(A, 55);
    let (_other, _, _, foreign) = start(B, 56);
    let (_new_instance, _, _new_queue, replacement) = start(A, 55);
    for route in [&foreign.peer, &replacement.peer] {
        assert_eq!(
            queue.enqueue(&mut control, seen, route, 1, b"x"),
            Err(Error::Foreign)
        );
        assert_eq!(
            queue.with_next(&mut control, seen, route, |_, _| panic!()),
            Err(Error::Foreign)
        );
    }
    for observation in [
        Observation { scope: B, ..seen },
        Observation {
            binding: Binding::from_participants(A, 56, A.owner, PEER).unwrap(),
            ..seen
        },
    ] {
        assert_eq!(
            queue.enqueue(&mut control, observation, &routes.peer, 1, b"x"),
            Err(Error::Foreign)
        );
        assert_eq!(
            queue.with_next(&mut control, observation, &routes.peer, |_, _| panic!()),
            Err(Error::Foreign)
        );
    }
    queue
        .enqueue(&mut control, seen, &routes.peer, 1, b"ours")
        .unwrap();
    assert_eq!(
        queue.with_next(&mut control, seen, &routes.peer, |_, _| panic!()),
        Ok(None)
    );
    assert_eq!(
        queue.with_next(&mut control, seen, &routes.engine, |_, b| {
            assert_eq!(b, b"ours");
            Ok(())
        }),
        Ok(Some(1))
    );
}

fn closed(queue: &mut Signalling, control: &mut Control, seen: Observation, routes: &Routes) {
    for route in [&routes.peer, &routes.engine] {
        assert_eq!(
            queue.enqueue(control, seen, route, 1, b"x"),
            Err(Error::Closed)
        );
        assert_eq!(
            queue.with_next(control, seen, route, |_, _| panic!()),
            Err(Error::Closed)
        );
    }
}

#[test]
fn cancellation_and_order_gaps_end_both_directions() {
    for cancelled in [false, true] {
        let (mut control, seen, mut queue, routes) = start(A, 55);
        queue
            .enqueue(&mut control, seen, &routes.peer, 1, b"x")
            .unwrap();
        queue
            .enqueue(&mut control, seen, &routes.engine, 1, b"y")
            .unwrap();
        if cancelled {
            queue.cancel();
            queue.cancel();
        } else {
            assert_eq!(
                queue.enqueue(&mut control, seen, &routes.peer, 3, b"gap"),
                Err(Error::Gap)
            );
        }
        closed(&mut queue, &mut control, seen, &routes);
    }
}

#[test]
fn total_payload_and_count_budgets_are_shared_and_reject_without_relay() {
    for (count, size) in [(MAX_BYTES / MAX_FRAME, MAX_FRAME), (MAX_FRAMES, 1)] {
        let (mut control, seen, mut queue, routes) = start(A, 55);
        let bytes = vec![1; size];
        for i in 0..count {
            let route = if i % 2 == 0 {
                &routes.peer
            } else {
                &routes.engine
            };
            queue
                .enqueue(&mut control, seen, route, (i / 2 + 1) as u64, &bytes)
                .unwrap();
        }
        // Reaching the limit is allowed, but the next byte/entry is not.
        assert_eq!(
            queue.enqueue(
                &mut control,
                seen,
                &routes.peer,
                (count / 2 + 1) as u64,
                &[1]
            ),
            Err(Error::Budget)
        );
        closed(&mut queue, &mut control, seen, &routes);
    }
    for size in [0, MAX_FRAME + 1] {
        let (mut control, seen, mut queue, routes) = start(A, 55);
        assert_eq!(
            queue.enqueue(&mut control, seen, &routes.peer, 1, &vec![1; size]),
            Err(Error::InvalidFrameSize)
        );
        closed(&mut queue, &mut control, seen, &routes);
    }
}

#[test]
fn draining_bounded_frames_releases_budget_but_dispatch_failure_never_requeues() {
    let (mut control, seen, mut queue, routes) = start(A, 55);
    let bytes = vec![1; MAX_FRAME];
    for serial in 1..=(MAX_BYTES / MAX_FRAME) as u64 {
        queue
            .enqueue(&mut control, seen, &routes.peer, serial, &bytes)
            .unwrap();
    }
    assert_eq!(
        queue.with_next(&mut control, seen, &routes.engine, |_, b| {
            assert_eq!(b, bytes);
            Ok(())
        }),
        Ok(Some(1))
    );
    queue
        .enqueue(
            &mut control,
            seen,
            &routes.peer,
            (MAX_BYTES / MAX_FRAME + 1) as u64,
            &bytes,
        )
        .unwrap();
    assert_eq!(
        queue.with_next(&mut control, seen, &routes.engine, |i, _| {
            assert_eq!(i, 2);
            Err(())
        }),
        Err(Error::DispatchFailed)
    );
    closed(&mut queue, &mut control, seen, &routes);
}

#[test]
fn expired_ended_cancelled_and_reconnected_control_are_checked_before_delivery() {
    for reason in 0..4 {
        let (mut control, mut seen, mut queue, routes) = start(A, 55);
        queue
            .enqueue(&mut control, seen, &routes.peer, 1, b"never")
            .unwrap();
        match reason {
            0 => seen.now_ms = 31_000,
            1 => {
                let shown = control.view(A, 106).unwrap().unwrap();
                let _ = control
                    .act(
                        PeerProof {
                            scope: A,
                            peer: PEER,
                            admission: Admission::OrdinaryDirect,
                        },
                        &shown,
                        Operation::Hangup,
                        107,
                    )
                    .unwrap();
                seen.now_ms = 108;
            }
            2 => {
                control.terminal(A, 55, 106).unwrap();
                seen.now_ms = 107;
            }
            _ => {
                control
                    .reconnect(Scope { generation: 2, ..A }, 106)
                    .unwrap();
                seen.now_ms = 107;
            }
        }
        assert_eq!(
            queue.with_next(&mut control, seen, &routes.engine, |_, _| panic!()),
            Err(Error::Stale)
        );
        closed(&mut queue, &mut control, seen, &routes);
    }
}

#[test]
fn a_new_generation_observation_also_drops_old_pending_frames() {
    let (mut control, mut seen, mut queue, routes) = start(A, 55);
    queue
        .enqueue(&mut control, seen, &routes.peer, 1, b"x")
        .unwrap();
    let newer = Scope { generation: 2, ..A };
    control.reconnect(newer, 106).unwrap();
    seen.scope = newer;
    seen.binding = Binding::from_participants(newer, 55, newer.owner, PEER).unwrap();
    seen.now_ms = 107;
    assert_eq!(
        queue.with_next(&mut control, seen, &routes.engine, |_, _| panic!()),
        Err(Error::Stale)
    );
    closed(&mut queue, &mut control, seen, &routes);
}

#[test]
fn unwinding_dispatch_closes_remaining_frames() {
    let (mut control, seen, mut queue, routes) = start(A, 55);
    queue
        .enqueue(&mut control, seen, &routes.peer, 1, b"x")
        .unwrap();
    queue
        .enqueue(&mut control, seen, &routes.engine, 1, b"y")
        .unwrap();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = queue.with_next(&mut control, seen, &routes.engine, |_, _| {
            panic!("synthetic dispatch failure")
        });
    }));
    assert!(failed.is_err());
    closed(&mut queue, &mut control, seen, &routes);
}

#[test]
fn revoked_lease_rejects_even_new_ingress_and_foreign_control_cannot_restart_it() {
    let (mut control, seen, mut queue, routes) = start(A, 55);
    let (_unused, _, _, foreign_routes) = start(A, 55);
    let (mut foreign_control, _, _, _) = start(A, 55);
    assert_eq!(
        queue.enqueue(&mut control, seen, &foreign_routes.peer, 1, b"x"),
        Err(Error::Foreign)
    );
    assert_eq!(
        queue.enqueue(&mut foreign_control, seen, &routes.peer, 1, b"x"),
        Err(Error::Stale)
    );
    closed(&mut queue, &mut control, seen, &routes);

    let (mut control, mut seen, mut queue, routes) = start(A, 55);
    let shown = control.view(A, 106).unwrap().unwrap();
    control.cancel_local(A, &shown, 107).unwrap();
    seen.now_ms = 108;
    assert_eq!(
        queue.enqueue(&mut control, seen, &routes.peer, 1, b"x"),
        Err(Error::Stale)
    );
    closed(&mut queue, &mut control, seen, &routes);
}
