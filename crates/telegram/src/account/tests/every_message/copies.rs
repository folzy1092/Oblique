// SPDX-License-Identifier: GPL-3.0-or-later
//! One answer or packet can hold two copies of a message which disagree.
use super::*;
use grammers_session::types::{ChannelKind, PeerAuth};

const GROUP: i64 = 42;

fn drain(events: &mut mpsc::Receiver<Event>) -> Vec<Message> {
    let mut rows = vec![];
    while let Ok(event) = events.try_recv() {
        match event {
            Event::Message(m) | Event::RecoveredMessage(m) => rows.push(m),
            Event::History { messages, .. } => rows.extend(messages),
            _ => (),
        }
    }
    rows
}

async fn channel(c: &mut Connected<'_>) {
    c.wire
        .session
        .cache_peer(PeerInfo::Channel {
            id: GROUP,
            auth: Some(PeerAuth::from_hash(1)),
            kind: Some(ChannelKind::Megagroup),
        })
        .await
        .unwrap();
    c.boxes.try_set_channel_state(GROUP, 500);
}

fn post(message: impl Into<e::Message>, pts: i32) -> e::Update {
    t::UpdateNewChannelMessage {
        message: message.into(),
        pts,
        pts_count: 1,
    }
    .into()
}

/// Both orders of a strict and a mild copy.
fn both(strict: impl Into<e::Message>, open: impl Into<e::Message>) -> [Vec<e::Message>; 2] {
    let (strict, open) = (strict.into(), open.into());
    [vec![strict.clone(), open.clone()], vec![open, strict]]
}

#[tokio::test]
async fn live_copies_in_groups_share_their_limits() {
    let chat: e::Peer = t::PeerChat { chat_id: 34 }.into();
    let group: e::Peer = t::PeerChannel { channel_id: GROUP }.into();
    for target in [chat, group.clone()] {
        let mut open = text(33);
        open.peer_id = target.clone();
        let mut strict = open.clone();
        (strict.noforwards, strict.ttl_period) = (true, Some(60));
        for copies in both(strict, open) {
            let (a, mut events) = account(Arc::new(TestVault::default()));
            let mut c = authorized_fixture(&a, scripted(vec![])).await;
            channel(&mut c).await;
            let updates = copies.into_iter().zip(1..).map(|(m, n)| {
                if target == group {
                    post(m, 500 + n)
                } else {
                    new(m, 10 + n)
                }
            });
            c.process(incoming(updates.collect(), vec![]))
                .await
                .unwrap();
            let rows = drain(&mut events);
            assert_eq!(rows.len(), 2);
            assert!(
                rows.iter()
                    .all(|m| m.extra.protected && m.extra.expires == Some(183))
            );
        }
    }
}

#[tokio::test]
async fn copies_of_a_last_message_share_their_limits() {
    let [open, mut timed, mut closed] = [text(1), text(1), text(1)];
    timed.ttl_period = Some(60);
    closed.restriction_reason = Some(vec![]);
    for strict in [timed, closed] {
        for copies in both(strict.clone(), open.clone()) {
            let mut list = paging::slice(1..=1);
            let e::Message::Message(top) = &list.messages[0] else {
                unreachable!()
            };
            let place = (top.peer_id.clone(), top.id);
            list.messages = copies;
            for raw in &mut list.messages {
                let e::Message::Message(m) = raw else {
                    unreachable!()
                };
                (m.peer_id, m.id) = place.clone();
            }
            let (a, mut events) = account(Arc::new(TestVault::default()));
            let script = vec![(
                f::messages::GetDialogs::CONSTRUCTOR_ID,
                Ok(e::messages::Dialogs::Slice(list).to_bytes()),
            )];
            let mut c = authorized_fixture(&a, scripted(script)).await;
            c.command(Command::Dialogs { archived: false })
                .await
                .unwrap();
            let Ok(Event::Dialogs { dialogs, .. }) = events.try_recv() else {
                panic!()
            };
            let shown = (&*dialogs[0].preview, dialogs[0].head.expires);
            if strict.ttl_period.is_some() {
                assert_eq!(shown, ("test", Some(strict.date + 60)));
            } else {
                assert_eq!(shown, ("Сообщение недоступно", None));
            }
        }
    }
}

