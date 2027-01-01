// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic call control only: no network or access to a real microphone.
#[path = "../src/call_control.rs"]
mod call_control;
#[cfg(feature = "lab")]
#[path = "../src/call_control/wire.rs"]
mod call_wire;
use call_control::*;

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
const ID: i64 = 55;

fn c() -> Control {
    Control::new(A, 100).unwrap()
}
fn proof(scope: Scope, peer: i64) -> PeerProof {
    PeerProof {
        scope,
        peer,
        admission: Admission::OrdinaryDirect,
    }
}
fn incoming(scope: Scope, id: i64) -> Binding {
    Binding::from_participants(scope, id, PEER, scope.owner).unwrap()
}
fn outgoing(scope: Scope, id: i64) -> Binding {
    Binding::from_participants(scope, id, scope.owner, PEER).unwrap()
}
fn state(c: &mut Control, time: u64) -> View {
    c.view(A, time).unwrap().unwrap()
}

#[test]
fn explicit_incoming_accept_owns_one_negotiation_and_hangup_revokes_it() {
    let mut c = c();
    let b = incoming(A, ID);
    assert_eq!(b.direction(), Direction::Incoming);
    c.incoming(proof(A, PEER), b, 0, 100).unwrap();
    let shown = state(&mut c, 101);
    assert!(shown.same_instance(&shown.clone()));
    assert_eq!(shown.phase(), Phase::Incoming);
    assert_eq!(shown.peer, PEER);
    assert_eq!(shown.direction, Direction::Incoming);
    assert_eq!(shown.expires_ms, 30_100);
    assert!(matches!(c.negotiation(A, b, 101), Err(Error::Stale)));
    let t = c
        .act(proof(A, PEER), &shown, Operation::Accept, 102)
        .unwrap();
    assert_eq!(t.operation(), Operation::Accept);
    assert_eq!(t.binding().unwrap().id(), ID);
    assert!(matches!(
        c.act(proof(A, PEER), &shown, Operation::Accept, 102),
        Err(Error::Stale)
    ));
    assert!(matches!(c.accepted(A, b, None, 103), Err(Error::Stale)));
    c.claim_dispatch(proof(A, PEER), &t, 103).unwrap();
    c.accepted(A, b, Some(&t), 104).unwrap();
    let lease = c.negotiation(A, b, 105).unwrap();
    assert_eq!(lease.binding().id(), ID);
    assert_eq!(lease.direction(), Direction::Incoming);
    assert!(matches!(c.negotiation(A, b, 105), Err(Error::Stale)));
    assert!(c.live_negotiation(A, &lease, 106).is_ok());
    let shown = state(&mut c, 106);
    let end = c
        .act(proof(A, PEER), &shown, Operation::Hangup, 107)
        .unwrap();
    assert_eq!(end.operation(), Operation::Hangup);
    assert_eq!(c.live_negotiation(A, &lease, 108), Err(Error::Stale));
    c.claim_dispatch(proof(A, PEER), &end, 108).unwrap();
    c.live_ticket(A, &end, 108).unwrap();
    c.terminal(A, ID, 109).unwrap();
    assert!(c.view(A, 109).unwrap().is_none());
    assert_eq!(c.live_ticket(A, &end, 109), Err(Error::Stale));
}

#[test]
fn outgoing_request_accept_update_and_terminal_are_exact_bound() {
    let mut c = c();
    let t = c.outgoing(proof(A, PEER), 100).unwrap();
    assert_eq!(t.operation(), Operation::Request);
    assert!(t.binding().is_none());
    assert!(matches!(c.outgoing(proof(A, PEER), 100), Err(Error::Busy)));
    let b = outgoing(A, ID);
    assert_eq!(c.accepted(A, b, None, 101), Err(Error::Stale));
    c.claim_dispatch(proof(A, PEER), &t, 101).unwrap();
    c.waiting(A, &t, b, 102).unwrap();
    assert_eq!(c.live_ticket(A, &t, 102), Err(Error::Stale));
    assert_eq!(state(&mut c, 102).phase(), Phase::Ringing);
    assert_eq!(
        c.accepted(A, outgoing(A, ID + 1), None, 103),
        Err(Error::Stale)
    );
    c.accepted(A, b, None, 104).unwrap();
    let l = c.negotiation(A, b, 105).unwrap();
    assert_eq!(l.direction(), Direction::Outgoing);
    assert_eq!(c.terminal(A, ID + 1, 106), Err(Error::Stale));
    assert!(c.live_negotiation(A, &l, 106).is_ok());
    c.terminal(A, ID, 107).unwrap();
    assert!(c.view(A, 107).unwrap().is_none());
}

