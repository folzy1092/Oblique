// SPDX-License-Identifier: GPL-3.0-or-later
use crate::model::{
    DialogFilter,
    unread_recovery::tests::{PEER, incoming, read_receipts, setup},
};
use oblique_telegram::{Event, MessageId, PeerId};

#[test]
fn deletion_in_a_cached_chat_removes_the_last_unread_without_a_receipt() {
    let mut m = setup();
    m.open(PeerId(2));
    m.commands.clear();
    m.set_dialog_filter(DialogFilter::Unread);
    m.ingest(m.scope, Event::Message(incoming(6)));
    let index = m.indices[&PEER];
    assert!(m.filtered.contains(&index));
    assert_eq!(m.dialogs[index].unread, 1);
    m.ingest(
        m.scope,
        Event::Deleted {
            peer: None,
            ids: vec![MessageId(6), MessageId(6)],
        },
    );
    m.open(PEER);
    assert!(read_receipts(&mut m).is_empty());
    assert_eq!(m.dialogs[index].unread, 0);
    assert_eq!(m.dialogs[index].read_inbox_max_id, MessageId(5));
    assert!(!m.filtered.contains(&index));
}

#[test]
fn subtract_only_known_unread_incoming_and_preserve_manual_mark() {
    let mut m = setup();
    m.set_dialog_filter(DialogFilter::Unread);
    m.ingest(
        m.scope,
        Event::DialogUnreadMark {
            peer: PEER,
            marked: Some(true),
        },
    );
    for id in 6..=9 {
        let mut row = incoming(id);
        row.outgoing = id == 7;
        m.ingest(m.scope, Event::Message(row));
    }
    let index = m.indices[&PEER];
    assert_eq!(m.dialogs[index].unread, 3);
    for peer in [Some(PeerId(2)), Some(PEER), None] {
        m.ingest(
            m.scope,
            Event::Deleted {
                peer,
                ids: [8, 5, 7, 8, 90, 6].map(MessageId).to_vec(),
            },
        );
        assert_eq!(
            m.dialogs[index].unread,
            if peer == Some(PeerId(2)) { 3 } else { 1 }
        );
    }
    m.ingest(
        m.scope,
        Event::Deleted {
            peer: Some(PEER),
            ids: vec![MessageId(9)],
        },
    );
    assert_eq!(m.dialogs[index].unread, 0);
    assert_eq!(m.dialogs[index].unread_mark, Some(true));
    assert!(m.filtered.contains(&index));
    assert!(read_receipts(&mut m).is_empty());
}

#[test]
fn deleting_an_older_row_above_a_stale_cursor_leaves_the_newer_unread() {
    let mut m = setup();
    m.ingest(m.scope, Event::Message(incoming(6)));
    m.ingest(
        m.scope,
        Event::Inbox {
            peer: PEER,
            through: MessageId(5),
            unread: 0,
        },
    );
    m.ingest(m.scope, Event::Message(incoming(7)));
    m.ingest(
        m.scope,
        Event::Deleted {
            peer: None,
            ids: vec![MessageId(6)],
        },
    );
    assert_eq!(m.dialog(PEER).unwrap().unread, 1);
    assert_eq!(read_receipts(&mut m), [7]);
}

#[test]
fn deletion_keeps_the_unknown_part_of_the_server_count() {
    let mut m = setup();
    m.ingest(m.scope, Event::Message(incoming(6)));
    m.ingest(
        m.scope,
        Event::Inbox {
            peer: PEER,
            through: MessageId(5),
            unread: 3,
        },
    );
    m.ingest(
        m.scope,
        Event::Deleted {
            peer: None,
            ids: [6, 7, 8].map(MessageId).to_vec(),
        },
    );
    assert_eq!(m.dialog(PEER).unwrap().unread, 2);
    // No row stands for them. The receipt ends at the newest known message, so
    // one that is still on its way stays unread.
    assert_eq!(read_receipts(&mut m), [6]);
    let request = m.reads[&PEER].request;
    m.ingest(m.scope, Event::Message(incoming(9)));
    m.ingest(
        m.scope,
        Event::Read {
            peer: PEER,
            request,
            through: MessageId(6),
        },
    );
    assert_eq!(m.dialog(PEER).unwrap().unread, 1);
}

