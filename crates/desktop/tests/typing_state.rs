#[path = "../src/typing_state.rs"]
mod typing_state;

use typing_state::{Action, MAX_ACTORS, MAX_TTL_MS, Outcome, Scope, TypingState, Update};

fn scope(account: u64, session: u64, chat: i64, generation: u64) -> Scope {
    Scope {
        account,
        session,
        chat,
        generation,
    }
}

fn update(scope: Scope, actor: i64, sequence: u64, action: Action) -> Update {
    Update {
        scope,
        actor,
        sequence,
        action,
    }
}

#[test]
fn exact_expiry_and_duplicate_does_not_refresh() {
    let mut state = TypingState::new(4, 100);
    let active = scope(1, 1, 20, 1);
    assert!(state.activate(active));
    let event = update(active, 42, 0, Action::Typing);
    assert_eq!(state.apply(event, 1_000, 1_000), Outcome::Started);
    assert_eq!(state.actors(active, 1_099), [42]);
    assert_eq!(state.apply(event, 1_099, 1_099), Outcome::StaleSequence);
    assert_eq!(state.next_deadline(active, 1_099), Some(1_100));
    assert_eq!(state.actors(active, 1_100), []);
    assert_eq!(state.apply(event, 1_100, 1_100), Outcome::StaleSequence);
    assert_eq!(state.next_deadline(active, 1_100), None);
}

#[test]
fn genuine_refresh_and_actor_specific_cancel() {
    let mut state = TypingState::new(3, 100);
    let active = scope(1, 1, -3, 1);
    assert!(state.activate(active));
    assert_eq!(
        state.apply(update(active, 2, 1, Action::Typing), 10, 10),
        Outcome::Started
    );
    assert_eq!(
        state.apply(update(active, 1, 2, Action::Typing), 20, 20),
        Outcome::Started
    );
    assert_eq!(
        state.apply(update(active, 2, 3, Action::Typing), 80, 80),
        Outcome::Refreshed
    );
    assert_eq!(state.actors(active, 110), [1, 2]);
    assert_eq!(state.next_deadline(active, 110), Some(120));
    assert_eq!(
        state.apply(update(active, 1, 4, Action::Cancel), 115, 115),
        Outcome::Cancelled
    );
    assert_eq!(state.actors(active, 115), [2]);
    assert_eq!(
        state.apply(update(active, 2, 2, Action::Cancel), 116, 116),
        Outcome::StaleSequence
    );
    assert_eq!(state.actors(active, 179), [2]);
    assert_eq!(state.actors(active, 180), []);
}

#[test]
fn stale_account_session_chat_and_generation_aba() {
    let mut state = TypingState::default();
    let a = scope(1, 9, 20, 1);
    assert!(state.activate(a));
    assert_eq!(
        state.apply(update(a, 42, 1, Action::Typing), 5, 5),
        Outcome::Started
    );
    assert!(state.activate(a)); // repeated selection is idempotent
    assert_eq!(state.actors(a, 5), [42]);
    for next in [
        scope(2, 9, 20, 2),
        scope(2, 10, 20, 3),
        scope(2, 10, 21, 4),
        scope(1, 9, 20, 5),
    ] {
        assert!(state.activate(next));
        assert_eq!(state.actors(next, 6), []);
        assert_eq!(state.actors(a, 6), []);
        assert!(!state.activate(a));
        assert!(!state.deactivate(a));
        assert_eq!(
            state.apply(update(a, 42, u64::MAX, Action::Typing), u64::MAX, u64::MAX),
            Outcome::StaleScope
        );
        assert_eq!(
            state.apply(update(next, 42, 0, Action::Typing), 6, 6),
            Outcome::Started
        );
        assert_eq!(state.actors(next, 6), [42]);
    }
    let current = scope(1, 9, 20, 5);
    assert!(state.deactivate(current));
    assert!(!state.activate(current));
    assert_eq!(state.actors(current, 7), []);
    assert_eq!(
        state.apply(update(current, 42, 1, Action::Typing), 7, 7),
        Outcome::StaleScope
    );
}

#[test]
fn bounded_records_and_rejected_updates_cannot_be_replayed() {
    let mut state = TypingState::new(2, 100);
    let active = scope(1, 2, 3, 4);
    state.activate(active);
    assert_eq!(
        state.apply(update(active, 9, 1, Action::Typing), 10, 10),
        Outcome::Started
    );
    assert_eq!(
        state.apply(update(active, 8, 2, Action::Typing), 10, 10),
        Outcome::Started
    );
    let dropped = update(active, 7, 3, Action::Typing);
    assert_eq!(state.apply(dropped, 10, 10), Outcome::AtCapacity);
    assert_eq!(state.actors(active, 10), [8, 9]);
    assert_eq!(
        state.apply(update(active, 9, 4, Action::Cancel), 11, 11),
        Outcome::Cancelled
    );
    assert_eq!(state.apply(dropped, 11, 11), Outcome::StaleSequence);
    assert_eq!(
        state.apply(update(active, 7, 5, Action::Typing), 11, 11),
        Outcome::Started
    );
    assert_eq!(state.actors(active, 11), [7, 8]);
    assert_eq!(
        state.apply(update(active, 9, 6, Action::Cancel), 12, 12),
        Outcome::Absent
    );
    assert_eq!(
        state.apply(update(active, 9, 5, Action::Typing), 12, 12),
        Outcome::StaleSequence
    );
    assert_eq!(state.actors(active, 110), [7]);
}

