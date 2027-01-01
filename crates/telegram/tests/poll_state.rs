//! Synthetic ordinary-poll and classic quiz contract. No RPC, accounts, messages or disk data.
#[path = "../src/poll_state.rs"]
mod poll_state;
use poll_state::*;

fn id(n: u8) -> OptionId {
    OptionId::new(&[n]).unwrap()
}
fn observation(revision: u64) -> Observation {
    Observation {
        key: PollKey {
            account: 1,
            generation: 7,
            peer: -44,
            message: 55,
            poll: 66,
        },
        revision,
        kind: PollKind::Ordinary,
        mode: Mode::Single,
        access: Access::Open,
        revoting: Revoting::Allowed,
        options: vec![id(1), id(2), id(3)],
        chosen: Some(vec![]),
    }
}

#[test]
fn ordinary_vote_requires_explicit_submission() {
    let mut state = PollState::new(observation(1)).unwrap();
    assert!(state.key() == observation(1).key);
    assert_eq!(state.revision(), 1);
    assert!(state.options() == [id(1), id(2), id(3)]);
    assert_eq!(state.kind(), PollKind::Ordinary);
    assert_eq!(state.mode(), Mode::Single);
    assert_eq!(state.revoting(), Revoting::Allowed);
    assert!(!state.uncertain());
    assert_eq!(state.can_edit(), Ok(()));
    state.toggle(&id(2)).unwrap();
    assert!(state.selection() == [id(2)]);
    assert!(!state.pending());
    assert!(state.request_vote().is_ok());
    assert!(state.pending());
}

#[test]
fn a_classic_quiz_can_be_answered_once_but_never_retracted() {
    let mut first = observation(1);
    first.kind = PollKind::Quiz;
    let mut state = PollState::new(first).unwrap();
    assert!(state.confirmed() == Some(&[][..]));
    assert_eq!(state.request_retract().err(), Some(Error::RevoteDenied));
    state.toggle(&id(2)).unwrap();
    let intent = state.request_vote().unwrap();
    assert!(intent.options() == [id(2)]);
    state.take_dispatch(&intent).unwrap();
    let mut after = observation(2);
    after.kind = PollKind::Quiz;
    after.chosen = Some(vec![id(2)]);
    // Even a server snapshot marked revotable cannot enable a second quiz vote.
    state.acknowledge(&intent, after).unwrap();
    assert!(state.confirmed() == Some(&[id(2)][..]));
    assert_eq!(state.toggle(&id(3)), Err(Error::RevoteDenied));
    assert_eq!(state.request_retract().err(), Some(Error::RevoteDenied));
}

#[test]
fn options_are_bounded_opaque_and_unique() {
    for bytes in [&[][..], &[0; 33][..]] {
        assert!(matches!(OptionId::new(bytes), Err(Error::Options)));
    }
    assert_eq!(OptionId::new(&[0, 255]).unwrap().bytes(), &[0, 255]);
    for n in [0, 1, 11] {
        let mut o = observation(1);
        o.options = (0..n).map(id).collect();
        assert!(matches!(PollState::new(o), Err(Error::Options)));
    }
    let mut o = observation(1);
    o.options.push(id(1));
    assert!(matches!(PollState::new(o), Err(Error::Options)));
    let mut o = observation(1);
    o.chosen = Some(vec![id(9)]);
    assert!(matches!(PollState::new(o), Err(Error::Selection)));
    let mut o = observation(1);
    o.chosen = Some(vec![id(1), id(1)]);
    assert!(matches!(PollState::new(o), Err(Error::Selection)));
    let mut o = observation(1);
    o.chosen = Some(vec![id(1), id(2)]);
    assert!(matches!(PollState::new(o), Err(Error::Selection)));
}

