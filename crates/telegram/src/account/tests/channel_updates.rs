// SPDX-License-Identifier: GPL-3.0-or-later
//! CR-T16, CR-T17, CR-T19 and CR-T24. Exercise the same cursors as the real worker.
use super::*;
use grammers_session::updates::MessageBox;

const CHANNEL: i64 = 42;
const CDIFF: u32 = f::updates::GetChannelDifference::CONSTRUCTOR_ID;

fn hint(pts: Option<i32>) -> e::Update {
    t::UpdateChannelTooLong {
        channel_id: CHANNEL,
        pts,
    }
    .into()
}

fn packet(update: e::Update) -> Input {
    Input::Update(Box::new(UpdatesLike::Updates(e::Updates::UpdateShort(
        t::UpdateShort { update, date: 6 },
    ))))
}

async fn connected(account: &Account, script: Script) -> Connected<'_> {
    let mut c = authorized_fixture(account, script).await;
    c.wire
        .session
        .cache_peer(PeerInfo::Channel {
            id: CHANNEL,
            auth: Some(grammers_session::types::PeerAuth::from_hash(1)),
            kind: Some(grammers_session::types::ChannelKind::Megagroup),
        })
        .await
        .unwrap();
    c.boxes.try_set_channel_state(CHANNEL, 500);
    c
}

#[tokio::test]
async fn only_an_unknown_channel_uses_the_servers_position() {
    for known in [false, true] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![])).await;
        if known {
            c.boxes.try_set_channel_state(CHANNEL, 500);
        }
        for pts in [520, 530] {
            c.process(packet(hint(Some(pts)))).await.unwrap();
            let request = c.boxes.get_channel_difference().unwrap();
            assert_eq!(request.pts, if known { 500 } else { 520 });
        }
        assert_eq!(c.boxes.session_state().pts, state().pts);
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn zero_hint_is_absent_and_never_installs_a_zero_cursor() {
    for known in [false, true] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![])).await;
        if known {
            c.boxes.try_set_channel_state(CHANNEL, 500);
        }
        c.process(packet(hint(Some(0)))).await.unwrap();
        assert_eq!(
            c.boxes.get_channel_difference().map(|r| r.pts),
            known.then_some(500)
        );
        assert_eq!(c.boxes.session_state().channels.len(), usize::from(known));
        assert_eq!(
            c.process(packet(hint(Some(-1)))).await,
            Err(Failure::Protocol)
        );
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn first_channel_post_in_the_packet_precedes_the_hint_in_either_wire_order() {
    for pts in [Some(120), Some(0), None] {
        for reversed in [false, true] {
            let (a, mut events) = account(Arc::new(TestVault::default()));
            let mut c = authorized_fixture(&a, scripted(vec![])).await;
            let mut updates = vec![new_post(post(5).into(), 100), hint(pts)];
            if reversed {
                updates.reverse();
            }
            let batch = t::Updates {
                updates,
                users: vec![],
                chats: vec![],
                date: 6,
                seq: 0,
            };
            c.process(Input::Update(Box::new(UpdatesLike::Updates(batch.into()))))
                .await
                .unwrap();
            assert_eq!(c.boxes.get_channel_difference().unwrap().pts, 100);
            assert!(matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(5)));
            assert!(events.try_recv().is_err());
        }
    }
}

#[tokio::test]
async fn multiple_hints_on_an_unknown_channel_keep_the_lowest_positive_position() {
    for with_post in [true, false] {
        for reversed in [false, true] {
            let (a, _events) = account(Arc::new(TestVault::default()));
            let mut c = authorized_fixture(&a, scripted(vec![])).await;
            let mut updates = vec![hint(Some(120)), hint(Some(0)), hint(Some(90))];
            if with_post {
                updates.insert(1, new_post(post(5).into(), 100));
            }
            if reversed {
                updates.reverse();
            }
            let batch = t::Updates {
                updates,
                users: vec![],
                chats: vec![],
                date: 6,
                seq: 0,
            };
            c.process(Input::Update(Box::new(UpdatesLike::Updates(batch.into()))))
                .await
                .unwrap();
            assert_eq!(c.boxes.get_channel_difference().unwrap().pts, 90);
        }
    }
}