#[test]
fn repeated_revocation_of_a_restored_edit_does_not_consume_another_unread() {
    let mut m = setup();
    for id in 6..=7 {
        m.ingest(m.scope, Event::Message(incoming(id)));
    }
    let revoke = || Event::Deleted {
        peer: Some(PEER),
        ids: vec![MessageId(7)],
    };
    m.ingest(m.scope, revoke());
    assert_eq!(m.dialog(PEER).unwrap().unread, 1);
    // A formerly hidden message may become displayable again. The edit
    // contributes no unread unit, so losing it again must not subtract one.
    let mut restored = incoming(7);
    restored.edited = true;
    restored.text = "доступно снова".into();
    m.ingest(m.scope, Event::Message(restored));
    assert_eq!(
        m.timelines[&PEER].rows.back().unwrap().text,
        "доступно снова"
    );
    assert_eq!(m.dialog(PEER).unwrap().unread, 1);
    m.ingest(m.scope, revoke());
    assert_eq!(m.dialog(PEER).unwrap().unread, 1);
    assert_eq!(read_receipts(&mut m), [6]);
}

#[test]
fn restored_edit_does_not_hold_an_earlier_receipt_open() {
    let mut m = setup();
    for id in 6..=7 {
        m.ingest(m.scope, Event::Message(incoming(id)));
    }
    m.ingest(
        m.scope,
        Event::Deleted {
            peer: Some(PEER),
            ids: vec![MessageId(7)],
        },
    );
    assert_eq!(read_receipts(&mut m), [6]);
    let request = m.reads[&PEER].request;
    let mut restored = incoming(7);
    restored.edited = true;
    m.ingest(m.scope, Event::Message(restored));
    m.ingest(
        m.scope,
        Event::Read {
            peer: PEER,
            request,
            through: MessageId(6),
        },
    );
    assert_eq!(m.dialog(PEER).unwrap().unread, 0);
    assert_eq!(read_receipts(&mut m), [6]);
}

#[test]
fn partial_server_count_keeps_only_the_newest_known_unread_even_without_history() {
    for peer in [PEER, PeerId(2)] {
        let mut m = setup();
        m.set_dialog_filter(DialogFilter::Unread);
        for id in [6, 7] {
            let mut row = incoming(id);
            row.peer = peer;
            m.ingest(m.scope, Event::Message(row));
        }
        assert_eq!(m.dialog(peer).unwrap().unread, 2);
        m.ingest(
            m.scope,
            Event::Inbox {
                peer,
                through: MessageId(5),
                unread: 1,
            },
        );
        for (id, remaining) in [(6, 1), (7, 0)] {
            m.ingest(
                m.scope,
                Event::Deleted {
                    peer: None,
                    ids: vec![MessageId(id)],
                },
            );
            assert_eq!(m.dialog(peer).unwrap().unread, remaining);
            assert_eq!(m.filtered.contains(&m.indices[&peer]), remaining != 0);
        }
        assert!(read_receipts(&mut m).is_empty());
    }
}

#[test]
fn recently_counted_delivery_survives_eviction_but_not_its_deletion() {
    for peer in [PEER, PeerId(2)] {
        let mut m = setup();
        m.set_dialog_filter(DialogFilter::Unread);
        let mut row = incoming(6);
        row.peer = peer;
        m.ingest(m.scope, Event::Message(row));
        let i = m.indices[&peer];
        assert!(m.filtered.contains(&i));
        assert_eq!(m.dialogs[i].unread, 1);
        if peer == PEER {
            m.open(PeerId(2));
            m.timelines.remove(&peer);
        }
        assert!(!m.timelines.contains_key(&peer));
        for _ in 0..2 {
            m.ingest(
                m.scope,
                Event::Deleted {
                    peer: None,
                    ids: vec![MessageId(6); 2],
                },
            );
        }
        assert_eq!(m.dialogs[i].unread, 0);
        assert!(!m.filtered.contains(&i));
        assert!(m.dialogs[i].preview.is_empty());
    }
}

/// A question about a deletion says so only if the chat shows the place.
#[test]
fn a_message_is_missing_only_in_the_loaded_part_of_a_chat() {
    let mut m = setup();
    for id in [8, 10] {
        m.ingest(m.scope, Event::Message(incoming(id)));
    }
    let t = m.timelines.get_mut(&PEER).unwrap();
    t.rows.retain(|row| row.id.0 >= 8);
    (t.end, t.refreshing_head) = (false, false);
    let lacks = [7, 8, 9, 10, 11].map(|id| t.lacks(MessageId(id)));
    assert_eq!(lacks, [false, false, true, false, true]);
    t.end = true;
    assert!(t.lacks(MessageId(7)));
    // The rest is still on its way.
    t.refreshing_head = true;
    assert!(!t.lacks(MessageId(7)) && !t.lacks(MessageId(9)));
}
