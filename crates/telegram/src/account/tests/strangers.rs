// SPDX-License-Identifier: GPL-3.0-or-later
//! The short packets of small groups describe nobody.
use super::*;

const DIFFERENCE: u32 = f::updates::GetDifference::CONSTRUCTOR_ID;

fn named(id: i64, name: &str) -> e::User {
    let e::User::User(mut u) = user(id, false) else {
        unreachable!()
    };
    (u.first_name, u.last_name) = (Some(name.into()), None);
    u.into()
}

fn group() -> e::Chat {
    let chat = t::Chat {
        creator: true,
        left: false,
        deactivated: false,
        call_active: false,
        call_not_empty: false,
        noforwards: false,
        id: 34,
        title: "Поход".into(),
        photo: e::ChatPhoto::Empty,
        participants_count: 12,
        date: 1,
        version: 1,
        migrated_to: None,
        admin_rights: None,
        default_banned_rights: None,
    };
    e::Chat::Chat(chat)
}

fn place() -> e::Peer {
    t::PeerChat { chat_id: 34 }.into()
}

fn written(id: i32, from: i64) -> t::Message {
    let mut m = text(id);
    m.peer_id = place();
    m.from_id = Some(t::PeerUser { user_id: from }.into());
    m
}

/// Анна has written last.
fn list() -> Vec<u8> {
    let mut page = paging::slice(1..=1);
    let e::Dialog::Dialog(dialog) = &mut page.dialogs[0] else {
        unreachable!()
    };
    dialog.peer = place();
    page.messages = vec![written(1, 7).into()];
    page.users = vec![named(7, "Анна")];
    page.chats = vec![group()];
    e::messages::Dialogs::Slice(page).to_bytes()
}

fn difference(id: i32, pts: i32, from: e::User) -> Vec<u8> {
    let difference = t::updates::Difference {
        new_messages: vec![written(id, from.id()).into()],
        new_encrypted_messages: vec![],
        other_updates: vec![],
        users: vec![from],
        chats: vec![group()],
        state: t::updates::State {
            pts,
            date: 50_001,
            ..state()
        }
        .into(),
    };
    e::updates::Difference::Difference(difference).to_bytes()
}

fn short(id: i32, pts: i32, from_id: i64, out: bool, origin: Option<i64>) -> Input {
    let header = |user_id| {
        let mut header = t::MessageFwdHeader::from_bytes(&[0; 8]).unwrap();
        header.from_id = Some(t::PeerUser { user_id }.into());
        header.into()
    };
    let short = t::UpdateShortChatMessage {
        out,
        mentioned: false,
        media_unread: false,
        silent: false,
        id,
        from_id,
        chat_id: 34,
        message: "Ещё раз".into(),
        pts,
        pts_count: 1,
        date: 50_001,
        fwd_from: origin.map(header),
        via_bot_id: None,
        reply_to: None,
        entities: None,
        ttl_period: None,
    };
    let packet = UpdatesLike::Updates(e::Updates::UpdateShortChatMessage(short));
    Input::Update(Box::new(packet))
}

/// Who is named beside every row which the window gets.
fn told(events: &mut mpsc::Receiver<Event>) -> Vec<(i32, String)> {
    let mut told = vec![];
    while let Ok(event) = events.try_recv() {
        let (id, head) = match event {
            Event::Dialogs { dialogs, .. } => (dialogs[0].top_message, dialogs[0].head.clone()),
            Event::Message(m) | Event::RecoveredMessage(m) => (m.id, m.head()),
            _ => continue,
        };
        told.push((id.0, head.who.name().unwrap_or("-").into()));
    }
    told
}

#[tokio::test]
async fn a_stranger_in_a_small_group_is_named_by_the_difference() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = scripted(vec![
        (f::messages::GetDialogs::CONSTRUCTOR_ID, Ok(list())),
        (DIFFERENCE, Ok(difference(3, 12, named(8, "Борис")))),
        (DIFFERENCE, Ok(difference(6, 15, named(9, "Вера")))),
    ]);
    let mut c = authorized_fixture(&a, script).await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    let is = |id: i32, name: &str| vec![(id, name.to_owned())];
    assert_eq!(told(&mut events), is(1, "Анна"));
    // The list has named her already.
    c.process(short(2, 11, 7, false, None)).await.unwrap();
    assert_eq!(told(&mut events), is(2, "Анна"));
    // Nobody has named him.
    c.process(short(3, 12, 8, false, None)).await.unwrap();
    assert_eq!(told(&mut events), []);
    c.recover().await.unwrap();
    assert_eq!(told(&mut events), is(3, "Борис"));
    c.process(short(4, 13, 8, false, None)).await.unwrap();
    assert_eq!(told(&mut events), is(4, "Борис"));
    // The account itself needs no name, on whichever device it writes.
    c.process(short(5, 14, 5, true, None)).await.unwrap();
    assert_eq!(told(&mut events), is(5, "Вы"));
    // The origin of a forwarded message is shown too.
    c.process(short(6, 15, 8, false, Some(9))).await.unwrap();
    assert_eq!(told(&mut events), []);
    c.recover().await.unwrap();
    assert_eq!(told(&mut events), is(6, "Вера"));
}

#[test]
fn a_page_of_the_list_takes_no_names_away() {
    let mut names = crate::authors::Names::default();
    let people = |ids: std::ops::Range<i64>| ids.map(|id| named(id, "Имя")).collect::<Vec<_>>();
    let has = |names: &crate::authors::Names, id| !names.author(PeerId(id)).name.is_empty();
    names.learn(&people(1..4000), &[]);
    names.meet(&people(5000..5500), &[]);
    assert!(has(&names, 1) && has(&names, 5000) && !has(&names, 5499));
    // Whoever is on the screen comes from an answer which makes room.
    names.learn(&people(5000..5500), &[]);
    assert!(!has(&names, 1) && has(&names, 5499));
}