#[tokio::test]
async fn channel_hint_uses_only_its_own_positions_and_preserves_known_cursors() {
    for (prior, expected) in [(None, 100), (Some(90), 90), (Some(150), 150)] {
        let (a, _events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![])).await;
        if let Some(pts) = prior {
            c.boxes.try_set_channel_state(CHANNEL, pts);
        }
        let mut other = post(3);
        other.peer_id = t::PeerChannel { channel_id: 43 }.into();
        let updates = vec![
            new_post(other.into(), 25),
            hint(Some(120)),
            new_post(post(7).into(), 110),
            new_post(post(5).into(), 100),
        ];
        let batch = t::UpdatesCombined {
            updates,
            users: vec![],
            chats: vec![],
            date: 6,
            seq_start: 4,
            seq: 4,
        };
        c.process(Input::Update(Box::new(UpdatesLike::Updates(batch.into()))))
            .await
            .unwrap();
        assert_eq!(c.boxes.get_channel_difference().unwrap().pts, expected);
    }
}

#[tokio::test]
async fn empty_final_page_can_confirm_but_never_roll_back_the_channel() {
    for pts in [500, 499, 0, -1] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let empty = e::updates::ChannelDifference::Empty(t::updates::ChannelDifferenceEmpty {
            r#final: true,
            pts,
            timeout: None,
        });
        let mut c = connected(&a, scripted(vec![(CDIFF, Ok(empty.to_bytes()))])).await;
        c.process(packet(hint(None))).await.unwrap();
        if pts == 500 {
            c.recover().await.unwrap();
            assert!(c.boxes.get_channel_difference().is_none());
        } else {
            assert_eq!(c.recover().await, Err(Failure::Protocol));
        }
        assert_eq!(c.boxes.session_state().channels[0].pts, 500);
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn stalled_page_does_not_publish_or_spin_and_resumes_from_the_old_cursor() {
    for stale in [
        page(false, 500, vec![], vec![post(60).into()]),
        e::updates::ChannelDifference::Empty(t::updates::ChannelDifferenceEmpty {
            r#final: false,
            pts: 500,
            timeout: None,
        }),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let good = page(true, 501, vec![], vec![post(61).into()]);
        let mut c = connected(
            &a,
            scripted(vec![
                (CDIFF, Ok(stale.to_bytes())),
                (CDIFF, Ok(good.to_bytes())),
            ]),
        )
        .await;
        c.process(packet(hint(None))).await.unwrap();
        c.recover().await.unwrap();
        assert!(c.boxes.get_channel_difference().is_none());
        for _ in 0..50 {
            c.next_difference = Instant::now();
            c.sync().await.unwrap();
        }
        assert!(events.try_recv().is_err());
        c.process(packet(hint(Some(520)))).await.unwrap();
        assert_eq!(c.boxes.get_channel_difference().unwrap().pts, 500);
        c.recover().await.unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(61)));
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn invalid_receipt_after_a_deletion_cannot_leak_an_earlier_receipt_on_retry() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let broken = page(
        true,
        503,
        vec![
            delete(CHANNEL, 61),
            receipt(CHANNEL, 501, 60, 2),
            receipt(CHANNEL, 502, -1, 0),
        ],
        vec![],
    );
    let good = page(true, 503, vec![], vec![]);
    let mut c = connected(
        &a,
        scripted(vec![
            (CDIFF, Ok(broken.to_bytes())),
            (CDIFF, Ok(good.to_bytes())),
        ]),
    )
    .await;
    c.process(packet(hint(None))).await.unwrap();
    assert_eq!(c.recover().await, Err(Failure::Protocol));
    assert!(events.try_recv().is_err());
    assert_eq!(c.boxes.get_channel_difference().unwrap().pts, 500);
    c.recover().await.unwrap();
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn invalid_receipt_does_not_replace_a_valid_waiting_socket_count() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let broken = page(
        true,
        503,
        vec![receipt(CHANNEL, 502, 61, 0), receipt(CHANNEL, 503, 62, -1)],
        vec![],
    );
    let clean = page(true, 503, vec![], vec![]);
    let mut c = connected(
        &a,
        scripted(vec![
            (CDIFF, Ok(broken.to_bytes())),
            (CDIFF, Ok(clean.to_bytes())),
        ]),
    )
    .await;
    c.process(packet(receipt(CHANNEL, 501, 60, 2)))
        .await
        .unwrap();
    c.process(packet(hint(None))).await.unwrap();
    assert_eq!(c.recover().await, Err(Failure::Protocol));
    assert!(events.try_recv().is_err());
    c.recover().await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Inbox {
            through: MessageId(60),
            unread: 2,
            ..
        })
    ));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn common_recovery_requests_the_channel_from_its_own_saved_cursor() {
    for slice in [false, true] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let updates = vec![hint(Some(520))];
        let response = if slice {
            e::updates::Difference::Slice(t::updates::DifferenceSlice {
                new_messages: vec![],
                new_encrypted_messages: vec![],
                other_updates: updates,
                users: vec![],
                chats: vec![],
                intermediate_state: state().into(),
            })
        } else {
            e::updates::Difference::Difference(t::updates::Difference {
                new_messages: vec![],
                new_encrypted_messages: vec![],
                other_updates: updates,
                users: vec![],
                chats: vec![],
                state: state().into(),
            })
        };
        let first = std::cell::Cell::new(true);
        let mut c = connected(
            &a,
            Box::new(
                move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                    f::updates::GetDifference::CONSTRUCTOR_ID if first.replace(false) => {
                        Ok(response.to_bytes())
                    }
                    f::updates::GetDifference::CONSTRUCTOR_ID if slice => {
                        Ok(e::updates::Difference::Empty(t::updates::DifferenceEmpty {
                            date: 6,
                            seq: 3,
                        })
                        .to_bytes())
                    }
                    CDIFF => {
                        let request =
                            f::updates::GetChannelDifference::from_boxed_bytes(&bytes).unwrap();
                        assert_eq!(request.pts, 500);
                        Ok(e::updates::ChannelDifference::Empty(
                            t::updates::ChannelDifferenceEmpty {
                                r#final: true,
                                pts: 520,
                                timeout: None,
                            },
                        )
                        .to_bytes())
                    }
                    _ => panic!("unexpected RPC"),
                },
            ),
        )
        .await;
        c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
            .await
            .unwrap();
        c.recover().await.unwrap();
        if slice {
            c.recover().await.unwrap();
        }
        c.recover().await.unwrap();
        assert_eq!(c.boxes.session_state().channels[0].pts, 520);
        assert!(c.boxes.get_channel_difference().is_none());
        assert!(events.try_recv().is_err());
    }
}

