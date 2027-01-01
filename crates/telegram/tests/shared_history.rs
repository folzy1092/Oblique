//! Synthetic scoped search/pager and label projection contract. The Wire
//! adapter requires shared module registration + native Telegram fixture CI.
#[path = "../src/shared_history.rs"]
mod shared_history;
use shared_history::*;

const KEY: Key = Key {
    slot: 1,
    generation: 2,
    peer: 20,
    revision: 3,
};
fn current() -> Current {
    Current {
        key: KEY,
        admission: Admission::Allowed,
    }
}
fn pager(kind: Kind) -> Pager {
    Pager::new(current(), kind).unwrap()
}
fn request(p: &mut Pager) -> Request {
    p.request(current()).unwrap().unwrap()
}
fn row(id: i32, label: Option<Label>) -> RawRow {
    RawRow {
        peer: Some(KEY.peer),
        id,
        label,
    }
}
fn file(id: i32) -> RawRow {
    row(id, Label::file("note.txt"))
}
fn complete(rows: Vec<RawRow>) -> RawPage {
    RawPage {
        rows,
        extent: Extent::Complete,
    }
}
fn slice(rows: Vec<RawRow>, count: i32, inexact: bool) -> RawPage {
    RawPage {
        rows,
        extent: Extent::Slice { count, inexact },
    }
}

