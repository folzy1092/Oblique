// SPDX-License-Identifier: GPL-3.0-or-later
//! Pure directory/model tests. No network, authorization, accounts or real metadata.
pub use oblique_telegram::{AccountId, PeerId, Scope};
#[path = "../src/forum_topics.rs"]
mod forum_topics;
use forum_topics::*;

const FORUM: PeerId = PeerId(-1_000_000_000_010);
const OTHER: PeerId = PeerId(-1_000_000_000_011);

fn scope(slot: u64, generation: u64) -> Scope {
    Scope {
        account: AccountId(slot),
        generation,
    }
}
fn cursor(id: i32) -> TopicCursor {
    TopicCursor {
        offset_date: 100 + id,
        offset_id: 50 + id,
        offset_topic: id,
        order_by_create_date: false,
    }
}
fn row(id: i32, title: &str) -> TopicItem {
    TopicItem::Visible(TopicRow {
        id,
        title: title.into(),
        closed: false,
        pinned: false,
    })
}
fn page(items: Vec<TopicItem>, tail: Option<i32>) -> TopicPage {
    TopicPage {
        items,
        continuation: tail.map(cursor),
    }
}
fn ids(p: &TopicPager) -> Vec<i32> {
    p.rows().iter().map(|r| r.id).collect()
}

#[test]
fn explicit_paging_preserves_server_order_flags_and_one_inflight_request() {
    let a = scope(1, 1);
    let mut p = TopicPager::default();
    let first = p.begin(a, FORUM).unwrap();
    assert!(p.target() == Some((a, FORUM)));
    assert_eq!(p.status(), TopicStatus::Loading);
    assert!(p.request_more().is_none());
    assert_eq!(first.cursor, TopicCursor::default());
    let closed = TopicItem::Visible(TopicRow {
        id: 8,
        title: "Тема\u{202e} первая".into(),
        closed: true,
        pinned: true,
    });
    assert!(p.apply(first, page(vec![closed, row(2, "Открыта")], Some(2))));
    assert_eq!(p.status(), TopicStatus::More);
    assert_eq!(ids(&p), [8, 2]);
    assert!(p.rows()[0].pinned && p.rows()[0].closed);
    assert_eq!(p.rows()[0].title, "Тема первая");
    let second = p.request_more().unwrap();
    assert_eq!(second.cursor, cursor(2));
    assert_ne!(second.request, first.request);
    assert!(!p.apply(first, page(vec![], None)));
    assert!(p.apply(
        second,
        page(vec![row(2, "Новое имя"), row(1, "Общая")], None)
    ));
    assert_eq!(ids(&p), [8, 2, 1]);
    assert_eq!(p.rows()[1].title, "Новое имя");
    assert_eq!(p.status(), TopicStatus::Complete);
    assert!(p.request_more().is_none());
}

#[test]
fn tombstones_unavailable_and_hidden_general_dominate_visible_duplicates() {
    let mut p = TopicPager::default();
    let first = p.begin(scope(1, 1), FORUM).unwrap();
    p.apply(first, page(vec![row(3, "A"), row(1, "General")], Some(1)));
    let second = p.request_more().unwrap();
    p.apply(
        second,
        page(
            vec![
                TopicItem::Unavailable(1),
                TopicItem::Unavailable(3),
                row(1, "Cannot reappear in same refresh"),
                row(4, "Okay"),
            ],
            Some(4),
        ),
    );
    let third = p.request_more().unwrap();
    p.apply(
        third,
        page(vec![row(3, "No"), TopicItem::Unavailable(4)], None),
    );
    assert!(p.rows().is_empty());
    assert_eq!(p.status(), TopicStatus::Complete);
    let fresh = p.begin(scope(1, 1), FORUM).unwrap();
    p.apply(fresh, page(vec![row(1, "Restored by fresh fetch")], None));
    assert_eq!(ids(&p), [1]);
}

#[test]
fn filter_only_page_can_have_more_and_empty_response_can_end() {
    let mut p = TopicPager::default();
    let k = p.begin(scope(3, 10), FORUM).unwrap();
    assert!(p.apply(k, page(vec![TopicItem::Unavailable(1)], Some(1))));
    assert!(p.rows().is_empty());
    assert_eq!(p.status(), TopicStatus::More);
    let next = p.request_more().unwrap();
    p.apply(next, page(vec![], None));
    assert_eq!(p.status(), TopicStatus::Complete);
}