fn post(id: i32) -> t::Message {
    let mut row = text(id);
    row.peer_id = t::PeerChannel {
        channel_id: CHANNEL,
    }
    .into();
    row
}

fn edit(message: e::Message, pts: i32) -> e::Update {
    t::UpdateEditChannelMessage {
        message,
        pts,
        pts_count: 1,
    }
    .into()
}

fn delete(channel_id: i64, id: i32) -> e::Update {
    t::UpdateDeleteChannelMessages {
        channel_id,
        messages: vec![id],
        pts: 502,
        pts_count: 1,
    }
    .into()
}

fn page(
    last: bool,
    pts: i32,
    other_updates: Vec<e::Update>,
    new_messages: Vec<e::Message>,
) -> e::updates::ChannelDifference {
    e::updates::ChannelDifference::Difference(t::updates::ChannelDifference {
        r#final: last,
        pts,
        timeout: None,
        new_messages,
        other_updates,
        chats: vec![],
        users: vec![],
    })
}

#[tokio::test]
async fn final_and_partial_pages_deliver_the_same_changes_exactly_once() {
    for last in [true, false] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut edited = post(60);
        edited.edit_date = Some(8);
        edited.message = "changed".into();
        let peer = chats::peer_id(&edited.peer_id).unwrap();
        let edits = vec![delete(CHANNEL, 61), edit(edited.into(), 501)];
        let rows = [60, 61, 62, 62, 62].map(|id| post(id).into());
        let first = page(last, 503, vec![edits.clone(); 3].concat(), rows.into());
        let mut c = connected(
            &a,
            scripted(vec![
                (CDIFF, Ok(first.to_bytes())),
                (CDIFF, Ok(page(true, 503, edits, vec![]).to_bytes())),
            ]),
        )
        .await;
        c.process(packet(hint(Some(503)))).await.unwrap();
        c.recover().await.unwrap();
        if !last {
            assert_eq!(c.boxes.get_channel_difference().unwrap().pts, 503);
            c.recover().await.unwrap();
        }
        assert!(
            matches!(events.try_recv(), Ok(Event::RecoveredMessage(m)) if m.peer == peer && m.id == MessageId(60) && m.edited && m.text == "changed")
        );
        assert!(
            matches!(events.try_recv(), Ok(Event::Deleted { peer: Some(p), ids }) if p == peer && ids == [MessageId(61)])
        );
        assert!(
            matches!(events.try_recv(), Ok(Event::Message(m)) if m.peer == peer && m.id == MessageId(62))
        );
        assert!(events.try_recv().is_err());
        assert_eq!(c.boxes.session_state().channels[0].pts, 503);
        assert_eq!(c.boxes.session_state().pts, 10);
        assert!(c.boxes.get_channel_difference().is_none());
    }
}

