// SPDX-License-Identifier: GPL-3.0-or-later
//! What a notification has to know besides the message (OB-NOTIFY-01): that it
//! has just been delivered, how, and whether it may sound.
use super::*;
use crate::{News, Whose};

const COMMON: u32 = f::updates::GetDifference::CONSTRUCTOR_ID;
const PLAIN: News = News {
    missed: false,
    silent: false,
    mention: None,
};
const MISSED: News = News {
    missed: true,
    ..PLAIN
};

/// Every message of these events, its text and what is new about it.
fn told(events: &mut mpsc::Receiver<Event>) -> Vec<(i32, Option<News>)> {
    let mut told = vec![];
    while let Ok(event) = events.try_recv() {
        if let Event::Message(mut m) | Event::RecoveredMessage(mut m) = event {
            told.push((m.id.0, m.extra.delivery.take()));
        }
    }
    told
}

async fn live(updates: Vec<e::Update>) -> Vec<(i32, Option<News>)> {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.process(incoming(updates, vec![])).await.unwrap();
    told(&mut events)
}

fn difference(rows: Vec<e::Message>, updates: Vec<e::Update>, pts: i32) -> Vec<u8> {
    e::updates::Difference::Difference(t::updates::Difference {
        new_messages: rows,
        new_encrypted_messages: vec![],
        other_updates: updates,
        users: vec![],
        chats: vec![],
        state: t::updates::State { pts, ..state() }.into(),
    })
    .to_bytes()
}

/// The first request of a restored session is the difference, before the
/// program has asked for its list.
#[tokio::test]
async fn everything_missed_is_marked_edited_or_not() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut edited = text(62);
    edited.edit_date = Some(200);
    let mut line = service(S::PinMessage);
    line.id = 63;
    let mut older = text(40);
    older.edit_date = Some(200);
    let mut own = text(64);
    own.out = true;
    let rows = vec![
        text(60).into(),
        text(61).into(),
        edited.clone().into(),
        line.into(),
        own.into(),
    ];
    let changes = vec![edit(edited, 14), edit(older, 15)];
    let reply = (COMMON, Ok(difference(rows, changes, 15)));
    let mut c = authorized_fixture(&a, scripted(vec![reply])).await;
    c.boxes = MessageBoxes::load(c.wire.session.updates_state().await.unwrap());
    c.recover().await.unwrap();
    let mut told = told(&mut events);
    told.sort_by_key(|(id, _)| *id);
    let missed = Some(MISSED);
    let expected = [
        (40, None),
        (60, missed),
        (61, missed),
        (62, missed),
        (63, missed),
        (64, None),
    ];
    assert_eq!(told, expected);
}

#[tokio::test]
async fn every_kind_of_live_message_is_news_and_an_edit_is_not() {
    let photo = with(photo(None));
    let mut timer = text(21);
    timer.ttl_period = Some(86_400);
    let mut quiet = text(22);
    quiet.silent = true;
    let mut line = service(S::PinMessage);
    line.peer_id = peer();
    line.id = 23;
    // Its new version does not say that it is one.
    let hidden = text(20);
    let news = vec![
        new(photo, 11),
        new(timer, 12),
        new(quiet, 13),
        new(line, 14),
        edit(hidden, 15),
    ];
    let silent = News {
        silent: true,
        ..PLAIN
    };
    let expected = [
        (20, Some(PLAIN)),
        (21, Some(PLAIN)),
        (22, Some(silent)),
        (23, Some(PLAIN)),
        (20, None),
    ];
    assert_eq!(live(news).await, expected);
}

#[tokio::test]
async fn what_the_person_has_done_is_no_news() {
    let notes = || Some(t::PeerUser { user_id: 5 }.into());
    // The server does not mark a note to oneself as an own message.
    let mut note = text(20);
    note.peer_id = notes().unwrap();
    let mut reminder = note.clone();
    (reminder.id, reminder.from_scheduled) = (21, true);
    let mut sent = text(22);
    sent.out = true;
    let mut planned = sent.clone();
    (planned.id, planned.from_scheduled) = (23, true);
    let mut imported = text(24);
    let mut header = t::MessageFwdHeader::from_bytes(&[0; 8]).unwrap();
    header.imported = true;
    imported.fwd_from = Some(header.into());
    let mut joined = service(S::ContactSignUp);
    (joined.id, joined.peer_id, joined.silent) = (25, peer(), true);
    let news = [
        new(note, 11),
        new(reminder, 12),
        new(sent, 13),
        new(planned, 14),
        new(imported, 15),
        new(joined, 16),
    ];
    let expected = [
        (20, None),
        (21, Some(PLAIN)),
        (22, None),
        (23, Some(PLAIN)),
        (24, None),
        (25, None),
    ];
    assert_eq!(live(news.into()).await, expected);
}

