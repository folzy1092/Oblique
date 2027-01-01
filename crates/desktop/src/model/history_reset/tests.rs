// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::model::{Find, fixture};
use oblique_telegram::{AccountId, Auth, Event, Failure, GroupInfo, MessageId, Scope, TextKind};

mod head;

const A: PeerId = PeerId(1);
const B: PeerId = PeerId(-1_000_000_000_071);
const CLOSED: PeerId = PeerId(3);

fn setup() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 3, 5);
    let i = m.indices.remove(&PeerId(2)).unwrap();
    m.indices.insert(B, i);
    m.dialogs[i].peer = B;
    m.dialogs[i].group = Some(GroupInfo::Partial.into());
    m.open(CLOSED);
    fixture::populate(&mut m, CLOSED, 5);
    m.open(A);
    m.split_pick = true;
    m.open(B);
    fixture::populate(&mut m, B, 5);
    for p in [A, B, CLOSED] {
        let t = m.timelines.get_mut(&p).unwrap();
        t.anchor = Some((MessageId(2), 5.));
        t.restore = true;
        t.restore_cursor = Some(3);
        t.end = false;
        m.dialogs[m.indices[&p]].unread = 4;
        m.dialogs[m.indices[&p]].preview = "прежняя строка".into();
        m.replies.insert(p, MessageId(3));
        m.drafts.insert(p.0, "текст".into());
    }
    m.capture_view();
    m.commands.clear();
    m
}

fn incoming(peer: PeerId, id: i32, text: &str) -> Message {
    Message {
        byline: Default::default(),
        peer,
        id: MessageId(id),
        outgoing: false,
        edited: false,
        text: text.into(),
        text_kind: TextKind::Plain,
        document: None,
        date: id,
        extra: Default::default(),
    }
}

fn reset(m: &mut Model, peer: Option<PeerId>) {
    m.ingest(m.scope, Event::HistoryReset { peer });
}

fn request(m: &Model, p: PeerId) -> u64 {
    m.timelines[&p].history_request
}

fn page(m: &mut Model, peer: PeerId, request: u64, id: i32) {
    m.ingest(
        m.scope,
        Event::History {
            peer,
            request,
            head: Some(MessageId(id)),
            next: Some(MessageId(id - 1)),
            messages: vec![incoming(peer, id, "последняя строка")],
        },
    );
}