#[tokio::test]
async fn other_updates_cannot_repeat_new_messages_or_restore_removed_rows() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut edited = post(60);
    edited.edit_date = Some(8);
    let mut updates = vec![
        edit(edited.into(), 501),
        delete(CHANNEL, 61),
        edit(post(61).into(), 502),
    ];
    for (id, pts) in [(60, 501), (61, 502), (62, 503), (62, 503)] {
        updates.push(new_post(post(id).into(), pts));
    }
    updates.push(new_post(
        t::MessageEmpty {
            id: 62,
            peer_id: None,
        }
        .into(),
        503,
    ));
    let reply = page(true, 503, updates, vec![post(62).into()]);
    let mut c = connected(&a, scripted(vec![(CDIFF, Ok(reply.to_bytes()))])).await;
    c.process(packet(hint(None))).await.unwrap();
    c.recover().await.unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Event::RecoveredMessage(m)) if m.id == MessageId(60) && m.edited)
    );
    assert!(matches!(events.try_recv(), Ok(Event::Deleted { ids, .. }) if ids == [MessageId(61)]));
    assert!(matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(62)));
    assert!(events.try_recv().is_err());
}

fn new_post(message: e::Message, pts: i32) -> e::Update {
    t::UpdateNewChannelMessage {
        message,
        pts,
        pts_count: 1,
    }
    .into()
}

fn with_counts(views: i32) -> e::Message {
    let mut row = post(60);
    row.views = Some(views);
    row.forwards = Some(views / 2);
    row.into()
}

#[tokio::test]
async fn statistics_do_not_split_a_channel_post_or_interrupt_recovery() {
    let first = with_counts(10);
    let second = with_counts(12);
    for (updates, rows) in [
        (vec![new_post(first.clone(), 501)], vec![second.clone()]),
        (vec![], vec![first.clone(), second.clone()]),
        (
            vec![new_post(first.clone(), 501), new_post(second.clone(), 501)],
            vec![],
        ),
        (
            vec![edit(first.clone(), 501), edit(second.clone(), 501)],
            vec![],
        ),
        (vec![edit(first, 0), edit(second, 0)], vec![]),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let reply = page(true, 503, updates, rows);
        let mut c = connected(&a, scripted(vec![(CDIFF, Ok(reply.to_bytes()))])).await;
        c.process(packet(hint(None))).await.unwrap();
        c.recover().await.unwrap();
        assert!(
            matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(60) && m.text == "test")
        );
        assert!(events.try_recv().is_err());
        assert_eq!(c.auth, Auth::Authorized);
        assert_eq!(c.boxes.session_state().channels[0].pts, 503);
        assert!(c.boxes.get_channel_difference().is_none());
    }
}

#[tokio::test]
async fn duplicated_post_keeps_its_earliest_position_relative_to_the_receipt() {
    for positions in [[501, 503], [503, 501]] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let updates = vec![
            new_post(with_counts(10), positions[0]),
            receipt(CHANNEL, 502, 59, 1),
            new_post(with_counts(12), positions[1]),
        ];
        let reply = page(true, 503, updates, vec![with_counts(14)]);
        let mut c = connected(&a, scripted(vec![(CDIFF, Ok(reply.to_bytes()))])).await;
        c.process(packet(hint(None))).await.unwrap();
        c.recover().await.unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(60)));
        assert!(matches!(
            events.try_recv(),
            Ok(Event::Inbox {
                through: MessageId(59),
                unread: 1,
                ..
            })
        ));
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn unordered_edit_cannot_replace_a_deletion_or_overwrite_the_page_cursor() {
    for removed in [false, true] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut fresh = post(60);
        fresh.edit_date = Some(127);
        fresh.message = "updated".into();
        let mut updates = vec![edit(fresh.into(), 0), new_post(post(60).into(), 501)];
        if removed {
            updates.push(delete(CHANNEL, 60));
        }
        let reply = page(true, 503, updates, vec![post(60).into()]);
        let mut c = connected(&a, scripted(vec![(CDIFF, Ok(reply.to_bytes()))])).await;
        c.process(packet(hint(None))).await.unwrap();
        c.recover().await.unwrap();
        if removed {
            assert!(
                matches!(events.try_recv(), Ok(Event::Deleted { peer: Some(_), ids }) if ids == [MessageId(60)])
            );
        } else {
            assert!(
                matches!(events.try_recv(), Ok(Event::RecoveredMessage(m)) if m.edited && m.text == "updated")
            );
        }
        assert!(events.try_recv().is_err());
        assert_eq!(c.boxes.session_state().channels[0].pts, 503);
    }
}