#[tokio::test]
async fn a_mention_names_its_author_only_in_a_group() {
    let group: e::Peer = t::PeerChat { chat_id: 42 }.into();
    let row = |id, peer: &e::Peer, mentioned| {
        let mut m = text(id);
        m.peer_id = peer.clone();
        m.from_id = Some(t::PeerUser { user_id: 7 }.into());
        m.mentioned = mentioned;
        m
    };
    let news = vec![
        new(row(20, &group, true), 11),
        new(row(21, &group, false), 12),
        new(row(22, &peer(), true), 13),
    ];
    let mention = News {
        mention: Some(PeerId(7)),
        ..PLAIN
    };
    let expected = [(20, Some(mention)), (21, Some(PLAIN)), (22, Some(PLAIN))];
    assert_eq!(live(news).await, expected);
}

#[test]
fn the_way_of_a_message_does_not_make_it_another_one() {
    let mut told = row(text(20));
    told.extra.delivery = crate::Delivery::new(MISSED);
    assert!(told == row(text(20)));
    assert_eq!(told.extra.delivery.take(), Some(MISSED));
    assert_eq!(told.extra.delivery.take(), None);
}

fn sound(sound: Option<e::NotificationSound>) -> e::PeerNotifySettings {
    let mut settings = t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap();
    settings.mute_until = Some(0);
    settings.other_sound = sound;
    settings.into()
}

fn sounds(event: Event) -> Vec<(Whose, Option<bool>)> {
    let Event::Sounds(mut told) = event else {
        panic!("expected the sounds")
    };
    told.sort_by_key(|(whose, _)| format!("{whose:?}"));
    told
}

const NONE: Option<e::NotificationSound> = Some(e::NotificationSound::None);
const SOME: Option<e::NotificationSound> = Some(e::NotificationSound::Default);

#[tokio::test]
async fn a_chat_without_sound_is_told_before_its_row() {
    let mut page = paging::slice(1..=3);
    let mut ids = vec![];
    for (row, choice) in page.dialogs.iter_mut().zip([None, NONE, SOME]) {
        let e::Dialog::Dialog(row) = row else {
            unreachable!()
        };
        row.notify_settings = sound(choice);
        ids.push(chats::peer_id(&row.peer).unwrap());
    }
    let reply = e::messages::Dialogs::Slice(page).to_bytes();
    let reply = (f::messages::GetDialogs::CONSTRUCTOR_ID, Ok(reply));
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![reply])).await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    let chat = |n: usize| Whose::Chat(ids[n]);
    let told = sounds(events.try_recv().unwrap());
    assert_eq!(told, [(chat(1), Some(false)), (chat(2), Some(true))]);
    assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
    // Changed on another device. The same again is no news.
    let change = |choice, pts| {
        let settings = t::UpdateNotifySettings {
            peer: t::NotifyPeer {
                peer: t::PeerUser { user_id: ids[1].0 }.into(),
            }
            .into(),
            notify_settings: sound(choice),
        };
        incoming(vec![settings.into(), new(text(pts), pts)], vec![])
    };
    for (pts, choice, expected) in [
        (11, NONE, None),
        (12, None, Some(None)),
        (13, SOME, Some(Some(true))),
    ] {
        c.process(change(choice, pts)).await.unwrap();
        if let Some(expected) = expected {
            // Before the message which may sound.
            let told = sounds(events.try_recv().unwrap());
            assert_eq!(told, [(chat(1), expected)]);
        }
        assert!(matches!(events.try_recv(), Ok(Event::Message(_))));
        assert!(events.try_recv().is_err());
    }
}

/// The window has forgotten them together with the chats.
#[tokio::test]
async fn the_sounds_are_told_anew_after_another_sign_in() {
    let mut page = paging::slice(1..=1);
    let e::Dialog::Dialog(row) = &mut page.dialogs[0] else {
        unreachable!()
    };
    row.notify_settings = sound(NONE);
    let page = e::messages::Dialogs::Slice(page).to_bytes();
    let reply = |_| (f::messages::GetDialogs::CONSTRUCTOR_ID, Ok(page.clone()));
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let replies = scripted((0..3).map(reply).collect());
    let mut c = authorized_fixture(&a, replies).await;
    for (auth, expected) in [
        (Auth::Authorized, 1),
        // The list is read again after a mere break as well.
        (Auth::Offline, 0),
        (Auth::Login, 1),
    ] {
        if auth != Auth::Authorized {
            c.transition(auth).await.unwrap();
            c.transition(Auth::Authorized).await.unwrap();
        }
        c.command(Command::Dialogs { archived: false })
            .await
            .unwrap();
        let mut told = 0;
        let mut pages = 0;
        while let Ok(event) = events.try_recv() {
            told += usize::from(matches!(event, Event::Sounds(_)));
            pages += usize::from(matches!(event, Event::Dialogs { .. }));
        }
        assert_eq!((told, pages), (expected, 1), "{auth:?}");
    }
}