#[test]
fn reset_in_split_preserves_drafts_and_outbox_and_replaces_the_whole_interval() {
    let mut m = setup();
    m.ingest(
        m.scope,
        Event::Pending {
            reply_to: None,
            peer: A,
            request: None,
            random_id: 7,
            text: "ожидает".into(),
            options: Default::default(),
        },
    );
    m.request_send(A);
    m.request_read(B, MessageId(4), false);
    m.request_history(A);
    let old = request(&m, A);
    m.timelines.get_mut(&A).unwrap().query = "старое".into();
    m.find(A, Find::First);
    let search = m.next_request;
    m.filter = "прежняя".into();
    m.edit_filter();
    assert_eq!(m.filtered.len(), 3);
    reset(&mut m, None);
    assert!(matches!(
        m.commands.as_slice(),
        [
            Command::Send { peer: A, .. },
            Command::History {
                peer: A,
                before: None,
                ..
            },
            Command::History {
                peer: B,
                before: None,
                ..
            },
        ]
    ));
    assert_ne!(request(&m, A), old);
    assert_eq!(m.pending[0].id, 7);
    assert!(m.send_requested.contains_key(&A));
    assert!(m.replies.is_empty() && m.reads.is_empty() && m.filtered.is_empty());
    assert!(m.notice.as_deref().unwrap().contains("пропущена"));
    m.commands.clear();
    for p in [A, B, CLOSED] {
        let t = &m.timelines[&p];
        assert!(t.rows.is_empty() && t.anchor.is_none() && t.before.is_none());
        assert!(t.passive && !t.restore && !t.finding && t.query.is_empty());
        assert_eq!(t.restore_cursor, Some(3));
        assert_eq!(t.loading, p != CLOSED);
        assert_eq!(m.drafts[&p.0], "текст");
        assert_eq!(m.dialog(p).unwrap().unread, 4);
        m.request_read(p, MessageId(99), true);
    }
    m.ingest(
        m.scope,
        Event::Search {
            peer: A,
            request: search,
            next: None,
            messages: vec![incoming(A, 2, "старое")],
        },
    );
    page(&mut m, A, old, 40);
    m.ingest(
        m.scope,
        Event::HistoryFailed {
            peer: A,
            request: old,
            error: Failure::Busy,
        },
    );
    assert!(
        m.timelines[&A].loading
            && m.timelines[&A].rows.is_empty()
            && m.timelines[&A].results.is_empty()
    );
    assert!(m.commands.is_empty());
    m.filter = "последняя".into();
    m.edit_filter();
    for p in [A, B] {
        let current = request(&m, p);
        page(&mut m, p, current, 90);
        let t = &m.timelines[&p];
        assert_eq!(t.before, Some(MessageId(89)));
        assert_eq!(t.rows.len(), 1);
        assert!(t.passive && t.anchor.is_none() && !t.loading);
        m.request_read(p, MessageId(90), false);
        assert_eq!(m.dialog(p).unwrap().top_message, MessageId(90));
        assert_eq!(m.dialog(p).unwrap().unread, 4);
    }
    assert!(m.commands.is_empty());
    assert_eq!(m.filtered, vec![m.indices[&A]]);
    assert!(m.dialog(B).unwrap().preview.is_empty());
    m.ingest(m.scope, Event::Message(incoming(CLOSED, 95, "новое")));
    m.open(CLOSED);
    assert!(matches!(
        m.commands.as_slice(),
        [Command::History {
            peer: CLOSED,
            before: None,
            ..
        }]
    ));
}

#[test]
fn reset_does_not_restore_an_old_reply_after_a_delayed_send_failure() {
    let mut m = setup();
    m.request_send(A);
    let cmd = m.commands.pop().unwrap();
    assert!(matches!(
        cmd,
        Command::Send {
            reply_to: Some(MessageId(3)),
            ..
        }
    ));
    let scope = cmd.failure_scope();
    reset(&mut m, Some(B));
    assert_eq!(m.send_requested[&A].reply, Some(MessageId(3)));
    reset(&mut m, None);
    assert!(m.send_requested[&A].reply.is_none());
    m.ingest(m.scope, scope.failed(Failure::Busy));
    assert_eq!(m.composer(A), "текст");
    assert!(!m.replies.contains_key(&A));
    m.request_send(A);
    assert!(matches!(
        m.commands.last(),
        Some(Command::Send { reply_to: None, .. })
    ));
}

#[test]
fn reset_invalidates_dialog_previews_before_and_after_timeline_eviction() {
    for evicted_before in [true, false] {
        let mut m = setup();
        let evict = |m: &mut Model| {
            m.timelines.remove(&CLOSED);
            m.timeline_order.retain(|p| *p != CLOSED);
            m.replies.remove(&CLOSED);
        };
        if evicted_before {
            evict(&mut m);
        }
        m.filter = "прежняя".into();
        m.edit_filter();
        reset(&mut m, None);
        assert!(m.dialog(CLOSED).unwrap().preview.is_empty());
        assert!(m.filtered.is_empty());
        if !evicted_before {
            evict(&mut m);
        }
        m.open(CLOSED);
        let current = request(&m, CLOSED);
        m.filter = "последняя".into();
        m.edit_filter();
        page(&mut m, CLOSED, current, 100);
        let d = m.dialog(CLOSED).unwrap();
        assert_eq!(d.preview, "последняя строка");
        assert_eq!(d.top_message, MessageId(100));
        assert_eq!(d.unread, 4);
        assert_eq!(m.filtered, vec![m.indices[&CLOSED]]);
    }
}