#[tokio::test]
async fn newer_restriction_prevents_transient_projection_of_an_earlier_edit() {
    let mut hidden = post(60);
    hidden.noforwards = true;
    let mut updates = vec![edit(post(60).into(), 501), edit(hidden.into(), 502)];
    for _ in 0..2 {
        updates.reverse();
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let reply = page(true, 503, updates.clone(), vec![post(60).into()]);
        let mut c = connected(&a, scripted(vec![(CDIFF, Ok(reply.to_bytes()))])).await;
        c.process(packet(hint(None))).await.unwrap();
        c.recover().await.unwrap();
        // Only the protected copy, and the window never sees the other one.
        assert!(
            matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(60) && m.extra.protected)
        );
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn unordered_restriction_matching_only_an_intermediate_edit_is_not_lost() {
    let mut hidden = post(60);
    hidden.noforwards = true;
    for positions in [[0, 501, 502], [501, 0, 502], [502, 501, 0]] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let updates = positions
            .into_iter()
            .map(|pts| {
                let row = if pts == 502 { post(60) } else { hidden.clone() };
                edit(row.into(), pts)
            })
            .collect();
        let reply = page(true, 503, updates, vec![]);
        let mut c = connected(&a, scripted(vec![(CDIFF, Ok(reply.to_bytes()))])).await;
        c.process(packet(hint(None))).await.unwrap();
        assert_eq!(c.recover().await, Err(Failure::Protocol));
        assert!(events.try_recv().is_err());
        assert_eq!(c.boxes.get_channel_difference().unwrap().pts, 500);
    }
}

#[tokio::test]
async fn contradictory_bodies_or_restrictions_cannot_publish_the_public_copy() {
    let mut restricted = post(60);
    restricted.noforwards = true;
    let mut changed = post(60);
    changed.message = "different".into();
    for (updates, rows) in [
        (
            vec![new_post(post(60).into(), 501)],
            vec![restricted.clone().into()],
        ),
        (vec![], vec![restricted.clone().into(), post(60).into()]),
        (vec![], vec![post(60).into(), changed.into()]),
        (
            vec![edit(post(60).into(), 0)],
            vec![restricted.clone().into()],
        ),
        (
            vec![edit(restricted.into(), 502), edit(post(60).into(), 0)],
            vec![],
        ),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let reply = page(true, 503, updates, rows);
        let mut c = connected(&a, scripted(vec![(CDIFF, Ok(reply.to_bytes()))])).await;
        c.process(packet(hint(None))).await.unwrap();
        assert_eq!(c.recover().await, Err(Failure::Protocol));
        assert!(events.try_recv().is_err());
        assert_eq!(c.boxes.get_channel_difference().unwrap().pts, 500);
    }
}

fn receipt(channel_id: i64, pts: i32, max_id: i32, still_unread_count: i32) -> e::Update {
    t::UpdateReadChannelInbox {
        folder_id: None,
        channel_id,
        pts,
        max_id,
        still_unread_count,
    }
    .into()
}

const DIFF: u32 = f::updates::GetDifference::CONSTRUCTOR_ID;

fn common(other_updates: Vec<e::Update>, new_messages: Vec<e::Message>, pts: i32) -> Vec<u8> {
    e::updates::Difference::Difference(t::updates::Difference {
        new_messages,
        new_encrypted_messages: vec![],
        other_updates,
        chats: vec![],
        users: vec![],
        state: t::updates::State { pts, ..state() }.into(),
    })
    .to_bytes()
}

