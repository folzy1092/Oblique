// SPDX-License-Identifier: GPL-3.0-or-later
//! Pure synthetic Rust callback admission and drain; no native handles.
#[allow(dead_code)]
#[path = "../src/call_control.rs"]
mod call_control;
#[path = "../src/call_backend/lifetime.rs"]
mod lifetime;

use call_control::{Binding, Scope};
use lifetime::{Context, Drain, Error, Lifetime, MAX_IN_FLIGHT};
use std::{
    sync::{Barrier, mpsc},
    thread,
    time::{Duration, Instant},
};

const A: Scope = Scope {
    slot: 1,
    generation: 1,
    owner: 10,
};

fn context(scope: Scope, id: i64, peer: i64) -> Context {
    Context {
        scope,
        binding: Binding::from_participants(scope, id, scope.owner, peer).unwrap(),
    }
}

#[test]
fn no_drain_is_certified_before_retirement_even_if_there_are_no_callbacks() {
    let c = context(A, 55, 30);
    let (guard, port) = Lifetime::new(c);
    assert_eq!(guard.drain_until(Instant::now()), Err(Error::NotClosed));
    assert_eq!(guard.close(), Ok(Drain::Drained));
    assert_eq!(guard.drain_until(Instant::now()), Ok(Drain::Drained));
    assert!(matches!(port.enter(c), Err(Error::Closed)));
}

#[test]
fn a_late_callback_cannot_enter_while_an_existing_callback_is_draining() {
    let c = context(A, 55, 30);
    let (guard, port) = Lifetime::new(c);
    let first = port.enter(c).unwrap();
    let second = port.clone().enter(c).unwrap();
    assert_eq!(guard.close(), Ok(Drain::Pending(2)));
    assert_eq!(guard.drain_until(Instant::now()), Ok(Drain::Pending(2)));
    assert!(matches!(port.enter(c), Err(Error::Closed)));
    drop(first);
    assert_eq!(guard.drain_until(Instant::now()), Ok(Drain::Pending(1)));
    assert_eq!(guard.close(), Ok(Drain::Pending(1)));
    drop(second);
    assert_eq!(guard.drain_until(Instant::now()), Ok(Drain::Drained));
    assert!(matches!(port.enter(c), Err(Error::Closed)));
}

#[test]
fn the_same_numeric_call_id_does_not_authorize_another_peer_account_or_generation() {
    let c = context(A, 55, 30);
    let (guard, port) = Lifetime::new(c);
    for other in [
        context(A, 55, 31),
        context(A, 56, 30),
        context(
            Scope {
                slot: 2,
                owner: 11,
                ..A
            },
            55,
            30,
        ),
        context(Scope { generation: 2, ..A }, 55, 30),
    ] {
        assert!(matches!(port.enter(other), Err(Error::WrongContext)));
    }
    let valid = port.enter(c).unwrap();
    assert_eq!(guard.close(), Ok(Drain::Pending(1)));
    drop(valid);
    assert_eq!(guard.drain_until(Instant::now()), Ok(Drain::Drained));
}

#[test]
fn replacement_is_a_new_lifetime_not_a_reopening_of_an_old_route() {
    let c = context(A, 55, 30);
    let (guard, old) = Lifetime::new(c);
    let outstanding = old.enter(c).unwrap();
    drop(guard);
    assert!(matches!(old.enter(c), Err(Error::Closed)));
    drop(outstanding);
    let changed = context(Scope { generation: 2, ..A }, 55, 30);
    let (next, new) = Lifetime::new(changed);
    assert!(matches!(old.enter(changed), Err(Error::Closed)));
    assert!(matches!(old.enter(c), Err(Error::Closed)));
    let admitted = new.enter(changed).unwrap();
    assert_eq!(next.close(), Ok(Drain::Pending(1)));
    drop(admitted);
    assert_eq!(next.drain_until(Instant::now()), Ok(Drain::Drained));
}

