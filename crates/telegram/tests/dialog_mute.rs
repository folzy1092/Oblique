//! Pure synthetic dialog-mute tests; no account, RPC or system notification.
#[path = "../src/dialog_mute.rs"]
mod dialog_mute;

use dialog_mute::*;

fn at(seconds: i64) -> UnixTime {
    UnixTime::new(seconds).unwrap()
}

#[test]
fn known_inheritance_and_explicit_override_are_distinct() {
    let now = at(100);
    let category = Some(MuteSetting::Forever);
    let until = MuteSetting::Until(at(120));
    assert_eq!(
        DialogMute::Inherit.effective(category, now),
        MuteState::MutedForever
    );
    assert_eq!(
        DialogMute::Explicit(MuteSetting::Audible).effective(category, now),
        MuteState::Audible
    );
    assert_eq!(
        DialogMute::Explicit(until).effective(category, now),
        MuteState::MutedUntil(at(120))
    );
    assert_eq!(
        DialogMute::Explicit(MuteSetting::Forever).effective(Some(MuteSetting::Audible), now),
        MuteState::MutedForever
    );
    assert_eq!(
        DialogMute::Inherit.effective(Some(MuteSetting::Audible), now),
        MuteState::Audible
    );
}

#[test]
fn missing_snapshot_is_unknown_not_inherited_or_audible() {
    for category in [
        None,
        Some(MuteSetting::Audible),
        Some(MuteSetting::Forever),
        Some(MuteSetting::Until(at(120))),
    ] {
        assert_eq!(
            DialogMute::Unknown.effective(category, at(100)),
            MuteState::Unknown
        );
    }
    assert_eq!(
        DialogMute::Inherit.effective(None, at(100)),
        MuteState::Unknown
    );
    assert_eq!(
        DialogMute::Explicit(MuteSetting::Audible).effective(None, at(100)),
        MuteState::Audible
    );
    assert_eq!(
        DialogMute::Explicit(MuteSetting::Forever).effective(None, at(100)),
        MuteState::MutedForever
    );
    assert_eq!(MuteState::Unknown.is_muted(), None);
    assert_eq!(MuteState::Audible.is_muted(), Some(false));
    assert_eq!(MuteState::MutedForever.is_muted(), Some(true));
    assert_eq!(MuteState::MutedUntil(at(120)).is_muted(), Some(true));
}

#[test]
fn finite_expiry_is_exclusive_and_does_not_reset_override() {
    let finite = MuteSetting::Until(at(100));
    let explicit = DialogMute::Explicit(finite);
    assert_eq!(finite.effective(at(99)), MuteState::MutedUntil(at(100)));
    assert_eq!(finite.effective(at(100)), MuteState::Audible);
    assert_eq!(finite.effective(at(101)), MuteState::Audible);
    assert_eq!(
        explicit.effective(Some(MuteSetting::Forever), at(100)),
        MuteState::Audible
    );
    assert_eq!(explicit.effective(None, at(101)), MuteState::Audible);
    assert_eq!(
        DialogMute::Inherit.effective(Some(finite), at(99)),
        MuteState::MutedUntil(at(100))
    );
    assert_eq!(
        DialogMute::Inherit.effective(Some(finite), at(100)),
        MuteState::Audible
    );
}

#[test]
fn reset_returns_inheritance_not_explicit_unmute() {
    let now = at(100);
    for local in [
        DialogMute::Unknown,
        DialogMute::Inherit,
        DialogMute::Explicit(MuteSetting::Audible),
        DialogMute::Explicit(MuteSetting::Until(at(200))),
        DialogMute::Explicit(MuteSetting::Forever),
    ] {
        let reset = local.reset();
        assert_eq!(reset, DialogMute::Inherit);
        assert_eq!(reset.effective(None, now), MuteState::Unknown);
        assert_eq!(
            reset.effective(Some(MuteSetting::Forever), now),
            MuteState::MutedForever
        );
        assert_eq!(
            reset.effective(Some(MuteSetting::Audible), now),
            MuteState::Audible
        );
    }
}

