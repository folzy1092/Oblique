// SPDX-License-Identifier: GPL-3.0-or-later
//! A person can forbid that anything leaves the private chat. The messages of
//! such a chat need not carry the mark themselves.
use super::*;
use crate::sharing::Loaded;

fn toggle(id: i32, new_value: bool) -> t::MessageService {
    let change = t::MessageActionNoForwardsToggle {
        prev_value: !new_value,
        new_value,
    };
    let mut m = service(change.into());
    (m.id, m.peer_id) = (id, peer());
    m
}

/// What the window hears about the chat, and the rows in between.
fn told(events: &mut mpsc::Receiver<Event>) -> Vec<Option<bool>> {
    let mut told = vec![];
    while let Ok(event) = events.try_recv() {
        match event {
            Event::Sharing(news) => {
                assert!(news.len() == 1 && news[0].0 == PEER);
                told.push(Some(news[0].1));
            }
            Event::Message(_) | Event::History { .. } => told.push(None),
            _ => (),
        }
    }
    told
}

fn history(before: Option<i32>) -> Command {
    Command::History {
        request: 1,
        peer: PEER,
        before: before.map(MessageId),
    }
}

#[tokio::test]
async fn a_live_line_closes_the_chat_before_the_next_row_and_opens_it_again() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let packet = vec![new(toggle(43, true), 11), new(text(44), 12)];
    c.process(incoming(packet, vec![])).await.unwrap();
    assert_eq!(told(&mut events), [Some(true), None, None]);
    // The same state again is no news, also after a new connection.
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.process(incoming(vec![new(toggle(45, true), 11)], vec![]))
        .await
        .unwrap();
    assert_eq!(told(&mut events), [None]);
    c.process(incoming(vec![new(toggle(46, false), 12)], vec![]))
        .await
        .unwrap();
    assert_eq!(told(&mut events), [Some(false), None]);
    // Another chat of the same number is not about this person.
    let mut group = toggle(47, true);
    group.peer_id = t::PeerChat { chat_id: 6 }.into();
    c.process(incoming(vec![new(group, 13)], vec![]))
        .await
        .unwrap();
    assert_eq!(told(&mut events), [None]);
}

#[tokio::test]
async fn the_full_record_of_a_person_closes_the_chat_before_its_history() {
    let user = f::users::GetFullUser::CONSTRUCTOR_ID;
    let rows = f::messages::GetHistory::CONSTRUCTOR_ID;
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            (user, Ok(documents::full(true))),
            // An older line of the history cannot say otherwise.
            (rows, Ok(page(vec![toggle(42, false).into()], vec![]))),
            (user, Ok(documents::full(false))),
            (rows, Ok(page(vec![toggle(42, true).into()], vec![]))),
        ]),
    )
    .await;
    let ticket = Arc::new(());
    for closed in [true, false] {
        c.command(Command::Profile {
            request: 7,
            peer: PEER,
            ticket: Arc::downgrade(&ticket),
        })
        .await
        .unwrap();
        c.command(history(None)).await.unwrap();
        assert_eq!(told(&mut events), [Some(closed), None]);
    }
}

#[tokio::test]
async fn the_newest_line_of_the_loaded_history_decides_until_lines_are_missed() {
    let rows = f::messages::GetHistory::CONSTRUCTOR_ID;
    let lines = |list: &[(i32, bool)]| {
        let lines = list.iter().map(|(id, closed)| toggle(*id, *closed).into());
        Ok(page(lines.collect(), vec![]))
    };
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            (rows, lines(&[(30, true), (20, false)])),
            (rows, lines(&[(19, false)])),
            (rows, lines(&[(40, false)])),
        ]),
    )
    .await;
    c.command(history(None)).await.unwrap();
    assert_eq!(told(&mut events), [Some(true), None]);
    c.command(history(Some(20))).await.unwrap();
    assert_eq!(told(&mut events), [None]);
    // The gap could hide the line which opened the chat.
    c.wire.sharing.full(&closed());
    c.sharing().await.unwrap();
    c.reset_history(None).await.unwrap();
    c.command(history(None)).await.unwrap();
    assert_eq!(told(&mut events), [Some(false), None]);
}