#[test]
fn closed_ineligible_unknown_special_and_unverified_own_vote_never_send() {
    for (access, expected) in [
        (Access::Closed, Error::Closed),
        (Access::Ineligible, Error::Ineligible),
        (Access::Unknown, Error::Unknown),
    ] {
        let mut o = observation(1);
        o.access = access;
        let mut s = PollState::new(o).unwrap();
        assert_eq!(s.access(), access);
        assert_eq!(s.toggle(&id(1)), Err(expected));
        assert!(matches!(s.request_vote(),Err(e) if e==expected));
    }
    for kind in [PollKind::Paid, PollKind::Secret, PollKind::Unknown] {
        let mut o = observation(1);
        o.kind = kind;
        assert_eq!(
            PollState::new(o).unwrap().toggle(&id(1)),
            Err(Error::Unsupported)
        );
    }
    let mut o = observation(1);
    o.mode = Mode::Unknown;
    assert_eq!(
        PollState::new(o).unwrap().toggle(&id(1)),
        Err(Error::Unknown)
    );
    let mut o = observation(1);
    o.chosen = None;
    let mut s = PollState::new(o).unwrap();
    assert!(s.confirmed().is_none());
    assert_eq!(s.toggle(&id(1)), Err(Error::Unknown));
}

#[test]
fn single_multiple_and_explicit_retract() {
    let mut s = PollState::new(observation(1)).unwrap();
    assert!(matches!(s.request_vote(), Err(Error::Empty)));
    assert!(matches!(s.request_retract(), Err(Error::Unchanged)));
    s.toggle(&id(1)).unwrap();
    s.toggle(&id(2)).unwrap();
    assert!(s.selection() == [id(2)]);
    assert_eq!(s.toggle(&id(9)), Err(Error::Selection));
    let i = s.request_vote().unwrap();
    assert!(i.options() == [id(2)]);
    assert!(i.key() == observation(1).key);
    assert_eq!(i.observed_revision(), 1);
    assert!(s.may_dispatch(&i));
    s.take_dispatch(&i).unwrap();
    assert_eq!(s.take_dispatch(&i), Err(Error::Stale));
    assert!(!s.may_dispatch(&i));
    assert!(matches!(s.request_vote(), Err(Error::Busy)));
    assert_eq!(s.toggle(&id(3)), Err(Error::Busy));
    let mut o = observation(2);
    o.chosen = Some(vec![id(2)]);
    s.acknowledge(&i, o).unwrap();
    assert!(s.confirmed() == Some(&[id(2)][..]));
    assert!(!s.pending());
    assert!(matches!(s.request_vote(), Err(Error::Unchanged)));
    s.toggle(&id(2)).unwrap();
    assert!(matches!(s.request_vote(), Err(Error::Empty)));
    let retract = s.request_retract().unwrap();
    assert!(retract.options().is_empty());
    s.take_dispatch(&retract).unwrap();
    s.acknowledge(&retract, observation(3)).unwrap();
    assert!(s.confirmed() == Some(&[][..]));
    let mut o = observation(1);
    o.mode = Mode::Multiple;
    let mut m = PollState::new(o).unwrap();
    m.toggle(&id(3)).unwrap();
    m.toggle(&id(1)).unwrap();
    assert!(m.selection() == [id(1), id(3)]);
    m.toggle(&id(3)).unwrap();
    assert!(m.selection() == [id(1)]);
}

#[test]
fn revote_denied_or_unknown_does_not_authorize_changes() {
    for (revoting, e) in [
        (Revoting::Denied, Error::RevoteDenied),
        (Revoting::Unknown, Error::Unknown),
    ] {
        let mut o = observation(1);
        o.chosen = Some(vec![id(1)]);
        o.revoting = revoting;
        let mut s = PollState::new(o).unwrap();
        assert_eq!(s.toggle(&id(2)), Err(e));
        assert!(matches!(s.request_retract(),Err(err) if err==e));
    }
}

