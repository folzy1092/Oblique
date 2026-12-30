// SPDX-License-Identifier: GPL-3.0-or-later
use crate::model::{Model, fixture};
use oblique_telegram::{AccountId, Auth, Event, Message, MessageId, PeerId, Scope, TextKind};

fn model() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 7, 3);
    m
}

fn row(peer: i64, id: i32, date: i32) -> Message {
    Message {
        peer: PeerId(peer),
        id: MessageId(id),
        text: "метка".into(),
        date,
        outgoing: false,
        edited: false,
        text_kind: TextKind::Plain,
        document: None,
        byline: Default::default(),
    }
}

fn frame(m: &mut Model, events: impl IntoIterator<Item = Event>) {
    for event in events {
        m.ingest(m.scope, event);
    }
    m.apply_dialog_order();
}

fn order(m: &Model, peers: &[i64]) {
    assert_eq!(m.indices.len(), m.dialogs.len());
    for (i, d) in m.dialogs.iter().enumerate() {
        assert_eq!(m.indices[&d.peer], i);
    }
    assert!(m.filtered.windows(2).all(|pair| pair[0] < pair[1]));
    let visible: Vec<_> = m.filtered.iter().map(|&i| m.dialogs[i].peer.0).collect();
    assert_eq!(visible, peers);
}

#[test]
fn live_and_recovered_activity_coalesces_below_pins_without_changing_panes() {
    let mut m = model();
    m.open(PeerId(5));
    m.split_pick = true;
    m.open(PeerId(2));
    m.commands.clear();
    let mut recovered = row(4, 90, 200);
    recovered.edited = true;
    frame(
        &mut m,
        [
            Event::DialogPinned {
                peer: PeerId(3),
                pinned: true,
            },
            Event::Message(row(6, 4, 100)),
            Event::RecoveredMessage(recovered.clone()),
            Event::Message(row(6, 5, 300)),
            Event::Message(row(3, 10, 400)),
        ],
    );
    order(&m, &[1, 3, 6, 4, 2, 5, 7]);
    assert_eq!(m.primary, Some(PeerId(5)));
    assert_eq!(m.secondary, Some(PeerId(2)));
    assert!(m.commands.is_empty());

    let mut other = m.scope;
    other.generation += 1;
    m.ingest(other, Event::Message(row(7, 91, 500)));
    let mut edit = row(5, 92, 600);
    edit.edited = true;
    recovered.date = 900;
    frame(
        &mut m,
        [
            Event::Message(edit),
            Event::Message(row(2, 3, 700)),
            Event::Message(row(2, 2, 800)),
            Event::RecoveredMessage(recovered),
        ],
    );
    order(&m, &[1, 3, 6, 4, 2, 5, 7]);
}

#[test]
fn losing_a_timestamp_cannot_reorder_other_rows_on_the_next_delivery() {
    let mut m = model();
    let first = Event::Message(row(3, 4, 300));
    let second = Event::Message(row(4, 5, 200));
    frame(&mut m, [first, second]);
    order(&m, &[1, 3, 4, 2, 5, 6, 7]);
    let mut edit = row(3, 6, 400);
    edit.edited = true;
    let late = Event::Message(row(7, 7, 100));
    frame(&mut m, [Event::Message(edit), late]);
    order(&m, &[1, 3, 4, 7, 2, 5, 6]);
    // At equal timestamps, preserve list order even if the later row
    // arrives first or has a larger message ID.
    let sixth = Event::Message(row(6, 50, 500));
    let second = Event::Message(row(2, 9, 500));
    frame(&mut m, [sixth, second]);
    order(&m, &[1, 2, 6, 3, 4, 7, 5]);
}

#[test]
fn server_dates_order_peers_across_and_within_frames_even_under_search() {
    for separate in [false, true] {
        let mut m = model();
        m.filter = "МЕТКА".into();
        m.edit_filter();
        for message in [row(7, 4, 300), row(4, 99, 150), row(6, 50, 250)] {
            m.ingest(m.scope, Event::Message(message));
            if separate {
                m.apply_dialog_order();
            }
        }
        if !separate {
            m.apply_dialog_order();
        }
        order(&m, &[7, 6, 4]);
        m.filter.clear();
        m.edit_filter();
        order(&m, &[1, 7, 6, 4, 2, 3, 5]);
    }
}

