// SPDX-License-Identifier: GPL-3.0-or-later
//! A peerless new channel placeholder carries no attributable channel pts.
use super::*;

fn new_channel(peer_id: Option<e::Peer>) -> e::Update {
    t::UpdateNewChannelMessage {
        message: t::MessageEmpty { id: 70, peer_id }.into(),
        pts: 501,
        pts_count: 1,
    }
    .into()
}

fn incoming(update: e::Update) -> Input {
    Input::Update(Box::new(UpdatesLike::Updates(e::Updates::UpdateShort(
        t::UpdateShort { update, date: 6 },
    ))))
}

#[tokio::test]
async fn socket_placeholder_cannot_consume_the_next_channel_update() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.boxes.try_set_channel_state(42, 500);
    c.process(incoming(new_channel(None))).await.unwrap();
    assert!(events.try_recv().is_err());
    assert_eq!(c.boxes.session_state().pts, 10);
    assert_eq!(c.boxes.session_state().channels[0].pts, 500);

    // The same id and pts with an actual peer still belong to that channel.
    let mut row = text(70);
    row.peer_id = t::PeerChannel { channel_id: 42 }.into();
    let peer = chats::peer_id(&row.peer_id).unwrap();
    c.process(incoming(
        t::UpdateNewChannelMessage {
            message: row.into(),
            pts: 501,
            pts_count: 1,
        }
        .into(),
    ))
    .await
    .unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Event::Message(m)) if m.peer == peer && m.id == MessageId(70))
    );
    assert_eq!(c.boxes.session_state().channels[0].pts, 501);
    assert!(events.try_recv().is_err());
}

fn difference(other_updates: Vec<e::Update>) -> Script {
    let reply = e::updates::Difference::Difference(t::updates::Difference {
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates,
        chats: vec![],
        users: vec![],
        state: t::updates::State { pts: 12, ..state() }.into(),
    });
    scripted(vec![(
        f::updates::GetDifference::CONSTRUCTOR_ID,
        Ok(reply.to_bytes()),
    )])
}

#[tokio::test]
async fn recovery_persists_the_common_checkpoint_without_inventing_a_channel() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, difference(vec![new_channel(None)])).await;
    c.boxes = MessageBoxes::load(c.boxes.session_state());
    c.sync().await.unwrap();
    assert!(c.boxes.get_difference().is_none());
    assert!(events.try_recv().is_err());
    c.flush().await.unwrap();
    drop(c);
    let saved = AccountSession::open(a.vault.as_ref(), a.id, 1).unwrap();
    let checkpoint = saved.updates_state().await.unwrap();
    assert_eq!(checkpoint.pts, 12);
    assert!(checkpoint.channels.is_empty());
}

#[tokio::test]
async fn placeholder_cannot_hide_a_bad_peer_or_an_unscoped_edit() {
    for bad in [
        new_channel(Some(peer())),
        new_channel(Some(t::PeerChat { chat_id: 8 }.into())),
        new_channel(Some(t::PeerChannel { channel_id: 0 }.into())),
        t::UpdateEditChannelMessage {
            message: t::MessageEmpty {
                id: 70,
                peer_id: None,
            }
            .into(),
            pts: 501,
            pts_count: 1,
        }
        .into(),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let script = difference(vec![new_channel(None), bad.clone()]);
        let mut c = authorized_fixture(&a, script).await;
        assert_eq!(c.process(incoming(bad)).await, Err(Failure::Protocol));
        c.boxes = MessageBoxes::load(c.boxes.session_state());
        assert_eq!(c.sync().await, Err(Failure::Protocol));
        assert_eq!(c.boxes.get_difference().unwrap().pts, 10);
        assert!(events.try_recv().is_err());
    }
}