#[tokio::test]
async fn channel_inbox_from_socket_or_common_gap_follows_posts_once_at_its_own_pts() {
    let peer = chats::peer_id(&post(61).peer_id).unwrap();
    for socket in [false, true] {
        for repeated in [false, true] {
            let (a, mut events) = account(Arc::new(TestVault::default()));
            let read = receipt(CHANNEL, 503, 63, 0);
            let mut replies = Vec::new();
            if !socket {
                replies.push((DIFF, Ok(common(vec![read.clone()], vec![], 10))));
            }
            let first = page(false, 501, vec![], vec![post(61).into()]);
            let others = if repeated {
                vec![receipt(CHANNEL, 502, 62, 1), read.clone(), read.clone()]
            } else {
                vec![]
            };
            let second = page(true, 503, others, vec![post(62).into(), post(63).into()]);
            replies.extend([
                (CDIFF, Ok(first.to_bytes())),
                (CDIFF, Ok(second.to_bytes())),
            ]);
            let mut c = connected(&a, scripted(replies)).await;
            if socket {
                c.process(packet(read.clone())).await.unwrap();
            } else {
                c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
                    .await
                    .unwrap();
                c.recover().await.unwrap();
            }
            assert!(events.try_recv().is_err());
            // Start the channel difference immediately, without sleeping for
            // the Grammers gap timeout. Newer reads supersede stale ones.
            c.process(packet(hint(None))).await.unwrap();
            c.process(packet(receipt(CHANNEL, 502, 62, 1)))
                .await
                .unwrap();
            c.recover().await.unwrap();
            assert!(
                matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(61) && m.peer == peer)
            );
            assert!(events.try_recv().is_err());
            c.recover().await.unwrap();
            for id in [62, 63] {
                assert!(
                    matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(id) && m.peer == peer)
                );
            }
            assert!(
                matches!(events.try_recv(), Ok(Event::Inbox { peer:p, through:MessageId(63), unread:0 }) if p == peer)
            );
            c.process(packet(read)).await.unwrap();
            assert!(events.try_recv().is_err());
            assert_eq!(c.boxes.session_state().channels[0].pts, 503);
            assert_eq!(c.boxes.session_state().pts, 10);
        }
    }
}