#[test]
fn identity_and_stale_cross_instance_responses_are_fenced() {
    let mut invalid = observation(1);
    invalid.key.account = 0;
    assert!(matches!(PollState::new(invalid), Err(Error::Identity)));
    for key in [
        PollKey {
            account: 2,
            ..observation(1).key
        },
        PollKey {
            generation: 8,
            ..observation(1).key
        },
        PollKey {
            peer: -45,
            ..observation(1).key
        },
        PollKey {
            message: 56,
            ..observation(1).key
        },
        PollKey {
            poll: 67,
            ..observation(1).key
        },
    ] {
        let mut a = PollState::new(observation(1)).unwrap();
        a.toggle(&id(1)).unwrap();
        let token = a.request_vote().unwrap();
        let mut wrong = observation(2);
        wrong.key = key;
        assert_eq!(a.observe(wrong), Err(Error::Stale));
        assert!(a.may_dispatch(&token));
    }
    let mut a = PollState::new(observation(1)).unwrap();
    a.toggle(&id(1)).unwrap();
    let token = a.request_vote().unwrap();
    let mut b = PollState::new(observation(1)).unwrap();
    b.toggle(&id(1)).unwrap();
    let other = b.request_vote().unwrap();
    assert_eq!(a.reject(&other), Err(Error::Stale));
    assert_eq!(a.acknowledge(&token, observation(1)), Err(Error::Stale));
    assert!(a.pending());
    a.reject(&token).unwrap();
    assert_eq!(a.reject(&token), Err(Error::Stale));
    assert!(!a.pending());
    assert!(a.selection().is_empty());
}

#[test]
fn fresh_updates_and_late_ack_do_not_duplicate_vote() {
    let mut s = PollState::new(observation(1)).unwrap();
    s.toggle(&id(3)).unwrap();
    let intent = s.request_vote().unwrap();
    s.take_dispatch(&intent).unwrap();
    assert_eq!(s.observe(observation(2)), Ok(Observed::Updated));
    assert!(s.pending());
    assert!(!s.may_dispatch(&intent));
    assert!(matches!(s.request_vote(), Err(Error::Busy)));
    let mut o = observation(3);
    o.chosen = Some(vec![id(3)]);
    assert_eq!(s.observe(o), Ok(Observed::ChoiceMatchesIntent));
    assert!(s.pending());
    assert!(matches!(s.request_vote(), Err(Error::Busy)));
    let mut terminal = observation(4);
    terminal.chosen = Some(vec![id(3)]);
    s.acknowledge(&intent, terminal).unwrap();
    assert!(!s.pending());
    assert!(s.confirmed() == Some(&[id(3)][..]));
    assert!(matches!(s.request_vote(), Err(Error::Unchanged)));
}

#[test]
fn refusal_conflict_and_ambiguous_delivery_never_retry_automatically() {
    let mut s = PollState::new(observation(1)).unwrap();
    s.toggle(&id(1)).unwrap();
    let first = s.request_vote().unwrap();
    s.take_dispatch(&first).unwrap();
    let mut o = observation(2);
    o.chosen = Some(vec![id(2)]);
    assert_eq!(s.acknowledge(&first, o), Err(Error::Conflict));
    assert!(s.confirmed() == Some(&[id(2)][..]));
    s.toggle(&id(3)).unwrap();
    let second = s.request_vote().unwrap();
    s.take_dispatch(&second).unwrap();
    s.mark_uncertain(&second).unwrap();
    assert!(s.uncertain());
    assert!(s.confirmed().is_none());
    assert!(matches!(s.request_vote(), Err(Error::Uncertain)));
    let mut o = observation(3);
    o.chosen = None;
    assert_eq!(s.observe(o), Ok(Observed::IneligiblePending));
    assert!(matches!(s.request_vote(), Err(Error::Uncertain)));
    assert_eq!(s.observe(observation(4)), Ok(Observed::Updated));
    assert!(matches!(s.request_vote(), Err(Error::Uncertain)));
    s.reject(&second).unwrap(); // definitive refusal, not timeout
    s.toggle(&id(1)).unwrap();
    let third = s.request_vote().unwrap();
    s.reject(&third).unwrap();
    assert!(s.selection().is_empty());
    assert!(!s.pending());
}