#[test]
fn host_only_literal_links_never_paths_or_credentials() {
    for (input, expected) in [
        (
            "look (https://EXAMPLE.com:443/a?secret=x#private)",
            "example.com",
        ),
        ("www.example.org/page", "www.example.org"),
        ("t.me/channel/12", "t.me"),
        (
            "https://xn--e1afmkfd.xn--p1ai/path",
            "xn--e1afmkfd.xn--p1ai",
        ),
    ] {
        assert_eq!(Label::link(input).unwrap().text(), expected);
    }
    for input in [
        "https://person:pass@example.com/private",
        "https://someone@example.com/",
        "https://example.com:bad/",
        "https://example..com/",
        "https://-bad.com/",
        "https://host%2f.com",
        "file:///private.txt",
        "https://example.com\u{202e}/secret",
        "example.com",
        "https://localhost/",
    ] {
        assert!(
            Label::link(input).is_none(),
            "unsafe label must be withheld"
        );
    }
}
#[test]
fn file_label_matches_narrow_existing_admission_no_path() {
    for name in ["hello.txt", "Фото-1.png", "A B.jpeg", "sample.jpg"] {
        assert_eq!(Label::file(name).unwrap().text(), name);
    }
    for name in [
        "../note.txt",
        "C:\\secret.txt",
        "a/b.txt",
        "a.exe.txt",
        " a.txt",
        "a.pdf",
        "a\u{202e}.txt",
        ".txt",
    ] {
        assert!(Label::file(name).is_none());
    }
}
#[test]
fn unknown_or_denied_direct_scope_never_admits() {
    for admission in [Admission::Denied, Admission::Unknown] {
        assert!(
            Pager::new(
                Current {
                    admission,
                    ..current()
                },
                Kind::File
            )
            .is_err()
        );
    }
    for key in [
        Key { slot: 0, ..KEY },
        Key { slot: 101, ..KEY },
        Key { peer: -10, ..KEY },
        Key { revision: 0, ..KEY },
    ] {
        assert!(Pager::new(Current { key, ..current() }, Kind::Link).is_err());
    }
}
#[test]
fn explicit_request_and_raw_cursor_even_if_every_row_hidden() {
    let mut p = pager(Kind::File);
    assert_eq!(p.status(), Status::Initial);
    let first = request(&mut p);
    assert_eq!(first.offset(), 0);
    assert_eq!(first.limit(), PAGE_LIMIT);
    assert!(matches!(p.request(current()), Err(Error::Busy)));
    p.accept(
        &first,
        current(),
        slice(vec![row(101, None), row(100, None)], 10, false),
    )
    .unwrap();
    assert_eq!(p.status(), Status::NoVisible { more: true });
    assert!(p.view(current()).unwrap().is_empty());
    let next = request(&mut p);
    assert_eq!(next.offset(), 100);
    p.accept(&next, current(), complete(vec![file(99), file(98)]))
        .unwrap();
    assert_eq!(p.status(), Status::Results { more: false });
    assert_eq!(
        p.view(current())
            .unwrap()
            .iter()
            .map(Hit::id)
            .collect::<Vec<_>>(),
        vec![99, 98]
    );
    assert!(p.request(current()).unwrap().is_none());
}
#[test]
fn duplicates_hidden_conflicts_and_reordering_are_normalized() {
    let mut p = pager(Kind::File);
    let r = request(&mut p);
    p.accept(
        &r,
        current(),
        slice(
            vec![
                file(12),
                file(20),
                file(12),
                row(20, None),
                row(11, Label::file("other.txt")),
                file(11),
                row(10, None),
                file(19),
            ],
            9,
            false,
        ),
    )
    .unwrap();
    let hits = p.view(current()).unwrap();
    assert_eq!(hits.iter().map(Hit::id).collect::<Vec<_>>(), vec![19, 12]);
    assert_eq!(hits[0].label(), "note.txt");
    assert_eq!(request(&mut p).offset(), 10);
}
#[test]
fn empty_no_visible_and_inexact_or_stalled_are_distinct() {
    let mut p = pager(Kind::File);
    let r = request(&mut p);
    p.accept(&r, current(), slice(vec![], 0, false)).unwrap();
    assert_eq!(p.status(), Status::Empty);
    let mut p = pager(Kind::File);
    let r = request(&mut p);
    p.accept(&r, current(), complete(vec![row(4, None)]))
        .unwrap();
    assert_eq!(p.status(), Status::NoVisible { more: false });
    let mut p = pager(Kind::File);
    let r = request(&mut p);
    assert_eq!(
        p.accept(&r, current(), slice(vec![], 0, true)),
        Err(Error::Stalled)
    );
    assert_eq!(p.status(), Status::Failed(Error::Stalled));
    let mut p = pager(Kind::File);
    let r = request(&mut p);
    p.accept(&r, current(), slice(vec![file(4)], 1, true))
        .unwrap();
    assert_eq!(p.status(), Status::Results { more: true });
    let r = request(&mut p);
    p.accept(&r, current(), complete(vec![])).unwrap();
    assert_eq!(p.status(), Status::End);
}
#[test]
fn page_bound_scope_and_wrong_filter_fail_closed() {
    for page in [
        complete((1..=PAGE_LIMIT + 1).map(file).collect()),
        complete(vec![RawRow {
            peer: Some(21),
            id: 1,
            label: Label::file("x.txt"),
        }]),
        complete(vec![RawRow {
            peer: None,
            id: 1,
            label: None,
        }]),
        complete(vec![file(0)]),
        complete(vec![row(2, Label::link("https://example.com"))]),
        slice(vec![file(1)], 0, false),
        slice(vec![], -1, false),
    ] {
        let mut p = pager(Kind::File);
        let r = request(&mut p);
        assert_eq!(p.accept(&r, current(), page), Err(Error::Protocol));
        assert!(p.view(current()).unwrap().is_empty());
    }
}
#[test]
fn repeated_cursor_is_not_a_valid_empty_page_or_infinite_loop() {
    let mut p = pager(Kind::File);
    let r = request(&mut p);
    p.accept(&r, current(), slice(vec![file(20)], 3, false))
        .unwrap();
    let next = request(&mut p);
    assert_eq!(
        p.accept(&next, current(), slice(vec![file(20)], 3, false)),
        Err(Error::Stalled)
    );
    let retry = request(&mut p);
    assert_eq!(retry.offset(), 20);
    p.accept(&retry, current(), complete(vec![file(20), file(19)]))
        .unwrap();
    assert_eq!(
        p.view(current())
            .unwrap()
            .iter()
            .map(Hit::id)
            .collect::<Vec<_>>(),
        vec![19]
    );
}
#[test]
fn stale_reply_and_foreign_panel_cannot_replace_current_page() {
    let mut a = pager(Kind::File);
    let old = request(&mut a);
    let mut b = pager(Kind::File);
    let live = request(&mut b);
    assert_eq!(
        b.accept(&old, current(), complete(vec![file(9)])),
        Err(Error::Stale)
    );
    assert_eq!(b.status(), Status::Loading);
    b.accept(&live, current(), slice(vec![file(5)], 2, false))
        .unwrap();
    let next = request(&mut b);
    assert_eq!(
        b.accept(&live, current(), complete(vec![file(4)])),
        Err(Error::Stale)
    );
    assert_eq!(b.status(), Status::Loading);
    b.accept(&next, current(), complete(vec![file(3)])).unwrap();
    assert_eq!(b.view(current()).unwrap()[0].id(), 3);
}
#[test]
fn account_peer_revision_permission_change_drops_labels_and_jump() {
    let invalid = [
        Current {
            key: Key { slot: 2, ..KEY },
            ..current()
        },
        Current {
            key: Key {
                generation: 3,
                ..KEY
            },
            ..current()
        },
        Current {
            key: Key { revision: 5, ..KEY },
            ..current()
        },
        Current {
            key: Key { peer: 21, ..KEY },
            ..current()
        },
        Current {
            key: Key { revision: 4, ..KEY },
            ..current()
        },
        Current {
            admission: Admission::Denied,
            ..current()
        },
        Current {
            admission: Admission::Unknown,
            ..current()
        },
    ];
    for stale in invalid {
        let mut p = pager(Kind::File);
        let r = request(&mut p);
        p.accept(&r, current(), complete(vec![file(1)])).unwrap();
        assert!(p.view(stale).is_err());
        assert_eq!(p.status(), Status::Revoked);
        assert!(p.jump(current(), 1).is_err());
        assert!(p.request(current()).is_err());
    }
}
#[test]
fn current_link_jump_only_locates_its_message_and_never_opens_url() {
    let mut p = pager(Kind::Link);
    let r = request(&mut p);
    assert!(r.key() == KEY && r.kind() == Kind::Link);
    p.accept(
        &r,
        current(),
        complete(vec![row(
            11,
            Label::link("https://example.com/private?token=redacted"),
        )]),
    )
    .unwrap();
    let hit = &p.view(current()).unwrap()[0];
    assert_eq!(hit.label(), "example.com");
    assert_eq!(hit.id(), 11);
    let jump = p.jump(current(), 11).unwrap();
    assert!(jump.key() == KEY);
    assert_eq!(jump.id(), 11);
    assert!(p.jump(current(), 12).is_err());
    p.cancel();
    assert!(p.jump(current(), 11).is_err());
    assert!(
        p.accept(&r, current(), complete(vec![row(11, None)]))
            .is_err()
    );
}
#[test]
fn explicit_retry_is_bounded_and_no_stale_success_during_failure() {
    let mut p = pager(Kind::File);
    for n in 1..=128 {
        let r = request(&mut p);
        p.fail(&r, current(), Error::Transport).unwrap();
        assert_eq!(
            p.status(),
            Status::Failed(if n == 128 {
                Error::Limit
            } else {
                Error::Transport
            })
        );
        assert!(p.accept(&r, current(), complete(vec![file(3)])).is_err());
    }
    assert!(matches!(p.request(current()), Err(Error::Limit)));
    assert_eq!(p.status(), Status::Failed(Error::Limit));
}

