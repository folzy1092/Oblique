// SPDX-License-Identifier: GPL-3.0-or-later
//! Scripted replies only. An unexpected RPC fails the test.
use super::paging::slice;
use super::*;
use crate::{Dialog, dialog_mute::DialogMute};

const REQUEST: u64 = 9;
/// The row number, person and access hash of the contact outside the pages.
const ROW: i32 = 300;
const PERSON: i64 = 100_300;
const HASH: i64 = 77;

/// The same row in the shape of a page and of a single answer.
fn page() -> t::messages::DialogsSlice {
    let mut page = slice(std::iter::once(ROW));
    page.users = vec![person()];
    page
}

fn person() -> e::User {
    let e::User::User(mut person) = user(PERSON, false) else {
        unreachable!()
    };
    person.access_hash = Some(HASH);
    person.first_name = Some("Анна".into());
    person.last_name = Some("Тест".into());
    person.into()
}

fn answer() -> t::messages::PeerDialogs {
    let page = page();
    t::messages::PeerDialogs {
        dialogs: page.dialogs,
        messages: page.messages,
        chats: page.chats,
        users: page.users,
        // Far ahead of the updates this connection has received.
        state: t::updates::State {
            pts: 9_000,
            qts: 900,
            date: 900,
            seq: 900,
            unread_count: 90,
        }
        .into(),
    }
}

fn row(answer: &mut t::messages::PeerDialogs) -> &mut t::Dialog {
    let e::Dialog::Dialog(row) = &mut answer.dialogs[0] else {
        unreachable!()
    };
    row
}

fn message(answer: &mut t::messages::PeerDialogs) -> &mut t::Message {
    let e::Message::Message(message) = &mut answer.messages[0] else {
        unreachable!()
    };
    message
}

fn person_of(answer: &mut t::messages::PeerDialogs) -> &mut t::User {
    let e::User::User(person) = &mut answer.users[0] else {
        unreachable!()
    };
    person
}

fn reply(answer: t::messages::PeerDialogs) -> (u32, Result<Vec<u8>, RpcFailure>) {
    (
        f::messages::GetPeerDialogs::CONSTRUCTOR_ID,
        Ok(e::messages::PeerDialogs::Dialogs(answer).to_bytes()),
    )
}

fn contacts() -> (u32, Result<Vec<u8>, RpcFailure>) {
    listing(&[PERSON], vec![person()])
}

fn listing(ids: &[i64], users: Vec<e::User>) -> (u32, Result<Vec<u8>, RpcFailure>) {
    let contact = |&user_id| {
        let mutual = true;
        t::Contact { user_id, mutual }.into()
    };
    let list: e::contacts::Contacts = t::contacts::Contacts {
        contacts: ids.iter().map(contact).collect(),
        saved_count: ids.len() as i32,
        users,
    }
    .into();
    (
        f::contacts::GetContacts::CONSTRUCTOR_ID,
        Ok(list.to_bytes()),
    )
}

fn find(peer: i64) -> Command {
    Command::PeerDialog {
        request: REQUEST,
        peer: PeerId(peer),
    }
}

fn found(rx: &mut mpsc::Receiver<Event>) -> Dialog {
    let Ok(Event::PeerDialog { request, dialog }) = rx.try_recv() else {
        panic!("expected one dialog");
    };
    assert_eq!(request, REQUEST);
    assert!(rx.try_recv().is_err());
    dialog
}

/// Whether the session record on the disk names this person.
fn saved(vault: &TestVault, person: i64) -> bool {
    let records = vault.records.lock().unwrap();
    let session = &records[&(AccountId(2), Record::Session)];
    std::str::from_utf8(session)
        .unwrap()
        .contains(&person.to_string())
}

async fn known(c: &Connected<'_>, person: i64) -> bool {
    let id = Id::user(person).unwrap();
    c.wire.session.peer(id).await.unwrap().is_some()
}