#[test]
fn delayed_or_backward_time_and_saturation_never_extend_expiry() {
    let mut state = TypingState::new(8, 100);
    let active = scope(1, 2, 3, 4);
    state.activate(active);
    state.advance(300);
    assert_eq!(
        state.apply(update(active, 1, 1, Action::Typing), 200, 300),
        Outcome::Expired
    );
    assert_eq!(
        state.apply(update(active, 1, 2, Action::Typing), 250, 300),
        Outcome::Started
    );
    assert_eq!(state.next_deadline(active, 1), Some(350));
    assert_eq!(
        state.apply(update(active, 1, 3, Action::Typing), 230, 300),
        Outcome::Refreshed
    );
    assert_eq!(state.next_deadline(active, 1), Some(350));
    assert_eq!(state.actors(active, 350), []);
    assert_eq!(
        state.apply(
            update(active, 2, 4, Action::Typing),
            u64::MAX - 2,
            u64::MAX - 2
        ),
        Outcome::Started
    );
    assert_eq!(state.next_deadline(active, u64::MAX - 1), Some(u64::MAX));
    assert_eq!(state.actors(active, u64::MAX), []);
    assert_eq!(
        state.apply(update(active, 3, 5, Action::Typing), u64::MAX, u64::MAX),
        Outcome::Expired
    );
}

#[test]
fn hard_limits_hold_under_thousands_of_updates() {
    let mut state = TypingState::new(usize::MAX, u64::MAX);
    let active = scope(1, 2, 3, 4);
    state.activate(active);
    for i in 0..10_000_u64 {
        let expected = if i < MAX_ACTORS as u64 {
            Outcome::Started
        } else {
            Outcome::AtCapacity
        };
        assert_eq!(
            state.apply(update(active, i as i64, i, Action::Typing), 50, 50),
            expected
        );
        assert!(state.actors(active, 50).len() <= MAX_ACTORS);
    }
    assert_eq!(state.next_deadline(active, 50), Some(50 + MAX_TTL_MS));
    assert_eq!(state.actors(active, 50 + MAX_TTL_MS), []);
    let mut zero = TypingState::new(0, 0);
    assert!(zero.activate(active));
    assert_eq!(
        zero.apply(update(active, 1, 1, Action::Typing), 0, 0),
        Outcome::AtCapacity
    );
}

#[test]
fn future_observation_is_clamped_and_old_close_cannot_reset_max_generation() {
    let mut state = TypingState::new(1, 100);
    let first = scope(1, 2, 3, 0);
    let final_scope = scope(1, 3, 3, u64::MAX);
    assert!(state.activate(first));
    assert!(state.activate(final_scope));
    assert_eq!(
        state.apply(update(final_scope, 1, 0, Action::Typing), 10_000, 10),
        Outcome::Started
    );
    assert_eq!(state.next_deadline(final_scope, 10), Some(110));
    assert!(!state.deactivate(first));
    assert_eq!(state.actors(final_scope, 109), [1]);
    assert_eq!(state.actors(final_scope, 110), []);
    assert!(state.deactivate(final_scope));
    assert!(!state.activate(first));
    assert!(!state.activate(final_scope));
}

#[test]
fn adapter_must_serialize_cross_actor_cancellation_in_ingress_order() {
    let active = scope(1, 2, 3, 4);
    let start_a = update(active, 1, 1, Action::Typing);
    let cancel_a = update(active, 1, 2, Action::Cancel);
    let start_b = update(active, 2, 3, Action::Typing);
    let mut ordered = TypingState::new(4, 100);
    assert!(ordered.activate(active));
    assert_eq!(ordered.apply(start_a, 10, 10), Outcome::Started);
    assert_eq!(ordered.apply(cancel_a, 20, 20), Outcome::Cancelled);
    assert_eq!(ordered.apply(start_b, 30, 30), Outcome::Started);
    assert_eq!(ordered.actors(active, 30), [2]);

    let mut out_of_order = TypingState::new(4, 100);
    assert!(out_of_order.activate(active));
    assert_eq!(out_of_order.apply(start_a, 10, 10), Outcome::Started);
    assert_eq!(out_of_order.apply(start_b, 30, 30), Outcome::Started);
    assert_eq!(out_of_order.apply(cancel_a, 20, 40), Outcome::StaleSequence);
    // The failed adapter contract doesn't delete B or extend A indefinitely.
    assert_eq!(out_of_order.actors(active, 109), [1, 2]);
    assert_eq!(out_of_order.next_deadline(active, 109), Some(110));
    assert_eq!(out_of_order.actors(active, 110), [2]);
    assert_eq!(out_of_order.actors(active, 130), []);
}
