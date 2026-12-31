//! Synthetic read-only contact projection tests. No network, contacts or vault.
pub use oblique_telegram::{AccountId, PeerId, Scope};
#[path = "../src/contact_projection.rs"]
mod contact_projection;
use contact_projection::*;

fn scope(account: u64, generation: u64) -> Scope {
    Scope {
        account: AccountId(account),
        generation,
    }
}

fn input(peer: i64, label: &str, listed: bool) -> ContactInput<'_> {
    ContactInput {
        peer: PeerId(peer),
        display_name: label,
        listed,
    }
}

fn start(model: &mut ContactProjection, scope: Scope) -> PageKey {
    assert!(model.activate(scope));
    model.begin(scope).unwrap()
}

fn ids(model: &ContactProjection, scope: Scope) -> Vec<i64> {
    model.rows(scope).iter().map(|row| row.peer.0).collect()
}

#[test]
fn projects_only_authoritative_contact_membership_and_sanitizes_display() {
    let a = scope(1, 1);
    let mut model = ContactProjection::default();
    let key = start(&mut model, a);
    let rows = [
        input(12, "  Борис\n  Тест  ", true),
        input(20, "\u{202e}Alpha\u{2069}", true),
        input(13, " ", true),
        input(-1, "Group", true),
        input(0, "Empty peer", true),
        input(i64::MAX, "Invalid peer", true),
        input(99, "Not a confirmed contact", false),
        input(12, "Conflicting duplicate", true),
    ];
    assert_eq!(model.status(a), Status::Loading);
    assert_eq!(model.apply(key, &rows, false), PageResult::Complete);
    assert_eq!(model.status(a), Status::Ready);
    assert_eq!(ids(&model, a), [20, 12, 13]);
    let rows = model.rows(a);
    assert_eq!(rows[0].name(), Some("Alpha"));
    assert_eq!(rows[1].name(), Some("Борис Тест"));
    assert_eq!(rows[2].name(), None);
}

#[test]
fn pages_assemble_atomically_and_duplicate_replays_do_not_modify_the_list() {
    let a = scope(1, 1);
    let mut model = ContactProjection::default();
    let first = start(&mut model, a);
    assert_eq!(first.scope(), a);
    assert!(first.request() > 0);
    assert_eq!(first.ordinal(), 1);
    let PageResult::More(second) = model.apply(first, &[input(1, "Zulu", true)], true) else {
        panic!("page must advance");
    };
    assert_eq!(second.scope(), a);
    assert_eq!(second.request(), first.request());
    assert_eq!(second.ordinal(), 2);
    assert!(model.rows(a).is_empty());
    assert_eq!(
        model.apply(first, &[input(9, "Stale", true)], false),
        PageResult::Stale
    );
    assert_eq!(
        model.apply(
            second,
            &[input(1, "Duplicate", true), input(2, "Able", true)],
            false
        ),
        PageResult::Complete
    );
    assert_eq!(ids(&model, a), [2, 1]);
    assert_eq!(model.rows(a)[1].name(), Some("Zulu"));
    assert_eq!(model.apply(second, &[], false), PageResult::Stale);
    assert_eq!(ids(&model, a), [2, 1]);
}

#[test]
fn empty_terminal_page_and_empty_intermediate_page_have_distinct_state() {
    let a = scope(1, 1);
    let mut model = ContactProjection::default();
    let first = start(&mut model, a);
    let PageResult::More(second) = model.apply(first, &[], true) else {
        panic!("empty projection is not a terminal page");
    };
    assert_eq!(model.status(a), Status::Loading);
    assert_eq!(model.apply(second, &[], false), PageResult::Complete);
    assert_eq!(model.status(a), Status::Ready);
    assert!(model.rows(a).is_empty());
}

#[test]
fn scope_switch_and_aba_reject_old_pages_and_clear_previous_rows() {
    let a = scope(1, 1);
    let b = scope(2, 2);
    let a_again = scope(1, 3);
    let mut model = ContactProjection::default();
    let old = start(&mut model, a);
    assert_eq!(
        model.apply(old, &[input(7, "Account A", true)], false),
        PageResult::Complete
    );
    let b_page = start(&mut model, b);
    assert!(model.rows(a).is_empty());
    assert_eq!(model.status(a), Status::Inactive);
    assert!(!model.activate(a));
    assert_eq!(
        model.apply(old, &[input(7, "Stale A", true)], false),
        PageResult::Stale
    );
    assert_eq!(
        model.apply(b_page, &[input(7, "Account B", true)], false),
        PageResult::Complete
    );
    let new = start(&mut model, a_again);
    assert!(model.rows(b).is_empty());
    assert_eq!(model.apply(b_page, &[], false), PageResult::Stale);
    assert_eq!(
        model.apply(new, &[input(7, "Account A new", true)], false),
        PageResult::Complete
    );
    assert_eq!(model.rows(a_again)[0].name(), Some("Account A new"));
    assert!(!model.deactivate(b));
    assert!(model.deactivate(a_again));
    assert!(!model.activate(a_again));
    assert!(model.rows(a_again).is_empty());
}