#[test]
fn no_cross_account_or_unknown_admission_or_self_calls() {
    let mut c = c();
    for peer in [0, -1, A.owner] {
        assert!(matches!(
            c.outgoing(proof(A, peer), 100),
            Err(Error::Denied)
        ));
    }
    for admission in [Admission::Unknown, Admission::Denied] {
        assert!(matches!(
            c.outgoing(
                PeerProof {
                    admission,
                    ..proof(A, PEER)
                },
                100
            ),
            Err(Error::Denied)
        ));
    }
    assert!(matches!(c.outgoing(proof(B, PEER), 100), Err(Error::Stale)));
    assert_eq!(
        c.incoming(proof(A, PEER), incoming(B, ID), 0, 100),
        Err(Error::Denied)
    );
    assert!(matches!(
        Binding::from_participants(A, ID, 1, 2),
        Err(Error::Denied)
    ));
    assert!(matches!(
        Binding::from_participants(A, ID, A.owner, A.owner),
        Err(Error::Denied)
    ));
    assert!(matches!(
        Binding::from_participants(A, 0, PEER, A.owner),
        Err(Error::Denied)
    ));
    assert!(matches!(
        Control::new(Scope { generation: 0, ..A }, 100),
        Err(Error::Denied)
    ));
}

#[test]
fn decline_only_once_and_unrelated_terminal_never_clears() {
    let mut c = c();
    c.incoming(proof(A, PEER), incoming(A, ID), 0, 100).unwrap();
    let shown = state(&mut c, 100);
    let t = c
        .act(proof(A, PEER), &shown, Operation::Decline, 101)
        .unwrap();
    assert_eq!(t.operation(), Operation::Decline);
    c.claim_dispatch(proof(A, PEER), &t, 101).unwrap();
    assert_eq!(c.terminal(B, ID, 102), Err(Error::Stale));
    assert_eq!(c.terminal(A, ID + 1, 102), Err(Error::Stale));
    assert!(c.live_ticket(A, &t, 102).is_ok());
    c.terminal(A, ID, 103).unwrap();
    assert_eq!(
        c.incoming(proof(A, PEER), incoming(A, ID), 0, 103),
        Err(Error::Stale)
    );
}

#[test]
fn replay_terminal_before_waiting_never_rebinds() {
    let mut c = c();
    let t = c.outgoing(proof(A, PEER), 100).unwrap();
    c.claim_dispatch(proof(A, PEER), &t, 100).unwrap();
    assert_eq!(c.terminal(A, ID, 101), Err(Error::Stale));
    assert_eq!(c.waiting(A, &t, outgoing(A, ID), 102), Err(Error::Stale));
    assert_eq!(state(&mut c, 102).phase(), Phase::Uncertain);
    assert!(matches!(c.outgoing(proof(A, PEER), 103), Err(Error::Busy)));
}

#[test]
fn late_result_after_cancel_or_timeout_cannot_revive_call() {
    for cancel in [false, true] {
        let mut c = c();
        let t = c.outgoing(proof(A, PEER), 100).unwrap();
        c.claim_dispatch(proof(A, PEER), &t, 100).unwrap();
        let time = if cancel {
            let shown = state(&mut c, 101);
            c.cancel_local(A, &shown, 101).unwrap();
            102
        } else {
            15_100
        };
        assert_eq!(c.waiting(A, &t, outgoing(A, ID), time), Err(Error::Stale));
        assert_eq!(state(&mut c, time).phase(), Phase::Uncertain);
        assert!(matches!(c.outgoing(proof(A, PEER), time), Err(Error::Busy)));
    }
}

#[test]
fn incoming_age_and_clock_are_bounded_without_rpc() {
    let mut c = c();
    assert_eq!(
        c.incoming(proof(A, PEER), incoming(A, ID), 30_000, 100),
        Err(Error::Expired)
    );
    c.incoming(proof(A, PEER), incoming(A, ID), 29_999, 100)
        .unwrap();
    let shown = state(&mut c, 100);
    assert_eq!(shown.expires_ms, 101);
    assert!(matches!(c.view(A, 99), Err(Error::Clock)));
    assert!(c.view(A, 101).unwrap().is_none());
    assert!(matches!(
        c.act(proof(A, PEER), &shown, Operation::Accept, 101),
        Err(Error::Stale)
    ));
}

#[test]
fn generation_change_revokes_negotiation_but_keeps_uncertain_server_call() {
    let mut c = c();
    let t = c.outgoing(proof(A, PEER), 100).unwrap();
    let b = outgoing(A, ID);
    c.claim_dispatch(proof(A, PEER), &t, 100).unwrap();
    c.waiting(A, &t, b, 101).unwrap();
    c.accepted(A, b, None, 102).unwrap();
    let lease = c.negotiation(A, b, 103).unwrap();
    assert_eq!(c.reconnect(B, 104), Err(Error::Denied));
    let next = Scope { generation: 2, ..A };
    c.reconnect(next, 104).unwrap();
    assert_eq!(c.live_negotiation(A, &lease, 105), Err(Error::Stale));
    assert_eq!(c.live_negotiation(next, &lease, 105), Err(Error::Stale));
    assert_eq!(
        c.view(next, 105).unwrap().unwrap().phase(),
        Phase::Uncertain
    );
    assert!(matches!(
        c.outgoing(proof(next, PEER), 106),
        Err(Error::Busy)
    ));
    c.terminal(next, ID, 107).unwrap();
    assert!(c.view(next, 107).unwrap().is_none());
}

