// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

fn gap(peer: PeerId) -> Model {
    let mut m = setup();
    let d = &mut m.dialogs[m.indices[&peer]];
    d.top_message = MessageId(100);
    d.read_inbox_max_id = MessageId(85);
    d.unread_mark = Some(true);
    m.filter = "свежая".into();
    m.edit_filter();
    reset(&mut m, Some(peer));
    assert_eq!(m.dialog(peer).unwrap().top_message, MessageId(100));
    assert!(m.dialog(peer).unwrap().preview.is_empty());
    assert!(
        m.commands
            .iter()
            .all(|c| matches!(c, Command::History { .. }))
    );
    m.commands.clear();
    m
}

fn snapshot(m: &mut Model, peer: PeerId, head: Option<i32>, row: Option<i32>) {
    m.ingest(
        m.scope,
        Event::History {
            peer,
            request: request(m, peer),
            head: head.map(MessageId),
            next: None,
            messages: row
                .map(|id| incoming(peer, id, "свежая строка"))
                .into_iter()
                .collect(),
        },
    );
}

fn check(m: &Model, peer: PeerId, top: i32, preview: &str, unread: u32) {
    let d = m.dialog(peer).unwrap();
    assert_eq!(d.top_message, MessageId(top));
    assert_eq!(d.preview, preview);
    assert_eq!(m.filtered.contains(&m.indices[&peer]), !preview.is_empty());
    assert_eq!(d.unread, unread);
    assert_eq!(d.read_inbox_max_id, MessageId(85));
    assert_eq!(d.unread_mark, Some(true));
    assert!(!m.reads.contains_key(&peer));
    assert!(!m.replies.contains_key(&peer));
    assert!(m.commands.is_empty());
}

#[test]
fn deleted_top_can_move_back_or_disappear_only_on_an_authoritative_first_page() {
    for (head, row, top, preview) in [
        (Some(99), Some(99), 99, "свежая строка"),
        (Some(99), Some(98), 99, ""),
        (Some(99), None, 99, ""),
        (Some(0), None, 0, ""),
        (None, None, 100, ""),
        (None, Some(99), 100, ""),
    ] {
        for peer in [A, B, CLOSED] {
            let mut m = gap(peer);
            if peer == CLOSED {
                m.timelines.remove(&peer);
                m.timeline_order.retain(|p| *p != peer);
                m.open(peer);
                assert!(matches!(
                    m.commands.pop(),
                    Some(Command::History { before: None, .. })
                ));
            }
            snapshot(&mut m, peer, head, row);
            // A duplicate success must not change a settled request.
            snapshot(&mut m, peer, Some(105), Some(105));
            if peer != CLOSED {
                m.request_read(peer, MessageId(99), false);
            }
            check(&m, peer, top, if peer == B { "" } else { preview }, 4);
        }
    }
}

#[test]
fn post_gap_live_top_survives_an_older_or_empty_page_even_after_eviction() {
    for peer in [A, CLOSED] {
        for id in [100, 101] {
            for head in [0, 99] {
                let mut m = gap(peer);
                m.ingest(m.scope, Event::Message(incoming(peer, id, "свежая версия")));
                if peer == CLOSED {
                    m.timelines.remove(&peer);
                    m.timeline_order.retain(|p| *p != peer);
                    m.open(peer);
                    m.commands.clear();
                }
                snapshot(&mut m, peer, Some(head), (head != 0).then_some(head));
                check(&m, peer, id, "свежая версия", if id == 100 { 4 } else { 5 });
            }
        }
    }
}

#[test]
fn deleted_live_top_no_longer_blocks_the_replacement_page() {
    for peer in [None, Some(A)] {
        let mut m = gap(A);
        m.ingest(m.scope, Event::Message(incoming(A, 101, "свежая версия")));
        check(&m, A, 101, "свежая версия", 5);
        m.ingest(
            m.scope,
            Event::Deleted {
                peer,
                ids: vec![MessageId(101)],
            },
        );
        check(&m, A, 101, "", 4);
        snapshot(&mut m, A, Some(99), Some(99));
        check(&m, A, 99, "свежая строка", 4);
    }
}

#[test]
fn hidden_raw_head_invalidates_a_live_preview_at_the_same_id() {
    let mut m = gap(A);
    m.ingest(m.scope, Event::Message(incoming(A, 101, "свежая версия")));
    check(&m, A, 101, "свежая версия", 5);
    snapshot(&mut m, A, Some(101), Some(99));
    check(&m, A, 101, "", 5);
}

#[test]
fn ambiguous_first_page_cannot_promote_a_later_offset_to_dialog_head() {
    let mut m = gap(A);
    m.ingest(
        m.scope,
        Event::History {
            peer: A,
            request: request(&m, A),
            head: None,
            next: Some(MessageId(80)),
            messages: vec![],
        },
    );
    assert!(matches!(
        m.commands.pop(),
        Some(Command::History {
            before: Some(MessageId(80)),
            ..
        })
    ));
    snapshot(&mut m, A, Some(79), Some(79));
    check(&m, A, 100, "", 4);
    m.ingest(m.scope, Event::Auth(Auth::Offline));
    assert!(m.live_heads.is_empty());
}

#[test]
fn ambiguous_head_stale_success_and_failure_do_not_finish_a_newer_window() {
    let mut m = gap(A);
    let old = request(&m, A);
    m.dialogs[m.indices[&A]].unread = 0;
    reset(&mut m, Some(A));
    let current = request(&m, A);
    assert_ne!(old, current);
    m.commands.clear();
    m.ingest(
        m.scope,
        Event::History {
            peer: A,
            request: old,
            head: None,
            next: None,
            messages: vec![incoming(A, 100, "устаревшая строка")],
        },
    );
    m.ingest(
        m.scope,
        Event::HistoryFailed {
            peer: A,
            request: old,
            error: Failure::Busy,
        },
    );
    assert!(m.timelines[&A].loading && m.timelines[&A].refreshing_head);
    let mut edit = incoming(A, 101, "правка до ответа");
    edit.edited = true;
    m.ingest(m.scope, Event::Message(edit));
    m.ingest(
        m.scope,
        Event::HistoryFailed {
            peer: A,
            request: current,
            error: Failure::Busy,
        },
    );
    assert!(!m.timelines[&A].loading && m.timelines[&A].refreshing_head);
    let mut edit = incoming(A, 102, "правка после отказа");
    edit.edited = true;
    m.ingest(m.scope, Event::Message(edit));
    assert_eq!(m.dialog(A).unwrap().unread, 0);
    assert!(m.commands.is_empty());
}

#[test]
fn ambiguous_head_cannot_make_a_duplicate_or_an_older_edit_unread() {
    for id in [101, 102] {
        let mut m = gap(A);
        m.dialogs[m.indices[&A]].unread = 0;
        snapshot(&mut m, A, None, Some(102));
        m.open(A);
        let mut row = incoming(A, id, "правка");
        row.edited = true;
        m.ingest(m.scope, Event::Message(row));
        m.request_read(A, MessageId(102), false);
        assert_eq!(m.dialog(A).unwrap().unread, 0);
        assert!(m.commands.is_empty());
    }
}
