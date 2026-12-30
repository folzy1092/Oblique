// SPDX-License-Identifier: GPL-3.0-or-later
//! CR-T16 and CR-T17. Exercise the same cursors as the real worker.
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
            matches!(events.try_recv(), Ok(Event::Message(m)) if m.peer == peer && m.id == MessageId(60) && m.edited && m.text == "changed")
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
        matches!(events.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(60) && m.edited)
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
        crate::account::channel_updates::apply(&mut c.boxes, CHANNEL, 500, reply).unwrap();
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