#[test]
fn reset_before_any_pane_opens_preserves_newer_live_previews() {
    for (live, expected) in [
        (None, "последняя строка"),
        (Some(98), "последняя строка"),
        // The worker processed this edit before the first history request.
        // At the same ID the later page supplies the only complete row.
        (Some(100), "последняя строка"),
        (Some(101), "правка"),
    ] {
        let mut m = setup();
        m.primary = None;
        m.secondary = None;
        m.timelines.clear();
        m.timeline_order.clear();
        m.replies.clear();
        reset(&mut m, Some(CLOSED));
        assert!(m.commands.is_empty() && m.dialog(CLOSED).unwrap().preview.is_empty());
        assert_eq!(m.dialog(A).unwrap().preview, "прежняя строка");
        if let Some(id) = live {
            let mut row = incoming(CLOSED, id, "правка");
            row.edited = true;
            m.ingest(m.scope, Event::Message(row));
        }
        m.open(CLOSED);
        let current = request(&m, CLOSED);
        page(&mut m, CLOSED, current, 100);
        let d = m.dialog(CLOSED).unwrap();
        assert_eq!(d.preview, expected);
        assert_eq!(d.top_message.0, live.unwrap_or(0).max(100));
        assert_eq!(d.unread, 4);
    }
}

#[test]
fn reset_evicted_head_uses_the_reopened_row_then_applies_later_edits() {
    for peer in [CLOSED, B] {
        let mut m = setup();
        m.secondary = None;
        reset(&mut m, Some(peer));
        m.timelines.remove(&peer);
        m.timeline_order.retain(|p| *p != peer);
        let edit = |text| {
            let mut row = incoming(peer, 100, text);
            row.edited = true;
            row
        };
        let visible = peer == CLOSED; // B has partial group information.
        m.filter = "ранняя".into();
        m.edit_filter();
        m.ingest(m.scope, Event::Message(edit("ранняя правка")));
        assert_eq!(m.filtered.contains(&m.indices[&peer]), visible);
        m.open(peer);
        assert!(matches!(
            m.commands.as_slice(),
            [Command::History { peer: p, before: None, .. }] if *p == peer
        ));
        m.commands.clear();
        m.ingest(
            m.scope,
            Event::History {
                peer,
                request: request(&m, peer),
                head: Some(MessageId(100)),
                next: None,
                messages: vec![edit("версия страницы")],
            },
        );
        assert!(m.filtered.is_empty());
        m.filter = "версия".into();
        m.edit_filter();
        let check = |m: &Model, expected: &str| {
            let d = m.dialog(peer).unwrap();
            assert_eq!(m.timelines[&peer].rows.back().unwrap().text, expected);
            assert_eq!(d.preview, if visible { expected } else { "" });
            assert_eq!(d.top_message, MessageId(100));
            assert_eq!(d.unread, 4);
            assert!(m.commands.is_empty());
        };
        check(&m, "версия страницы");
        assert_eq!(m.filtered.contains(&m.indices[&peer]), visible);
        m.ingest(m.scope, Event::Message(edit("поздняя правка")));
        check(&m, "поздняя правка");
        assert!(m.filtered.is_empty());
    }
}

#[test]
fn reset_scroll_identity_never_reuses_an_evicted_pane() {
    let mut m = setup();
    reset(&mut m, None);
    let old = m.timelines[&CLOSED].history_epoch;
    m.timelines.remove(&CLOSED);
    m.timeline_order.retain(|p| *p != CLOSED);
    m.open(CLOSED);
    assert!(m.timelines[&CLOSED].history_epoch > old);
    reset(&mut m, Some(CLOSED));
    assert!(m.timelines[&CLOSED].history_epoch > old);
}