#[test]
fn only_a_matching_unscheduled_ack_with_a_new_top_moves_the_peer() {
    let mut m = model();
    let pending = |peer, random_id, schedule_date| Event::Pending {
        peer: PeerId(peer),
        random_id,
        request: None,
        text: "ответ".into(),
        options: oblique_telegram::SendOptions {
            schedule_date,
            ..Default::default()
        },
    };
    let sent = |peer, random_id, id| Event::Sent {
        peer: PeerId(peer),
        random_id,
        id: MessageId(id),
    };
    frame(
        &mut m,
        [
            pending(7, 10, None),
            pending(6, 11, Some(100)),
            pending(5, 12, None),
            sent(4, 10, 4),
            sent(7, 13, 5),
            sent(6, 11, 6),
            sent(5, 12, 3),
        ],
    );
    order(&m, &[1, 2, 3, 4, 5, 6, 7]);
    frame(&mut m, [Event::Message(row(4, 8, 300))]);
    frame(&mut m, [sent(7, 10, 7)]);
    order(&m, &[1, 7, 4, 2, 3, 5, 6]);

    // The local acknowledgement lacked a date. Only its first projection
    // can supply one, a repeated ID with another timestamp cannot move it.
    for date in [100, 500] {
        let mut delivered = row(7, 7, date);
        delivered.outgoing = true;
        frame(&mut m, [Event::Message(delivered)]);
        order(&m, &[1, 4, 7, 2, 3, 5, 6]);
    }
}

#[test]
fn sent_at_orders_matching_ack_once_without_requiring_a_timeline() {
    for loaded in [false, true] {
        for separate in [false, true] {
            let mut m = model();
            let peer = PeerId(7);
            let id = MessageId(7);
            if loaded {
                crate::chat_keys::open_passive(&mut m, peer);
                fixture::populate(&mut m, peer, 3);
                crate::chat_keys::open_passive(&mut m, PeerId(1));
                m.commands.clear();
            }
            assert_eq!(m.timelines.contains_key(&peer), loaded);
            let sent_at = |peer, id, date| Event::SentAt {
                peer,
                id,
                date,
                byline: Default::default(),
            };
            m.ingest(m.scope, Event::Message(row(4, 8, 300)));
            m.ingest(
                m.scope,
                Event::Pending {
                    peer,
                    random_id: 17,
                    request: None,
                    text: "ответ".into(),
                    options: Default::default(),
                },
            );
            m.ingest(
                m.scope,
                Event::Sent {
                    peer,
                    random_id: 17,
                    id,
                },
            );
            if separate {
                m.apply_dialog_order();
                order(&m, &[1, 7, 4, 2, 3, 5, 6]);
            }
            // Neither another peer/id nor a nonpositive date resolves the ack.
            m.ingest(m.scope, sent_at(PeerId(6), id, 900));
            m.ingest(m.scope, sent_at(peer, MessageId(8), 900));
            m.ingest(m.scope, sent_at(peer, id, 0));
            m.ingest(m.scope, sent_at(peer, id, 100));
            m.apply_dialog_order();
            order(&m, &[1, 4, 7, 2, 3, 5, 6]);
            // Later conflicting receipts and projections never redate this ack.
            m.ingest(m.scope, sent_at(peer, id, 500));
            let mut delivered = row(peer.0, id.0, 700);
            delivered.outgoing = true;
            m.ingest(m.scope, Event::Message(delivered));
            m.apply_dialog_order();
            order(&m, &[1, 4, 7, 2, 3, 5, 6]);
            assert_eq!(m.timelines.contains_key(&peer), loaded);
            assert!(m.commands.is_empty());
        }
    }
}

#[test]
fn archive_activity_stays_in_its_folder_and_offline_discards_unapplied_moves() {
    let mut m = model();
    for peer in [2, 4, 6] {
        m.ingest(
            m.scope,
            Event::Archived {
                peer: PeerId(peer),
                archived: true,
            },
        );
    }
    let inbox = Event::Message(row(7, 8, 100));
    let archive = Event::Message(row(6, 4, 200));
    frame(&mut m, [inbox, archive]);
    order(&m, &[1, 7, 3, 5]);
    m.select_folder(true);
    order(&m, &[6, 2, 4]);
    m.select_folder(false);

    m.ingest(m.scope, Event::Message(row(5, 12, 300)));
    m.ingest(m.scope, Event::Auth(Auth::Offline));
    fixture::load(&mut m, 7, 3);
    m.apply_dialog_order();
    order(&m, &[1, 2, 3, 4, 5, 6, 7]);
}

#[test]
fn scrolling_keeps_the_stationary_neighbor_in_place_for_one_frame() {
    let mut m = model();
    m.capture_dialog_anchor(127., 60.); // Peer 3, seven pixels into the row.
    let below = Event::Message(row(7, 9, 100));
    let anchor = Event::Message(row(3, 4, 200));
    frame(&mut m, [below, anchor]);
    order(&m, &[1, 3, 7, 2, 4, 5, 6]);
    // Peer 3 itself moved. Peer 4 shifted by only one stride.
    assert_eq!(m.shifted_dialog_offset(60.), Some(187.));
    m.capture_dialog_anchor(187., 60.);
    m.apply_dialog_order();
    assert_eq!(m.shifted_dialog_offset(60.), None);
    m.capture_dialog_anchor(0., 60.);
    frame(&mut m, [Event::Message(row(5, 6, 300))]);
    assert_eq!(m.shifted_dialog_offset(60.), None);
}