#[test]
fn a_new_refresh_cancels_the_old_request_and_failures_are_not_ready_empty_results() {
    let a = scope(1, 1);
    let mut model = ContactProjection::default();
    let first = start(&mut model, a);
    let new = model.begin(a).unwrap();
    assert_ne!(first, new);
    assert!(!model.fail(first));
    assert_eq!(
        model.apply(first, &[input(1, "Stale", true)], false),
        PageResult::Stale
    );
    assert!(model.fail(new));
    assert_eq!(model.status(a), Status::Failed);
    assert!(model.rows(a).is_empty());
    assert_eq!(model.apply(new, &[], false), PageResult::Stale);
    let retry = model.begin(a).unwrap();
    assert_eq!(model.apply(retry, &[], false), PageResult::Complete);
    assert_eq!(model.status(a), Status::Ready);
}

#[test]
fn bounds_are_hard_and_partial_results_are_not_published() {
    let a = scope(1, 1);
    let mut model = ContactProjection::new(2);
    let first = start(&mut model, a);
    let PageResult::More(second) =
        model.apply(first, &[input(1, "A", true), input(2, "B", true)], true)
    else {
        panic!("page must advance");
    };
    assert_eq!(
        model.apply(second, &[input(3, "C", true)], false),
        PageResult::Limit
    );
    assert_eq!(model.status(a), Status::Failed);
    assert!(model.rows(a).is_empty());

    let key = model.begin(a).unwrap();
    let rows = vec![input(1, "Duplicate", true); MAX_PAGE_ROWS + 1];
    assert_eq!(model.apply(key, &rows, false), PageResult::Limit);
    assert_eq!(model.status(a), Status::Failed);
}

#[test]
fn bounded_page_count_stops_nonprogressing_transport_even_with_empty_pages() {
    let a = scope(1, 1);
    let mut model = ContactProjection::default();
    let mut key = start(&mut model, a);
    for _ in 1..MAX_PAGES {
        let PageResult::More(next) = model.apply(key, &[], true) else {
            panic!("within budget");
        };
        key = next;
    }
    assert_eq!(model.apply(key, &[], true), PageResult::Limit);
    assert_eq!(model.status(a), Status::Failed);
}

#[test]
fn long_unicode_display_is_bounded_and_equal_labels_have_stable_peer_order() {
    let a = scope(1, 1);
    let mut model = ContactProjection::default();
    let key = start(&mut model, a);
    let long = "🎵".repeat(10_000);
    assert_eq!(
        model.apply(
            key,
            &[
                input(3, "same", true),
                input(1, "Same", true),
                input(2, &long, true)
            ],
            false
        ),
        PageResult::Complete
    );
    assert_eq!(ids(&model, a), [1, 3, 2]);
    assert_eq!(
        model.rows(a)[2].name().unwrap().chars().count(),
        MAX_NAME_CHARS
    );
}

#[test]
fn rejects_invalid_scope_and_preserves_a_valid_active_scope() {
    let a = scope(1, 1);
    let mut model = ContactProjection::default();
    assert!(!model.activate(scope(0, 100)));
    assert!(!model.activate(scope(101, 100)));
    assert!(!model.activate(scope(1, 0)));
    let key = start(&mut model, a);
    assert!(model.activate(a));
    assert!(model.begin(scope(2, 2)).is_none());
    assert_eq!(model.apply(key, &[], false), PageResult::Complete);
}

#[test]
fn one_confirmed_change_keeps_the_order_the_limits_and_the_scope() {
    let a = scope(1, 1);
    let other = scope(1, 2);
    let mut model = ContactProjection::default();
    // There is nothing to change before a complete list.
    assert!(!model.put(a, input(1, "Анна", true)));
    let key = start(&mut model, a);
    assert!(!model.put(a, input(1, "Анна", true)));
    assert!(!model.remove(a, PeerId(1)));
    let rows = [
        input(1, "Анна", true),
        input(3, "Вера", true),
        input(4, "", true),
    ];
    assert_eq!(model.apply(key, &rows, false), PageResult::Complete);

    assert!(model.put(a, input(2, " борис\n", true)));
    assert_eq!(ids(&model, a), [1, 2, 3, 4]);
    assert_eq!(model.rows(a)[1].name(), Some("борис"));
    // A new name moves the same row. An unknown one goes to the end.
    assert!(model.put(a, input(1, "Яна", true)));
    assert_eq!(ids(&model, a), [2, 3, 1, 4]);
    assert!(model.put(a, input(2, "\u{202e}", true)));
    assert_eq!(ids(&model, a), [3, 1, 2, 4]);

    for refused in [
        input(9, "Не контакт", false),
        input(-9, "Группа", true),
        input(0, "Никто", true),
    ] {
        assert!(!model.put(a, refused));
    }
    assert!(!model.put(other, input(9, "Чужой", true)));
    assert!(!model.remove(other, PeerId(1)));
    assert!(!model.remove(a, PeerId(9)));
    assert_eq!(ids(&model, a), [3, 1, 2, 4]);
    assert!(model.remove(a, PeerId(1)));
    assert!(!model.remove(a, PeerId(1)));
    assert_eq!(ids(&model, a), [3, 2, 4]);
    assert_eq!(model.status(a), Status::Ready);
}

#[test]
fn a_full_list_accepts_a_new_name_but_not_one_more_person() {
    let a = scope(1, 1);
    let mut model = ContactProjection::new(2);
    let key = start(&mut model, a);
    let rows = [input(1, "Анна", true), input(2, "Вера", true)];
    assert_eq!(model.apply(key, &rows, false), PageResult::Complete);
    assert!(!model.put(a, input(3, "Борис", true)));
    assert_eq!(ids(&model, a), [1, 2]);
    assert!(model.put(a, input(1, "Яна", true)));
    assert_eq!(ids(&model, a), [2, 1]);
}