#[tokio::test]
async fn either_person_closes_the_chat_and_each_answer_can_say_it() {
    let user = f::users::GetFullUser::CONSTRUCTOR_ID;
    for own in [false, true] {
        let mut info = closed();
        (info.noforwards_my_enabled, info.noforwards_peer_enabled) = (own, !own);
        let reply = t::users::UserFull {
            full_user: info.into(),
            chats: vec![],
            users: vec![person(6, "Анна")],
        };
        let reply = e::users::UserFull::Full(reply).to_bytes();
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![(user, Ok(reply))])).await;
        let card = Command::Person {
            request: 1,
            ask: crate::people_search::Ask::Card(PEER),
        };
        c.command(card).await.unwrap();
        assert_eq!(told(&mut events), [Some(true)]);
    }
    // The last message of a chat in the list.
    let mut list = paging::slice(1..=1);
    let e::Dialog::Dialog(dialog) = &list.dialogs[0] else {
        unreachable!()
    };
    let mut line = toggle(dialog.top_message, true);
    line.peer_id = dialog.peer.clone();
    let chat = chats::peer_id(&dialog.peer).unwrap();
    list.messages = vec![line.into()];
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = vec![(
        f::messages::GetDialogs::CONSTRUCTOR_ID,
        Ok(e::messages::Dialogs::Slice(list).to_bytes()),
    )];
    let mut c = authorized_fixture(&a, scripted(script)).await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Sharing(news)) if news == [(chat, true)]));
    assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
}

fn closed() -> t::UserFull {
    let e::users::UserFull::Full(full) =
        e::users::UserFull::from_bytes(&documents::full(true)).unwrap();
    let e::UserFull::Full(user) = full.full_user;
    user
}

#[tokio::test]
async fn the_next_person_who_signs_in_starts_without_these_facts() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.process(incoming(vec![new(toggle(43, true), 11)], vec![]))
        .await
        .unwrap();
    assert_eq!(told(&mut events), [Some(true), None]);
    c.transition(Auth::Login).await.unwrap();
    c.auth = Auth::Authorized;
    c.process(incoming(vec![new(toggle(44, true), 12)], vec![]))
        .await
        .unwrap();
    assert_eq!(told(&mut events), [Some(true), None]);
}

#[test]
fn a_chat_beyond_the_limit_is_still_closed() {
    let known = Loaded::default();
    let line = |person: i64, closed: bool| {
        let mut m = toggle(1, closed);
        m.peer_id = t::PeerUser { user_id: person }.into();
        new(m, 1)
    };
    let many: Vec<_> = (1..=40_001).map(|id| line(id, true)).collect();
    let Some(Event::Sharing(news)) = known.changes(many.iter(), false) else {
        panic!("nothing was told")
    };
    assert_eq!(news.len(), 40_001);
    assert!(news.iter().all(|(_, closed)| *closed));
    // It is not remembered, so nothing opens it by mistake.
    assert!(known.changes([line(40_001, false)].iter(), false).is_none());
    assert!(known.changes([line(40_000, false)].iter(), false).is_some());
}

#[test]
fn the_lines_say_which_of_the_two_happened() {
    let mut names = Names::default();
    names.learn(&[person(6, "Анна")], &[]);
    let line = |prev_value, new_value, names: &Names| {
        let change = t::MessageActionNoForwardsToggle {
            prev_value,
            new_value,
        };
        let mut m = service(change.into());
        (m.from_id, m.peer_id) = (None, peer());
        said(&m, names)
    };
    let nobody = Names::default();
    assert_eq!(
        line(false, true, &names),
        "Анна запрещает копировать и пересылать"
    );
    assert_eq!(
        line(false, true, &nobody),
        "Копировать и пересылать запрещено"
    );
    assert_eq!(
        line(true, false, &names),
        "Анна разрешает копировать и пересылать"
    );
    assert_eq!(
        line(true, false, &nobody),
        "Копировать и пересылать разрешено"
    );
    assert_eq!(
        line(true, true, &names),
        "Копировать и пересылать по-прежнему запрещено"
    );
}

/// An answer on the screen names a service line from another time. What it says
/// about copying was true then, and nobody knows whether it still is.
#[tokio::test]
async fn an_old_line_says_nothing_about_copying() {
    let rows = f::messages::GetHistory::CONSTRUCTOR_ID;
    let get = f::messages::GetMessages::CONSTRUCTOR_ID;
    for closed in [false, true] {
        let mut answer = text(250);
        let mut header = t::MessageReplyHeader::from_bytes(&[0; 4]).unwrap();
        header.reply_to_msg_id = Some(20);
        answer.reply_to = Some(header.into());
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let script = scripted(vec![
            (rows, Ok(page(vec![answer.into()], vec![]))),
            (get, Ok(page(vec![toggle(20, !closed).into()], vec![]))),
            (
                rows,
                Ok(page(
                    vec![toggle(21, !closed).into(), text(20).into()],
                    vec![],
                )),
            ),
        ]);
        let mut c = authorized_fixture(&a, script).await;
        if closed {
            c.process(incoming(vec![new(toggle(100, true), 11)], vec![]))
                .await
                .unwrap();
            assert_eq!(told(&mut events), [Some(true), None]);
            c.reset_history(None).await.unwrap();
        }
        c.command(history(None)).await.unwrap();
        assert_eq!(told(&mut events), [None]);
        c.command(Command::Answered {
            request: 9,
            peer: PEER,
            ids: vec![MessageId(20)],
        })
        .await
        .unwrap();
        assert_eq!(told(&mut events), []);
        // Nor does a line near a message which is shown with its neighbours.
        c.command(Command::SearchContext {
            request: 10,
            peer: PEER,
            around: MessageId(20),
        })
        .await
        .unwrap();
        assert_eq!(told(&mut events), []);
    }
}

