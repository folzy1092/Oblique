// SPDX-License-Identifier: GPL-3.0-or-later
//! Adding and removing one contact.
use super::*;

const READ: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;
const ADD: u32 = f::contacts::AddContact::CONSTRUCTOR_ID;
const REMOVE: u32 = f::contacts::DeleteContacts::CONSTRUCTOR_ID;

/// A complete record. `asks` hides the owner's number from this person.
fn full(asks: bool, users: Vec<e::User>) -> Reply {
    let e::users::UserFull::Full(mut reply) =
        e::users::UserFull::from_bytes(&documents::full(false)).unwrap();
    let e::UserFull::Full(info) = &mut reply.full_user;
    info.id = PERSON;
    let e::PeerSettings::Settings(settings) = &mut info.settings;
    settings.need_contacts_exception = asks;
    reply.users = users;
    (READ, Ok(e::users::UserFull::Full(reply).to_bytes()))
}

fn stranger() -> Reply {
    full(true, vec![person(|_| {})])
}

fn listed() -> Reply {
    full(false, vec![person(|u| u.contact = true)])
}

fn receipt(users: Vec<e::User>) -> Result<Vec<u8>, RpcFailure> {
    Ok(e::Updates::Updates(t::Updates {
        updates: vec![],
        users,
        chats: vec![],
        date: 6,
        seq: 0,
    })
    .to_bytes())
}

fn adding(share_phone: bool) -> Change {
    Change::Add {
        first: Zeroizing::new("Аня".into()),
        last: Zeroizing::new("Новая".into()),
        asks_phone: true,
        share_phone,
    }
}

fn edit(change: Change, ticket: &Arc<()>) -> Command {
    command(Ask::Change {
        peer: PeerId(PERSON),
        change,
        ticket: Arc::downgrade(ticket),
    })
}

fn outcome(rx: &mut mpsc::Receiver<Event>) -> Outcome {
    match answer(rx) {
        Answer::Changed(outcome) => outcome,
        _ => panic!("another answer"),
    }
}

/// The person has been found by name on this connection.
async fn live(a: &Account, script: Script) -> Connected<'_> {
    let mut c = authorized_fixture(a, script).await;
    let info = PeerInfo::from(person(|_| {}));
    let reference = grammers_session::types::PeerRef {
        id: info.id(),
        auth: info.auth().unwrap(),
    };
    c.contacts.find(PeerId(PERSON), reference);
    c
}

#[tokio::test]
async fn the_window_gets_the_current_names_and_the_state_of_the_person() {
    let long = "ы".repeat(200);
    let cases = [
        (stranger(), Standing::Stranger, true),
        (listed(), Standing::Listed, false),
        (full(false, vec![person(bot)]), Standing::Bot, false),
        (
            full(false, vec![person(|u| u.deleted = true)]),
            Standing::Deleted,
            false,
        ),
        (
            full(
                false,
                vec![
                    // Somebody else may be mentioned next to the person.
                    user(6, false),
                    person(|u| u.first_name = Some(format!("\u{202e}{long}"))),
                ],
            ),
            Standing::Stranger,
            false,
        ),
    ];
    for (index, (reply, standing, asks_phone)) in cases.into_iter().enumerate() {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, scripted(vec![reply])).await;
        c.command(command(Ask::Card(PeerId(PERSON)))).await.unwrap();
        let Answer::Card(card) = answer(&mut rx) else {
            panic!("another answer")
        };
        let first = match index {
            4 => "ы".repeat(64),
            _ => "Анна".into(),
        };
        let expected = Card {
            peer: PeerId(PERSON),
            standing,
            first,
            last: "Тест".into(),
            asks_phone,
        };
        assert!(card == expected, "case {index}");
        assert!(!c.dirty);
    }
}