#[test]
fn reset_channel_is_local_and_repeated_reset_rejects_late_failure_and_success() {
    let mut m = setup();
    m.request_history(A);
    let a = request(&m, A);
    m.commands.clear();
    m.ingest(
        Scope {
            generation: 0,
            ..m.scope
        },
        Event::HistoryReset { peer: None },
    );
    assert_eq!(m.timelines[&A].rows.len(), 5);
    reset(&mut m, Some(B));
    let old = request(&m, B);
    let epoch = m.timelines[&B].history_epoch;
    reset(&mut m, Some(B));
    let next = request(&m, B);
    assert_ne!(old, next);
    assert_ne!(epoch, m.timelines[&B].history_epoch);
    assert!(matches!(
        m.commands.as_slice(),
        [Command::History {
            peer: B,
            before: None,
            ..
        }]
    ));
    assert_eq!(request(&m, A), a);
    for p in [A, CLOSED] {
        assert_eq!(m.timelines[&p].rows.len(), 5);
        assert_eq!(m.timelines[&p].anchor, Some((MessageId(2), 5.)));
        assert!(m.replies.contains_key(&p));
    }
    m.commands.clear();
    page(&mut m, B, old, 200);
    m.ingest(
        m.scope,
        Event::HistoryFailed {
            peer: B,
            request: old,
            error: Failure::Busy,
        },
    );
    assert!(m.timelines[&B].loading && m.timelines[&B].rows.is_empty());
    m.ingest(
        m.scope,
        Event::HistoryFailed {
            peer: B,
            request: next,
            error: Failure::Busy,
        },
    );
    assert!(
        m.notice
            .as_deref()
            .unwrap()
            .contains("Предыдущие сообщения")
    );
    assert!(!m.timelines[&B].loading && m.timelines[&B].passive && m.timelines[&A].loading);
    m.request_history(B);
    let retry = request(&m, B);
    page(&mut m, B, next, 250);
    page(&mut m, B, retry, 290);
    assert_eq!(m.timelines[&B].rows[0].id, MessageId(290));
    assert_eq!(m.timelines[&B].rows.len(), 1);
    assert!(matches!(
        m.commands.as_slice(),
        [Command::History {
            peer: B,
            before: None,
            ..
        }]
    ));
}

#[test]
fn reset_overlapping_edits_have_one_revision_in_the_timeline_preview_and_search() {
    for edited in [true, false] {
        let mut m = setup();
        reset(&mut m, None);
        m.filter = "первая".into();
        m.edit_filter();
        let mut live = incoming(A, 90, "первая правка");
        live.edited = edited;
        m.ingest(m.scope, Event::Message(live));
        assert_eq!(m.filtered, vec![m.indices[&A]]);
        let mut snapshot = incoming(A, 90, "следующая правка");
        snapshot.edited = true;
        m.ingest(
            m.scope,
            Event::History {
                peer: A,
                request: request(&m, A),
                head: Some(MessageId(90)),
                next: None,
                messages: vec![snapshot],
            },
        );
        let latest = m.timelines[&A].rows.back().unwrap();
        let dialog = m.dialog(A).unwrap();
        assert_eq!(dialog.preview, latest.text);
        assert_eq!(
            latest.text,
            if edited {
                "первая правка"
            } else {
                "следующая правка"
            }
        );
        assert_eq!(m.filtered.contains(&m.indices[&A]), edited);
        assert_eq!(dialog.unread, if edited { 4 } else { 5 });
        m.filter = "следующая".into();
        m.edit_filter();
        assert_eq!(m.filtered.contains(&m.indices[&A]), !edited);
    }
}

#[test]
fn reset_snapshot_never_overwrites_a_newer_live_head_or_counts_it_twice() {
    for id in [88, 90] {
        let mut m = setup();
        reset(&mut m, None);
        let request = request(&m, A);
        m.ingest(m.scope, Event::Message(incoming(A, 90, "новое")));
        let mut edited = incoming(A, 90, "правка");
        edited.edited = true;
        m.ingest(m.scope, Event::Message(edited));
        page(&mut m, A, request, id);
        assert_eq!(m.dialog(A).unwrap().preview, "правка");
        assert_eq!(m.dialog(A).unwrap().unread, 5);
        assert_eq!(m.timelines[&A].rows.back().unwrap().text, "правка");
    }
}

