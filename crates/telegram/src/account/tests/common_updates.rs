// SPDX-License-Identifier: GPL-3.0-or-later
//! CR-T30 and CR-T36. Exercise the real common difference path with scripted TL only.
use super::super::common_updates::NewIncoming;
use super::*;
use crate::wire::ROOM;

const COMMON: u32 = f::updates::GetDifference::CONSTRUCTOR_ID;

fn common_page(
    slice: bool,
    rows: Vec<e::Message>,
    updates: Vec<e::Update>,
) -> e::updates::Difference {
    let cursor = t::updates::State { pts: 15, ..state() }.into();
    if slice {
        e::updates::Difference::Slice(t::updates::DifferenceSlice {
            new_messages: rows,
            new_encrypted_messages: vec![],
            other_updates: updates,
            users: vec![],
            chats: vec![],
            intermediate_state: cursor,
        })
    } else {
        e::updates::Difference::Difference(t::updates::Difference {
            new_messages: rows,
            new_encrypted_messages: vec![],
            other_updates: updates,
            users: vec![],
            chats: vec![],
            state: cursor,
        })
    }
}

fn reply(slice: bool, rows: Vec<e::Message>, updates: Vec<e::Update>) -> Vec<u8> {
    common_page(slice, rows, updates).to_bytes()
}

fn edit(id: i32, pts: i32, body: &str) -> e::Update {
    let mut row = text(id);
    row.edit_date = Some(8);
    row.message = body.into();
    t::UpdateEditMessage {
        message: row.into(),
        pts,
        pts_count: i32::from(pts != 0),
    }
    .into()
}

fn remove(id: i32) -> e::Update {
    t::UpdateDeleteMessages {
        messages: vec![id],
        pts: 15,
        pts_count: 1,
    }
    .into()
}

fn new(id: i32, pts: i32) -> e::Update {
    t::UpdateNewMessage {
        message: text(id).into(),
        pts,
        pts_count: 1,
    }
    .into()
}

async fn recover(c: &mut Connected<'_>) {
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    c.recover().await.unwrap();
}

