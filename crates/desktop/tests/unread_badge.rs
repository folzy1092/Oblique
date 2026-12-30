//! Synthetic tests for OB-UNREAD-01. No UI, accounts or network.
#[path = "../src/unread_badge.rs"]
mod unread_badge;

use unread_badge::*;

#[test]
fn zero_only_shows_dot_for_explicit_manual_mark() {
    for exact in [false, true] {
        assert_eq!(badge(0, None, exact), UnreadBadge::Hidden);
        assert_eq!(badge(0, Some(false), exact), UnreadBadge::Hidden);
        assert_eq!(badge(0, Some(true), exact), UnreadBadge::Dot);
    }
    assert!(!is_unread(0, None));
    assert!(!is_unread(0, Some(false)));
    assert!(is_unread(0, Some(true)));
    assert_eq!(UnreadState::new(Some(0), Some(true)).count(), Some(0));
}

#[test]
fn positive_count_is_never_incremented_or_replaced_by_manual_mark() {
    for mark in [None, Some(false), Some(true)] {
        for count in [1, 2, 9, 10, 99, 100, 998, 999] {
            assert!(is_unread(count, mark));
            for exact in [false, true] {
                assert_eq!(
                    badge(count, mark, exact),
                    UnreadBadge::Count(count.to_string())
                );
            }
        }
    }
}

#[test]
fn compact_boundary_matches_existing_dialog_and_maximum_count() {
    for mark in [None, Some(false), Some(true)] {
        assert_eq!(badge(999, mark, false), UnreadBadge::Count("999".into()));
        for count in [1000, 1001, 9_999, 10_000, 1_000_000, u32::MAX] {
            let state = UnreadState::new(Some(count), mark);
            assert_eq!(state.badge(false), UnreadBadge::Count("999+".into()));
            assert_eq!(state.badge(true), UnreadBadge::Count(count.to_string()));
            assert!(state.is_unread());
            assert_eq!(state.count(), Some(count));
        }
        assert_eq!(
            badge(u32::MAX, mark, true),
            UnreadBadge::Count("4294967295".into())
        );
    }
}

#[test]
fn unknown_count_does_not_promote_a_stale_mark_to_dot() {
    for mark in [None, Some(false), Some(true)] {
        let state = UnreadState::new(None, mark);
        assert_eq!(state.count(), None);
        assert!(!state.is_unread());
        assert_eq!(state.badge(false), UnreadBadge::Hidden);
        assert_eq!(state.badge(true), UnreadBadge::Hidden);
        let cleared = state.clear_mark();
        assert_eq!(cleared.count(), None);
        assert!(!cleared.is_unread());
        assert_eq!(cleared.badge(false), UnreadBadge::Hidden);
    }
}

#[test]
fn clear_manual_mark_does_not_clear_message_count_or_mutate_input() {
    let marked = UnreadState::new(Some(0), Some(true));
    let cleared = marked.clear_mark();
    assert_eq!(marked.badge(false), UnreadBadge::Dot);
    assert_eq!(cleared.count(), Some(0));
    assert_eq!(cleared.badge(false), UnreadBadge::Hidden);
    assert!(!cleared.is_unread());
    for count in [1, 999, 1000, u32::MAX] {
        let marked = UnreadState::new(Some(count), Some(true));
        let cleared = marked.clear_mark();
        assert_eq!(cleared.count(), Some(count));
        assert!(cleared.is_unread());
        assert_eq!(cleared.badge(false), marked.badge(false));
        assert_eq!(cleared.badge(true), marked.badge(true));
    }
}

#[test]
fn filter_and_badge_agree_over_all_representative_states() {
    for count in [
        None,
        Some(0),
        Some(1),
        Some(999),
        Some(1000),
        Some(u32::MAX),
    ] {
        for mark in [None, Some(false), Some(true)] {
            let state = UnreadState::new(count, mark);
            for exact in [false, true] {
                let rendered = state.badge(exact);
                assert_eq!(state.is_unread(), rendered != UnreadBadge::Hidden);
                if let Some(count) = count {
                    assert_eq!(is_unread(count, mark), state.is_unread());
                    assert_eq!(badge(count, mark, exact), rendered);
                }
            }
        }
    }
}
