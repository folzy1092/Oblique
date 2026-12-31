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

/// A row that arrives through recovery names its author like a live one.
#[tokio::test]
async fn a_recovered_edit_keeps_the_author_in_a_group() {
    let mut row = text(60);
    row.out = false;
    row.peer_id = t::PeerChat { chat_id: 34 }.into();
    row.from_id = Some(t::PeerUser { user_id: 7 }.into());
    let mut edited = row.clone();
    edited.edit_date = Some(8);
    edited.message = "changed".into();
    let mut next = row.clone();
    next.id = 61;
    let page = e::updates::Difference::Difference(t::updates::Difference {
        new_messages: vec![row.into(), next.into()],
        new_encrypted_messages: vec![],
        other_updates: vec![
            t::UpdateEditMessage {
                message: edited.into(),
                pts: 14,
                pts_count: 1,
            }
            .into(),
        ],
        users: vec![user(7, false)],
        chats: vec![e::Chat::Chat(small_group(34))],
        state: t::updates::State { pts: 14, ..state() }.into(),
    });
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(
            f::updates::GetDifference::CONSTRUCTOR_ID,
            Ok(page.to_bytes()),
        )]),
    )
    .await;
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    c.recover().await.unwrap();
    let mut rows = Vec::new();
    while let Ok(event) = events.try_recv() {
        match event {
            Event::RecoveredMessage(m) => rows.push((true, m)),
            Event::Message(m) => rows.push((false, m)),
            _ => {}
        }
    }
    let [(true, first), (false, second)] = &rows[..] else {
        panic!("one recovered edit and one ordinary row");
    };
    assert_eq!((&*first.text, first.peer), ("changed", PeerId(-34)));
    assert!(first.byline.author.is_some());
    assert_eq!(first.byline.group, second.byline.group);
}

/// A channel which stops showing who writes is told with the very packet that
/// says it, also by a later connection of the same account.
#[tokio::test]
async fn the_window_learns_when_a_channel_hides_its_authors() {
    let packet = |profiles| {
        let channel = crate::authors::tests::channel(12, "Канал", profiles);
        let updates = t::Updates {
            updates: vec![],
            users: vec![],
            chats: vec![channel.into()],
            date: 21,
            seq: 0,
        };
        let bytes = e::Updates::Updates(updates).to_bytes();
        Input::Update(Box::new(UpdatesLike::from_bytes(&bytes).unwrap()))
    };
    let hidden = |events: &mut mpsc::Receiver<Event>| {
        let mut channels = vec![];
        while let Ok(event) = events.try_recv() {
            if let Event::Unsigned(news) = event {
                channels.extend(news.into_iter().map(|(id, author)| (id.0, author.name)));
            }
        }
        channels
    };
    let id = Id::channel(12).unwrap().bot_api_dialog_id().unwrap();
    let expected = [(id, "Канал".into())];
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.process(packet(true)).await.unwrap();
    assert_eq!(hidden(&mut events), []);
    c.process(packet(false)).await.unwrap();
    assert_eq!(hidden(&mut events), expected);
    c.process(packet(false)).await.unwrap();
    c.process(packet(true)).await.unwrap();
    assert_eq!(hidden(&mut events), []);
    drop(c);
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.process(packet(false)).await.unwrap();
    assert_eq!(hidden(&mut events), expected);
    // Another person can sign in after this.
    c.process(packet(true)).await.unwrap();
    c.transition(Auth::Login).await.unwrap();
    c.auth = Auth::Authorized;
    c.process(packet(false)).await.unwrap();
    assert_eq!(hidden(&mut events), []);
}