/// The contact list is loaded first, as on the contact page.
async fn after_contacts<'a>(
    a: &'a Account,
    rx: &mut mpsc::Receiver<Event>,
    mut script: Vec<(u32, Result<Vec<u8>, RpcFailure>)>,
) -> Connected<'a> {
    script.insert(0, contacts());
    let mut c = authorized_fixture(a, scripted(script)).await;
    c.command(Command::Contacts { request: 1 }).await.unwrap();
    assert!(matches!(rx.try_recv(), Ok(Event::Contacts { .. })));
    c
}

#[tokio::test]
async fn a_listed_contact_gets_the_row_of_the_ordinary_list() {
    let settings = t::PeerNotifySettings {
        mute_until: Some(i32::MAX),
        ..t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap()
    };
    let shape = |row: &mut t::Dialog| {
        row.notify_settings = settings.clone().into();
        row.unread_mark = true;
        row.read_inbox_max_id = 298;
    };
    // What the page would have shown.
    let mut listed = page();
    let e::Dialog::Dialog(ordinary) = &mut listed.dialogs[0] else {
        unreachable!()
    };
    shape(ordinary);
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let listed = e::messages::Dialogs::Slice(listed).to_bytes();
    let script = scripted(vec![(f::messages::GetDialogs::CONSTRUCTOR_ID, Ok(listed))]);
    let mut c = authorized_fixture(&a, script).await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    let Ok(Event::Dialogs { dialogs, .. }) = rx.try_recv() else {
        panic!()
    };

    let vault = Arc::new(TestVault::default());
    let (a, mut rx) = account(vault.clone());
    let mut single = answer();
    shape(row(&mut single));
    let single = e::messages::PeerDialogs::Dialogs(single).to_bytes();
    let first = std::cell::Cell::new(true);
    let script: Script = Box::new(move |bytes| {
        if first.replace(false) {
            return contacts().1;
        }
        // One person, addressed by the reference from the contact list.
        let q = f::messages::GetPeerDialogs::from_boxed_bytes(&bytes).unwrap();
        let [e::InputDialogPeer::Peer(peer)] = &q.peers[..] else {
            panic!("expected one chat");
        };
        let e::InputPeer::User(person) = &peer.peer else {
            panic!("expected a person");
        };
        assert_eq!((person.user_id, person.access_hash), (PERSON, HASH));
        Ok(single.clone())
    });
    let mut c = authorized_fixture(&a, script).await;
    c.command(Command::Contacts { request: 1 }).await.unwrap();
    rx.try_recv().unwrap();
    // The address book itself never enters the saved session.
    c.dirty = true;
    c.flush().await.unwrap();
    assert!(!known(&c, PERSON).await && !saved(&vault, PERSON));
    c.command(find(PERSON)).await.unwrap();
    let dialog = found(&mut rx);
    assert!(dialog == dialogs[0]);
    assert_eq!(dialog.title, "Анна Тест");
    assert_eq!((dialog.preview.as_str(), dialog.unread), ("test", 2));
    assert_eq!(dialog.top_message, MessageId(ROW));
    assert_eq!(dialog.unread_mark, Some(true));
    assert!(matches!(dialog.mute, DialogMute::Explicit(_)));
    // Now the chat can be read and written to like any other, also after the
    // connection is lost at this very moment.
    assert!(known(&c, PERSON).await && saved(&vault, PERSON));
}

