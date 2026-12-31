// SPDX-License-Identifier: GPL-3.0-or-later
//! Scripted replies only. An unexpected or repeated RPC fails the test.
use super::*;
use crate::contact_edit::{Card, Change, Outcome, Standing};
use crate::people_search::{Answer, Ask, Found, FoundKind, Username};
use std::cell::Cell;

mod edit;

const REQUEST: u64 = 12;
const PERSON: i64 = 100_400;
const HASH: i64 = 78;
const NAME: &str = "anna_test1";

type Reply = (u32, Result<Vec<u8>, RpcFailure>);

fn person(change: impl FnOnce(&mut t::User)) -> e::User {
    let e::User::User(mut person) = user(PERSON, false) else {
        unreachable!()
    };
    person.access_hash = Some(HASH);
    person.first_name = Some("Анна".into());
    person.last_name = Some("Тест".into());
    person.username = Some("Anna_Test1".into());
    change(&mut person);
    person.into()
}

/// Both values share one flag on the wire.
fn bot(user: &mut t::User) {
    user.bot = true;
    user.bot_info_version = Some(1);
}

fn channel(change: impl FnOnce(&mut t::Channel)) -> e::Chat {
    // Bare channel with no optional fields: two flag words, number, title,
    // no photo and a date.
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&PERSON.to_le_bytes());
    bare.extend_from_slice(&"Синтетика".to_owned().to_bytes());
    bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
    bare.extend_from_slice(&1i32.to_le_bytes());
    let mut channel = t::Channel::from_bytes(&bare).unwrap();
    channel.access_hash = Some(HASH);
    channel.username = Some(NAME.into());
    change(&mut channel);
    channel.into()
}

fn resolved(peer: e::Peer, users: Vec<e::User>, chats: Vec<e::Chat>) -> Reply {
    let reply: e::contacts::ResolvedPeer = t::contacts::ResolvedPeer { peer, chats, users }.into();
    (
        f::contacts::ResolveUsername::CONSTRUCTOR_ID,
        Ok(reply.to_bytes()),
    )
}

fn as_user() -> e::Peer {
    t::PeerUser { user_id: PERSON }.into()
}

fn as_channel() -> e::Peer {
    t::PeerChannel { channel_id: PERSON }.into()
}

fn command(ask: Ask) -> Command {
    Command::Person {
        request: REQUEST,
        ask,
    }
}

fn find(name: &str) -> Command {
    command(Ask::Find(Username::parse(name).unwrap()))
}

fn answer(rx: &mut mpsc::Receiver<Event>) -> Answer {
    let Ok(Event::Person { request, result }) = rx.try_recv() else {
        panic!("expected one answer");
    };
    assert_eq!(request, REQUEST);
    assert!(rx.try_recv().is_err());
    result.unwrap_or_else(|error| panic!("{error:?}"))
}

fn found(rx: &mut mpsc::Receiver<Event>) -> Option<Found> {
    match answer(rx) {
        Answer::Found(found) => found,
        _ => panic!("another answer"),
    }
}

async fn known(c: &Connected<'_>) -> bool {
    let id = Id::user(PERSON).unwrap();
    c.wire.session.peer(id).await.unwrap().is_some()
}

#[tokio::test]
async fn one_exact_name_is_asked_for_and_nothing_else_is_sent() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let script: Script = Box::new(|bytes| {
        let q = f::contacts::ResolveUsername::from_boxed_bytes(&bytes).unwrap();
        assert_eq!((q.username.as_str(), q.referer), (NAME, None));
        resolved(as_user(), vec![person(|_| {})], vec![]).1
    });
    let mut c = authorized_fixture(&a, script).await;
    c.command(find("https://t.me/anna_test1/")).await.unwrap();
    let found = found(&mut rx).unwrap();
    assert_eq!(
        (found.peer, found.kind),
        (PeerId(PERSON), FoundKind::Person)
    );
    // The name as its owner spells it.
    assert_eq!(found.username, "Anna_Test1");
    assert_eq!(found.name, "Анна Тест");
    // The person is remembered for this connection, but not saved.
    assert!(c.contacts.get(PeerId(PERSON)).is_some());
    assert!(!known(&c).await);
    assert!(!c.dirty);
}