#[test]
fn exact_total_is_global_so_empty_later_page_ends_not_stalls() {
    let mut p = pager(Kind::File);
    let r = request(&mut p);
    p.accept(&r, current(), slice(vec![file(100)], 50, false))
        .unwrap();
    let r = request(&mut p);
    assert_eq!(r.offset(), 100);
    p.accept(&r, current(), slice(vec![], 50, false)).unwrap();
    assert_eq!(p.status(), Status::End);
    assert!(p.view(current()).unwrap().is_empty());
    assert!(p.request(current()).unwrap().is_none());

    let mut p = pager(Kind::File);
    let r = request(&mut p);
    assert_eq!(
        p.accept(&r, current(), slice(vec![], 50, false)),
        Err(Error::Stalled)
    );
    assert_eq!(p.status(), Status::Failed(Error::Stalled));

    let mut p = pager(Kind::File);
    let r = request(&mut p);
    p.accept(&r, current(), slice(vec![file(100)], 50, true))
        .unwrap();
    let r = request(&mut p);
    assert_eq!(
        p.accept(&r, current(), slice(vec![], 50, true)),
        Err(Error::Stalled)
    );
    assert_eq!(p.status(), Status::Failed(Error::Stalled));
}

/// Static wiring check complements the registered actor cancellation tests;
/// isolate the actual fetch path, not the preceding rights helper.
#[test]
fn wire_search_has_a_second_fence_after_peer_resolution() {
    let source = include_str!("../src/shared_history/wire.rs");
    let fetch = source
        .find("pub(crate) async fn fetch(")
        .expect("fetch actor body");
    let resolution = source[fetch..]
        .find("let input = chats::resolve(wire, peer).await?;")
        .expect("fetch resolves its exact peer")
        + fetch;
    let dispatch = source[resolution..]
        .find(".checked_read_origin(&f::messages::Search")
        .expect("typed search dispatch")
        + resolution;
    let between = &source[resolution..dispatch];
    let active = between
        .find("active(wire, ticket).await?;")
        .expect("ticket must be checked after resolution");
    let scoped = between
        .find("scoped(wire, account, request.key(), Some(owner))?;")
        .expect("scope must be checked after resolution");
    assert!(
        active < scoped,
        "scope must be checked again after the asynchronous ticket check"
    );
}