#[tokio::test]
async fn the_answer_never_moves_the_common_cursor_or_a_page() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let calls = std::cell::Cell::new(0);
    let script: Script = Box::new(move |bytes| {
        calls.set(calls.get() + 1);
        let page = match calls.get() {
            1 => return contacts().1,
            2 => slice(1..=3),
            3 => slice(4..=6),
            4 => return reply(answer()).1,
            // The page after the lookup starts where the previous one ended
            // and still contains the same chat.
            _ => {
                let q = f::messages::GetDialogs::from_boxed_bytes(&bytes).unwrap();
                assert_eq!((q.offset_id, q.offset_date), (6, 50_000 - 6));
                slice([7, ROW, 301].into_iter())
            }
        };
        Ok(e::messages::Dialogs::Slice(page).to_bytes())
    });
    let mut c = authorized_fixture(&a, script).await;
    let pages = || Command::Dialogs { archived: false };
    for command in [Command::Contacts { request: 1 }, pages(), pages()] {
        c.command(command).await.unwrap();
        rx.try_recv().unwrap();
    }
    let before = c.cursors;
    assert!(matches!(before[0], Cursor::After { id: 6, .. }));
    c.command(find(PERSON)).await.unwrap();
    found(&mut rx);
    assert!(c.cursors == before);
    let saved = c.wire.session.updates_state().await.unwrap();
    for state in [c.boxes.session_state(), saved] {
        assert_eq!((state.pts, state.qts, state.seq), (10, 0, 3));
        assert_eq!(state.date, 5);
        assert!(state.channels.is_empty());
    }
    assert!(!c.dirty);
    c.command(pages()).await.unwrap();
    let Ok(Event::Dialogs { dialogs, more, .. }) = rx.try_recv() else {
        panic!()
    };
    let rows: Vec<_> = dialogs.iter().map(|d| d.top_message.0).collect();
    assert_eq!((rows, more), (vec![7, ROW, 301], true));
}

#[tokio::test]
async fn an_empty_chat_and_an_archived_one_are_answers() {
    let mut empty = answer();
    empty.messages.clear();
    row(&mut empty).top_message = 0;
    row(&mut empty).unread_count = 0;
    let mut archived = answer();
    row(&mut archived).folder_id = Some(1);
    let mut inbox = answer();
    row(&mut inbox).folder_id = Some(0);
    let mut hidden = answer();
    message(&mut hidden).restriction_reason = Some(vec![]);
    for (reply_with, folder, top, preview) in [
        (empty, false, 0, ""),
        (archived, true, ROW, "test"),
        (inbox, false, ROW, "test"),
        (hidden, false, ROW, "Сообщение недоступно"),
    ] {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = after_contacts(&a, &mut rx, vec![reply(reply_with)]).await;
        c.command(find(PERSON)).await.unwrap();
        let dialog = found(&mut rx);
        assert_eq!((dialog.archived, dialog.top_message.0), (folder, top));
        assert_eq!(dialog.preview, preview);
        assert!(chats::resolve(&c.wire, PeerId(PERSON)).await.is_ok());
    }
}

#[tokio::test]
async fn a_forwarded_last_message_names_others_who_stay_unknown() {
    let mut forwarded = answer();
    forwarded.users.insert(0, user(555, false));
    forwarded.chats.push(t::ChatEmpty { id: 556 }.into());
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = after_contacts(&a, &mut rx, vec![reply(forwarded)]).await;
    c.command(find(PERSON)).await.unwrap();
    assert_eq!(found(&mut rx).peer, PeerId(PERSON));
    assert!(!known(&c, 555).await);
    let chat = c.wire.session.peer(Id::chat(556).unwrap()).await;
    assert!(chat.unwrap().is_none());
}

#[tokio::test]
async fn foreign_and_malformed_answers_leave_nothing_behind() {
    type Damage = fn(&mut t::messages::PeerDialogs);
    let cases: [(&str, Damage); 18] = [
        ("no dialog", |a| a.dialogs.clear()),
        ("a repeated dialog", |a| {
            a.dialogs.push(a.dialogs[0].clone());
        }),
        ("another dialog", |a| row(a).peer = peer()),
        ("a group with the same number", |a| {
            row(a).peer = t::PeerChat { chat_id: PERSON }.into();
        }),
        ("an impossible dialog", |a| {
            row(a).peer = t::PeerUser { user_id: -1 }.into();
        }),
        ("an unknown folder", |a| row(a).folder_id = Some(2)),
        ("a negative last message", |a| {
            a.messages.clear();
            row(a).top_message = -1;
        }),
        ("a negative count", |a| row(a).unread_count = -1),
        ("another chat's message", |a| message(a).peer_id = peer()),
        ("another message", |a| message(a).id = ROW - 1),
        ("a message in an empty chat", |a| row(a).top_message = 0),
        ("two messages", |a| a.messages.push(a.messages[0].clone())),
        ("no person", |a| a.users.clear()),
        ("only another person", |a| a.users = vec![user(6, false)]),
        ("a repeated person", |a| a.users.push(a.users[0].clone())),
        ("a person without a record", |a| {
            a.users = vec![t::UserEmpty { id: PERSON }.into()];
        }),
        ("a person posing as the owner", |a| {
            person_of(a).is_self = true
        }),
        ("too many people", |a| {
            a.users.extend((0..1000).map(|i| user(200_000 + i, false)));
        }),
    ];
    for (name, damage) in cases {
        let mut damaged = answer();
        damage(&mut damaged);
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = after_contacts(&a, &mut rx, vec![reply(damaged)]).await;
        assert_eq!(
            c.command(find(PERSON)).await,
            Err(Failure::Unsupported),
            "{name}"
        );
        assert!(rx.try_recv().is_err(), "{name}");
        assert!(!known(&c, PERSON).await, "{name}");
        assert!(!c.dirty, "{name}");
    }
}