#[tokio::test]
async fn copies_of_a_service_line_in_a_page_share_their_timer() {
    let mut strict = service(S::ContactSignUp);
    strict.peer_id = peer();
    let open = strict.clone();
    strict.ttl_period = Some(60);
    for copies in both(strict, open) {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let script = vec![(
            f::messages::GetHistory::CONSTRUCTOR_ID,
            Ok(page(copies, vec![])),
        )];
        let mut c = authorized_fixture(&a, scripted(script)).await;
        c.command(Command::History {
            request: 1,
            peer: PEER,
            before: None,
        })
        .await
        .unwrap();
        assert_eq!(drain(&mut events)[0].extra.expires, Some(183));
    }
}

#[tokio::test]
async fn a_page_takes_a_limit_which_still_waits_for_an_earlier_update() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = vec![(
        f::messages::GetHistory::CONSTRUCTOR_ID,
        Ok(page(vec![text(42).into()], vec![])),
    )];
    let mut c = authorized_fixture(&a, scripted(script)).await;
    // Position 11 is missing.
    let mut strict = text(42);
    strict.noforwards = true;
    c.process(incoming(vec![edit(strict, 12)], vec![]))
        .await
        .unwrap();
    assert!(events.try_recv().is_err());
    c.command(Command::History {
        request: 1,
        peer: PEER,
        before: None,
    })
    .await
    .unwrap();
    assert!(drain(&mut events)[0].extra.protected);
}

#[tokio::test]
async fn the_newer_text_wins_after_a_gap_whatever_its_limits_are() {
    for (snapshot, edited, wanted) in [(9, 8, "снимок"), (8, 9, "правка")] {
        for limited in [None, Some(false), Some(true)] {
            let mut late = text(60);
            (late.message, late.edit_date) = ("снимок".into(), Some(snapshot));
            let mut change = late.clone();
            (change.message, change.edit_date) = ("правка".into(), Some(edited));
            // One copy alone, or both.
            if let Some(both) = limited {
                change.ttl_period = Some(60);
                late.noforwards = both;
            }
            let answer = e::updates::Difference::Difference(t::updates::Difference {
                new_messages: vec![late.into()],
                new_encrypted_messages: vec![],
                other_updates: vec![edit(change, 14)],
                users: vec![],
                chats: vec![],
                state: t::updates::State { pts: 15, ..state() }.into(),
            });
            let (a, mut events) = account(Arc::new(TestVault::default()));
            let script = vec![(
                f::updates::GetDifference::CONSTRUCTOR_ID,
                Ok(answer.to_bytes()),
            )];
            let mut c = authorized_fixture(&a, scripted(script)).await;
            c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
                .await
                .unwrap();
            c.recover().await.unwrap();
            let rows = drain(&mut events);
            assert!(rows.len() == 1 && rows[0].text == wanted);
            assert_eq!(rows[0].extra.expires.is_some(), limited.is_some());
            assert_eq!(rows[0].extra.protected, limited == Some(true));
        }
    }
}

#[tokio::test]
async fn an_edit_that_empties_a_message_wins_over_every_other_copy() {
    let mut late = text(60);
    late.edit_date = Some(9);
    let emptied = t::MessageEmpty {
        id: 60,
        peer_id: Some(late.peer_id.clone()),
    };
    let emptied: e::Message = emptied.into();
    let mut change = late.clone();
    change.edit_date = Some(8);
    for (originals, edits) in [
        (vec![late.clone().into()], vec![edit(emptied.clone(), 13)]),
        (vec![], vec![edit(emptied, 13), edit(change, 14)]),
    ] {
        let answer = e::updates::Difference::Difference(t::updates::Difference {
            new_messages: originals,
            new_encrypted_messages: vec![],
            other_updates: edits,
            users: vec![],
            chats: vec![],
            state: t::updates::State { pts: 15, ..state() }.into(),
        });
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let script = vec![(
            f::updates::GetDifference::CONSTRUCTOR_ID,
            Ok(answer.to_bytes()),
        )];
        let mut c = authorized_fixture(&a, scripted(script)).await;
        c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
            .await
            .unwrap();
        c.recover().await.unwrap();
        assert!(drain(&mut events).is_empty());
    }
}