#[test]
fn explicit_transport_uncertainty_no_retry_and_known_terminal_settles() {
    let mut c = c();
    c.incoming(proof(A, PEER), incoming(A, ID), 0, 100).unwrap();
    let shown = state(&mut c, 100);
    let t = c
        .act(proof(A, PEER), &shown, Operation::Accept, 101)
        .unwrap();
    c.claim_dispatch(proof(A, PEER), &t, 101).unwrap();
    c.uncertain(A, &t, 102).unwrap();
    let shown = state(&mut c, 102);
    assert_eq!(shown.phase(), Phase::Uncertain);
    assert!(matches!(
        c.act(proof(A, PEER), &shown, Operation::Accept, 103),
        Err(Error::Uncertain)
    ));
    assert_eq!(
        c.accepted(A, incoming(A, ID), Some(&t), 103),
        Err(Error::Stale)
    );
    c.terminal(A, ID, 104).unwrap();
    assert!(c.view(A, 104).unwrap().is_none());
}

#[test]
fn malformed_waiting_binding_fails_closed() {
    for b in [
        outgoing(B, ID),
        incoming(A, ID),
        Binding::from_participants(A, ID, A.owner, PEER + 1).unwrap(),
    ] {
        let mut c = c();
        let t = c.outgoing(proof(A, PEER), 100).unwrap();
        c.claim_dispatch(proof(A, PEER), &t, 100).unwrap();
        assert_eq!(c.waiting(A, &t, b, 101), Err(Error::Changed));
        assert_eq!(state(&mut c, 101).phase(), Phase::Uncertain);
    }
}

#[test]
fn bounded_recent_guard_never_evicts_live_tombstone() {
    let mut c = c();
    for id in 1..=64 {
        assert_eq!(c.terminal(A, id, 100), Err(Error::Stale));
    }
    assert_eq!(c.terminal(A, 65, 100), Err(Error::Busy));
    assert!(matches!(c.outgoing(proof(A, PEER), 100), Err(Error::Busy)));
    assert!(c.incoming(proof(A, PEER), incoming(A, 1), 0, 100).is_err());
    c.incoming(proof(A, PEER), incoming(A, 65), 0, 60_100)
        .unwrap();
}

#[test]
fn stale_view_cannot_control_a_replacement_call() {
    let mut c = c();
    c.incoming(proof(A, PEER), incoming(A, ID), 0, 100).unwrap();
    let prior = state(&mut c, 100);
    c.cancel_local(A, &prior, 101).unwrap();
    c.incoming(proof(A, PEER), incoming(A, ID + 1), 0, 102)
        .unwrap();
    assert!(matches!(
        c.act(proof(A, PEER), &prior, Operation::Accept, 103),
        Err(Error::Stale)
    ));
    let current = state(&mut c, 103);
    assert!(
        c.act(proof(A, PEER), &current, Operation::Accept, 104)
            .is_ok()
    );
}

#[test]
fn cloned_ticket_can_only_claim_one_dispatch_and_unclaimed_response_is_rejected() {
    let mut c = c();
    let t = c.outgoing(proof(A, PEER), 100).unwrap();
    let duplicate = t.clone();
    assert_eq!(c.live_ticket(A, &t, 100), Err(Error::Stale));
    assert_eq!(c.waiting(A, &t, outgoing(A, ID), 100), Err(Error::Stale));
    assert_eq!(
        c.claim_dispatch(
            PeerProof {
                admission: Admission::Denied,
                ..proof(A, PEER)
            },
            &t,
            101
        ),
        Err(Error::Denied),
    );
    assert_eq!(
        c.claim_dispatch(proof(A, PEER + 1), &t, 101),
        Err(Error::Stale)
    );
    assert_eq!(c.claim_dispatch(proof(B, PEER), &t, 101), Err(Error::Stale));
    c.claim_dispatch(proof(A, PEER), &t, 101).unwrap();
    assert_eq!(
        c.claim_dispatch(proof(A, PEER), &duplicate, 101),
        Err(Error::Stale)
    );
    assert!(c.live_ticket(A, &t, 102).is_ok());
    c.waiting(A, &t, outgoing(A, ID), 102).unwrap();
    assert_eq!(c.live_ticket(A, &duplicate, 103), Err(Error::Stale));
}

#[test]
fn active_call_tombstone_is_reserved_past_expiration_even_at_capacity() {
    let mut c = c();
    c.incoming(proof(A, PEER), incoming(A, ID), 0, 100).unwrap();
    let shown = state(&mut c, 100);
    let t = c
        .act(proof(A, PEER), &shown, Operation::Accept, 101)
        .unwrap();
    c.claim_dispatch(proof(A, PEER), &t, 101).unwrap();
    c.uncertain(A, &t, 102).unwrap();
    for id in 100..163 {
        assert_eq!(c.terminal(A, id, 60_200), Err(Error::Stale));
    }
    assert_eq!(c.terminal(A, 163, 60_200), Err(Error::Busy));
    c.terminal(A, ID, 60_201).unwrap();
    assert!(c.view(A, 60_201).unwrap().is_none());
}