#[tokio::test]
async fn the_categories_tell_their_sound_before_their_mute_setting() {
    let reply = |choice| {
        let settings = sound(choice).to_bytes();
        let ask = f::account::GetNotifySettings::CONSTRUCTOR_ID;
        (ask, Ok(settings))
    };
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let replies = vec![reply(SOME), reply(NONE), reply(None)];
    let mut c = authorized_fixture(&a, scripted(replies)).await;
    c.command(Command::NotifyDefaults).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Owner(_))));
    let told = sounds(events.try_recv().unwrap());
    let expected = [(Whose::Groups, Some(false)), (Whose::People, Some(true))];
    assert_eq!(told, expected);
    assert!(matches!(events.try_recv(), Ok(Event::NotifyDefaults(_))));
    let change = t::UpdateNotifySettings {
        peer: e::NotifyPeer::NotifyBroadcasts,
        notify_settings: sound(NONE),
    };
    c.process(incoming(vec![change.into()], vec![]))
        .await
        .unwrap();
    let told = sounds(events.try_recv().unwrap());
    assert_eq!(told, [(Whose::Channels, Some(false))]);
}

#[tokio::test]
async fn the_work_on_another_device_is_told() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let status = |user_id, status: e::UserStatus| t::UpdateUserStatus { user_id, status }.into();
    let online = |expires| t::UserStatusOnline { expires }.into();
    let offline = |was_online| t::UserStatusOffline { was_online }.into();
    for (update, expected) in [
        (status(5, online(900)), Some(900)),
        (status(6, online(901)), None),
        (status(5, offline(800)), Some(800)),
        (status(5, e::UserStatus::Empty), None),
    ] {
        c.process(incoming(vec![update], vec![])).await.unwrap();
        let mut told = None;
        while let Ok(event) = events.try_recv() {
            if let Event::Elsewhere(date) = event {
                told = Some(date);
            }
        }
        assert_eq!(told, expected);
    }
}

#[test]
fn the_bare_kind_holds_nothing_of_the_message() {
    for (media, line) in kinds() {
        let shown = row(with(media));
        let bare = shown.extra.kind.bare();
        assert!(!bare.is_empty() && line.starts_with(&*bare), "{line}");
        for detail in [
            "0:", "1:", "Хор", "mp3", "pdf", "😀", "Парк", "Вера", "Куда", "Дача", "4",
        ] {
            assert!(!bare.contains(detail), "{bare}");
        }
    }
    let line = chats::project(service(S::PinMessage).into(), None);
    assert_eq!(line.unwrap().unwrap().extra.kind.bare(), "");
    assert_eq!(Kind::Call("Пропущенный звонок".into()).bare(), "");
    assert_eq!(row(text(20)).extra.kind.bare(), "");
}

#[test]
fn every_failed_request_tells_its_error() {
    use crate::FailureScope::*;
    let (peer, id) = (PEER, MessageId(1));
    let mut book = crate::folder_projection::FolderBook::default();
    let scope = crate::Scope {
        account: AccountId(1),
        generation: 1,
    };
    assert!(book.activate(scope));
    let ticket = book.begin(scope).unwrap();
    for scope in [
        General,
        Action,
        Forward(1),
        MessageLink(1),
        Shot(1),
        Download(1),
        Poll(1),
        Dialogs(false),
        Folders(ticket),
        FolderChats(ticket),
        NotifyDefaults,
        Mute(1, peer),
        UnreadMark(1, peer),
        Removal(1, peer),
        Contacts(1),
        Profile(peer, 1),
        PeerDialog(1),
        GroupCreation(1),
        ChannelCreation(1),
        GroupInvitation(1),
        Person(1),
        History(peer, 1),
        Edit(peer, id, 1),
        Search(peer, 1),
        Send(peer, 1),
        Read(peer, 1, id),
    ] {
        let event = scope.failed(Failure::Revoked);
        assert_eq!(event.failure(), Some(Failure::Revoked));
    }
    assert_eq!(Event::Auth(Auth::Offline).failure(), None);
}