#[tokio::test]
async fn full_and_sliced_pages_publish_only_the_edit_deletion_and_remaining_row() {
    for slice in [false, true] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let rows = (60..=62).map(|id| text(id).into()).collect();
        let updates = vec![edit(60, 14, "changed"), remove(61)];
        let mut rpc = vec![(COMMON, Ok(reply(slice, rows, updates)))];
        if slice {
            let end =
                e::updates::Difference::Empty(t::updates::DifferenceEmpty { date: 6, seq: 3 });
            rpc.push((COMMON, Ok(end.to_bytes())));
        }
        let mut c = authorized_fixture(&a, scripted(rpc)).await;
        recover(&mut c).await;
        assert_eq!(c.boxes.session_state().pts, 15);
        if slice {
            assert_eq!(c.boxes.get_difference().unwrap().pts, 15);
            c.recover().await.unwrap();
        }
        assert!(c.boxes.get_difference().is_none());
        assert!(
            matches!(events.try_recv(), Ok(Event::RecoveredMessage(m)) if m.peer == PeerId(6) && m.id == MessageId(60) && m.edited && m.text == "changed")
        );
        assert!(
            matches!(events.try_recv(), Ok(Event::Deleted { peer: None, ids }) if ids == [MessageId(61)])
        );
        assert!(
            matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(62) && m.text == "test")
        );
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn unordered_edits_win_over_both_originals_and_deletion_wins_over_edits() {
    for reverse in [false, true] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let rows = vec![text(60).into(), text(61).into()];
        let mut updates = vec![
            new(60, 11),
            new(61, 12),
            edit(60, 0, "changed"),
            edit(61, 14, "deleted"),
            remove(61),
        ];
        if reverse {
            updates.reverse();
        }
        let mut c = authorized_fixture(
            &a,
            scripted(vec![(COMMON, Ok(reply(reverse, rows, updates)))]),
        )
        .await;
        recover(&mut c).await;
        assert!(
            matches!(events.try_recv(), Ok(Event::RecoveredMessage(m)) if m.id == MessageId(60) && m.text == "changed")
        );
        assert!(
            matches!(events.try_recv(), Ok(Event::Deleted { peer: None, ids }) if ids == [MessageId(61)])
        );
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn newest_revision_stays_peer_scoped_and_inbox_follows_the_remaining_messages() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut other = text(60);
    other.peer_id = t::PeerUser { user_id: 7 }.into();
    let rows = vec![text(60).into(), other.into()];
    let read = t::UpdateReadHistoryInbox {
        folder_id: None,
        peer: peer(),
        top_msg_id: None,
        max_id: 60,
        still_unread_count: 0,
        pts: 15,
        pts_count: 1,
    };
    let updates = vec![edit(60, 14, "final"), edit(60, 13, "old"), read.into()];
    let mut c =
        authorized_fixture(&a, scripted(vec![(COMMON, Ok(reply(true, rows, updates)))])).await;
    recover(&mut c).await;
    assert!(
        matches!(events.try_recv(), Ok(Event::RecoveredMessage(m)) if m.peer == PeerId(6) && m.text == "final")
    );
    assert!(
        matches!(events.try_recv(), Ok(Event::Message(m)) if m.peer == PeerId(7) && m.text == "test")
    );
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Inbox {
            peer: PeerId(6),
            through: MessageId(60),
            unread: 0
        })
    ));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn a_channel_with_the_same_id_is_outside_the_common_deletion() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut row = text(61);
    row.peer_id = t::PeerChannel { channel_id: 42 }.into();
    let channel = chats::peer_id(&row.peer_id).unwrap();
    let post = t::UpdateNewChannelMessage {
        message: row.into(),
        pts: 501,
        pts_count: 1,
    };
    let data = reply(false, vec![text(61).into()], vec![post.into(), remove(61)]);
    let mut c = authorized_fixture(&a, scripted(vec![(COMMON, Ok(data))])).await;
    c.boxes.try_set_channel_state(42, 500);
    recover(&mut c).await;
    assert!(
        matches!(events.try_recv(), Ok(Event::Deleted { peer: None, ids }) if ids == [MessageId(61)])
    );
    assert!(
        matches!(events.try_recv(), Ok(Event::Message(m)) if m.peer == channel && m.id == MessageId(61))
    );
    assert_eq!(c.boxes.session_state().channels[0].pts, 501);
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn an_edit_cannot_bypass_a_protected_copy() {
    for restricted_edit in [false, true] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut old = text(60);
        old.noforwards = !restricted_edit;
        let mut changed = text(60);
        changed.noforwards = restricted_edit;
        let update = t::UpdateEditMessage {
            message: changed.into(),
            pts: 14,
            pts_count: 1,
        };
        let data = reply(false, vec![old.into()], vec![update.into()]);
        let mut c = authorized_fixture(&a, scripted(vec![(COMMON, Ok(data))])).await;
        recover(&mut c).await;
        assert!(
            matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(60) && m.extra.protected)
        );
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn newer_edited_snapshot_wins_over_an_older_edit_on_the_same_page() {
    for slice in [false, true] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut latest = text(60);
        latest.edit_date = Some(10);
        latest.message = "latest".into();
        let data = reply(slice, vec![latest.into()], vec![edit(60, 14, "old")]);
        let mut c = authorized_fixture(&a, scripted(vec![(COMMON, Ok(data))])).await;
        recover(&mut c).await;
        assert!(
            matches!(events.try_recv(), Ok(Event::RecoveredMessage(m)) if m.peer == PeerId(6) && m.id == MessageId(60) && m.edited && m.text == "latest")
        );
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn protected_basic_group_original_protects_the_row_of_a_later_edit() {
    for slice in [false, true] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut row = text(60);
        row.peer_id = t::PeerChat { chat_id: 42 }.into();
        let group = chats::peer_id(&row.peer_id).unwrap();
        // Neither copy loses the limit that only the other one names, and the
        // shorter timer holds for both.
        row.ttl_period = Some(90);
        let edit = t::UpdateEditMessage {
            message: row.clone().into(),
            pts: 14,
            pts_count: 1,
        };
        row.noforwards = true;
        row.ttl_period = Some(60);
        let data = reply(slice, vec![row.into()], vec![edit.into()]);
        let mut c = authorized_fixture(&a, scripted(vec![(COMMON, Ok(data))])).await;
        recover(&mut c).await;
        assert!(
            matches!(events.try_recv(), Ok(Event::Message(m)) if m.peer == group && m.id == MessageId(60)
                && m.extra.protected && m.extra.expires == Some(183))
        );
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn single_protected_group_snapshot_shows_its_text_and_no_one_time_attachment() {
    for slice in [false, true] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut row = text(60);
        row.peer_id = t::PeerChat { chat_id: 42 }.into();
        row.noforwards = true;
        let group = chats::peer_id(&row.peer_id).unwrap();
        let mut attachment = row.clone();
        attachment.id = 61;
        attachment.noforwards = false;
        let mut media = t::MessageMediaDocument::from_bytes(&[0; 4]).unwrap();
        media.ttl_seconds = Some(10);
        media.document = Some(t::DocumentEmpty { id: 20 }.into());
        attachment.media = Some(media.into());
        let data = reply(slice, vec![row.into(), attachment.into()], vec![]);
        let mut c = authorized_fixture(&a, scripted(vec![(COMMON, Ok(data))])).await;
        recover(&mut c).await;
        for (id, body, preview) in [(60, "test", "test"), (61, "", "Видео больше недоступно")]
        {
            assert!(
                matches!(events.try_recv(), Ok(Event::Message(m)) if m.peer == group && m.id == MessageId(id)
                    && m.extra.protected && m.text == body && m.preview() == preview)
            );
        }
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn newer_empty_caption_replaces_the_previous_text_instead_of_replaying_an_edit() {
    for slice in [false, true] {
        for target in [peer(), t::PeerChat { chat_id: 42 }.into()] {
            let (a, mut events) = account(Arc::new(TestVault::default()));
            let peer = chats::peer_id(&target).unwrap();
            let mut latest = text(60);
            latest.peer_id = target;
            latest.edit_date = Some(8);
            let edit = t::UpdateEditMessage {
                message: latest.clone().into(),
                pts: 14,
                pts_count: 1,
            };
            latest.message.clear();
            latest.edit_date = Some(10);
            let data = reply(slice, vec![latest.into()], vec![edit.into()]);
            let mut c = authorized_fixture(&a, scripted(vec![(COMMON, Ok(data))])).await;
            recover(&mut c).await;
            // The row arrives for the first time, so it also counts as new.
            assert!(
                matches!(events.try_recv(), Ok(Event::RecoveredMessage(m)) if m.peer == peer && m.id == MessageId(60)
                    && m.text.is_empty() && m.extra.kind == crate::Kind::Empty)
            );
            assert!(events.try_recv().is_err());
        }
    }
}

#[tokio::test]
async fn only_the_edit_with_a_new_incoming_update_is_recovered() {
    for slice in [false, true] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let changes = vec![new(60, 11), edit(60, 12, "new"), edit(61, 13, "old")];
        let data = reply(slice, vec![], changes);
        let mut c = authorized_fixture(&a, scripted(vec![(COMMON, Ok(data))])).await;
        recover(&mut c).await;
        assert!(
            matches!(events.try_recv(), Ok(Event::RecoveredMessage(m)) if m.id == MessageId(60) && m.edited && m.text == "new")
        );
        assert!(
            matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(61) && m.edited && m.text == "old")
        );
        assert!(events.try_recv().is_err());
    }
}

fn revision(mut row: t::Message) -> crate::Message {
    row.edit_date = Some(8);
    chats::project(row.into(), None).unwrap().unwrap()
}

#[test]
fn evidence_is_page_peer_id_and_direction_specific() {
    let mut group = text(60);
    group.peer_id = t::PeerChat { chat_id: 42 }.into();
    let mut outgoing = text(61);
    outgoing.out = true;
    let mut conflict = text(62);
    conflict.out = true;
    let rows = vec![group.clone().into(), outgoing.into(), conflict.into()];
    let page = common_page(true, rows, vec![new(62, 11), new(63, 10), new(64, 16)]);
    let evidence = NewIncoming::common(&page, 10);
    let mut current = revision(group);
    assert!(evidence.contains(&current));
    assert!(!NewIncoming::default().contains(&current));
    assert!(!NewIncoming::common(&page, 15).contains(&current));
    current.outgoing = true;
    assert!(!evidence.contains(&current));
    current.outgoing = false;
    current.id = MessageId(61);
    assert!(!evidence.contains(&current));
    for id in 60..=64 {
        assert!(!evidence.contains(&revision(text(id))));
    }
}

#[test]
fn channel_evidence_excludes_stale_posts_and_mixed_common_updates() {
    let post = |id| {
        let mut row = text(id);
        row.peer_id = t::PeerChannel { channel_id: 42 }.into();
        row
    };
    let update = |id, pts| {
        e::Update::NewChannelMessage(t::UpdateNewChannelMessage {
            message: post(id).into(),
            pts,
            pts_count: 1,
        })
    };
    let mixed = common_page(false, vec![], vec![update(60, 11)]);
    assert!(!NewIncoming::common(&mixed, 10).contains(&revision(post(60))));
    for last in [false, true] {
        let page = e::updates::ChannelDifference::Difference(t::updates::ChannelDifference {
            r#final: last,
            pts: 503,
            timeout: None,
            new_messages: vec![post(60).into()],
            other_updates: vec![update(61, 501), update(62, 500)],
            chats: vec![],
            users: vec![],
        });
        let evidence = NewIncoming::channel(&page, 500);
        assert!(evidence.contains(&revision(post(60))));
        assert!(evidence.contains(&revision(post(61))));
        assert!(!evidence.contains(&revision(post(62))));
        assert!(!evidence.contains(&revision(text(60))));
        let mut elsewhere = post(61);
        elsewhere.peer_id = t::PeerChannel { channel_id: 43 }.into();
        assert!(!evidence.contains(&revision(elsewhere)));
    }
}

#[test]
fn an_oversized_page_cannot_supply_partial_evidence() {
    let update = t::UpdateChannelTooLong {
        channel_id: 42,
        pts: None,
    };
    let mut page = common_page(false, vec![text(60).into()], vec![update.into(); 10_000]);
    assert!(!NewIncoming::common(&page, 10).contains(&revision(text(60))));
    assert_eq!(
        super::super::common_updates::reconcile(&mut page),
        Err(Failure::Protocol)
    );
}

/// While the worker waits for a slow answer, Grammers goes on receiving.
#[tokio::test]
async fn a_message_which_found_no_room_comes_with_the_missed_updates() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let (tx, updates) = mpsc::channel(ROOM);
    let missed = vec![text(62).into(), text(63).into()];
    let script = scripted(vec![(COMMON, Ok(reply(false, missed, vec![])))]);
    c.wire = Wire::fixture_with(c.wire.session.clone(), script, updates);
    let packet = |update: e::Update| {
        let date = state().date;
        UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort { update, date }))
    };
    let send = |update| tx.try_send(packet(update)).is_ok();
    async fn take(c: &mut Connected<'_>) -> bool {
        let update = c.wire.next().await.unwrap();
        let closed = matches!(update, UpdatesLike::ConnectionClosed);
        c.process(Input::Update(Box::new(update))).await.unwrap();
        closed
    }
    // Almost full, nothing is lost and nothing is asked for.
    for _ in 0..ROOM - 1 {
        assert!(send(e::Update::Config));
    }
    for _ in 0..ROOM - 1 {
        assert!(!take(&mut c).await);
    }
    assert!(c.boxes.get_difference().is_none());

    for _ in 0..ROOM {
        assert!(send(e::Update::Config));
    }
    assert!(!send(new(62, 14)));
    for _ in 0..ROOM {
        assert!(!take(&mut c).await);
        assert!(c.boxes.get_difference().is_none());
        // Nobody takes this state for the current one.
        assert_ne!(c.wire.waiting(), 0);
    }
    // These have room again, and the gap is asked for all the same.
    assert!(send(new(63, 15)));
    assert!(send(e::Update::Config));
    assert!(take(&mut c).await);
    assert!(!take(&mut c).await);
    assert!(
        events.try_recv().is_err(),
        "it would overtake the missed one"
    );
    c.recover().await.unwrap();
    for id in [62, 63] {
        assert!(matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(id)));
    }
    assert!(events.try_recv().is_err());
    // Once is enough.
    assert!(!take(&mut c).await);
    assert_eq!(c.wire.waiting(), 0);
    assert!(c.boxes.get_difference().is_none());
}