#[tokio::test]
async fn an_unknown_person_is_refused_without_a_request() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = after_contacts(&a, &mut rx, vec![]).await;
    for stranger in [PERSON + 1, i64::MAX] {
        assert_eq!(c.command(find(stranger)).await, Err(Failure::UnknownPeer));
    }
    // Only a person can be asked for, and only by a numbered request.
    for (request, peer) in [(0, PERSON), (REQUEST, 0), (REQUEST, -PERSON)] {
        let command = Command::PeerDialog {
            request,
            peer: PeerId(peer),
        };
        assert_eq!(c.command(command).await, Err(Failure::Input));
    }
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn a_contact_beyond_the_supported_ids_is_listed_and_refused_without_a_request() {
    const WIDE: i64 = (1 << 40) + 5;
    let users = vec![t::UserEmpty { id: 0 }.into(), user(WIDE, false), person()];
    let script = vec![listing(&[WIDE, PERSON], users), reply(answer())];
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(script)).await;
    c.command(Command::Contacts { request: 1 }).await.unwrap();
    let Ok(Event::Contacts { contacts, .. }) = rx.try_recv() else {
        panic!()
    };
    let listed: Vec<_> = contacts.iter().map(|contact| contact.peer.0).collect();
    assert_eq!(listed, [WIDE, PERSON]);
    assert_eq!(c.command(find(WIDE)).await, Err(Failure::UnknownPeer));
    // One such person takes nothing away from the others.
    c.command(find(PERSON)).await.unwrap();
    assert_eq!(found(&mut rx).peer, PeerId(PERSON));
}

#[tokio::test]
async fn an_incomplete_person_keeps_the_reference_which_has_just_worked() {
    type Change = fn(&mut t::User);
    let cases: [(Change, i64); 3] = [
        (|p| p.min = true, HASH),
        (|p| p.access_hash = None, HASH),
        // A complete record is newer than the contact list.
        (|p| p.access_hash = Some(HASH + 1), HASH + 1),
    ];
    for (change, expected) in cases {
        let mut changed = answer();
        change(person_of(&mut changed));
        let vault = Arc::new(TestVault::default());
        let (a, mut rx) = account(vault.clone());
        let mut c = after_contacts(&a, &mut rx, vec![reply(changed)]).await;
        c.command(find(PERSON)).await.unwrap();
        assert_eq!(found(&mut rx).title, "Анна Тест");
        let reference = chats::resolve(&c.wire, PeerId(PERSON)).await.unwrap();
        assert_eq!(reference.auth.hash(), expected);
        assert!(saved(&vault, PERSON));
    }
}

#[tokio::test]
async fn a_deleted_account_has_a_title() {
    let mut deleted = answer();
    let person = person_of(&mut deleted);
    person.deleted = true;
    (person.first_name, person.last_name) = (None, None);
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = after_contacts(&a, &mut rx, vec![reply(deleted)]).await;
    c.command(find(PERSON)).await.unwrap();
    assert_eq!(found(&mut rx).title, "Удалённый аккаунт");
}