#[tokio::test]
async fn adding_sends_exactly_what_was_confirmed_once() {
    for share in [false, true] {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let calls = Cell::new(0);
        let script: Script = Box::new(move |bytes| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                let q = f::users::GetFullUser::from_boxed_bytes(&bytes).unwrap();
                assert!(matches!(
                    q.id,
                    e::InputUser::User(u) if (u.user_id, u.access_hash) == (PERSON, HASH)
                ));
                return stranger().1;
            }
            assert_eq!(calls.get(), 2);
            let q = f::contacts::AddContact::from_boxed_bytes(&bytes).unwrap();
            assert!(matches!(
                q.id,
                e::InputUser::User(u) if (u.user_id, u.access_hash) == (PERSON, HASH)
            ));
            assert_eq!((&*q.first_name, &*q.last_name), ("Аня", "Новая"));
            assert_eq!(q.add_phone_privacy_exception, share);
            assert!(q.phone.is_empty() && q.note.is_none());
            receipt(vec![
                user(5, true),
                person(|u| {
                    u.contact = true;
                    u.first_name = Some("Аня".into());
                    u.last_name = Some("Новая".into());
                }),
            ])
        });
        let mut c = live(&a, script).await;
        let ticket = Arc::new(());
        c.command(edit(adding(share), &ticket)).await.unwrap();
        let Outcome::Done(contact) = outcome(&mut rx) else {
            panic!("not confirmed")
        };
        assert_eq!((contact.peer.0, &*contact.name), (PERSON, "Аня Новая"));
        // Another search does not make the new contact unreachable.
        let info = PeerInfo::from(user(6, false));
        let other = grammers_session::types::PeerRef {
            id: info.id(),
            auth: info.auth().unwrap(),
        };
        c.contacts.find(PeerId(6), other);
        assert!(c.contacts.get(PeerId(PERSON)).is_some());
        assert!(!known(&c).await);
    }
}

#[tokio::test]
async fn removing_names_exactly_one_person() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let calls = Cell::new(0);
    let script: Script = Box::new(move |bytes| {
        calls.set(calls.get() + 1);
        if calls.get() == 1 {
            return listed().1;
        }
        assert_eq!(calls.get(), 2);
        let q = f::contacts::DeleteContacts::from_boxed_bytes(&bytes).unwrap();
        assert!(matches!(
            &q.id[..],
            [e::InputUser::User(u)] if (u.user_id, u.access_hash) == (PERSON, HASH)
        ));
        receipt(vec![person(|_| {})])
    });
    let mut c = live(&a, script).await;
    let ticket = Arc::new(());
    c.command(edit(Change::Remove, &ticket)).await.unwrap();
    let Outcome::Done(contact) = outcome(&mut rx) else {
        panic!("not confirmed")
    };
    assert_eq!((contact.peer.0, &*contact.name), (PERSON, "Анна Тест"));
    // The chat stays, and so does the way to open it.
    assert!(c.contacts.get(PeerId(PERSON)).is_some());
}

#[tokio::test]
async fn a_confirmation_which_no_longer_holds_sends_nothing() {
    let cases = [
        ("already a contact", adding(false), listed()),
        ("a bot", adding(false), full(false, vec![person(bot)])),
        (
            "a deleted account",
            adding(false),
            full(false, vec![person(|u| u.deleted = true)]),
        ),
        (
            "the number is no longer hidden",
            adding(true),
            full(false, vec![person(|_| {})]),
        ),
        (
            "the number is no longer hidden, but was to stay so",
            adding(false),
            full(false, vec![person(|_| {})]),
        ),
        ("not a contact any more", Change::Remove, stranger()),
    ];
    for (name, change, reply) in cases {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, scripted(vec![reply])).await;
        let ticket = Arc::new(());
        assert_eq!(
            c.command(edit(change, &ticket)).await,
            Err(Failure::Changed),
            "{name}"
        );
        assert!(rx.try_recv().is_err(), "{name}");
    }
}