#[tokio::test]
async fn recovered_inbox_precedes_posts_with_a_strictly_later_channel_pts() {
    for native in [true, false] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let read = receipt(CHANNEL, 503, 61, 1);
        let mut updates = vec![
            new_post(post(61).into(), 501),
            delete(CHANNEL, 58),
            new_post(post(63).into(), 505),
            t::UpdatePinnedChannelMessages {
                channel_id: CHANNEL,
                messages: vec![61],
                pinned: true,
                pts: 504,
                pts_count: 1,
            }
            .into(),
            receipt(CHANNEL, 499, 12, 4),
        ];
        if native {
            updates.push(read.clone());
        }
        let reply = page(true, 505, updates, vec![post(62).into()]);
        let mut c = connected(&a, scripted(vec![(CDIFF, Ok(reply.to_bytes()))])).await;
        if !native {
            c.process(packet(read)).await.unwrap();
        }
        c.process(packet(hint(None))).await.unwrap();
        c.recover().await.unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(61)));
        assert!(
            matches!(events.try_recv(), Ok(Event::Deleted { ids, .. }) if ids == [MessageId(58)])
        );
        assert!(matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(62)));
        assert!(matches!(
            events.try_recv(),
            Ok(Event::Inbox {
                through: MessageId(61),
                unread: 1,
                ..
            })
        ));
        assert!(matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(63)));
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn count_excludes_only_proven_incoming_posts_removed_after_a_read() {
    for (incoming, post_pts, deleted_pts, expected) in [
        (true, 502, 503, 0),
        (false, 502, 503, 1),
        (true, 503, 504, 1),
        (true, 501, 502, 1),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut removed = post(62);
        removed.out = !incoming;
        let deleted: e::Update = t::UpdateDeleteChannelMessages {
            channel_id: CHANNEL,
            messages: vec![62, 62, 80],
            pts: deleted_pts,
            pts_count: 1,
        }
        .into();
        let rows = vec![
            new_post(post(61).into(), 501),
            new_post(removed.into(), post_pts),
            receipt(CHANNEL, 502, 61, 1),
            deleted,
        ];
        let reply = page(true, 504, rows, vec![]);
        let mut c = connected(&a, scripted(vec![(CDIFF, Ok(reply.to_bytes()))])).await;
        c.process(packet(hint(None))).await.unwrap();
        c.recover().await.unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(61)));
        assert!(matches!(events.try_recv(), Ok(Event::Deleted { .. })));
        assert!(
            matches!(events.try_recv(), Ok(Event::Inbox { through: MessageId(61), unread, .. }) if unread == expected)
        );
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn later_edited_posts_count_once_only_with_a_proven_incoming_original() {
    for (incoming, original, expected) in [(true, true, 1), (false, true, 0), (true, false, 0)] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut raw = post(62);
        raw.out = !incoming;
        let mut updates = vec![new_post(post(61).into(), 501), receipt(CHANNEL, 501, 61, 0)];
        if original {
            updates.push(new_post(raw.clone().into(), 502));
        }
        raw.edit_date = Some(8);
        updates.push(edit(raw.into(), 503));
        let reply = page(true, 503, updates, vec![]);
        let mut c = connected(&a, scripted(vec![(CDIFF, Ok(reply.to_bytes()))])).await;
        c.process(packet(hint(None))).await.unwrap();
        c.recover().await.unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(61)));
        let edited = match events.try_recv() {
            Ok(Event::RecoveredMessage(m)) if incoming && original => m,
            Ok(Event::Message(m)) if !incoming || !original => m,
            _ => panic!("unexpected evidence for edited channel post"),
        };
        assert_eq!(edited.id, MessageId(62));
        assert!(edited.edited);
        assert!(
            matches!(events.try_recv(), Ok(Event::Inbox { through: MessageId(61), unread, .. }) if unread == expected)
        );
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn live_receipt_stays_between_the_post_it_covers_and_the_next_one() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = connected(&a, scripted(vec![])).await;
    c.process(packet(receipt(CHANNEL, 501, 61, 0)))
        .await
        .unwrap();
    let batch = t::Updates {
        updates: vec![
            new_post(post(61).into(), 501),
            new_post(post(62).into(), 502),
        ],
        users: vec![],
        chats: vec![],
        date: 6,
        seq: 4,
    };
    c.process(Input::Update(Box::new(UpdatesLike::Updates(batch.into()))))
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(61)));
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Inbox {
            through: MessageId(61),
            unread: 0,
            ..
        })
    ));
    assert!(matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(62)));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn common_recovery_emits_only_the_latest_dialog_count_after_all_posts() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let read = |pts, max_id, still_unread_count, top_msg_id| {
        t::UpdateReadHistoryInbox {
            folder_id: None,
            peer: peer(),
            top_msg_id,
            max_id,
            still_unread_count,
            pts,
            pts_count: 1,
        }
        .into()
    };
    let updates = vec![
        read(16, 13, 2, None),
        read(15, 11, 4, None),
        read(16, 13, 2, None),
        read(17, 15, 0, Some(10)),
    ];
    let rows = (11..=15).map(|id| text(id).into()).collect();
    let mut c = authorized_fixture(&a, scripted(vec![(DIFF, Ok(common(updates, rows, 17)))])).await;
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    c.recover().await.unwrap();
    for id in 11..=15 {
        assert!(
            matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(id) && m.peer == PeerId(6))
        );
    }
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Inbox {
            peer: PeerId(6),
            through: MessageId(13),
            unread: 2
        })
    ));
    assert!(events.try_recv().is_err());
    assert_eq!(c.boxes.session_state().pts, 17);
}

