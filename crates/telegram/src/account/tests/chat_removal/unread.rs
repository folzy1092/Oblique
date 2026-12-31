// SPDX-License-Identifier: GPL-3.0-or-later
//! The manual mark. The unread counter and the read position are separate.
use super::*;

/// The server's clock, far from the clock of any computer.
const SERVER: i32 = 1_000_000;

fn mark(peer: PeerId, unread: bool) -> Command {
    Command::MarkUnread {
        request: REQUEST,
        peer,
        unread,
    }
}

fn marked(value: Result<bool, Failure>) -> Answer {
    (
        f::messages::MarkDialogUnread::CONSTRUCTOR_ID,
        value.map(|v| v.to_bytes()).map_err(RpcFailure::Other),
    )
}

/// The same mark, set or cleared on another device.
fn elsewhere(date: i32, unread: bool) -> Input {
    let peer = t::PeerUser { user_id: PERSON.0 }.into();
    let update = t::UpdateDialogUnreadMark {
        peer: t::DialogPeer { peer }.into(),
        unread,
        saved_peer_id: None,
    };
    let update = t::UpdateShort {
        update: update.into(),
        date,
    };
    Input::Update(Box::new(UpdatesLike::Updates(update.into())))
}

async fn timed<'a>(
    a: &'a Account,
    script: Script,
    events: &mut mpsc::Receiver<Event>,
) -> Connected<'a> {
    let mut c = authorized_fixture(a, script).await;
    c.mutes.observe_server(SERVER, Instant::now());
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
    c
}

fn done(events: &mut mpsc::Receiver<Event>) -> (PeerId, bool) {
    let Ok(Event::UnreadMarked {
        request: REQUEST,
        peer,
        result: Ok(marked),
    }) = events.try_recv()
    else {
        panic!("expected the answer to this request")
    };
    assert!(events.try_recv().is_err());
    (peer, marked)
}

fn known(events: &mut mpsc::Receiver<Event>) -> (PeerId, Option<bool>) {
    let Ok(Event::DialogUnreadMark { peer, marked }) = events.try_recv() else {
        panic!("expected the mark and nothing about the counter")
    };
    assert!(events.try_recv().is_err());
    (peer, marked)
}

#[tokio::test]
async fn a_mark_is_set_and_cleared_in_one_chat_without_a_read_receipt() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let steps = [
        (PERSON, true),
        (PERSON, false),
        (GROUP, true),
        (CHANNEL, false),
    ];
    let answers = steps.iter().map(|_| marked(Ok(true)));
    let script = std::iter::once(members()).chain(answers).collect();
    let (script, bodies, _) = recorded(script, 0);
    let mut c = timed(&a, script, &mut events).await;
    for (i, (peer, unread)) in steps.into_iter().enumerate() {
        c.command(mark(peer, unread)).await.unwrap();
        assert_eq!(done(&mut events), (peer, unread));
        let body = &bodies.lock().unwrap()[1 + i];
        let sent = f::messages::MarkDialogUnread::from_boxed_bytes(body).unwrap();
        assert_eq!((sent.unread, sent.parent_peer), (unread, None));
        let e::InputDialogPeer::Peer(target) = sent.peer else {
            panic!("not one chat")
        };
        let id = match target.peer {
            e::InputPeer::User(user) => user.user_id,
            e::InputPeer::Chat(chat) => -chat.chat_id,
            e::InputPeer::Channel(channel) => -1_000_000_000_000 - channel.channel_id,
            _ => panic!("not this chat"),
        };
        assert_eq!(id, peer.0);
    }
    assert_eq!(pts(&c), 10);
}

#[tokio::test]
async fn a_refused_mark_changes_nothing_and_an_unclear_one_is_unknown() {
    for (answer, expected) in [
        (Ok(false), Failure::Denied),
        (Err(Failure::Denied), Failure::Denied),
        (Err(Failure::Timeout), Failure::Timeout),
        (Err(Failure::Server), Failure::Unconfirmed),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let (script, _, _) = recorded(vec![members(), marked(answer)], 0);
        let mut c = timed(&a, script, &mut events).await;
        assert_eq!(c.command(mark(PERSON, true)).await, Err(expected));
        assert!(events.try_recv().is_err());
        // The list said "not marked". Hearing it again is only news if the
        // own request may have changed it.
        c.process(elsewhere(SERVER + 1, false)).await.unwrap();
        if expected == Failure::Unconfirmed {
            assert_eq!(known(&mut events), (PERSON, Some(false)));
        } else {
            assert!(events.try_recv().is_err());
        }
    }
}

#[tokio::test]
async fn a_later_change_elsewhere_wins_over_the_own_mark() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let (script, _, _) = recorded(vec![members(), marked(Ok(true))], 0);
    let mut c = timed(&a, script, &mut events).await;
    c.command(mark(PERSON, true)).await.unwrap();
    assert_eq!(done(&mut events), (PERSON, true));
    c.process(elsewhere(SERVER + 1, false)).await.unwrap();
    assert_eq!(known(&mut events), (PERSON, Some(false)));
}

#[tokio::test]
async fn a_mark_is_refused_where_it_belongs_to_topics_or_to_nobody() {
    for chat in [
        channel(|c| c.forum = true),
        channel(|c| c.left = true),
        channel(|c| c.min = true),
        channel(|c| c.monoforum = true),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let (script, _, _) = recorded(vec![list(group(|_| {}), chat)], 0);
        let mut c = timed(&a, script, &mut events).await;
        assert_eq!(
            c.command(mark(CHANNEL, true)).await,
            Err(Failure::Unsupported)
        );
        assert!(events.try_recv().is_err());
    }
}

/// The server keeps the row of a left ordinary group, and with it the mark.
#[tokio::test]
async fn a_left_ordinary_group_can_only_lose_its_mark() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let left = list(group(|g| g.left = true), channel(|_| {}));
    let (script, bodies, _) = recorded(vec![left, marked(Ok(true))], 0);
    let mut c = timed(&a, script, &mut events).await;
    assert_eq!(
        c.command(mark(GROUP, true)).await,
        Err(Failure::Unsupported)
    );
    assert_eq!(bodies.lock().unwrap().len(), 1);
    c.command(mark(GROUP, false)).await.unwrap();
    assert_eq!(done(&mut events), (GROUP, false));
}