#[test]
fn admission_overflow_closes_instead_of_accumulating_unbounded_permits() {
    let c = context(A, 55, 30);
    let (guard, port) = Lifetime::new(c);
    let held = (0..MAX_IN_FLIGHT)
        .map(|_| port.enter(c).unwrap())
        .collect::<Vec<_>>();
    assert!(matches!(port.enter(c), Err(Error::Saturated)));
    assert!(matches!(port.enter(c), Err(Error::Closed)));
    assert_eq!(
        guard.drain_until(Instant::now()),
        Ok(Drain::Pending(MAX_IN_FLIGHT))
    );
    drop(held);
    assert_eq!(guard.drain_until(Instant::now()), Ok(Drain::Drained));
}

#[test]
fn concurrent_callbacks_leave_a_real_pending_state_and_release_the_drain_waiter() {
    let c = context(A, 55, 30);
    let (guard, port) = Lifetime::new(c);
    thread::scope(|scope| {
        let (ready, started) = mpsc::channel();
        let (release, finish) = mpsc::channel();
        let child_port = port.clone();
        scope.spawn(move || {
            let held = child_port.enter(c).unwrap();
            ready.send(()).unwrap();
            finish.recv().unwrap();
            drop(held);
        });
        started.recv().unwrap();
        assert_eq!(guard.close(), Ok(Drain::Pending(1)));
        assert_eq!(guard.drain_until(Instant::now()), Ok(Drain::Pending(1)));
        assert!(matches!(port.enter(c), Err(Error::Closed)));
        release.send(()).unwrap();
        assert_eq!(
            guard.drain_until(Instant::now() + Duration::from_secs(5)),
            Ok(Drain::Drained)
        );
    });
}

#[test]
fn a_callback_scheduled_before_close_but_started_afterwards_cannot_enter() {
    let c = context(A, 55, 30);
    let (guard, port) = Lifetime::new(c);
    let ready = Barrier::new(2);
    thread::scope(|scope| {
        let waiting = port.clone();
        let barrier = &ready;
        let child = scope.spawn(move || {
            barrier.wait();
            assert!(matches!(waiting.enter(c), Err(Error::Closed)));
        });
        assert_eq!(guard.close(), Ok(Drain::Drained));
        ready.wait();
        child.join().unwrap();
    });
    assert_eq!(guard.drain_until(Instant::now()), Ok(Drain::Drained));
}

#[test]
fn a_panicking_callback_releases_its_permit_and_retires_the_local_guard() {
    let c = context(A, 55, 30);
    let (guard, port) = Lifetime::new(c);
    let failed = std::panic::catch_unwind(|| {
        let _held = port.enter(c).unwrap();
        panic!("synthetic callback");
    });
    assert!(failed.is_err());
    assert_eq!(guard.drain_until(Instant::now()), Ok(Drain::Drained));
    assert_eq!(guard.close(), Ok(Drain::Drained));
    assert!(matches!(port.enter(c), Err(Error::Closed)));
}

#[test]
fn racing_for_one_remaining_permit_cannot_overshoot_capacity() {
    let c = context(A, 55, 30);
    let (guard, port) = Lifetime::new(c);
    let held = (0..MAX_IN_FLIGHT - 1)
        .map(|_| port.enter(c).unwrap())
        .collect::<Vec<_>>();
    let begin = Barrier::new(3);
    let release = Barrier::new(3);
    thread::scope(|scope| {
        let (reports, received) = mpsc::channel();
        for _ in 0..2 {
            let route = port.clone();
            let sender = reports.clone();
            let start = &begin;
            let finish = &release;
            scope.spawn(move || {
                start.wait();
                let result = route.enter(c);
                let summary = result.as_ref().map(|_| ()).map_err(|why| *why);
                sender.send(summary).unwrap();
                // Keep the admitted permit alive until both contenders
                // have been counted so the capacity boundary is exact.
                finish.wait();
                drop(result);
            });
        }
        begin.wait();
        let outcomes = [received.recv().unwrap(), received.recv().unwrap()];
        // Always release the child threads, including on an assertion fail.
        let pending = guard.drain_until(Instant::now());
        release.wait();
        assert_eq!(outcomes.iter().filter(|x| x.is_ok()).count(), 1);
        assert!(outcomes.contains(&Err(Error::Saturated)));
        assert_eq!(pending, Ok(Drain::Pending(MAX_IN_FLIGHT)));
    });
    drop(held);
    assert_eq!(guard.drain_until(Instant::now()), Ok(Drain::Drained));
}