#[test]
fn stale_replies_cannot_fail_publish_or_repopulate_after_switch_and_reopen() {
    let mut p = TopicPager::default();
    let a = scope(1, 10);
    let b = scope(2, 11);
    let first = p.begin(a, FORUM).unwrap();
    let other = p.begin(a, OTHER).unwrap();
    assert!(!p.fail(first));
    assert!(!p.apply(first, page(vec![row(1, "Private")], None)));
    p.clear();
    let again = p.begin(a, FORUM).unwrap();
    assert_ne!(again.request, first.request);
    assert!(!p.apply(other, page(vec![row(1, "Other")], None)));
    let current = p.begin(b, FORUM).unwrap();
    assert!(p.begin(a, FORUM).is_none());
    assert!(p.begin(scope(1, 11), FORUM).is_none());
    assert!(!p.apply(again, page(vec![row(1, "Old")], None)));
    assert!(p.apply(current, page(vec![row(2, "Fresh")], None)));
    assert_eq!(ids(&p), [2]);
    p.clear();
    assert!(p.rows().is_empty());
    assert!(p.target().is_none());
    assert_eq!(p.status(), TopicStatus::Idle);
    assert!(!p.apply(current, page(vec![row(2, "Replayed")], None)));
}

#[test]
fn invalid_scopes_nonforum_identifiers_and_mismatched_completions_are_rejected() {
    let mut p = TopicPager::default();
    for a in [scope(0, 1), scope(101, 1), scope(1, 0)] {
        assert!(p.begin(a, FORUM).is_none());
    }
    for peer in [
        PeerId(7),
        PeerId(-7),
        PeerId(-1_000_000_000_000),
        PeerId(i64::MIN),
    ] {
        assert!(p.begin(scope(100, 1), peer).is_none());
    }
    let k = p.begin(scope(100, 1), FORUM).unwrap();
    for wrong in [
        PageKey { peer: OTHER, ..k },
        PageKey {
            scope: scope(2, 2),
            ..k
        },
        PageKey {
            cursor: cursor(2),
            ..k
        },
        PageKey {
            request: k.request + 1,
            ..k
        },
    ] {
        assert!(!p.apply(wrong, page(vec![row(7, "wrong")], None)));
    }
    assert!(p.fail(k));
    assert_eq!(p.status(), TopicStatus::Failed);
    assert!(p.rows().is_empty());
    assert!(!p.apply(k, page(vec![row(9, "late")], None)));
    assert!(p.begin(scope(100, 1), FORUM).is_some());
}

#[test]
fn same_or_looped_or_invalid_cursor_cannot_loop_show_even_partial_results() {
    for repeat in [true, false] {
        let mut p = TopicPager::default();
        let k = p.begin(scope(1, 1), FORUM).unwrap();
        p.apply(k, page(vec![row(1, "A")], Some(1)));
        let k = p.request_more().unwrap();
        p.apply(k, page(vec![row(2, "B")], Some(2)));
        let k = p.request_more().unwrap();
        let bad = if repeat {
            cursor(1)
        } else {
            TopicCursor {
                offset_date: 0,
                ..cursor(3)
            }
        };
        p.apply(
            k,
            TopicPage {
                items: vec![],
                continuation: Some(bad),
            },
        );
        assert_eq!(p.status(), TopicStatus::Failed);
        assert!(p.rows().is_empty());
        assert!(p.request_more().is_none());
    }
}

#[test]
fn labels_are_bounded_and_invalid_titles_revoke_previously_visible_rows() {
    let mut p = TopicPager::default();
    let k = p.begin(scope(1, 1), FORUM).unwrap();
    p.apply(
        k,
        page(
            vec![
                row(1, "  Русская\n\t тема "),
                row(2, &"文".repeat(900)),
                row(3, "visible"),
                row(3, "\u{2069}\r\u{0}  "),
                row(4, &"x".repeat(4097)),
            ],
            None,
        ),
    );
    assert_eq!(ids(&p), [1, 2]);
    assert_eq!(p.rows()[0].title, "Русская тема");
    assert_eq!(p.rows()[1].title.chars().count(), 128);
    let k = p.begin(scope(1, 1), FORUM).unwrap();
    p.apply(k, page(vec![row(0, "Invalid")], None));
    assert_eq!(p.status(), TopicStatus::Failed);
    assert!(p.rows().is_empty());
}

#[test]
fn oversized_page_fails_without_retaining_its_partial_rows() {
    let mut p = TopicPager::default();
    let k = p.begin(scope(1, 1), FORUM).unwrap();
    p.apply(
        k,
        page(
            (0..=MAX_PAGE_ROWS)
                .map(|i| row(i as i32 + 1, "fake"))
                .collect(),
            None,
        ),
    );
    assert!(p.rows().is_empty());
    assert_eq!(p.status(), TopicStatus::Limit);
}

#[test]
fn repeated_requests_and_hidden_ids_have_limits_even_without_any_visible_rows() {
    let mut p = TopicPager::default();
    let mut k = p.begin(scope(1, 1), FORUM).unwrap();
    for i in 1..=MAX_PAGES {
        p.apply(
            k,
            page(vec![TopicItem::Unavailable(i as i32)], Some(i as i32)),
        );
        if i < MAX_PAGES {
            k = p.request_more().unwrap();
        }
    }
    assert_eq!(p.status(), TopicStatus::Limit);
    k = p.begin(scope(1, 1), FORUM).unwrap();
    for i in 0..=MAX_TOPICS / MAX_PAGE_ROWS {
        let start = (i * MAX_PAGE_ROWS + 1) as i32;
        let end = start + MAX_PAGE_ROWS as i32;
        p.apply(
            k,
            page(
                (start..end).map(TopicItem::Unavailable).collect(),
                Some(end - 1),
            ),
        );
        if i < MAX_TOPICS / MAX_PAGE_ROWS {
            k = p.request_more().unwrap();
        }
    }
    assert_eq!(p.status(), TopicStatus::Limit);
}

