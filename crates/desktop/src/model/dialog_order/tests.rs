// SPDX-License-Identifier: GPL-3.0-or-later
use crate::model::{Model, fixture};
use oblique_telegram::folder_projection::{DialogMetadata, Kind};
use oblique_telegram::{
    AccountId, Auth, Command, Event, Message, MessageId, PeerId, Scope, SendOptions, TextKind,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
        extra: Default::default(),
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
    order(&m, &[3, 1, 6, 4, 2, 5, 7]);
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
    order(&m, &[3, 1, 6, 4, 2, 5, 7]);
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
    // At equal dates the later arrival is above, whatever its message ID.
    let second = Event::Message(row(2, 50, 500));
    let sixth = Event::Message(row(6, 9, 500));
    frame(&mut m, [second, sixth]);
    order(&m, &[1, 6, 2, 3, 4, 7, 5]);
    frame(&mut m, [Event::Message(row(5, 8, 500))]);
    order(&m, &[1, 5, 6, 2, 3, 4, 7]);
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
        reply_to: None,
        peer: PeerId(peer),
        random_id,
        request: None,
        text: "ответ".into(),
        options: SendOptions {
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
                marks: Default::default(),
            };
            m.ingest(m.scope, Event::Message(row(4, 8, 300)));
            m.ingest(
                m.scope,
                Event::Pending {
                    reply_to: None,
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

const KNOWN: [(i64, i32); 7] = [
    (1, 50),
    (2, 600),
    (3, 500),
    (4, 400),
    (5, 300),
    (6, 200),
    (7, 100),
];

fn fact(peer: i64, activity: Option<(i32, i32)>) -> DialogMetadata {
    DialogMetadata {
        peer: PeerId(peer),
        kind: Kind::Contact,
        has_unread_mention: Some(false),
        activity,
    }
}

/// What Telegram says about the last message of one chat.
fn news(peer: i64, activity: Option<(i32, i32)>) -> Event {
    Event::FolderMetadata(vec![fact(peer, activity)])
}

/// The chats of the fixture, each with the date of its last message.
fn dated(dates: &[(i64, i32)]) -> Model {
    let mut m = model();
    let facts = dates
        .iter()
        .map(|&(peer, date)| fact(peer, Some((3, date))));
    m.ingest(m.scope, Event::FolderMetadata(facts.collect()));
    m.apply_dialog_order();
    order(&m, &[1, 2, 3, 4, 5, 6, 7]);
    m
}

fn pin(peer: i64, pinned: bool) -> Event {
    let peer = PeerId(peer);
    Event::DialogPinned { peer, pinned }
}

fn archive(peer: i64, archived: bool) -> Event {
    let peer = PeerId(peer);
    Event::Archived { peer, archived }
}

#[test]
fn a_message_puts_its_chat_among_the_dates_which_telegram_has_named() {
    let mut m = dated(&KNOWN);
    // A chat which had been offline for long can receive an old message.
    frame(&mut m, [Event::Message(row(7, 4, 450))]);
    order(&m, &[1, 2, 3, 7, 4, 5, 6]);
    // Nothing but the facts tells about a service message.
    frame(&mut m, [news(6, Some((4, 550)))]);
    order(&m, &[1, 2, 6, 3, 7, 4, 5]);
    // Neither an edit nor another date of the same message is an event.
    let mut edit = row(5, 4, 900);
    edit.edited = true;
    frame(
        &mut m,
        [Event::Message(edit), news(4, Some((3, 900))), news(3, None)],
    );
    order(&m, &[1, 2, 6, 3, 7, 4, 5]);
    // The message and the facts about it are one event, not two.
    let both = [Event::Message(row(5, 5, 700)), news(5, Some((5, 700)))];
    frame(&mut m, both);
    frame(&mut m, [Event::Message(row(4, 6, 700))]);
    frame(&mut m, [news(5, Some((5, 700)))]);
    order(&m, &[1, 4, 5, 2, 6, 3, 7]);
}

#[test]
fn a_chat_which_loses_its_last_message_waits_for_the_date_of_the_one_before() {
    let mut m = dated(&KNOWN);
    // It came and went between two frames.
    let message = Event::Message(row(6, 4, 700));
    frame(&mut m, [message, news(6, None)]);
    order(&m, &[1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(m.folders.date(PeerId(6)), Some(200));

    // Here a frame has shown it.
    frame(&mut m, [Event::Message(row(6, 5, 700))]);
    order(&m, &[1, 6, 2, 3, 4, 5, 7]);
    frame(&mut m, [news(6, None)]);
    order(&m, &[1, 6, 2, 3, 4, 5, 7]);
    assert_eq!(m.folders.order.outdated, [PeerId(6)].into());
    // An ID below the deleted one, and only now is it believed.
    frame(&mut m, [news(6, Some((3, 350)))]);
    order(&m, &[1, 2, 3, 4, 6, 5, 7]);
    // The answer about the chat ends the doubt.
    m.folders.order.outdated.clear();
    frame(&mut m, [news(6, Some((2, 900)))]);
    order(&m, &[1, 2, 3, 4, 6, 5, 7]);

    // After a gap the chat keeps its place until something is known.
    let reset = Event::HistoryReset {
        peer: Some(PeerId(4)),
    };
    frame(&mut m, [reset]);
    order(&m, &[1, 2, 3, 4, 6, 5, 7]);
    frame(&mut m, [news(4, Some((9, 800)))]);
    order(&m, &[1, 4, 2, 3, 6, 5, 7]);
}

#[test]
fn the_first_date_after_a_gap_places_a_chat_and_any_other_first_date_does_not() {
    let mut m = model();
    let facts = [(2, 600), (3, 500), (4, 400), (5, 300)];
    let facts = facts.map(|(peer, date)| fact(peer, Some((3, date))));
    m.ingest(m.scope, Event::FolderMetadata(facts.into()));
    frame(&mut m, [news(6, Some((3, 450)))]);
    order(&m, &[1, 2, 3, 4, 5, 6, 7]);
    // The worker has lost the date before anybody has asked for it.
    frame(&mut m, [news(7, None)]);
    order(&m, &[1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(m.folders.order.outdated, [PeerId(7)].into());
    frame(&mut m, [news(7, Some((3, 550)))]);
    order(&m, &[1, 2, 7, 3, 4, 5, 6]);
}

/// Nothing may have happened in any of them, but nobody knows.
#[test]
fn a_gap_before_the_first_date_puts_every_chat_in_doubt() {
    let mut m = model();
    frame(&mut m, [Event::HistoryReset { peer: None }]);
    assert_eq!(m.folders.order.outdated.len(), 7);
    // The first date is not an answer about the chat.
    frame(&mut m, [news(6, Some((3, 200)))]);
    assert_eq!(m.folders.order.outdated.len(), 7);
}

#[test]
fn a_chat_in_doubt_still_goes_to_its_place_in_the_other_list() {
    let message = Event::Message(row(3, 4, 700));
    for message in [None, Some(message)] {
        let mut m = dated(&KNOWN);
        frame(&mut m, page(8, &[900, 100], true));
        let gone = [archive(3, true), news(3, None)];
        frame(&mut m, message.into_iter().chain(gone));
        m.select_folder(true);
        order(&m, &[8, 3, 9]);
    }
    // Without a date there is no place yet, so Telegram is asked for one.
    let mut m = model();
    frame(&mut m, page(8, &[900, 100], true));
    frame(&mut m, [archive(3, true)]);
    assert_eq!(m.folders.order.outdated, [PeerId(3)].into());
    frame(&mut m, [news(3, Some((3, 500)))]);
    m.select_folder(true);
    order(&m, &[8, 3, 9]);
}

#[test]
fn a_message_which_the_row_does_not_know_places_a_chat_without_a_date() {
    let mut m = model();
    let facts = [(2, 600), (3, 500), (4, 400), (5, 300)];
    let facts = facts.map(|(peer, date)| fact(peer, Some((3, date))));
    m.ingest(m.scope, Event::FolderMetadata(facts.into()));
    // A photo or a service message comes only with the facts.
    frame(&mut m, [news(7, Some((4, 450)))]);
    order(&m, &[1, 2, 3, 7, 4, 5, 6]);
}

#[test]
fn only_chats_with_news_leave_the_order_of_the_server() {
    // Drafts keep chats 3 and 6 above newer messages, 5 has no known date.
    let mut m = dated(&[(2, 600), (3, 50), (4, 400), (6, 80), (7, 100)]);
    frame(&mut m, [Event::Message(row(7, 4, 610))]);
    order(&m, &[1, 7, 2, 3, 4, 5, 6]);
    frame(&mut m, [Event::Message(row(6, 4, 500))]);
    order(&m, &[1, 7, 2, 6, 3, 4, 5]);
    // The draft counts as no older than the chat below it.
    frame(&mut m, [news(2, None)]);
    frame(&mut m, [news(2, Some((2, 300)))]);
    order(&m, &[1, 7, 6, 3, 4, 2, 5]);
}

#[test]
fn the_own_message_moves_its_chat_at_once_and_a_cancelled_one_moves_it_back() {
    let send = |m: &mut Model, peer, schedule_date| {
        let peer = PeerId(peer);
        m.drafts.insert(peer.0, "ответ".into());
        let options = SendOptions {
            schedule_date,
            ..Default::default()
        };
        m.open(peer);
        m.commands.clear();
        m.set_send_options(peer, options);
        m.request_send(peer);
        let Some(Command::Send { request, .. }) = m.commands.pop() else {
            panic!("expected the message")
        };
        let pending = Event::Pending {
            reply_to: None,
            peer,
            random_id: peer.0,
            request: Some(request),
            text: "ответ".into(),
            options,
        };
        frame(m, [pending]);
    };
    let mut m = dated(&KNOWN);
    m.ingest(m.scope, Event::Auth(Auth::Authorized));
    m.drafts_ready = true;
    m.commands.clear();
    // The clock is behind the last message there, which stays the newest.
    m.clock.set(150, Instant::now());
    send(&mut m, 4, None);
    order(&m, &[1, 2, 3, 4, 5, 6, 7]);
    m.clock.set(1_000, Instant::now());
    let later = SystemTime::now() + Duration::from_secs(3_600);
    let later = later.duration_since(UNIX_EPOCH).unwrap().as_secs();
    send(&mut m, 5, Some(later as i32));
    order(&m, &[1, 2, 3, 4, 5, 6, 7]);
    send(&mut m, 6, None);
    order(&m, &[1, 6, 2, 3, 4, 5, 7]);
    send(&mut m, 7, None);
    order(&m, &[1, 7, 6, 2, 3, 4, 5]);
    // The facts still speak of the message before it.
    frame(&mut m, [news(6, Some((3, 200)))]);
    order(&m, &[1, 7, 6, 2, 3, 4, 5]);

    let id = MessageId(4);
    let sent = Event::Sent {
        peer: PeerId(7),
        random_id: 7,
        id,
    };
    let sent_at = Event::SentAt {
        peer: PeerId(7),
        id,
        date: 450,
        byline: Default::default(),
        marks: Default::default(),
    };
    frame(&mut m, [sent, sent_at]);
    order(&m, &[1, 6, 2, 3, 7, 4, 5]);

    frame(&mut m, [Event::Aborted(6)]);
    order(&m, &[1, 6, 2, 3, 7, 4, 5]);
    frame(&mut m, [news(6, Some((3, 200)))]);
    order(&m, &[1, 2, 3, 7, 4, 5, 6]);
}

#[test]
fn pins_have_their_own_order_and_a_released_chat_returns_to_its_date() {
    let mut m = dated(&KNOWN);
    frame(&mut m, [pin(5, true)]);
    order(&m, &[5, 1, 2, 3, 4, 6, 7]);
    frame(&mut m, [pin(1, true), Event::Message(row(5, 4, 550))]);
    order(&m, &[1, 5, 2, 3, 4, 6, 7]);
    // It has received a message in the meantime.
    frame(&mut m, [pin(5, false)]);
    order(&m, &[1, 2, 5, 3, 4, 6, 7]);

    // The archive has an order of its own.
    frame(
        &mut m,
        [archive(3, true), archive(6, true), archive(4, true)],
    );
    order(&m, &[1, 2, 5, 7]);
    frame(&mut m, [Event::Message(row(6, 4, 900)), pin(4, true)]);
    order(&m, &[1, 2, 5, 7]);
    m.select_folder(true);
    order(&m, &[4, 6, 3]);
    m.select_folder(false);
    // Neither a pin nor the place in the archive comes along.
    frame(&mut m, [archive(4, false), archive(6, false)]);
    order(&m, &[1, 6, 2, 5, 4, 7]);
}

#[test]
fn the_release_of_a_chat_without_a_pin_changes_nothing() {
    // No date could bring it back to its place.
    let mut m = model();
    frame(&mut m, [pin(6, false)]);
    order(&m, &[1, 2, 3, 4, 5, 6, 7]);
}

#[test]
fn another_device_can_put_all_pins_in_order() {
    let mut m = dated(&KNOWN);
    frame(&mut m, [pin(4, true), archive(6, true), archive(7, true)]);
    order(&m, &[4, 1, 2, 3, 5]);
    m.ingest(m.scope, pin(7, true));
    let pins = |archived, peers: &[i64]| Event::PinnedOrder {
        archived,
        peers: peers.iter().copied().map(PeerId).collect(),
    };
    // A chat which is not loaded is left out, 4 is released and 6 returns.
    frame(&mut m, [pins(false, &[5, 77, 1, 6])]);
    order(&m, &[5, 1, 6, 2, 3, 4]);
    m.select_folder(true);
    order(&m, &[7]);
}

fn page(first: i64, dates: &[i32], archived: bool) -> [Event; 2] {
    let peers = first..first + dates.len() as i64;
    let dialogs = peers.clone().map(|id| oblique_telegram::Dialog {
        title: format!("Чат {id}"),
        archived,
        top_message: MessageId(3),
        ..fixture::contact_dialog(PeerId(id))
    });
    let facts = peers.zip(dates);
    let facts = facts.map(|(peer, &date)| fact(peer, Some((3, date))));
    [
        Event::FolderMetadata(facts.collect()),
        Event::Dialogs {
            archived,
            dialogs: dialogs.collect(),
            more: true,
        },
    ]
}

#[test]
fn an_older_page_leaves_the_rows_above_alone_and_a_sunken_chat_sinks_on() {
    let mut m = dated(&KNOWN);
    m.capture_dialog_anchor(187., 60.);
    // Chat 9 has a draft, 10 and 11 are as old as each other.
    frame(&mut m, page(8, &[90, 30, 80, 80], false));
    order(&m, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    assert_eq!(m.shifted_dialog_offset(60.), None);
    frame(&mut m, [news(3, None)]);
    frame(&mut m, [news(3, Some((2, 45)))]);
    order(&m, &[1, 2, 4, 5, 6, 7, 8, 9, 10, 11, 3]);
    // Only now does its real place become known. The view stays.
    m.capture_dialog_anchor(487., 60.);
    frame(&mut m, page(12, &[70, 60, 40], false));
    order(&m, &[1, 2, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 3, 14]);
    assert_eq!(m.shifted_dialog_offset(60.), None);
}

#[test]
fn the_archive_and_the_list_do_not_hold_each_other_back() {
    let mut m = dated(&KNOWN);
    // Newer than the list, but loaded after it.
    frame(&mut m, page(8, &[900, 800], true));
    frame(&mut m, [Event::Message(row(7, 4, 550))]);
    order(&m, &[1, 2, 7, 3, 4, 5, 6]);
    frame(&mut m, [Event::Message(row(9, 4, 950))]);
    order(&m, &[1, 2, 7, 3, 4, 5, 6]);
    m.select_folder(true);
    order(&m, &[9, 8]);
}

#[test]
fn the_view_does_not_follow_a_chat_which_moves_away() {
    for event in [pin(4, true), Event::Message(row(4, 9, 900))] {
        let mut m = dated(&KNOWN);
        m.capture_dialog_anchor(187., 60.); // Peer 4 is the first visible row.
        frame(&mut m, [event]);
        assert_eq!(m.indices[&PeerId(5)], 4);
        assert_eq!(m.shifted_dialog_offset(60.), None);
        // Two more rows come above the one which holds the view now.
        let above = [6, 7].map(|peer| Event::Message(row(peer, 9, 950)));
        frame(&mut m, above);
        assert_eq!(m.shifted_dialog_offset(60.), Some(307.));
    }
}

#[test]
fn nothing_is_done_for_a_frame_without_news() {
    let mut m = model();
    fixture::load(&mut m, 10_000, 3);
    let peers: Vec<_> = m.dialogs.iter().map(|d| d.peer.0).collect();
    let facts = |peer: &i64| fact(*peer, Some((3, 20_000 - *peer as i32)));
    let facts = peers.iter().map(facts).collect();
    m.ingest(m.scope, Event::FolderMetadata(facts));
    // The facts alone, a draft, an edit and a read chat do not count.
    let mut edit = row(9_000, 3, 90_000);
    edit.edited = true;
    m.ingest(m.scope, Event::Message(edit));
    m.drafts.insert(9_000, "черновик".into());
    m.apply_dialog_order();
    assert_eq!(m.folders.order.runs, 0);
    let last = m.dialogs.iter().rfind(|d| !d.pinned && !d.archived);
    let last = last.unwrap().peer;
    for id in 4..304 {
        m.ingest(m.scope, Event::Message(row(last.0, id, 30_000 + id)));
    }
    for _ in 0..3 {
        m.apply_dialog_order();
        assert_eq!(m.folders.order.runs, 1);
    }
    let first = m.dialogs.iter().find(|d| !d.pinned && !d.archived);
    assert_eq!(first.unwrap().peer, last);
}

#[cfg(feature = "lab")]
#[test]
fn an_open_folder_keeps_its_pins_and_is_put_in_order_once_per_frame() {
    use crate::folder_view::Action;
    use oblique_telegram::folder_projection::{Rules, TabId, lab_folders};
    let mut m = dated(&KNOWN);
    let scope = m.scope;
    m.folders.book.activate(scope);
    let ticket = m.folders.book.begin(scope).unwrap();
    let people = Rules {
        contacts: true,
        ..Rules::default()
    };
    let pins = [PeerId(6), PeerId(4)];
    let folder = lab_folders(&[("Люди", &pins, people)]);
    assert!(m.folders.book.complete(ticket, Ok(folder)));
    let before = m.folders.rebuilds;
    m.folder_action(Action::Choose(scope, TabId::Folder(2)));
    let shown = |m: &Model| -> Vec<_> { m.filtered.iter().map(|&i| m.dialogs[i].peer.0).collect() };
    assert_eq!(shown(&m), [6, 4, 2, 3, 5, 7, 1]);
    assert_eq!(m.folders.rebuilds, before + 1);
    let mut draw = |events: Vec<Event>, expected: [i64; 7], rebuilds| {
        let before = m.folders.rebuilds;
        frame(&mut m, events);
        m.prepare_folder_frame();
        assert_eq!(shown(&m), expected);
        assert_eq!(m.folders.rebuilds, before + rebuilds);
    };
    // Its pins stay, and a chat pinned in the common list goes by its date.
    let messages = [(4, 700), (7, 700), (1, 650), (5, 700)];
    let messages = messages.map(|(peer, date)| Event::Message(row(peer, 4, date)));
    draw(messages.into(), [6, 4, 5, 7, 1, 2, 3], 1);
    draw(vec![], [6, 4, 5, 7, 1, 2, 3], 0);
    // A service message and a deletion count here as in the common list.
    draw(vec![news(3, Some((9, 660)))], [6, 4, 5, 7, 3, 1, 2], 1);
    draw(vec![news(3, None)], [6, 4, 5, 7, 3, 1, 2], 1);
    draw(vec![pin(3, true)], [6, 4, 5, 7, 3, 1, 2], 1);
    // An own message in a chat which the common list has pinned.
    let peer = PeerId(1);
    let id = MessageId(5);
    let pending = Event::Pending {
        reply_to: None,
        peer,
        random_id: 1,
        request: None,
        text: "ответ".into(),
        options: SendOptions::default(),
    };
    let sent = Event::Sent {
        peer,
        random_id: 1,
        id,
    };
    draw(vec![pending, sent], [6, 4, 1, 5, 7, 3, 2], 1);
    let sent_at = Event::SentAt {
        peer,
        id,
        date: 680,
        byline: Default::default(),
        marks: Default::default(),
    };
    draw(vec![sent_at], [6, 4, 5, 7, 1, 3, 2], 1);
}