#[test]
fn closed_or_malformed_fresh_state_revokes_pending() {
    let mut s = PollState::new(observation(1)).unwrap();
    s.toggle(&id(2)).unwrap();
    let i = s.request_vote().unwrap();
    let mut o = observation(2);
    o.access = Access::Closed;
    assert_eq!(s.observe(o), Ok(Observed::IneligiblePending));
    assert!(matches!(s.request_vote(), Err(Error::Closed)));
    assert_eq!(s.reject(&i), Err(Error::Stale));
    let mut s = PollState::new(observation(1)).unwrap();
    s.toggle(&id(2)).unwrap();
    let i = s.request_vote().unwrap();
    let mut o = observation(2);
    o.options.push(id(1));
    assert_eq!(s.observe(o), Err(Error::Options));
    assert_eq!(s.access(), Access::Unknown);
    assert!(!s.pending());
    assert!(!s.may_dispatch(&i));
    assert!(matches!(s.request_vote(), Err(Error::Unknown)));
}

#[test]
fn unsent_intent_never_dispatches_after_new_observation_or_fake_ack() {
    let mut s = PollState::new(observation(1)).unwrap();
    s.toggle(&id(1)).unwrap();
    let token = s.request_vote().unwrap();
    let mut fake = observation(2);
    fake.chosen = Some(vec![id(1)]);
    assert_eq!(s.acknowledge(&token, fake), Err(Error::Stale));
    assert_eq!(s.observe(observation(2)), Ok(Observed::UnsentInvalidated));
    assert_eq!(s.take_dispatch(&token), Err(Error::Stale));
    let new = s.request_vote().unwrap();
    assert!(s.take_dispatch(&new).is_ok());
    assert_eq!(s.take_dispatch(&new), Err(Error::Stale));
}

#[test]
fn own_vote_confirmation_uses_opaque_ids_not_order_or_tap_index() {
    let mut o = observation(1);
    o.mode = Mode::Multiple;
    let mut s = PollState::new(o).unwrap();
    s.toggle(&id(1)).unwrap();
    s.toggle(&id(3)).unwrap();
    let i = s.request_vote().unwrap();
    s.take_dispatch(&i).unwrap();
    let mut o = observation(2);
    o.mode = Mode::Multiple;
    o.options.reverse();
    o.chosen = Some(vec![id(3), id(1)]);
    s.acknowledge(&i, o).unwrap();
    assert!(s.confirmed() == Some(&[id(3), id(1)][..]));
}

#[test]
fn ambiguous_a_cannot_be_overtaken_by_b_without_causal_terminal() {
    let mut s = PollState::new(observation(1)).unwrap();
    s.toggle(&id(1)).unwrap();
    let a = s.request_vote().unwrap();
    s.take_dispatch(&a).unwrap();
    s.mark_uncertain(&a).unwrap();
    s.observe(observation(2)).unwrap();
    assert!(s.pending());
    assert_eq!(s.toggle(&id(2)), Err(Error::Uncertain));
    let mut terminal = observation(3);
    terminal.chosen = Some(vec![id(1)]);
    s.acknowledge(&a, terminal).unwrap();
    s.toggle(&id(2)).unwrap();
    let b = s.request_vote().unwrap();
    s.take_dispatch(&b).unwrap();
    assert_eq!(s.acknowledge(&a, observation(4)), Err(Error::Stale));
    assert!(s.pending());
}
#[test]
fn external_matching_choice_is_not_terminal_and_permission_loss_redacts() {
    let mut s = PollState::new(observation(1)).unwrap();
    s.toggle(&id(1)).unwrap();
    let a = s.request_vote().unwrap();
    s.take_dispatch(&a).unwrap();
    let mut external = observation(2);
    external.chosen = Some(vec![id(1)]);
    s.observe(external).unwrap();
    assert!(s.pending());
    for (revision, access) in [(3, Access::Ineligible), (4, Access::Unknown)] {
        let mut o = observation(revision);
        o.access = access;
        o.chosen = Some(vec![id(1)]);
        s.observe(o).unwrap();
        assert!(s.confirmed().is_none());
        assert!(s.selection().is_empty());
        assert!(s.pending());
    }
    s.observe(observation(5)).unwrap();
    assert!(s.pending());
    assert!(s.toggle(&id(2)).is_err());
    s.reject(&a).unwrap();
    s.toggle(&id(2)).unwrap();
}
#[test]
fn unsupported_own_choice_is_not_exposed_even_if_supplied() {
    for kind in [PollKind::Secret, PollKind::Paid, PollKind::Unknown] {
        let mut o = observation(1);
        o.kind = kind;
        o.chosen = Some(vec![id(1)]);
        let s = PollState::new(o).unwrap();
        assert!(s.confirmed().is_none());
        assert!(s.selection().is_empty());
    }
}