#[test]
fn context_requires_exact_selected_label_and_suppresses_hidden_duplicates() {
    let mut p = pager(Kind::File);
    let r = request(&mut p);
    p.accept(&r, current(), complete(vec![file(11)])).unwrap();
    let jump = p.jump(current(), 11).unwrap();
    assert!(jump.matches_local(Some("note.txt"), ""));
    assert!(!jump.matches_local(Some("changed.txt"), ""));
    assert_eq!(jump.kind() as u8, Kind::File as u8);
    assert_eq!(jump.label(), "note.txt");
    let c = Context::project(&jump, vec![file(12), file(11), row(10, None)]).unwrap();
    assert!(c.matches_jump(&jump));
    assert_eq!(c.target(), 11);
    assert_eq!(c.hits().iter().map(Hit::id).collect::<Vec<_>>(), [12, 11]);
    for rows in [
        vec![file(12)],
        vec![row(11, Label::file("changed.txt"))],
        vec![file(11), row(11, None)],
    ] {
        assert!(matches!(Context::project(&jump, rows), Err(Error::Stale)));
    }
    assert!(matches!(
        Context::project(
            &jump,
            vec![RawRow {
                peer: Some(21),
                id: 11,
                label: Label::file("note.txt")
            }]
        ),
        Err(Error::Protocol)
    ));
}

#[cfg(feature = "lab")]
#[test]
fn offline_fixture_is_explicit_scoped_and_contains_no_real_data() {
    let mut p = pager(Kind::Link);
    let r = request(&mut p);
    p.accept(&r, current(), RawPage::lab(&r)).unwrap();
    assert_eq!(p.view(current()).unwrap()[0].label(), "example.test");
    let jump = p.jump(current(), 1).unwrap();
    let context = Context::lab(&jump);
    assert!(context.matches_jump(&jump));
    assert_eq!(context.hits().len(), 1);
}

#[cfg(feature = "lab")]
#[test]
fn synthetic_neighbor_context_exposes_only_current_label() {
    for changed in [false, true] {
        let mut p = pager(Kind::Link);
        let r = request(&mut p);
        p.accept(&r, current(), RawPage::lab_pair(&r)).unwrap();
        assert!(
            p.view(current())
                .unwrap()
                .iter()
                .any(|h| h.label() == "old-neighbor.test")
        );
        let jump = p.jump(current(), 1).unwrap();
        let c = Context::lab_neighbor(&jump, changed);
        assert!(c.matches_jump(&jump));
        assert!(!c.hits().iter().any(|h| h.label() == "old-neighbor.test"));
        assert_eq!(
            c.hits().iter().any(|h| h.label() == "new-neighbor.test"),
            changed
        );
    }
}