#[tokio::test]
async fn channel_read_survives_temporary_failure_but_not_revocation() {
    for error in [Failure::Denied, Failure::Server] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let empty = e::updates::ChannelDifference::Empty(t::updates::ChannelDifferenceEmpty {
            r#final: true,
            timeout: None,
            pts: 501,
        });
        let mut c = connected(
            &a,
            scripted(vec![
                (CDIFF, Err(RpcFailure::Other(error))),
                (CDIFF, Ok(empty.to_bytes())),
            ]),
        )
        .await;
        c.process(packet(receipt(CHANNEL, 501, 61, 0)))
            .await
            .unwrap();
        c.process(packet(hint(None))).await.unwrap();
        c.recover().await.unwrap();
        assert!(events.try_recv().is_err());
        c.boxes.try_set_channel_state(CHANNEL, 500);
        c.process(packet(hint(None))).await.unwrap();
        if error == Failure::Server {
            assert!(c.boxes.get_channel_difference().is_none());
            c.recovery
                .promote(&mut c.boxes, Instant::now() + Duration::from_secs(6));
            assert_eq!(c.boxes.get_channel_difference().unwrap().pts, 500);
        }
        c.recover().await.unwrap();
        if error == Failure::Server {
            assert!(matches!(
                events.try_recv(),
                Ok(Event::Inbox {
                    through: MessageId(61),
                    unread: 0,
                    ..
                })
            ));
        }
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn channel_reset_only_replaces_receipts_through_its_own_position() {
    for snapshot in [501, 503] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let response = page(true, 503, vec![receipt(CHANNEL, 499, 12, 4)], vec![]);
        let mut c = connected(&a, scripted(vec![(CDIFF, Ok(response.to_bytes()))])).await;
        c.process(packet(receipt(CHANNEL, 503, 63, 0)))
            .await
            .unwrap();
        c.inboxes.reset(CHANNEL, snapshot);
        c.process(packet(hint(None))).await.unwrap();
        c.recover().await.unwrap();
        if snapshot < 503 {
            assert!(matches!(
                events.try_recv(),
                Ok(Event::Inbox {
                    through: MessageId(63),
                    unread: 0,
                    ..
                })
            ));
        }
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn invalid_channel_receipts_cannot_commit_a_page() {
    for read in [
        receipt(43, 501, 61, 0),
        receipt(CHANNEL, 502, 61, 0),
        receipt(CHANNEL, 501, -1, 0),
        receipt(CHANNEL, 501, 61, -1),
        t::UpdateReadHistoryInbox {
            folder_id: None,
            peer: peer(),
            top_msg_id: None,
            max_id: -1,
            still_unread_count: 0,
            pts: 11,
            pts_count: 1,
        }
        .into(),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let reply = page(true, 501, vec![read], vec![post(61).into()]);
        let mut c = connected(&a, scripted(vec![(CDIFF, Ok(reply.to_bytes()))])).await;
        c.process(packet(hint(None))).await.unwrap();
        assert_eq!(c.recover().await, Err(Failure::Protocol));
        assert_eq!(c.boxes.session_state().channels[0].pts, 500);
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn channel_metadata_keeps_its_order_and_peers() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = connected(&a, scripted(vec![])).await;
    c.process(packet(hint(None))).await.unwrap();
    let pinned = t::UpdatePinnedChannelMessages {
        channel_id: CHANNEL,
        messages: vec![65],
        pinned: true,
        pts: 501,
        pts_count: 1,
    };
    let preview = t::UpdateChannelWebPage {
        channel_id: CHANNEL,
        webpage: t::WebPageEmpty { id: 55, url: None }.into(),
        pts: 502,
        pts_count: 1,
    };
    let mut reply = page(true, 502, vec![preview.into(), pinned.into()], vec![]);
    let e::updates::ChannelDifference::Difference(d) = &mut reply else {
        unreachable!()
    };
    d.users.push(user(6, false));
    let (batch, users, _) =
        crate::account::channel_updates::apply(&mut c.boxes, &mut c.inboxes, CHANNEL, 500, reply)
            .unwrap();
    assert_eq!(users, [user(6, false)]);
    assert!(matches!(
        batch.as_slice(),
        [
            (e::Update::PinnedChannelMessages(_), _),
            (e::Update::ChannelWebPage(_), _)
        ]
    ));
    for ((_, metadata), pts) in batch.iter().zip([501, 502]) {
        assert_eq!(
            metadata.message_box,
            Some(MessageBox::Channel {
                channel_id: CHANNEL,
                pts
            })
        );
    }
}

#[tokio::test]
async fn malformed_page_cannot_publish_or_commit_a_partial_result() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut wrong = post(60);
    wrong.peer_id = t::PeerChannel { channel_id: 43 }.into();
    for bad in [
        delete(43, 61),
        delete(CHANNEL, 0),
        t::UpdateDeleteChannelMessages {
            channel_id: CHANNEL,
            messages: vec![60],
            pts: 0,
            pts_count: 1,
        }
        .into(),
        new_post(post(60).into(), 0),
        edit(wrong.clone().into(), 0),
        edit(post(60).into(), -1),
        edit(post(-1).into(), 501),
        edit(text(60).into(), 501),
        edit(wrong.clone().into(), 501),
        new_post(wrong.into(), 501),
        new_post(post(0).into(), 501),
        edit(
            t::MessageEmpty {
                id: 60,
                peer_id: None,
            }
            .into(),
            501,
        ),
        edit(post(60).into(), 504),
    ] {
        let invalid = page(true, 503, vec![delete(CHANNEL, 62), bad], vec![]);
        let mut c = connected(&a, scripted(vec![(CDIFF, Ok(invalid.to_bytes()))])).await;
        c.process(packet(hint(None))).await.unwrap();
        assert_eq!(c.recover().await, Err(Failure::Protocol));
        assert_eq!(c.boxes.session_state().pts, 10);
        assert_eq!(c.boxes.get_channel_difference().unwrap().pts, 500);
        assert!(events.try_recv().is_err());
    }
}