#[test]
fn short_pages_retain_partial_rows_and_honor_revocation_on_last_page() {
    let a = scope(1, 1);
    let mut p = TopicPager::default();
    let mut k = p.begin(a, FORUM).unwrap();
    for i in 1..=MAX_PAGES {
        let mut items = vec![row(i as i32, "Тема")];
        if i == MAX_PAGES {
            items.push(TopicItem::Unavailable(1));
        }
        assert!(p.apply(k, page(items, Some(i as i32))));
        if i < MAX_PAGES {
            k = p.request_more().unwrap();
        }
    }
    assert_eq!(p.status(), TopicStatus::Limit);
    assert_eq!(ids(&p), (2..=MAX_PAGES as i32).collect::<Vec<_>>());
    assert_eq!(p.target(), Some((a, FORUM)));
    assert!(p.request_more().is_none());
    assert!(!p.apply(k, page(vec![row(1, "Stale")], None)));
}

#[test]
fn topic_cap_applies_tombstones_after_overflow_and_does_not_hide_error() {
    for bad in [false, true] {
        let mut p = TopicPager::default();
        let mut k = p.begin(scope(1, 1), FORUM).unwrap();
        for start in (0..MAX_TOPICS).step_by(MAX_PAGE_ROWS) {
            let end = (start + MAX_PAGE_ROWS).min(MAX_TOPICS);
            let items = (start..end).map(|id| row(id as i32 + 1, "Тема")).collect();
            p.apply(k, page(items, Some(end as i32)));
            k = p.request_more().unwrap();
        }
        let mut items = vec![
            row(MAX_TOPICS as i32 + 1, "Full"),
            TopicItem::Unavailable(1),
            row(1, "Hidden"),
        ];
        if bad {
            items.push(TopicItem::Unavailable(0));
        }
        p.apply(k, page(items, None));
        if bad {
            assert_eq!(p.status(), TopicStatus::Failed);
            assert!(p.rows().is_empty());
        } else {
            assert_eq!(p.status(), TopicStatus::Limit);
            assert_eq!(ids(&p), (2..=MAX_TOPICS as i32).collect::<Vec<_>>());
        }
        assert!(p.request_more().is_none());
    }
}

#[test]
fn nonprinting_only_titles_disappear_but_emoji_joiners_and_modifiers_survive() {
    let mut p = TopicPager::default();
    let k = p.begin(scope(1, 1), FORUM).unwrap();
    p.apply(
        k,
        page(
            vec![
                row(1, "\u{200d}\u{fe0f}"),
                row(2, "\u{2062}"),
                row(3, "\u{034f}\u{0301}"),
                row(4, " 👩🏽‍💻\u{fe0f} "),
                row(5, "'"),
                row(6, "\u{3164}"),
            ],
            None,
        ),
    );
    assert_eq!(ids(&p), [4, 5]);
    assert_eq!(p.rows()[0].title, "👩🏽‍💻\u{fe0f}");
    assert_eq!(p.rows()[1].title, "'");
}

#[test]
fn changing_order_mode_cannot_continue_the_same_snapshot() {
    let mut p = TopicPager::default();
    let k = p.begin(scope(1, 1), FORUM).unwrap();
    let first = TopicCursor {
        order_by_create_date: true,
        ..cursor(1)
    };
    p.apply(
        k,
        TopicPage {
            items: vec![row(1, "A")],
            continuation: Some(first),
        },
    );
    let k = p.request_more().unwrap();
    assert_eq!(k.cursor, first);
    p.apply(k, page(vec![row(2, "B")], Some(2)));
    assert_eq!(p.status(), TopicStatus::Failed);
    assert!(p.rows().is_empty());
}

#[test]
fn rejects_monoforums_and_id_holes_at_both_ordinary_channel_boundaries() {
    let a = scope(1, 1);
    for id in [-1_000_000_000_001_i64, -1_997_852_516_352] {
        assert!(valid_target(a, PeerId(id)));
        assert_eq!(
            ordinary_channel_id(PeerId(id)),
            Some(-id - 1_000_000_000_000)
        );
    }
    for id in [
        -1_000_000_000_000,
        -1_997_852_516_353,
        -2_002_147_483_649,
        i64::MIN,
    ] {
        assert!(!valid_target(a, PeerId(id)));
        assert_eq!(ordinary_channel_id(PeerId(id)), None);
    }
}
