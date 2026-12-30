//! Synthetic tests for OB-REACT-01; no Telegram account or network.
#[path = "../src/reaction_state.rs"]
mod reaction_state;

use reaction_state::*;

const HEART: Reaction<'static> = Reaction::Ordinary("❤️");
const LIKE: Reaction<'static> = Reaction::Ordinary("👍");
const FIRE: Reaction<'static> = Reaction::Ordinary("🔥");

fn key() -> Key {
    Key::new(1, 1, -100123, 42).unwrap()
}
fn snapshot(key: Key, rev: u64, values: &[Reaction<'_>]) -> Snapshot {
    Snapshot::new(key, rev, values).unwrap()
}
fn state(key: Key, values: &[Reaction<'_>]) -> ReactionState {
    ReactionState::new(
        key,
        Access::Allowed,
        &[HEART, LIKE, FIRE],
        Some(3),
        snapshot(key, 1, values),
    )
    .unwrap()
}
fn names(values: &[Emoji]) -> Vec<&str> {
    values.iter().map(Emoji::as_str).collect()
}

#[test]
fn choose_remove_ack_and_duplicate_clicks() {
    let key = key();
    let mut state = state(key, &[HEART]);
    assert_eq!(names(state.selected()), ["❤️"]);
    assert_eq!(state.begin(key, Change::Choose(HEART)), Ok(None));
    let first = state.begin(key, Change::Choose(LIKE)).unwrap().unwrap();
    assert_eq!(first.key(), key);
    assert_eq!(names(first.desired()), ["❤️", "👍"]);
    assert_eq!(names(state.selected()), ["❤️", "👍"]);
    assert_eq!(names(state.confirmed()), ["❤️"]);
    assert!(state.is_pending());
    assert_eq!(state.begin(key, Change::Choose(LIKE)), Err(Error::Busy));
    assert_eq!(state.begin(key, Change::Remove(HEART)), Err(Error::Busy));
    assert_eq!(
        state.finish(
            first.ticket(),
            Completion::Accepted(snapshot(key, 2, &[LIKE, HEART]))
        ),
        Finish::Accepted
    );
    assert!(!state.is_pending());
    assert_eq!(names(state.confirmed()), ["❤️", "👍"]);
    assert_eq!(state.begin(key, Change::Choose(LIKE)), Ok(None));
    let remove = state.begin(key, Change::Remove(HEART)).unwrap().unwrap();
    assert_eq!(names(remove.desired()), ["👍"]);
    assert_eq!(
        state.finish(
            remove.ticket(),
            Completion::Accepted(snapshot(key, 3, &[LIKE]))
        ),
        Finish::Accepted
    );
    assert_eq!(state.begin(key, Change::Remove(HEART)), Ok(None));
    let final_remove = state.begin(key, Change::Remove(LIKE)).unwrap().unwrap();
    assert!(final_remove.desired().is_empty());
    assert_eq!(
        state.finish(
            final_remove.ticket(),
            Completion::Accepted(snapshot(key, 4, &[]))
        ),
        Finish::Accepted
    );
    assert!(state.selected().is_empty());
}

#[test]
fn rejected_choose_and_remove_roll_back() {
    let key = key();
    let mut state = state(key, &[HEART]);
    let choose = state.begin(key, Change::Choose(LIKE)).unwrap().unwrap();
    assert_eq!(
        state.finish(choose.ticket(), Completion::Rejected),
        Finish::RolledBack
    );
    assert_eq!(names(state.selected()), ["❤️"]);
    let remove = state.begin(key, Change::Remove(HEART)).unwrap().unwrap();
    assert!(state.selected().is_empty());
    assert_eq!(
        state.finish(remove.ticket(), Completion::Rejected),
        Finish::RolledBack
    );
    assert_eq!(names(state.selected()), ["❤️"]);
}

#[test]
fn reject_wrong_keys_and_stale_tickets_even_after_new_instance() {
    let key = key();
    let mut state = state(key, &[]);
    let initial = state.begin(key, Change::Choose(HEART)).unwrap().unwrap();
    for wrong in [
        Key::new(2, 1, -100123, 42).unwrap(),
        Key::new(1, 2, -100123, 42).unwrap(),
        Key::new(1, 1, 100123, 42).unwrap(),
        Key::new(1, 1, -100123, 43).unwrap(),
    ] {
        let mut other = ReactionState::new(
            wrong,
            Access::Allowed,
            &[LIKE],
            Some(3),
            snapshot(wrong, 1, &[]),
        )
        .unwrap();
        let other_mutation = other.begin(wrong, Change::Choose(LIKE)).unwrap().unwrap();
        assert_eq!(
            state.finish(other_mutation.ticket(), Completion::Rejected),
            Finish::Ignored
        );
        assert_eq!(
            state.begin(wrong, Change::Choose(HEART)),
            Err(Error::WrongKey)
        );
        assert_eq!(
            state.observe(snapshot(wrong, 100, &[FIRE])),
            Err(Error::WrongKey)
        );
        assert_eq!(
            other.finish(initial.ticket(), Completion::Rejected),
            Finish::Ignored
        );
        assert!(other.is_pending());
    }
    assert!(state.is_pending());
    assert_eq!(
        state.finish(initial.ticket(), Completion::Rejected),
        Finish::RolledBack
    );
    let later = state.begin(key, Change::Choose(LIKE)).unwrap().unwrap();
    assert_eq!(
        state.finish(
            initial.ticket(),
            Completion::Accepted(snapshot(key, 99, &[HEART]))
        ),
        Finish::Ignored
    );
    assert!(state.is_pending());
    let mut restarted = ReactionState::new(
        key,
        Access::Allowed,
        &[FIRE],
        Some(3),
        snapshot(key, 1, &[]),
    )
    .unwrap();
    let fresh = restarted.begin(key, Change::Choose(FIRE)).unwrap().unwrap();
    assert_ne!(fresh.ticket(), later.ticket());
    assert_eq!(
        restarted.finish(later.ticket(), Completion::Rejected),
        Finish::Ignored
    );
    assert!(restarted.is_pending());
}

#[test]
fn authoritative_events_win_even_when_arriving_before_ack() {
    let key = key();
    let mut state = state(key, &[HEART]);
    let action = state.begin(key, Change::Choose(LIKE)).unwrap().unwrap();
    assert_eq!(
        state.observe(snapshot(key, 3, &[FIRE])),
        Ok(Observation::Applied)
    );
    assert_eq!(names(state.selected()), ["❤️", "👍"]);
    assert_eq!(names(state.confirmed()), ["🔥"]);
    assert_eq!(
        state.observe(snapshot(key, 2, &[LIKE, HEART])),
        Ok(Observation::Stale)
    );
    assert_eq!(
        state.finish(
            action.ticket(),
            Completion::Accepted(snapshot(key, 2, &[LIKE, HEART]))
        ),
        Finish::Accepted
    );
    assert_eq!(names(state.selected()), ["🔥"]);
    assert_eq!(
        state.observe(snapshot(key, 3, &[FIRE])),
        Ok(Observation::Duplicate)
    );
    let action = state.begin(key, Change::Choose(HEART)).unwrap().unwrap();
    assert_eq!(
        state.observe(snapshot(key, 4, &[LIKE])),
        Ok(Observation::Applied)
    );
    assert_eq!(
        state.finish(action.ticket(), Completion::Rejected),
        Finish::RolledBack
    );
    assert_eq!(names(state.selected()), ["👍"]);
}

#[test]
fn ambiguous_completion_requires_newer_authoritative_refresh() {
    let key = key();
    let mut state = state(key, &[]);
    let action = state.begin(key, Change::Choose(HEART)).unwrap().unwrap();
    assert_eq!(
        state.observe(snapshot(key, 2, &[FIRE])),
        Ok(Observation::Applied)
    );
    assert_eq!(
        state.finish(action.ticket(), Completion::Unknown),
        Finish::RefreshRequired
    );
    assert!(state.needs_refresh());
    assert!(!state.is_pending());
    assert_eq!(names(state.selected()), ["🔥"]);
    assert_eq!(
        state.observe(snapshot(key, 2, &[FIRE])),
        Ok(Observation::Duplicate)
    );
    assert_eq!(state.observe(snapshot(key, 1, &[])), Ok(Observation::Stale));
    assert_eq!(
        state.begin(key, Change::Choose(LIKE)),
        Err(Error::RefreshRequired)
    );
    assert_eq!(
        state.finish(
            action.ticket(),
            Completion::Accepted(snapshot(key, 5, &[HEART]))
        ),
        Finish::Ignored
    );
    assert_eq!(
        state.observe(snapshot(key, 3, &[FIRE, HEART])),
        Ok(Observation::Applied)
    );
    assert!(state.needs_refresh());
    assert_eq!(
        state.begin(key, Change::Choose(HEART)),
        Err(Error::RefreshRequired)
    );
    assert_eq!(
        state.reconcile(snapshot(key, 3, &[FIRE, HEART])),
        Err(Error::InvalidRevision)
    );
    let wrong = Key::new(1, 2, -100123, 42).unwrap();
    assert_eq!(
        state.reconcile(snapshot(wrong, 4, &[HEART])),
        Err(Error::WrongKey)
    );
    assert_eq!(state.reconcile(snapshot(key, 4, &[FIRE, HEART])), Ok(()));
    assert!(!state.needs_refresh());
    assert_eq!(state.begin(key, Change::Choose(HEART)), Ok(None));
}

#[test]
fn malformed_ack_never_commits_or_leaves_pending() {
    let key = key();
    for bad in [
        snapshot(key, 1, &[]),
        snapshot(Key::new(2, 1, -100123, 42).unwrap(), 2, &[HEART]),
    ] {
        let mut state = state(key, &[]);
        let action = state.begin(key, Change::Choose(HEART)).unwrap().unwrap();
        assert_eq!(
            state.finish(action.ticket(), Completion::Accepted(bad)),
            Finish::RefreshRequired
        );
        assert!(!state.is_pending());
        assert!(state.needs_refresh());
        assert!(state.selected().is_empty());
    }
}

#[test]
fn equal_revision_conflict_blocks_until_fresh_observation() {
    let key = key();
    let mut state = state(key, &[]);
    let action = state.begin(key, Change::Choose(HEART)).unwrap().unwrap();
    state.observe(snapshot(key, 2, &[FIRE])).unwrap();
    assert_eq!(
        state.observe(snapshot(key, 2, &[LIKE])),
        Err(Error::RevisionConflict)
    );
    assert_eq!(
        state.finish(
            action.ticket(),
            Completion::Accepted(snapshot(key, 2, &[HEART]))
        ),
        Finish::RefreshRequired
    );
    assert_eq!(names(state.selected()), ["🔥"]);
    assert_eq!(
        state.begin(key, Change::Choose(LIKE)),
        Err(Error::RefreshRequired)
    );
    assert_eq!(
        state.observe(snapshot(key, 3, &[LIKE])),
        Ok(Observation::Applied)
    );
    assert!(state.needs_refresh());
    assert_eq!(state.reconcile(snapshot(key, 4, &[LIKE])), Ok(()));
    assert!(!state.needs_refresh());
}

#[test]
fn closed_state_drops_optimism_and_ignores_all_old_results() {
    let key = key();
    let mut state = state(key, &[HEART]);
    let action = state.begin(key, Change::Choose(LIKE)).unwrap().unwrap();
    state.close();
    state.close();
    assert!(!state.is_pending());
    assert!(!state.needs_refresh());
    assert!(state.selected().is_empty());
    assert!(state.confirmed().is_empty());
    assert_eq!(
        state.finish(
            action.ticket(),
            Completion::Accepted(snapshot(key, 2, &[LIKE]))
        ),
        Finish::Ignored
    );
    assert_eq!(
        state.observe(snapshot(key, 3, &[HEART])),
        Err(Error::Closed)
    );
    assert_eq!(state.begin(key, Change::Choose(HEART)), Err(Error::Closed));
}

#[test]
fn permissions_keys_and_catalogue_fail_closed() {
    for bad in [
        Key::new(0, 1, 1, 1),
        Key::new(101, 1, 1, 1),
        Key::new(1, 0, 1, 1),
        Key::new(1, 1, 0, 1),
        Key::new(1, 1, 1, 0),
        Key::new(1, 1, 1, -1),
    ] {
        assert_eq!(bad, Err(Error::InvalidKey));
    }
    let key = key();
    assert_eq!(Snapshot::new(key, 0, &[]), Err(Error::InvalidRevision));
    for access in [Access::Unknown, Access::Denied] {
        assert!(matches!(
            ReactionState::new(key, access, &[HEART], Some(1), snapshot(key, 1, &[])),
            Err(Error::NoPermission)
        ));
    }
    for allowance in [None, Some(MAX_SELECTED + 1)] {
        assert!(matches!(
            ReactionState::new(
                key,
                Access::Allowed,
                &[HEART],
                allowance,
                snapshot(key, 1, &[])
            ),
            Err(Error::NoPermission)
        ));
    }
    assert!(matches!(
        ReactionState::new(
            key,
            Access::Allowed,
            &[HEART, HEART],
            Some(1),
            snapshot(key, 1, &[])
        ),
        Err(Error::Duplicate)
    ));
    assert!(matches!(
        ReactionState::new(
            key,
            Access::Allowed,
            &[Reaction::Paid],
            Some(1),
            snapshot(key, 1, &[])
        ),
        Err(Error::UnsupportedReaction)
    ));
    assert!(matches!(
        ReactionState::new(
            key,
            Access::Allowed,
            &[HEART; MAX_ALLOWED + 1],
            Some(1),
            snapshot(key, 1, &[])
        ),
        Err(Error::Limit)
    ));
    assert_eq!(
        Snapshot::new(key, 1, &[HEART; MAX_SELECTED + 1]),
        Err(Error::Limit)
    );
    assert_eq!(
        Snapshot::new(key, 1, &[HEART, HEART]),
        Err(Error::Duplicate)
    );
    let mut state = ReactionState::new(
        key,
        Access::Allowed,
        &[HEART],
        Some(1),
        snapshot(key, 1, &[]),
    )
    .unwrap();
    assert_eq!(
        state.begin(key, Change::Choose(LIKE)),
        Err(Error::NotAllowed)
    );
    assert_eq!(state.begin(key, Change::Remove(LIKE)), Ok(None));
    let action = state.begin(key, Change::Choose(HEART)).unwrap().unwrap();
    assert_eq!(
        state.finish(
            action.ticket(),
            Completion::Accepted(snapshot(key, 2, &[HEART]))
        ),
        Finish::Accepted
    );
    assert_eq!(state.selected().len(), 1);
}

#[test]
fn reject_nonordinary_and_malformed_emoji_without_pending() {
    let key = key();
    let mut state = state(key, &[]);
    let huge = "🔥".repeat(17);
    let malformed = [
        "",
        "hello",
        " 👍",
        "❤️\0",
        "👍\n",
        "\u{200d}🔥",
        "🔥\u{200d}",
        "\u{fe0f}",
        "1",
        "1\u{20e3}\u{20e3}",
        huge.as_str(),
    ];
    for bad in malformed {
        assert_eq!(
            Snapshot::new(key, 1, &[Reaction::Ordinary(bad)]),
            Err(Error::InvalidEmoji)
        );
        assert_eq!(
            state.begin(key, Change::Choose(Reaction::Ordinary(bad))),
            Err(Error::InvalidEmoji)
        );
    }
    for bad in [Reaction::Paid, Reaction::Custom, Reaction::Unknown] {
        assert_eq!(
            Snapshot::new(key, 1, &[bad]),
            Err(Error::UnsupportedReaction)
        );
        assert_eq!(
            state.begin(key, Change::Choose(bad)),
            Err(Error::UnsupportedReaction)
        );
        assert_eq!(
            state.begin(key, Change::Remove(bad)),
            Err(Error::UnsupportedReaction)
        );
    }
    assert!(!state.is_pending());
    assert!(state.selected().is_empty());
}

#[test]
fn unicode_sequences_and_limits_preserve_exact_values() {
    let key = key();
    let symbols = [
        Reaction::Ordinary("1️⃣"),
        Reaction::Ordinary("👩🏽‍💻"),
        Reaction::Ordinary("🇨🇦"),
    ];
    let mut state = ReactionState::new(
        key,
        Access::Allowed,
        &symbols,
        Some(2),
        snapshot(key, 1, &[]),
    )
    .unwrap();
    let action = state
        .begin(key, Change::Choose(symbols[0]))
        .unwrap()
        .unwrap();
    assert_eq!(names(action.desired()), ["1️⃣"]);
    state.finish(
        action.ticket(),
        Completion::Accepted(snapshot(key, 2, &symbols[..1])),
    );
    let action = state
        .begin(key, Change::Choose(symbols[1]))
        .unwrap()
        .unwrap();
    assert_eq!(names(action.desired()), ["1️⃣", "👩🏽‍💻"]);
    state.finish(
        action.ticket(),
        Completion::Accepted(snapshot(key, 3, &symbols[..2])),
    );
    assert_eq!(
        state.begin(key, Change::Choose(symbols[2])),
        Err(Error::Limit)
    );
    assert!(!state.is_pending());
    let mut zero = ReactionState::new(
        key,
        Access::Allowed,
        &symbols,
        Some(0),
        snapshot(key, 1, &[]),
    )
    .unwrap();
    assert_eq!(
        zero.begin(key, Change::Choose(symbols[0])),
        Err(Error::Limit)
    );
}

#[test]
fn entire_desired_set_must_be_allowed_even_if_old_snapshot_has_disallowed_emoji() {
    let key = key();
    let mut state = ReactionState::new(
        key,
        Access::Allowed,
        &[HEART],
        Some(3),
        snapshot(key, 1, &[FIRE, LIKE]),
    )
    .unwrap();
    assert_eq!(
        state.begin(key, Change::Choose(HEART)),
        Err(Error::NotAllowed)
    );
    assert_eq!(
        state.begin(key, Change::Remove(FIRE)),
        Err(Error::NotAllowed)
    );
    assert!(!state.is_pending());
    assert_eq!(
        state.observe(snapshot(key, 2, &[FIRE, HEART])),
        Ok(Observation::Applied)
    );
    assert_eq!(
        state.begin(key, Change::Remove(HEART)),
        Err(Error::NotAllowed)
    );
    let remove = state.begin(key, Change::Remove(FIRE)).unwrap().unwrap();
    assert_eq!(names(remove.desired()), ["❤️"]);
    assert_eq!(
        state.finish(
            remove.ticket(),
            Completion::Accepted(snapshot(key, 3, &[HEART]))
        ),
        Finish::Accepted
    );
    assert_eq!(state.begin(key, Change::Choose(HEART)), Ok(None));
    // Last no-longer-allowed reaction can be removed with an empty set.
    let mut state = ReactionState::new(
        key,
        Access::Allowed,
        &[],
        Some(0),
        snapshot(key, 1, &[FIRE]),
    )
    .unwrap();
    let remove = state.begin(key, Change::Remove(FIRE)).unwrap().unwrap();
    assert!(remove.desired().is_empty());
}

#[test]
fn reconcile_cannot_skip_pending_or_clear_unrelated_scope() {
    let key = key();
    let mut state = state(key, &[]);
    assert_eq!(
        state.reconcile(snapshot(key, 2, &[])),
        Err(Error::NoRefreshPending)
    );
    let action = state.begin(key, Change::Choose(HEART)).unwrap().unwrap();
    assert_eq!(
        state.reconcile(snapshot(key, 2, &[HEART])),
        Err(Error::Busy)
    );
    assert!(state.is_pending());
    assert_eq!(
        state.finish(action.ticket(), Completion::Unknown),
        Finish::RefreshRequired
    );
    for wrong in [
        Key::new(2, 1, -100123, 42).unwrap(),
        Key::new(1, 2, -100123, 42).unwrap(),
        Key::new(1, 1, 100123, 42).unwrap(),
        Key::new(1, 1, -100123, 43).unwrap(),
    ] {
        assert_eq!(
            state.reconcile(snapshot(wrong, 2, &[HEART])),
            Err(Error::WrongKey)
        );
        assert!(state.needs_refresh());
    }
    state.close();
    assert_eq!(
        state.reconcile(snapshot(key, 2, &[HEART])),
        Err(Error::Closed)
    );
}

#[test]
fn accepted_different_set_fences_until_terminal_reconcile() {
    let key = key();
    let mut state = state(key, &[]);
    let action = state.begin(key, Change::Choose(FIRE)).unwrap().unwrap();
    assert_eq!(
        state.finish(
            action.ticket(),
            Completion::Accepted(snapshot(key, 2, &[LIKE]))
        ),
        Finish::RefreshRequired
    );
    assert!(state.needs_refresh());
    assert!(state.confirmed().is_empty());
    assert_eq!(
        state.begin(key, Change::Choose(HEART)),
        Err(Error::RefreshRequired)
    );
    assert_eq!(
        state.observe(snapshot(key, 3, &[LIKE])),
        Ok(Observation::Applied)
    );
    assert!(state.needs_refresh());
    assert_eq!(state.reconcile(snapshot(key, 4, &[LIKE])), Ok(()));
    assert!(state.begin(key, Change::Choose(HEART)).unwrap().is_some());
}

#[test]
fn mismatched_ack_cannot_overwrite_newer_confirmation() {
    let key = key();
    let mut state = state(key, &[HEART]);
    let action = state.begin(key, Change::Remove(HEART)).unwrap().unwrap();
    state.observe(snapshot(key, 3, &[FIRE])).unwrap();
    assert_eq!(
        state.finish(
            action.ticket(),
            Completion::Accepted(snapshot(key, 2, &[LIKE]))
        ),
        Finish::RefreshRequired
    );
    assert_eq!(names(state.confirmed()), ["🔥"]);
    assert!(state.needs_refresh());
    assert_eq!(
        state.reconcile(snapshot(key, 3, &[FIRE])),
        Err(Error::InvalidRevision)
    );
    assert_eq!(state.reconcile(snapshot(key, 4, &[FIRE])), Ok(()));
}
