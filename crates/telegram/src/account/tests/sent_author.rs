// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

fn small_group(id: i64) -> t::Chat {
    t::Chat {
        creator: true,
        left: false,
        deactivated: false,
        call_active: false,
        call_not_empty: false,
        noforwards: false,
        id,
        title: "Group title".into(),
        photo: e::ChatPhoto::Empty,
        participants_count: 12,
        date: 1,
        version: 1,
        migrated_to: None,
        admin_rights: None,
        default_banned_rights: None,
    }
}

/// The transport delivers the reply to a send a second time as an own update,
/// rebuilt without the sender. Neither copy may speak as the chat.
async fn short_reply_twice(peer: PeerId) -> (crate::Byline, crate::Byline, crate::Byline) {
    let short = t::UpdateShortSentMessage {
        out: true,
        id: 81,
        pts: 11,
        pts_count: 1,
        date: 10,
        media: None,
        entities: None,
        ttl_period: None,
    };
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(
            f::messages::SendMessage::CONSTRUCTOR_ID,
            Ok(e::Updates::UpdateShortSentMessage(short.clone()).to_bytes()),
        )]),
    )
    .await;
    let chats = vec![e::Chat::Chat(small_group(34))];
    chats::cache(&c.wire, &[user(7, false)], &chats)
        .await
        .unwrap();
    c.targets.names.learn(&[user(7, false)], &chats);
    c.command(Command::Send {
        request: 1,
        peer,
        text: "synthetic".into(),
        reply_to: None,
        options: SendOptions::default(),
        draft: None,
    })
    .await
    .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Pending { .. })));
    assert!(matches!(events.try_recv(), Ok(Event::Sent { .. })));
    let Ok(Event::SentAt { byline: first, .. }) = events.try_recv() else {
        panic!("no SentAt")
    };
    // What a full projection of the same own message looks like.
    let mut full = text(81);
    full.out = true;
    full.from_id = Some(t::PeerUser { user_id: 5 }.into());
    full.peer_id = if peer.0 > 0 {
        t::PeerUser { user_id: peer.0 }.into()
    } else {
        t::PeerChat { chat_id: -peer.0 }.into()
    };
    let owner = c.wire.session.owner().unwrap().unwrap();
    let expected = c.targets.names.byline(&full.into(), owner);

    let input = if peer.0 > 0 {
        t::InputPeerUser {
            user_id: peer.0,
            access_hash: 0,
        }
        .into()
    } else {
        t::InputPeerChat { chat_id: -peer.0 }.into()
    };
    let mut request = f::messages::SendMessage::from_bytes(
        &f::messages::SendMessage {
            no_webpage: false,
            silent: false,
            background: false,
            clear_draft: false,
            noforwards: false,
            update_stickersets_order: false,
            invert_media: false,
            allow_paid_floodskip: false,
            peer: input,
            reply_to: None,
            message: "synthetic".into(),
            random_id: 1,
            reply_markup: None,
            entities: None,
            schedule_date: None,
            schedule_repeat_period: None,
            send_as: None,
            quick_reply_shortcut: None,
            effect: None,
            allow_paid_stars: None,
            suggested_post: None,
            rich_message: None,
        }
        .to_bytes()[4..],
    )
    .unwrap();
    request.random_id = 1;
    c.process(Input::Update(Box::new(UpdatesLike::ShortSentMessage {
        request,
        update: short,
    })))
    .await
    .unwrap();
    let mut last = None;
    while let Ok(event) = events.try_recv() {
        if let Event::Message(m) = event {
            assert_eq!((m.peer, m.id, m.outgoing), (peer, MessageId(81), true));
            last = Some(m.byline);
        }
    }
    (first, last.expect("the own update was projected"), expected)
}

#[tokio::test]
async fn both_copies_of_a_short_reply_name_the_owner_in_every_plain_chat() {
    for peer in [PeerId(7), PeerId(-34)] {
        let (first, last, full) = short_reply_twice(peer).await;
        assert_eq!((&first, &last), (&full, &full), "{peer:?}");
        assert!(full.author.is_none() && full.group != 0);
    }
}