/// The window still knows from an earlier worker that the chat was closed.
#[tokio::test]
async fn a_chat_which_has_been_opened_meanwhile_is_told_by_the_next_worker() {
    let user = f::users::GetFullUser::CONSTRUCTOR_ID;
    for full in [true, false] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        a.sharing.earlier.lock().unwrap().insert(PEER);
        let replies = [(user, Ok(documents::full(false)))];
        let replies = scripted(replies.into_iter().filter(|_| full).collect());
        let mut c = authorized_fixture(&a, replies).await;
        if full {
            let ticket = Arc::new(());
            let command = Command::Profile {
                request: 7,
                peer: PEER,
                ticket: Arc::downgrade(&ticket),
            };
            c.command(command).await.unwrap();
        } else {
            let line = new(toggle(46, false), 11);
            c.process(incoming(vec![line], vec![])).await.unwrap();
        }
        assert_eq!(told(&mut events).first(), Some(&Some(false)));
        // Only once.
        let line = new(toggle(47, false), 12);
        c.process(incoming(vec![line], vec![])).await.unwrap();
        assert!(!told(&mut events).contains(&Some(false)));
    }
    // Another person can sign in.
    let known = Loaded::default();
    known.earlier.lock().unwrap().insert(PEER);
    known.clear();
    let line = new(toggle(46, false), 11);
    assert!(known.changes([line].iter(), false).is_none());
}

/// The messages of the chat say nothing, so the record is read when the chat is
/// opened, after everything which the person waits for.
#[tokio::test(start_paused = true)]
async fn an_opened_chat_is_looked_up_once() {
    let user = f::users::GetFullUser::CONSTRUCTOR_ID;
    let soon = Duration::from_secs(1);
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let failure = Err(RpcFailure::Other(Failure::Timeout));
    let replies = vec![(user, failure), (user, Ok(documents::full(true)))];
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.wire = Wire::fixture_active(c.wire.session.clone(), scripted(replies));
    let (commands, mut waiting) = mpsc::channel(4);
    let client = super::super::cancel::handle(&a, mpsc::channel(1).1).0;
    let show = |chat: Option<i64>| client.show(client.scope(), [chat.map(PeerId), None]);

    show(Some(PEER.0));
    let mut looked = vec![];
    // The first answer is lost. The person comes back to the chat, twice.
    for _ in 0..3 {
        let input = c.next(&mut waiting, 0).await.unwrap();
        assert!(matches!(input, Input::Shown));
        c.process(input).await.unwrap();
        commands
            .try_send(super::super::disconnected(history(None)))
            .unwrap();
        let input = c.next(&mut waiting, 0).await.unwrap();
        assert!(matches!(input, Input::Stale(_) | Input::Command(_)));
        while let Ok(input) = tokio::time::timeout(soon, c.next(&mut waiting, 0)).await {
            let input = input.unwrap();
            let Input::Record(peer) = input else { break };
            assert_eq!(peer, PEER);
            c.process(input).await.unwrap();
            looked.push(told(&mut events));
        }
        show(None);
        let input = c.next(&mut waiting, 0).await.unwrap();
        c.process(input).await.unwrap();
        show(Some(PEER.0));
    }
    assert_eq!(looked, [vec![], vec![Some(true)]]);

    // A group has marks of its own, and nobody closes the saved messages.
    let owner = c.wire.session.owner().unwrap().unwrap();
    for chat in [-73, owner] {
        show(Some(chat));
        let input = c.next(&mut waiting, 0).await.unwrap();
        c.process(input).await.unwrap();
        assert!(c.unread_record().is_none());
    }
}

#[test]
fn global_search_rights_require_current_typed_authority() {
    let known = Loaded::default();
    let facts = crate::sharing::Facts::default();
    let mut open = closed();
    open.noforwards_my_enabled = false;
    open.noforwards_peer_enabled = false;
    facts.full(&open);
    known.answer(&facts);
    assert!(known.search_allowed(PEER));
    known.missed();
    facts.rows(&[toggle(2, false).into()]);
    known.answer(&facts);
    assert!(!known.search_allowed(PEER));
    let recovered = new(toggle(3, false), 12);
    known.changes([&recovered].into_iter(), false);
    assert!(!known.search_allowed(PEER));
    let live = new(toggle(4, false), 13);
    known.changes([&live].into_iter(), true);
    assert!(known.search_allowed(PEER));
    let revoke = new(toggle(5, true), 14);
    known.changes([&revoke].into_iter(), true);
    assert!(!known.search_allowed(PEER));
}