fn short(date: i32, update: e::Update) -> UpdatesLike {
    UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort { update, date }))
}

/// The form in which Telegram sends most private messages.
fn short_message(id: i32, pts: i32, date: i32) -> UpdatesLike {
    UpdatesLike::Updates(e::Updates::UpdateShortMessage(t::UpdateShortMessage {
        out: false,
        mentioned: false,
        media_unread: false,
        silent: false,
        id,
        user_id: 100_001,
        message: "test".into(),
        pts,
        pts_count: 1,
        date,
        fwd_from: None,
        via_bot_id: None,
        reply_to: None,
        entities: None,
        ttl_period: None,
    }))
}

/// The same message as a packet with a part for everything.
fn long_message(id: i32, pts: i32, date: i32) -> UpdatesLike {
    UpdatesLike::Updates(e::Updates::Updates(t::Updates {
        updates: vec![new(id, pts)],
        users: vec![],
        chats: vec![],
        date,
        seq: 0,
    }))
}

fn told(events: &mut mpsc::Receiver<Event>) -> Vec<i32> {
    let rows = std::iter::from_fn(|| events.try_recv().ok());
    rows.filter_map(|event| match event {
        Event::Message(row) => Some(row.id.0),
        _ => None,
    })
    .collect()
}

/// Grammers asks for missed updates after every start and after a quiet quarter
/// of an hour as well. If Telegram refuses that, the live messages still come.
#[tokio::test]
async fn short_messages_do_not_wait_if_nothing_is_known_to_be_lost() {
    for start in [true, false] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let refused = Box::new(|_| Err(RpcFailure::Other(Failure::FloodWait(3600))));
        let mut c = authorized_fixture(&a, refused).await;
        if start {
            c.boxes = MessageBoxes::load(c.boxes.session_state());
            c.recovery = Default::default();
        } else {
            // The deadline of Grammers cannot be moved. This asks as well.
            let chat = t::EncryptedMessageService {
                random_id: 1,
                chat_id: 1,
                date: 5,
                bytes: vec![],
            };
            let secret = t::UpdateNewEncryptedMessage {
                message: chat.into(),
                qts: 9,
            };
            let input = Input::Update(Box::new(short(6, secret.into())));
            c.process(input).await.unwrap();
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        c.next_difference = Instant::now();
        c.sync().await.unwrap();
        assert!(c.boxes.get_difference().is_some());
        let before = c.boxes.session_state().date;
        for n in 0..3 {
            let (id, pts) = (70 + 2 * n, 11 + 2 * n);
            for packet in [
                short_message(id, pts, 90),
                long_message(id + 1, pts + 1, 90),
            ] {
                c.process(Input::Update(Box::new(packet))).await.unwrap();
            }
            assert_eq!(told(&mut events), [id, id + 1], "{start}");
            let now = c.boxes.session_state();
            assert_eq!(
                (now.pts, now.date),
                (if start { 10 } else { pts + 1 }, before)
            );
        }
    }
}