/// Read elsewhere while the program was away, then a bot removed the message.
async fn left(message: impl Into<e::Message>) -> u32 {
    let updates = vec![
        post(message, 501),
        t::UpdateReadChannelInbox {
            folder_id: None,
            channel_id: GROUP,
            pts: 501,
            max_id: 60,
            still_unread_count: 1,
        }
        .into(),
        t::UpdateDeleteChannelMessages {
            channel_id: GROUP,
            messages: vec![61],
            pts: 502,
            pts_count: 1,
        }
        .into(),
    ];
    let answer = e::updates::ChannelDifference::Difference(t::updates::ChannelDifference {
        r#final: true,
        pts: 502,
        timeout: None,
        new_messages: vec![],
        other_updates: updates,
        chats: vec![],
        users: vec![],
    });
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = vec![(
        f::updates::GetChannelDifference::CONSTRUCTOR_ID,
        Ok(answer.to_bytes()),
    )];
    let mut c = authorized_fixture(&a, scripted(script)).await;
    channel(&mut c).await;
    let hint = t::UpdateChannelTooLong {
        channel_id: GROUP,
        pts: None,
    };
    c.process(incoming(vec![hint.into()], vec![]))
        .await
        .unwrap();
    c.recover().await.unwrap();
    loop {
        if let Event::Inbox { unread, .. } = events.try_recv().unwrap() {
            return unread;
        }
    }
}

#[tokio::test]
async fn a_removed_message_leaves_the_number_whatever_its_kind_was() {
    let group: e::Peer = t::PeerChannel { channel_id: GROUP }.into();
    let mut own = text(61);
    own.peer_id = group.clone();
    let mut line = service(S::ChatJoinedByRequest);
    (line.id, line.peer_id) = (61, group);
    assert_eq!(left(own.clone()).await, 0);
    assert_eq!(left(line.clone()).await, 0);
    // An own message counts only if the server has sent it at its time.
    (own.out, line.out) = (true, true);
    assert_eq!(left(own.clone()).await, 1);
    assert_eq!(left(line).await, 1);
    own.from_scheduled = true;
    assert_eq!(left(own).await, 0);
}

#[tokio::test]
async fn a_service_line_keeps_the_people_of_its_packet_while_it_waits() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let mut line = service(S::ContactSignUp);
    (line.id, line.peer_id) = (43, peer());
    c.process(incoming(vec![new(line, 12)], vec![person(6, "Анна")]))
        .await
        .unwrap();
    assert!(events.try_recv().is_err());
    // The missing update comes with nobody, and another line has no name.
    let mut other = service(S::ContactSignUp);
    (other.id, other.peer_id) = (42, peer());
    c.process(incoming(vec![new(other, 11)], vec![]))
        .await
        .unwrap();
    let rows = drain(&mut events);
    let lines: Vec<_> = rows.iter().map(|m| m.extra.kind.line()).collect();
    assert_eq!(
        lines,
        ["Новый контакт в Telegram", "Анна теперь в Telegram"]
    );
}

#[tokio::test]
async fn a_reminder_in_the_own_notes_is_told_apart_from_a_note() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    // The server does not mark either as outgoing.
    let mut note = text(20);
    note.peer_id = t::PeerUser { user_id: 5 }.into();
    note.from_id = Some(note.peer_id.clone());
    let mut reminder = note.clone();
    (reminder.id, reminder.from_scheduled) = (21, true);
    // Somebody else can also have chosen the time.
    let mut theirs = text(22);
    theirs.from_scheduled = true;
    let packet = vec![new(note, 11), new(reminder, 12), new(theirs, 13)];
    c.process(incoming(packet, vec![])).await.unwrap();
    let rows = drain(&mut events);
    let scheduled: Vec<_> = rows.iter().map(|m| m.extra.scheduled).collect();
    assert_eq!(scheduled, [false, true, false]);
}