#[tokio::test]
async fn only_the_owner_may_carry_the_owners_flag() {
    let mut own = answer();
    let peer: e::Peer = t::PeerUser { user_id: 5 }.into();
    row(&mut own).peer = peer.clone();
    message(&mut own).peer_id = peer;
    own.users = vec![user(5, true)];
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![reply(own)])).await;
    c.command(find(5)).await.unwrap();
    assert!(matches!(rx.try_recv(), Ok(Event::Seen(_))));
    assert_eq!(found(&mut rx).peer, PeerId(5));
}

#[tokio::test]
async fn live_settings_reach_a_chat_found_outside_the_pages() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = after_contacts(&a, &mut rx, vec![reply(answer())]).await;
    let peer: e::Peer = t::PeerUser { user_id: PERSON }.into();
    let settings = t::PeerNotifySettings {
        mute_until: Some(i32::MAX),
        ..t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap()
    };
    // Newer than the answer, which has no date of its own.
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let packet = e::Updates::Updates(t::Updates {
        updates: vec![
            t::UpdateNotifySettings {
                peer: t::NotifyPeer { peer: peer.clone() }.into(),
                notify_settings: settings.into(),
            }
            .into(),
            t::UpdateDialogUnreadMark {
                unread: true,
                peer: t::DialogPeer { peer }.into(),
                saved_peer_id: None,
            }
            .into(),
        ],
        date: now.unwrap().as_secs() as i32 + 1,
        seq: 0,
        users: vec![],
        chats: vec![],
    });
    let update = UpdatesLike::from_bytes(&packet.to_bytes()).unwrap();
    c.command(find(PERSON)).await.unwrap();
    let dialog = found(&mut rx);
    assert_eq!(
        (dialog.mute, dialog.unread_mark),
        (DialogMute::Inherit, Some(false))
    );
    c.process(Input::Update(Box::new(update))).await.unwrap();
    let (mut muted, mut marked) = (false, false);
    while let Ok(event) = rx.try_recv() {
        match event {
            Event::DialogMute { peer, mute } => {
                assert_eq!(peer, PeerId(PERSON));
                muted = matches!(mute, DialogMute::Explicit(_));
            }
            Event::DialogUnreadMark { peer, marked: mark } => {
                assert_eq!(peer, PeerId(PERSON));
                marked = mark == Some(true);
            }
            _ => panic!("unexpected event"),
        }
    }
    assert!(muted && marked, "muted: {muted}, marked: {marked}");
}

#[tokio::test]
async fn references_end_with_the_login_and_return_with_the_next_list() {
    let script = vec![contacts(), reply(answer())];
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = after_contacts(&a, &mut rx, script).await;
    for state in [Auth::Login, Auth::Authorized] {
        c.transition(state).await.unwrap();
        assert!(matches!(rx.try_recv(), Ok(Event::Auth(_))));
    }
    assert_eq!(c.command(find(PERSON)).await, Err(Failure::UnknownPeer));
    // The page asks for the list again after every connection.
    c.command(Command::Contacts { request: 2 }).await.unwrap();
    assert!(matches!(rx.try_recv(), Ok(Event::Contacts { .. })));
    c.command(find(PERSON)).await.unwrap();
    assert_eq!(found(&mut rx).peer, PeerId(PERSON));
}

#[tokio::test]
async fn a_new_contact_list_replaces_the_references_and_a_refusal_keeps_them() {
    let empty: e::contacts::Contacts = t::contacts::Contacts {
        contacts: vec![],
        saved_count: 0,
        users: vec![person()],
    }
    .into();
    let method = f::contacts::GetContacts::CONSTRUCTOR_ID;
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = after_contacts(
        &a,
        &mut rx,
        vec![
            (method, Err(RpcFailure::Other(Failure::Denied))),
            (
                f::messages::GetPeerDialogs::CONSTRUCTOR_ID,
                Err(RpcFailure::Other(Failure::Denied)),
            ),
            (method, Ok(empty.to_bytes())),
        ],
    )
    .await;
    let again = Command::Contacts { request: 2 };
    assert_eq!(c.command(again).await, Err(Failure::Denied));
    // A refused lookup teaches the session nothing either.
    assert_eq!(c.command(find(PERSON)).await, Err(Failure::Denied));
    assert!(!known(&c, PERSON).await);
    c.command(Command::Contacts { request: 3 }).await.unwrap();
    assert!(matches!(rx.try_recv(), Ok(Event::Contacts { .. })));
    assert_eq!(c.command(find(PERSON)).await, Err(Failure::UnknownPeer));
}