#[test]
fn malformed_and_reopened_poll_keep_exact_fence_until_terminal_proof() {
    let mut s = PollState::new(observation(1)).unwrap();
    s.toggle(&id(1)).unwrap();
    let a = s.request_vote().unwrap();
    assert_eq!(s.mark_uncertain(&a), Err(Error::Stale));
    s.take_dispatch(&a).unwrap();
    let mut malformed = observation(2);
    malformed.options.push(id(1));
    assert_eq!(s.observe(malformed), Err(Error::Options));
    assert!(s.pending());
    assert!(s.uncertain());
    assert!(s.confirmed().is_none());
    let mut closed = observation(3);
    closed.access = Access::Closed;
    closed.chosen = Some(vec![id(1)]);
    assert_eq!(s.observe(closed), Ok(Observed::IneligiblePending));
    assert!(s.confirmed() == Some(&[id(1)][..]));
    assert!(s.pending());
    let mut reopen = observation(4);
    reopen.chosen = Some(vec![id(1)]);
    assert_eq!(s.observe(reopen), Ok(Observed::ChoiceMatchesIntent));
    assert!(s.pending());
    assert_eq!(s.toggle(&id(2)), Err(Error::Uncertain));
    // Terminal proof with unknown choice releases the execution fence but
    // must not authorize voting until authenticated own-vote data returns.
    let mut terminal = observation(5);
    terminal.chosen = None;
    assert_eq!(s.acknowledge(&a, terminal), Err(Error::Uncertain));
    assert!(!s.pending());
    assert_eq!(s.toggle(&id(2)), Err(Error::Unknown));
    s.observe(observation(6)).unwrap();
    s.toggle(&id(2)).unwrap();
}

#[test]
fn multiple_answer_quiz_and_unconfirmed_choice_remain_locked() {
    let mut invalid = observation(1);
    invalid.kind = PollKind::Quiz;
    invalid.mode = Mode::Multiple;
    invalid.chosen = Some(vec![id(1)]);
    let mut state = PollState::new(invalid).unwrap();
    assert!(state.confirmed().is_none());
    assert_eq!(state.toggle(&id(2)), Err(Error::Unsupported));
    let mut unknown = observation(1);
    unknown.kind = PollKind::Quiz;
    unknown.chosen = None;
    let mut state = PollState::new(unknown).unwrap();
    assert_eq!(state.toggle(&id(2)), Err(Error::Unknown));
}

#[test]
fn unchanged_option_after_poll_type_changes_does_not_confirm_the_old_intent() {
    let mut state = PollState::new(observation(1)).unwrap();
    state.toggle(&id(2)).unwrap();
    let intent = state.request_vote().unwrap();
    state.take_dispatch(&intent).unwrap();
    let mut quiz = observation(2);
    quiz.kind = PollKind::Quiz;
    quiz.chosen = Some(vec![id(2)]);
    assert_eq!(state.observe(quiz), Ok(Observed::Updated));
    let mut later = observation(3);
    later.kind = PollKind::Quiz;
    later.chosen = Some(vec![id(2)]);
    assert_eq!(state.acknowledge(&intent, later), Err(Error::Conflict));
}
