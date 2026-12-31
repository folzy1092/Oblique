// SPDX-License-Identifier: GPL-3.0-or-later
//! How far others have read the own messages.
use super::*;
use paging::slice;

fn incoming(updates: Vec<e::Update>) -> Input {
    let updates = t::Updates {
        updates,
        users: vec![],
        chats: vec![],
        date: 21,
        seq: 0,
    };
    let bytes = e::Updates::Updates(updates).to_bytes();
    Input::Update(Box::new(UpdatesLike::from_bytes(&bytes).unwrap()))
}

fn seen(events: &mut mpsc::Receiver<Event>) -> Vec<(i64, i32)> {
    let Ok(Event::Seen(news)) = events.try_recv() else {
        panic!("expected what others have read");
    };
    news.iter().map(|(peer, id)| (peer.0, id.0)).collect()
}

fn page(shape: impl Fn(usize, &mut t::Dialog, &mut t::User)) -> (u32, Result<Vec<u8>, RpcFailure>) {
    let mut page = slice(1..=5);
    let rows = page.dialogs.iter_mut().zip(&mut page.users);
    for (at, row) in rows.enumerate() {
        let (e::Dialog::Dialog(dialog), e::User::User(user)) = row else {
            unreachable!()
        };
        shape(at, dialog, user);
    }
    let page = e::messages::Dialogs::Slice(page).to_bytes();
    (f::messages::GetDialogs::CONSTRUCTOR_ID, Ok(page))
}

#[tokio::test]
async fn the_chat_list_says_how_far_others_have_read() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let first = page(|at, dialog, user| {
        dialog.read_outbox_max_id = [0, 17, 3, 0, 9][at];
        user.bot = at > 2;
        user.support = at == 4;
        user.bot_info_version = user.bot.then_some(1);
    });
    let odd = page(|at, dialog, _| dialog.read_outbox_max_id = if at == 1 { -1 } else { 0 });
    let mut c = authorized_fixture(&a, scripted(vec![first, odd])).await;
    c.command(Command::Dialogs { archived: true })
        .await
        .unwrap();
    let rows = slice(1..=5).messages;
    let id = |at: usize| match &rows[at] {
        e::Message::Message(row) => chats::peer_id(&row.peer_id).unwrap().0,
        _ => unreachable!(),
    };
    // Nothing about the first one, in which nobody has read anything.
    // A bot never says it, but the people of the support do.
    let expected = [(id(1), 17), (id(2), 3), (id(3), i32::MAX), (id(4), 9)];
    assert_eq!(seen(&mut events), expected);
    assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
    assert!(events.try_recv().is_err());
    // A negative number is no position.
    let odd = c.command(Command::Dialogs { archived: false }).await;
    assert_eq!(odd, Err(Failure::Protocol));
}

#[tokio::test]
async fn a_reader_elsewhere_moves_the_position() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let private = |max_id, pts| {
        let update = t::UpdateReadHistoryOutbox {
            peer: peer(),
            max_id,
            pts,
            pts_count: 1,
        };
        update.into()
    };
    let group = |max_id| {
        let update = t::UpdateReadChannelOutbox {
            channel_id: 99,
            max_id,
        };
        update.into()
    };
    c.process(incoming(vec![private(40, 11), group(8), private(41, 12)]))
        .await
        .unwrap();
    let channel = Id::channel(99).unwrap().bot_api_dialog_id().unwrap();
    // One message for the whole packet.
    assert_eq!(seen(&mut events), [(channel, 8), (6, 40), (6, 41)]);
    assert!(events.try_recv().is_err());
    let thread = t::UpdateReadChannelDiscussionOutbox {
        channel_id: 99,
        top_msg_id: 2,
        read_max_id: 90,
    };
    // Those are the readers of one topic.
    c.process(incoming(vec![thread.into()])).await.unwrap();
    assert!(events.try_recv().is_err());
    assert_eq!(
        c.process(incoming(vec![group(-1)])).await,
        Err(Failure::Protocol)
    );
}