#[tokio::test]
async fn a_server_wait_blocks_only_this_method() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = after_contacts(
        &a,
        &mut rx,
        vec![
            (
                f::messages::GetPeerDialogs::CONSTRUCTOR_ID,
                Err(RpcFailure::Other(Failure::FloodWait(60))),
            ),
            contacts(),
        ],
    )
    .await;
    // The second refusal is local. The script allows no second request.
    for _ in 0..2 {
        assert!(matches!(
            c.command(find(PERSON)).await,
            Err(Failure::FloodWait(1..=60))
        ));
    }
    c.command(Command::Contacts { request: 2 }).await.unwrap();
    assert!(matches!(rx.try_recv(), Ok(Event::Contacts { .. })));
}

#[tokio::test]
async fn stale_and_rejected_lookups_answer_their_own_request() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let scope = find(PERSON).failure_scope();
    c.process(Input::Stale(scope)).await.unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::PeerDialogFailed {
            request: REQUEST,
            error: Failure::Stale
        })
    ));
    assert!(rx.try_recv().is_err());
    // The desktop turns a full queue into the same kind of answer.
    assert!(matches!(
        scope.failed(Failure::Busy),
        Event::PeerDialogFailed {
            request: REQUEST,
            error: Failure::Busy
        }
    ));
}

#[tokio::test]
async fn refusals_and_foreign_answers_keep_the_connection() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(8);
    let mut started = false;
    let worker = a.run_with_transport(commands, move |session, _, _| {
        assert!(!std::mem::replace(&mut started, true), "a reconnect");
        let lookups = std::cell::Cell::new(0);
        Wire::fixture_active(
            session,
            Box::new(
                move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                    f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                    f::updates::GetDifference::CONSTRUCTOR_ID => {
                        Ok(e::updates::Difference::Empty(t::updates::DifferenceEmpty {
                            date: 6,
                            seq: 3,
                        })
                        .to_bytes())
                    }
                    f::contacts::GetContacts::CONSTRUCTOR_ID => contacts().1,
                    f::messages::GetPeerDialogs::CONSTRUCTOR_ID => {
                        lookups.set(lookups.get() + 1);
                        match lookups.get() {
                            1 => {
                                let mut foreign = answer();
                                row(&mut foreign).peer = peer();
                                reply(foreign).1
                            }
                            2 => Err(RpcFailure::Other(Failure::Denied)),
                            _ => reply(answer()).1,
                        }
                    }
                    _ => panic!("unexpected RPC"),
                },
            ),
        )
    });
    let ui = async move {
        let send = |observed, command| {
            let dispatch = Dispatch {
                observed,
                ..disconnected(command)
            };
            tx.try_send(dispatch).unwrap();
        };
        send(0, Command::Connect);
        while !matches!(events.recv().await, Some(Event::Auth(Auth::Authorized))) {}
        send(1, find(PERSON));
        send(1, Command::Contacts { request: 1 });
        send(1, find(PERSON));
        send(1, find(PERSON));
        send(0, find(PERSON));
        send(1, find(PERSON));
        for expected in [
            Some(Failure::UnknownPeer),
            None,
            Some(Failure::Unsupported),
            Some(Failure::Denied),
            Some(Failure::Stale),
        ] {
            match (events.recv().await.unwrap(), expected) {
                (Event::PeerDialogFailed { request, error }, Some(expected)) => {
                    assert_eq!((request, error), (REQUEST, expected));
                }
                (Event::Contacts { .. }, None) => (),
                _ => panic!("the connection was lost"),
            }
        }
        assert!(matches!(
            events.recv().await,
            Some(Event::PeerDialog { dialog, .. }) if dialog.peer == PeerId(PERSON)
        ));
    };
    tokio::select! {
        result = worker => panic!("worker ended: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(5), ui) => result.unwrap(),
    }
}