#[test]
fn protocol_zero_finite_and_permanent_are_separate() {
    assert_eq!(MuteSetting::from_protocol(0), Ok(MuteSetting::Audible));
    assert_eq!(MuteSetting::from_protocol(1), Ok(MuteSetting::Until(at(1))));
    assert_eq!(
        MuteSetting::from_protocol(PROTOCOL_FOREVER - 1),
        Ok(MuteSetting::Until(at(PROTOCOL_FOREVER - 1)))
    );
    let forever = MuteSetting::from_protocol(PROTOCOL_FOREVER).unwrap();
    assert_eq!(forever, MuteSetting::Forever);
    assert_eq!(
        forever.effective(at(PROTOCOL_FOREVER)),
        MuteState::MutedForever
    );
    assert_eq!(forever.effective(at(i64::MAX)), MuteState::MutedForever);
    let finite = MuteSetting::from_protocol(PROTOCOL_FOREVER - 1).unwrap();
    assert_eq!(
        finite.effective(at(PROTOCOL_FOREVER - 2)),
        MuteState::MutedUntil(at(PROTOCOL_FOREVER - 1))
    );
    assert_eq!(
        finite.effective(at(PROTOCOL_FOREVER - 1)),
        MuteState::Audible
    );
}

#[test]
fn invalid_negative_and_out_of_range_values_are_errors() {
    for value in [i64::MIN, -1] {
        assert_eq!(UnixTime::new(value), Err(MuteError::NegativeTime));
        assert_eq!(
            MuteSetting::for_duration(at(0), value),
            Err(MuteError::NegativeDuration)
        );
    }
    for value in [i64::MIN, -1, PROTOCOL_FOREVER + 1, i64::MAX] {
        assert_eq!(
            MuteSetting::from_protocol(value),
            Err(MuteError::InvalidProtocolValue)
        );
    }
    assert_eq!(UnixTime::new(0), Ok(at(0)));
    assert_eq!(at(i64::MAX).seconds(), i64::MAX);
}

#[test]
fn duration_construction_checks_overflow_and_keeps_finite_max_distinct() {
    assert_eq!(
        MuteSetting::for_duration(at(100), 0),
        Ok(MuteSetting::Audible)
    );
    assert_eq!(
        MuteSetting::for_duration(at(100), 20),
        Ok(MuteSetting::Until(at(120)))
    );
    assert_eq!(
        MuteSetting::for_duration(at(i64::MAX - 1), 2),
        Err(MuteError::Overflow)
    );
    assert_eq!(
        MuteSetting::for_duration(at(i64::MAX), 1),
        Err(MuteError::Overflow)
    );
    assert_eq!(
        MuteSetting::for_duration(at(i64::MAX), 0),
        Ok(MuteSetting::Audible)
    );
    let finite = MuteSetting::for_duration(at(0), i64::MAX).unwrap();
    assert_eq!(finite, MuteSetting::Until(at(i64::MAX)));
    assert_eq!(
        finite.effective(at(i64::MAX - 1)),
        MuteState::MutedUntil(at(i64::MAX))
    );
    assert_eq!(finite.effective(at(i64::MAX)), MuteState::Audible);
    assert_eq!(
        MuteSetting::Forever.effective(at(i64::MAX)),
        MuteState::MutedForever
    );
    // Wire sentinel and local finite deadline do not alias.
    let local = MuteSetting::for_duration(at(PROTOCOL_FOREVER - 1), 1).unwrap();
    assert_eq!(local.effective(at(PROTOCOL_FOREVER)), MuteState::Audible);
    assert_eq!(
        MuteSetting::from_protocol(PROTOCOL_FOREVER)
            .unwrap()
            .effective(at(PROTOCOL_FOREVER)),
        MuteState::MutedForever
    );
}