#[tokio::test]
async fn every_kind_of_owner_of_a_name_is_told_apart() {
    let own = |own: bool| {
        let e::User::User(mut me) = user(5, own) else {
            unreachable!()
        };
        me.username = Some(NAME.into());
        me.first_name = Some("Я".into());
        e::User::User(me)
    };
    let me = t::PeerUser { user_id: 5 };
    let cases = [
        (
            resolved(as_user(), vec![person(|u| u.contact = true)], vec![]),
            FoundKind::Person,
        ),
        (
            resolved(as_user(), vec![person(bot)], vec![]),
            FoundKind::Bot,
        ),
        (resolved(me.into(), vec![own(true)], vec![]), FoundKind::Own),
        (
            resolved(as_channel(), vec![], vec![channel(|c| c.broadcast = true)]),
            FoundKind::Channel,
        ),
        (
            resolved(as_channel(), vec![], vec![channel(|c| c.megagroup = true)]),
            FoundKind::Group,
        ),
    ];
    for (reply, kind) in cases {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![reply])).await;
        c.command(find(NAME)).await.unwrap();
        let found = found(&mut rx).unwrap();
        assert_eq!(found.kind, kind);
        let name = match kind {
            FoundKind::Person | FoundKind::Bot => "Анна Тест",
            FoundKind::Own => "Я",
            FoundKind::Channel | FoundKind::Group => "Синтетика",
        };
        assert_eq!(found.name, name);
        assert!(found.username.eq_ignore_ascii_case(NAME));
        // Only people and bots may be opened or added later.
        let kept = c.contacts.get(PeerId(PERSON)).is_some();
        assert_eq!(kept, matches!(kind, FoundKind::Person | FoundKind::Bot));
    }
}

#[tokio::test]
async fn additional_names_count_and_a_missing_title_falls_back_to_the_name() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let other = |username: &str| {
        t::Username {
            editable: false,
            active: true,
            deletable: false,
            expired: false,
            username: username.into(),
        }
        .into()
    };
    let reply = resolved(
        as_user(),
        vec![person(|u| {
            u.username = None;
            u.usernames = Some(vec![other("another_one"), other(NAME)]);
            u.first_name = Some("\u{202e} ".into());
            u.last_name = None;
        })],
        vec![],
    );
    let mut c = authorized_fixture(&a, scripted(vec![reply])).await;
    c.command(find(NAME)).await.unwrap();
    let found = found(&mut rx).unwrap();
    assert_eq!((found.username.as_str(), found.name.as_str()), (NAME, NAME));
}

#[tokio::test]
async fn nobody_is_an_answer_and_a_refusal_is_not() {
    let method = f::contacts::ResolveUsername::CONSTRUCTOR_ID;
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            (method, Err(RpcFailure::Other(Failure::UnknownPeer))),
            (method, Err(RpcFailure::Other(Failure::Denied))),
            (method, Err(RpcFailure::Other(Failure::FloodWait(60)))),
        ]),
    )
    .await;
    c.command(find(NAME)).await.unwrap();
    assert!(found(&mut rx).is_none());
    assert_eq!(c.command(find(NAME)).await, Err(Failure::Denied));
    // The second refusal is local. The script allows no further request.
    for _ in 0..2 {
        assert!(matches!(
            c.command(find(NAME)).await,
            Err(Failure::FloodWait(1..=60))
        ));
    }
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn foreign_and_malformed_answers_name_nobody() {
    let anna = || person(|_| {});
    let cases: [(&str, Reply); 16] = [
        ("no person", resolved(as_user(), vec![], vec![])),
        (
            "only another person",
            resolved(as_user(), vec![user(6, false)], vec![]),
        ),
        (
            "a repeated person",
            resolved(as_user(), vec![anna(), anna()], vec![]),
        ),
        (
            "another name",
            resolved(
                as_user(),
                vec![person(|u| u.username = Some("anna_test2".into()))],
                vec![],
            ),
        ),
        (
            "a look-alike name",
            resolved(
                as_user(),
                vec![person(|u| u.username = Some("\u{430}nna_test1".into()))],
                vec![],
            ),
        ),
        (
            "no name",
            resolved(as_user(), vec![person(|u| u.username = None)], vec![]),
        ),
        (
            "an incomplete record",
            resolved(as_user(), vec![person(|u| u.min = true)], vec![]),
        ),
        (
            "no access",
            resolved(as_user(), vec![person(|u| u.access_hash = None)], vec![]),
        ),
        (
            "a deleted account",
            resolved(as_user(), vec![person(|u| u.deleted = true)], vec![]),
        ),
        (
            "a stranger who claims to be the owner",
            resolved(as_user(), vec![person(|u| u.is_self = true)], vec![]),
        ),
        (
            "an impossible number",
            resolved(t::PeerUser { user_id: -1 }.into(), vec![anna()], vec![]),
        ),
        (
            "a basic group",
            resolved(t::PeerChat { chat_id: PERSON }.into(), vec![], vec![]),
        ),
        (
            "a channel without its record",
            resolved(as_channel(), vec![anna()], vec![]),
        ),
        (
            "a channel of an unknown kind",
            resolved(as_channel(), vec![], vec![channel(|_| {})]),
        ),
        (
            "too many people",
            resolved(
                as_user(),
                std::iter::once(anna())
                    .chain((0..1000).map(|i| user(200_000 + i, false)))
                    .collect(),
                vec![],
            ),
        ),
        (
            "an unexpected constructor",
            (
                f::contacts::ResolveUsername::CONSTRUCTOR_ID,
                Ok(e::Updates::TooLong.to_bytes()),
            ),
        ),
    ];
    for (name, reply) in cases {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![reply])).await;
        assert_eq!(
            c.command(find(NAME)).await,
            Err(Failure::Unsupported),
            "{name}"
        );
        assert!(rx.try_recv().is_err(), "{name}");
        assert!(c.contacts.get(PeerId(PERSON)).is_none(), "{name}");
    }
}