#[tokio::test]
async fn a_foreign_record_before_the_change_sends_nothing() {
    let cases = [
        ("nobody", full(true, vec![])),
        ("another person", full(true, vec![user(6, false)])),
        (
            "a repeated person",
            full(true, vec![person(|_| {}), person(|_| {})]),
        ),
        (
            "an incomplete record",
            full(true, vec![person(|u| u.min = true)]),
        ),
        (
            "the owner's flag",
            full(true, vec![person(|u| u.is_self = true)]),
        ),
        (
            "another person's settings",
            (READ, {
                let e::users::UserFull::Full(mut reply) =
                    e::users::UserFull::from_bytes(&documents::full(false)).unwrap();
                reply.users = vec![person(|_| {})];
                Ok(e::users::UserFull::Full(reply).to_bytes())
            }),
        ),
        (
            "an unexpected constructor",
            (READ, Ok(e::Updates::TooLong.to_bytes())),
        ),
    ];
    for (name, reply) in cases {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, scripted(vec![reply])).await;
        let ticket = Arc::new(());
        assert_eq!(
            c.command(edit(adding(false), &ticket)).await,
            Err(Failure::Unsupported),
            "{name}"
        );
        assert!(rx.try_recv().is_err(), "{name}");
    }
}

#[tokio::test]
async fn a_closed_window_stops_the_change_before_and_after_the_check() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = live(&a, scripted(vec![])).await;
    let ticket = Arc::new(());
    let late = edit(adding(false), &ticket);
    drop(ticket);
    assert_eq!(c.command(late).await, Err(Failure::Stale));
    drop(c);

    // The window disappears while Telegram answers the check.
    for change in [adding(false), Change::Remove] {
        let reply = match change {
            Change::Remove => listed(),
            _ => stranger(),
        };
        let ticket = Arc::new(());
        let command = edit(change, &ticket);
        let held = Cell::new(Some((ticket, reply.1)));
        let script: Script = Box::new(move |bytes| {
            assert_eq!(u32::from_le_bytes(bytes[..4].try_into().unwrap()), READ);
            held.take().expect("a change after the window was closed").1
        });
        let mut c = live(&a, script).await;
        assert_eq!(c.command(command).await, Err(Failure::Stale));
        drop(c);
    }
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn silence_before_the_change_is_unsent_and_after_it_is_unknown() {
    let quiet = [Failure::Timeout, Failure::Server];
    for error in quiet {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, scripted(vec![(READ, Err(RpcFailure::Other(error)))])).await;
        let ticket = Arc::new(());
        c.command(edit(adding(false), &ticket)).await.unwrap();
        assert!(matches!(outcome(&mut rx), Outcome::Unsent));
    }
    let foreign = |users| (ADD, receipt(users));
    let answers = [
        (ADD, Err(RpcFailure::Other(Failure::Timeout))),
        (ADD, Err(RpcFailure::Other(Failure::Server))),
        (ADD, Ok(e::contacts::Contacts::NotModified.to_bytes())),
        (ADD, Ok(e::Updates::TooLong.to_bytes())),
        foreign(vec![]),
        foreign(vec![person(|_| {})]),
        foreign(vec![user(6, false)]),
        foreign(vec![person(|u| {
            u.contact = true;
            u.min = true;
        })]),
        foreign(vec![
            person(|u| u.contact = true),
            person(|u| u.contact = true),
        ]),
        // More people than any answer about one of them needs.
        foreign(
            (0..1000)
                .map(|n| user(10_000 + n, false))
                .chain([person(|u| u.contact = true)])
                .collect(),
        ),
    ];
    for (index, reply) in answers.into_iter().enumerate() {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, scripted(vec![stranger(), reply])).await;
        let ticket = Arc::new(());
        c.command(edit(adding(false), &ticket)).await.unwrap();
        assert!(
            matches!(outcome(&mut rx), Outcome::Unknown),
            "answer {index}"
        );
    }
    // Removed according to the request, but still a contact in the answer.
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let still = (REMOVE, receipt(vec![person(|u| u.contact = true)]));
    let mut c = live(&a, scripted(vec![listed(), still])).await;
    let ticket = Arc::new(());
    c.command(edit(Change::Remove, &ticket)).await.unwrap();
    assert!(matches!(outcome(&mut rx), Outcome::Unknown));
}

