// SPDX-License-Identifier: GPL-3.0-or-later
use oblique_telegram::{
    AccountId, PeerId, Scope,
    forum_history::{MAX_PAGES, PAGE_SIZE, Page, Pager, Row, Status, Target},
};
fn target() -> Target {
    Target {
        scope: Scope {
            account: AccountId(1),
            generation: 3,
        },
        peer: PeerId(-1_000_000_000_073),
        topic: 5,
    }
}
fn row(id: i32) -> Row {
    Row {
        id,
        date: 123,
        outgoing: false,
        text: format!("synthetic {id}"),
    }
}
fn page(ids: &[i32], omitted: usize, next: Option<i32>) -> Page {
    Page {
        rows: ids.iter().copied().map(row).collect(),
        omitted,
        next,
    }
}
#[test]
fn exact_target_and_serial_fence_stale_replies() {
    let mut p = Pager::default();
    let old = p.begin(target()).unwrap();
    let mut t = target();
    t.topic = 6;
    let current = p.begin(t).unwrap();
    assert!(current.serial > old.serial);
    assert!(!p.apply(old, page(&[12], 0, None)));
    assert!(p.rows().is_empty());
    let mut other = current;
    other.target.peer = PeerId(-1_000_000_000_074);
    assert!(!p.apply(other, page(&[12], 0, None)));
    assert!(p.apply(current, page(&[12], 0, None)));
    assert_eq!(p.rows()[0].id, 12);
    assert_eq!(p.status(), Status::Complete);
    assert!(!p.apply(current, page(&[14], 0, None)));
    p.clear();
    assert!(p.rows().is_empty());
    assert!(!p.apply(current, page(&[14], 0, None)));
}
#[test]
fn initial_and_more_are_explicit_and_raw_cursor_can_pass_omitted_rows() {
    let mut p = Pager::default();
    assert!(p.more().is_none());
    let k = p.begin(target()).unwrap();
    assert_eq!(k.before, 0);
    assert!(p.more().is_none());
    assert!(p.apply(k, page(&[100, 99], 2, Some(97))));
    assert_eq!(p.omitted(), 2);
    assert_eq!(p.status(), Status::More);
    let k = p.more().unwrap();
    assert_eq!(k.before, 97);
    assert!(p.more().is_none());
    assert!(p.apply(k, page(&[], 3, Some(94))));
    let k = p.more().unwrap();
    assert_eq!(k.before, 94);
    assert!(p.apply(k, page(&[93, 90], 0, None)));
    assert_eq!(
        p.rows().iter().map(|r| r.id).collect::<Vec<_>>(),
        [100, 99, 93, 90]
    );
    assert_eq!(p.omitted(), 5);
    assert!(p.more().is_none());
}
#[test]
fn malformed_projection_clears_previous_text_no_partial_publish() {
    for bad in [
        page(&[100], 0, None),
        page(&[80, 80], 0, None),
        page(&[70, 80], 0, None),
        page(&[5], 0, None),
        page(&[80], 0, Some(81)),
        page(&[], 0, Some(90)),
        page(&[80], PAGE_SIZE, None),
        page(&[80], 0, Some(100)),
    ] {
        let mut p = Pager::default();
        let a = p.begin(target()).unwrap();
        assert!(p.apply(a, page(&[101], 1, Some(100))));
        let b = p.more().unwrap();
        assert!(p.apply(b, bad));
        assert_eq!(p.status(), Status::Failed);
        assert!(p.rows().is_empty());
        assert!(p.more().is_none());
    }
}
#[test]
fn text_limits_and_control_bytes_are_fail_closed() {
    for text in [
        String::new(),
        "x\0y".into(),
        "abc\u{202e}def".into(),
        "😀".repeat(2049),
        "x".repeat(16385),
    ] {
        let mut p = Pager::default();
        let k = p.begin(target()).unwrap();
        let mut r = row(8);
        r.text = text;
        assert!(p.apply(
            k,
            Page {
                rows: vec![r],
                omitted: 0,
                next: None
            }
        ));
        assert_eq!(p.status(), Status::Failed);
        assert!(p.rows().is_empty());
    }
    let mut p = Pager::default();
    let k = p.begin(target()).unwrap();
    let mut r = row(8);
    r.text = "Привет\n世界 😀".into();
    assert!(p.apply(
        k,
        Page {
            rows: vec![r],
            omitted: 0,
            next: None
        }
    ));
    assert_eq!(p.rows()[0].text, "Привет\n世界 😀");
}
#[test]
fn page_limit_retains_checked_history_but_never_asks_another_page() {
    let mut p = Pager::default();
    let mut k = p.begin(target()).unwrap();
    for i in 0..MAX_PAGES {
        let id = 1000 - i as i32 * 40;
        let ids = (0..40).map(|d| id - d).collect::<Vec<_>>();
        assert!(p.apply(k, page(&ids, 0, Some(id - 39))));
        if i + 1 < MAX_PAGES {
            k = p.more().unwrap();
        }
    }
    assert_eq!(p.status(), Status::Limit);
    assert_eq!(p.rows().len(), PAGE_SIZE * MAX_PAGES);
    assert!(p.more().is_none());
}
#[test]
fn general_invalid_peer_or_old_account_never_starts() {
    let mut p = Pager::default();
    let mut t = target();
    t.topic = 1;
    assert!(p.begin(t).is_none());
    t = target();
    t.peer = PeerId(7);
    assert!(p.begin(t).is_none());
    let mut newer = target();
    newer.scope.generation += 1;
    p.begin(newer).unwrap();
    p.clear();
    assert!(p.begin(target()).is_none());
    let mut foreign = newer;
    foreign.scope.account = AccountId(2);
    assert!(p.begin(foreign).is_none());
}
#[test]
fn current_error_and_close_revoke_all_prior_rows() {
    let mut p = Pager::default();
    let k = p.begin(target()).unwrap();
    p.apply(k, page(&[99], 1, Some(98)));
    let n = p.more().unwrap();
    assert!(!p.fail(k));
    assert_eq!(p.rows().len(), 1);
    assert!(p.fail(n));
    assert_eq!(p.status(), Status::Failed);
    assert!(p.rows().is_empty());
    let k = p.begin(target()).unwrap();
    p.clear();
    assert!(!p.fail(k));
    assert!(!p.apply(k, page(&[9], 0, None)));
    assert!(p.rows().is_empty());
}