/// OB-CONTACT-03 opens the chat, although no list contains the person.
#[tokio::test]
async fn a_found_person_can_be_opened_even_after_the_list_was_loaded_again() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let empty: e::contacts::Contacts = t::contacts::Contacts {
        contacts: vec![],
        saved_count: 0,
        users: vec![],
    }
    .into();
    let calls = Cell::new(0);
    let script: Script = Box::new(move |bytes| {
        calls.set(calls.get() + 1);
        match calls.get() {
            1 => resolved(as_user(), vec![person(|_| {})], vec![]).1,
            2 => Ok(empty.to_bytes()),
            3 => {
                let q = f::messages::GetPeerDialogs::from_boxed_bytes(&bytes).unwrap();
                let [e::InputDialogPeer::Peer(peer)] = &q.peers[..] else {
                    panic!("expected one chat");
                };
                assert!(matches!(
                    &peer.peer,
                    e::InputPeer::User(u) if (u.user_id, u.access_hash) == (PERSON, HASH)
                ));
                Err(RpcFailure::Other(Failure::Denied))
            }
            _ => panic!("unexpected RPC"),
        }
    });
    let mut c = authorized_fixture(&a, script).await;
    c.command(find(NAME)).await.unwrap();
    assert!(found(&mut rx).is_some());
    c.command(Command::Contacts { request: 1 }).await.unwrap();
    let open = Command::PeerDialog {
        request: 2,
        peer: PeerId(PERSON),
    };
    assert_eq!(c.command(open).await, Err(Failure::Denied));
}

#[test]
fn only_a_complete_request_is_accepted() {
    let ticket = Arc::new(());
    let edit = |peer, change| {
        command(Ask::Change {
            peer: PeerId(peer),
            change,
            ticket: Arc::downgrade(&ticket),
        })
    };
    let add = |first: &str, last: &str| Change::Add {
        first: Zeroizing::new(first.into()),
        last: Zeroizing::new(last.into()),
        asks_phone: false,
        share_phone: false,
    };
    for good in [
        find(NAME),
        command(Ask::Card(PeerId(PERSON))),
        edit(PERSON, Change::Remove),
        edit(PERSON, add("Анна", "")),
        edit(PERSON, add("", "Тест")),
        // An emoji which is joined from several.
        edit(PERSON, add("Анна 👩\u{200d}💻", "")),
        edit(PERSON, add(&"я".repeat(64), &"я".repeat(64))),
    ] {
        assert_eq!(good.validate(), Ok(()));
    }
    for bad in [
        Command::Person {
            request: 0,
            ask: Ask::Card(PeerId(PERSON)),
        },
        command(Ask::Card(PeerId(0))),
        command(Ask::Card(PeerId(-PERSON))),
        edit(-PERSON, Change::Remove),
        edit(PERSON, add("", "")),
        edit(PERSON, add(" ", "")),
        edit(PERSON, add("\u{200b}", "\u{2060}")),
        edit(PERSON, add("Анна", "\u{3164}")),
        // Shown without having been offered.
        edit(
            PERSON,
            Change::Add {
                first: Zeroizing::new("Анна".into()),
                last: Default::default(),
                asks_phone: false,
                share_phone: true,
            },
        ),
        edit(PERSON, add("Анна ", "")),
        edit(PERSON, add("Ан\nна", "")),
        edit(PERSON, add("Анна\u{202e}", "")),
        edit(PERSON, add(&"я".repeat(65), "")),
    ] {
        assert_eq!(bad.validate(), Err(Failure::Input));
    }
}

#[tokio::test]
async fn stale_and_rejected_requests_answer_themselves() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let scope = find(NAME).failure_scope();
    c.process(Input::Stale(scope)).await.unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Person {
            request: REQUEST,
            result: Err(Failure::Stale)
        })
    ));
    assert!(rx.try_recv().is_err());
}