#[test]
fn reset_drops_only_affected_revision_bound_actions_and_ignores_offline_events() {
    for variant in 0..3 {
        let mut m = setup();
        match variant {
            0 => crate::chats::shot::begin(&mut m, A, MessageId(1)),
            1 => crate::chats::forward::begin(&mut m, A, MessageId(1)),
            _ => {
                m.change = crate::actions::Change::new(
                    m.scope,
                    &m.timelines[&A].rows[1],
                    crate::actions::Operation::Edit,
                )
            }
        }
        reset(&mut m, Some(B));
        assert!(m.shot.is_some() || m.forward.is_some() || m.change.is_some());
        reset(&mut m, None);
        assert!(m.shot.is_none() && m.forward.is_none() && m.change.is_none());
        let told = m.notice.as_deref().unwrap();
        assert!(told.starts_with("Часть обновлений пропущена."));
        let closed = crate::chats::forward::CLOSED;
        assert_eq!(told.contains(closed), variant == 1, "{told}");
        assert!(
            m.commands
                .iter()
                .all(|c| matches!(c, Command::History { .. }))
        );
        m.ingest(m.scope, Event::Auth(Auth::Offline));
        m.notice = None;
        reset(&mut m, None);
        assert!(m.notice.is_none() && m.commands.is_empty());
    }
}

/// The worker reads the messages again before it writes.
#[test]
fn a_gap_takes_no_confirmed_forward_back() {
    use crate::chats::forward::{confirmed, revoke};
    let mut m = setup();
    m.split_pick = false;
    let (forward, ticket) = confirmed(&mut m, 1, CLOSED);
    // It has not left the window yet.
    m.commands.push(Command::Forward {
        request: forward,
        source: A,
        rows: vec![],
        destination: CLOSED,
        options: Default::default(),
        ticket: ticket.clone(),
    });
    let goes = |m: &mut Model| {
        revoke(m);
        m.forward.is_some() && ticket.strong_count() == 1
    };
    reset(&mut m, None);
    assert!(goes(&mut m));
    let sent = |c: &Command| matches!(c, Command::Forward { .. });
    assert!(m.commands.iter().any(sent));
    let told = m.notice.as_deref().unwrap();
    assert!(!told.contains(crate::chats::forward::CLOSED), "{told}");
    // The new page does not go back so far.
    let first = request(&m, A);
    page(&mut m, A, first, 90);
    assert!(goes(&mut m));
    // And this is everything, so the message is gone.
    m.timelines.get_mut(&A).unwrap().end = true;
    assert!(!goes(&mut m) && ticket.strong_count() == 0);
}

#[test]
fn reset_keeps_the_names_of_a_new_page_over_a_live_edit_that_came_without_them() {
    use oblique_telegram::{Author, Byline};
    let named = |name: &str, group| Byline {
        group,
        author: Some(Author {
            name: name.into(),
            color: 3,
        }),
        ..Default::default()
    };
    // The same author, then a row whose author changed in the meantime.
    for (group, expected) in [(7, "Анна"), (8, "")] {
        let mut m = setup();
        let mut edit = m.timelines[&B].rows.back().cloned().unwrap_or_else(|| {
            let mut row = m.timelines[&A].rows[0].clone();
            row.peer = B;
            row
        });
        edit.edited = true;
        edit.text = "правка".into();
        edit.byline = named("", 7);
        m.commands.clear();
        m.ingest(m.scope, Event::HistoryReset { peer: Some(B) });
        m.ingest(m.scope, Event::Message(edit.clone()));
        let mut page = edit.clone();
        page.text = "до правки".into();
        page.byline = named("Анна", group);
        let request = m.timelines[&B].history_request;
        m.ingest(
            m.scope,
            Event::History {
                peer: B,
                request,
                head: Some(edit.id),
                next: None,
                messages: vec![page],
            },
        );
        let row = m.timelines[&B].rows.back().unwrap();
        assert_eq!((&*row.text, row.byline.group), ("правка", 7));
        assert_eq!(&*row.byline.author.as_ref().unwrap().name, expected);
    }
}