/// The user may not wait for the whole time limit of the connection.
#[tokio::test]
async fn a_check_without_an_answer_ends_early_and_sends_nothing() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = live(&a, scripted(vec![])).await;
    let (started, read) = tokio::sync::oneshot::channel();
    c.wire = Wire::fixture_pending(c.wire.session.clone(), started);
    let ticket = Arc::new(());
    let sent = c.command(edit(adding(false), &ticket));
    let limit = Duration::from_secs(3);
    tokio::time::timeout(limit, sent).await.unwrap().unwrap();
    read.await.unwrap();
    assert!(matches!(outcome(&mut rx), Outcome::Unsent));
}

#[tokio::test]
async fn a_refusal_and_a_server_wait_are_final_for_this_request() {
    for (change, method) in [(adding(false), ADD), (Change::Remove, REMOVE)] {
        let before = |method| match method {
            ADD => stranger(),
            _ => listed(),
        };
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let script = scripted(vec![
            before(method),
            (method, Err(RpcFailure::Other(Failure::Denied))),
            before(method),
            (method, Err(RpcFailure::Other(Failure::FloodWait(60)))),
            // The next attempt is checked again and then refused locally.
            before(method),
        ]);
        let mut c = live(&a, script).await;
        let ticket = Arc::new(());
        let again = || match method {
            ADD => adding(false),
            _ => Change::Remove,
        };
        let sent = c.command(edit(change, &ticket)).await;
        assert_eq!(sent, Err(Failure::Denied));
        for _ in 0..2 {
            assert!(matches!(
                c.command(edit(again(), &ticket)).await,
                Err(Failure::FloodWait(1..=60))
            ));
        }
        assert!(rx.try_recv().is_err());
    }
}

/// The whole worker: neither an odd answer nor an unknown result disconnects.
#[tokio::test]
async fn odd_answers_and_lost_results_keep_the_connection() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(8);
    let mut started = false;
    let worker = a.run_with_transport(commands, move |session, _, _| {
        assert!(!std::mem::replace(&mut started, true), "a reconnect");
        let searches = Cell::new(0);
        let changes = Cell::new(0);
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
                    f::contacts::ResolveUsername::CONSTRUCTOR_ID => {
                        searches.set(searches.get() + 1);
                        match searches.get() {
                            1 => Ok(e::Updates::TooLong.to_bytes()),
                            _ => resolved(as_user(), vec![person(|_| {})], vec![]).1,
                        }
                    }
                    READ => stranger().1,
                    ADD => {
                        changes.set(changes.get() + 1);
                        assert_eq!(changes.get(), 1, "a repeated change");
                        Err(RpcFailure::Other(Failure::Timeout))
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
        let ticket = Arc::new(());
        send(1, find(NAME));
        send(1, find(NAME));
        // Confirmed before this connection existed.
        send(0, edit(adding(false), &ticket));
        send(1, edit(adding(false), &ticket));
        send(1, find(NAME));
        let mut answers = Vec::new();
        for _ in 0..5 {
            let Some(Event::Person { request, result }) = events.recv().await else {
                panic!("the connection was lost");
            };
            assert_eq!(request, REQUEST);
            answers.push(result);
        }
        assert!(matches!(
            &answers[..],
            [
                Err(Failure::Unsupported),
                Ok(Answer::Found(Some(_))),
                Err(Failure::Stale),
                Ok(Answer::Changed(Outcome::Unknown)),
                Ok(Answer::Found(Some(_))),
            ]
        ));
    };
    tokio::select! {
        result = worker => panic!("worker ended: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(5), ui) => result.unwrap(),
    }
}
