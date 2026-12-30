// SPDX-License-Identifier: GPL-3.0-or-later
//! Inspect real TL offsets on an isolated scripted endpoint. Additional or
//! non-history requests fail the test, including downloads and read receipts.
use super::*;

const PEER: PeerId = PeerId(6);

fn media(id: i32) -> e::Message {
    let mut m = text(id);
    m.message.clear();
    m.media = Some(e::MessageMedia::Empty);
    m.into()
}

fn slice(messages: Vec<e::Message>, count: i32) -> e::messages::Messages {
    t::messages::MessagesSlice {
        inexact: false,
        count,
        next_rate: None,
        offset_id_offset: None,
        search_flood: None,
        messages,
        topics: vec![],
        chats: vec![],
        users: vec![],
    }
    .into()
}

fn pages(pages: Vec<(i32, e::messages::Messages)>) -> Script {
    let queue = RefCell::new(VecDeque::from(pages));
    Box::new(move |bytes| {
        let q = f::messages::GetHistory::from_boxed_bytes(&bytes).unwrap();
        let (offset, page) = queue.borrow_mut().pop_front().expect("unexpected RPC");
        assert_eq!((q.offset_id, q.add_offset, q.limit), (offset, 0, 50));
        assert!(matches!(q.peer, e::InputPeer::User(u) if u.user_id == 6));
        Ok(page.to_bytes())
    })
}

async fn load(c: &mut Connected<'_>, before: Option<MessageId>) {
    c.command(Command::History {
        peer: PEER,
        request: 12,
        before,
    })
    .await
    .unwrap();
}

fn history(events: &mut mpsc::Receiver<Event>, expected: &[i32]) -> Option<MessageId> {
    let Event::History {
        peer: PEER,
        request: 12,
        next,
        messages,
        ..
    } = events.try_recv().unwrap()
    else {
        panic!()
    };
    assert!(messages.iter().map(|m| m.id.0).eq(expected.iter().copied()));
    assert!(events.try_recv().is_err());
    next
}

#[tokio::test]
async fn two_full_media_pages_and_twenty_more_do_not_hide_older_text() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut last: Vec<_> = (2..=21).rev().map(media).collect();
    last.push(text(1).into());
    let mut c = authorized_fixture(
        &a,
        pages(vec![
            (0, slice((72..=121).rev().map(media).collect(), 121)),
            (72, slice((22..=71).rev().map(media).collect(), 121)),
            (22, slice(last, 121)),
        ]),
    )
    .await;
    let mut before = None;
    for offset in [72, 22] {
        load(&mut c, before).await;
        before = history(&mut events, &[]);
        assert_eq!(before, Some(MessageId(offset)));
    }
    load(&mut c, before).await;
    assert_eq!(history(&mut events, &[1]), None);
}

#[tokio::test]
async fn raw_offset_survives_revocations_mixed_rows_and_repeated_pages() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut restricted = text(49);
    restricted.noforwards = true;
    let mut c = authorized_fixture(
        &a,
        pages(vec![
            (
                0,
                slice(
                    vec![
                        media(52),
                        restricted.into(),
                        text(56).into(),
                        text(49).into(),
                    ],
                    100,
                ),
            ),
            (
                49,
                slice(
                    vec![
                        text(55).into(),
                        media(44),
                        t::MessageEmpty {
                            id: 42,
                            peer_id: None,
                        }
                        .into(),
                    ],
                    100,
                ),
            ),
            (42, slice(vec![text(55).into(), media(42)], 100)),
        ]),
    )
    .await;
    load(&mut c, None).await;
    assert!(
        matches!(events.try_recv(),Ok(Event::Deleted {peer:Some(PEER),ids}) if ids==[MessageId(49)])
    );
    let before = history(&mut events, &[56]);
    assert_eq!(before, Some(MessageId(49)));
    load(&mut c, before).await;
    let before = history(&mut events, &[]);
    assert_eq!(before, Some(MessageId(42)));
    load(&mut c, before).await;
    assert_eq!(history(&mut events, &[]), None);
}

#[tokio::test]
async fn history_errors_keep_their_request_through_queue_rejection_and_stale_dispatch() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let command = Command::History {
        peer: PEER,
        request: 19,
        before: Some(MessageId(451)),
    };
    let scope = command.failure_scope();
    assert!(matches!(
        scope.failed(Failure::Busy),
        Event::HistoryFailed {
            peer: PEER,
            request: 19,
            error: Failure::Busy
        }
    ));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.process(Input::Stale(scope)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::HistoryFailed {
            peer: PEER,
            request: 19,
            error: Failure::Stale
        })
    ));
    let invalid = Command::History {
        peer: PEER,
        request: 0,
        before: None,
    };
    assert_eq!(c.command(invalid).await, Err(Failure::Input));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn queued_continuation_does_not_query_a_revoked_group() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let peer = PeerId(-42);
    c.groups.watch(&[crate::Dialog {
        peer,
        group: Some(crate::GroupInfo::Unavailable.into()),
        title: String::new(),
        preview: String::new(),
        read_inbox_max_id: MessageId(0),
        top_message: MessageId(201),
        unread: 0,
        unread_mark: None,
        mute: crate::dialog_mute::DialogMute::Unknown,
        pinned: false,
        archived: false,
    }]);
    c.command(Command::History {
        peer,
        request: 1,
        before: Some(MessageId(151)),
    })
    .await
    .unwrap();
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn empty_chat_exact_end_and_partial_channel_page_are_distinct() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let channel = t::messages::ChannelMessages {
        inexact: true,
        pts: 10,
        count: 1,
        offset_id_offset: None,
        messages: vec![media(90)],
        topics: vec![],
        chats: vec![],
        users: vec![],
    }
    .into();
    let mut c = authorized_fixture(
        &a,
        pages(vec![
            (0, slice(vec![], 0)),
            (0, slice((51..=100).rev().map(media).collect(), 50)),
            (0, channel),
            (90, slice(vec![], 101)),
        ]),
    )
    .await;
    for expected in [None, None, Some(MessageId(90))] {
        load(&mut c, None).await;
        assert_eq!(history(&mut events, &[]), expected);
    }
    load(&mut c, Some(MessageId(90))).await;
    assert_eq!(history(&mut events, &[]), None);
}

#[tokio::test]
async fn raw_history_head_distinguishes_hidden_empty_and_unconfirmed_pages() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut shifted = slice(vec![text(41).into()], 7);
    if let e::messages::Messages::Slice(page) = &mut shifted {
        page.offset_id_offset = Some(2);
    }
    let mut inexact = slice(vec![text(55).into()], 7);
    if let e::messages::Messages::Slice(page) = &mut inexact {
        page.inexact = true;
    }
    let mut c = authorized_fixture(
        &a,
        pages(vec![
            (
                0,
                slice(vec![text(97).into(), media(99), text(98).into()], 3),
            ),
            (0, slice(vec![media(70)], 1)),
            (0, slice(vec![], 0)),
            (0, slice(vec![], 5)),
            (0, shifted),
            (0, inexact),
            (0, slice(vec![text(11).into()], 0)),
            (70, slice(vec![text(50).into()], 7)),
        ]),
    )
    .await;
    for (before, expected) in [
        (None, Some(99)),
        (None, Some(70)),
        (None, Some(0)),
        (None, None),
        (None, None),
        (None, None),
        (None, None),
        (Some(70), None),
    ] {
        load(&mut c, before.map(MessageId)).await;
        let Event::History { head, .. } = events.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(head, expected.map(MessageId));
        assert!(events.try_recv().is_err());
    }
}