/// For half a second a gap only waits for its packets. What has no pts can be
/// lost with them.
#[tokio::test]
async fn a_gap_which_is_still_open_does_not_move_the_date_either() {
    for closes in [true, false] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![])).await;
        for packet in [long_message(62, 12, 6), short(90, e::Update::Config)] {
            c.process(Input::Update(Box::new(packet))).await.unwrap();
        }
        assert!(told(&mut events).is_empty());
        let now = c.boxes.session_state();
        assert_eq!((now.pts, now.date), (10, 5));
        if closes {
            for packet in [short_message(61, 11, 91), short(92, e::Update::Config)] {
                c.process(Input::Update(Box::new(packet))).await.unwrap();
            }
            assert_eq!(told(&mut events), [61, 62]);
            let now = c.boxes.session_state();
            assert_eq!((now.pts, now.date), (12, 92));
        } else {
            tokio::time::sleep(Duration::from_millis(600)).await;
            c.difference_deadline();
            let asked = c.boxes.get_difference().unwrap();
            assert_eq!((asked.pts, asked.date), (10, 5));
        }
    }
}

/// What has no pts is found by the date alone, and a channel by its hint.
#[tokio::test]
async fn later_packets_do_not_move_the_place_from_which_missed_updates_are_asked() {
    const CHANNEL: i64 = 42;
    // Either of two chats is marked as unread.
    let mark = |user_id| -> e::Update {
        t::UpdateDialogUnreadMark {
            peer: t::DialogPeer {
                peer: t::PeerUser { user_id }.into(),
            }
            .into(),
            unread: true,
            saved_peer_id: None,
        }
        .into()
    };
    for lost_connection in [false, true] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let list = e::messages::Dialogs::Slice(paging::slice(1..=2)).to_bytes();
        let list = (f::messages::GetDialogs::CONSTRUCTOR_ID, Ok(list));
        let mut c = authorized_fixture(&a, scripted(vec![list])).await;
        let hash = grammers_session::types::PeerAuth::from_hash(1);
        c.wire
            .session
            .cache_peer(PeerInfo::Channel {
                id: CHANNEL,
                auth: Some(hash),
                kind: Some(grammers_session::types::ChannelKind::Megagroup),
            })
            .await
            .unwrap();
        c.boxes.try_set_channel_state(CHANNEL, 100);
        let (mut dialogs, _) = chats::dialogs(&c.wire, false, Cursor::Start, &mut c.boxes)
            .await
            .unwrap();
        let start = std::time::SystemTime::UNIX_EPOCH;
        c.unread_marks
            .watch(&mut dialogs, crate::mute::Stamp::uncertain(start));
        let hint = t::UpdateChannelTooLong {
            channel_id: CHANNEL,
            pts: Some(103),
        };
        let mut page = common_page(
            false,
            vec![text(62).into(), text(63).into()],
            vec![mark(100_001), mark(100_002), hint.into()],
        );
        let e::updates::Difference::Difference(d) = &mut page else {
            panic!()
        };
        let e::updates::State::State(last) = &mut d.state;
        (last.date, last.seq) = (60, 4);
        let script: Script = Box::new(move |bytes| {
            let from_before = f::updates::GetDifference {
                pts: 10,
                pts_limit: None,
                pts_total_limit: None,
                date: 6,
                qts: 0,
                qts_limit: None,
            };
            assert_eq!(bytes, from_before.to_bytes());
            Ok(page.to_bytes())
        });
        let (tx, updates) = mpsc::channel(ROOM);
        c.wire = Wire::fixture_with(c.wire.session.clone(), script, updates);
        let mut before = 1;
        tx.try_send(short(6, e::Update::Config)).unwrap();
        if lost_connection {
            tx.try_send(UpdatesLike::ConnectionClosed).unwrap();
        } else {
            while tx.try_send(short(6, e::Update::Config)).is_ok() {
                before += 1;
            }
            // The first mark is lost, a message and the last one of the channel.
        }
        for _ in 0..=before {
            let update = c.wire.next().await.unwrap();
            c.process(Input::Update(Box::new(update))).await.unwrap();
        }
        assert!(c.boxes.get_difference().is_some());
        assert!(events.try_recv().is_err());

        // All these are newer than the gap.
        let row = e::Updates::Combined(t::UpdatesCombined {
            updates: vec![new(63, 15), mark(100_002)],
            users: vec![],
            chats: vec![],
            date: 40,
            seq_start: 4,
            seq: 4,
        });
        for later in [UpdatesLike::Updates(row), short_message(63, 15, 50)] {
            c.process(Input::Update(Box::new(later))).await.unwrap();
        }
        c.process(Input::Update(Box::new(short(55, e::Update::Config))))
            .await
            .unwrap();
        let mut seen = vec![];
        let mut take = |events: &mut mpsc::Receiver<Event>| {
            while let Ok(event) = events.try_recv() {
                seen.push(match event {
                    Event::Message(m) => i64::from(m.id.0),
                    // A difference only says that the mark has changed.
                    Event::DialogUnreadMark { peer, marked } => match marked {
                        Some(true) => peer.0,
                        _ => -peer.0,
                    },
                    _ => panic!(),
                });
            }
        };
        take(&mut events);
        c.recover().await.unwrap();
        take(&mut events);
        // The mark of the later packet does not wait. The lost one is found.
        assert_eq!(seen, [100_002, -100_001, -100_002, 62, 63]);
        let asked = c.boxes.get_channel_difference().unwrap();
        assert_eq!(asked.pts, 100, "from the last known place of the channel");
        assert!(c.boxes.get_difference().is_none());
        let now = c.boxes.session_state();
        assert_eq!((now.pts, now.date, now.seq), (15, 60, 4));
    }
}
