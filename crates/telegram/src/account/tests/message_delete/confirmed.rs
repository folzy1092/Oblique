// SPDX-License-Identifier: GPL-3.0-or-later
//! The confirmed deletion. Every test ends with a second attempt, which must
//! never reach the server.
use super::reaction_counts::{current, history, incoming, live, load, message, summary};
use super::*;
use crate::Deletion;

const DIFFERENCE: u32 = f::updates::GetDifference::CONSTRUCTOR_ID;
/// The own account, whose chat with itself is Saved Messages.
const ME: PeerId = PeerId(5);

fn write(peer: PeerId) -> u32 {
    if peer == CHANNEL {
        f::channels::DeleteMessages::CONSTRUCTOR_ID
    } else {
        f::messages::DeleteMessages::CONSTRUCTOR_ID
    }
}

pub(super) fn affected(peer: PeerId, pts: i32, pts_count: i32) -> Answer {
    let ack = t::messages::AffectedMessages { pts, pts_count };
    let ack = e::messages::AffectedMessages::Messages(ack);
    (write(peer), Ok(ack.to_bytes()))
}

pub(super) fn delete(peer: PeerId, others: bool, ticket: &Weak<()>) -> Command {
    Command::DeleteMessages {
        request: REQUEST,
        peer,
        others,
        ticket: ticket.clone(),
    }
}

/// All numbers which the window has been told as deleted.
pub(super) fn gone(told: &[Event], peer: PeerId) -> Vec<i32> {
    let gone = told.iter().filter_map(deleted);
    gone.flat_map(|(of, ids)| {
        assert_eq!(of, peer);
        ids
    })
    .collect()
}

fn resets(told: &[Event], peer: PeerId) -> usize {
    let reset =
        |event: &&Event| matches!(event, Event::HistoryReset { peer: Some(of) } if *of == peer);
    told.iter().filter(reset).count()
}

struct Done {
    result: Result<Deletion, Failure>,
    told: Vec<Event>,
    /// Without those of the question.
    requests: Vec<Vec<u8>>,
}

/// Asks about own messages with these numbers and confirms the offer.
async fn confirm(peer: PeerId, ids: &[i32], others: bool, answers: Vec<Answer>) -> Done {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let question = [config(), found(peer, all(peer, ids.iter().copied()))];
    let script = question.into_iter().chain(answers).collect();
    let (script, bodies, ticket) = recorded(script, usize::MAX);
    let mut c = connected(&a, script).await;
    c.command(check(peer, ids, &ticket)).await.unwrap();
    drain(&mut events);
    let result = c.command(delete(peer, others, &ticket)).await;
    let mut told = drain(&mut events);
    let result = result.map(|()| finished(&mut told, peer));
    let again = c.command(delete(peer, others, &ticket)).await;
    assert_eq!(again, Err(Failure::Changed));
    let requests = bodies.lock().unwrap().split_off(2);
    Done {
        result,
        told,
        requests,
    }
}

/// Telegram has counted all of them, or nobody has asked for the other side.
pub(super) fn deletion(gone: u16, left: u16) -> Deletion {
    Deletion {
        gone,
        left,
        others_unknown: false,
    }
}

pub(super) fn finished(told: &mut Vec<Event>, peer: PeerId) -> Deletion {
    let Some(Event::MessagesDeleted {
        request: REQUEST,
        peer: of,
        result: Ok(deletion),
    }) = told.pop()
    else {
        panic!("expected the end of the deletion")
    };
    assert_eq!(of, peer);
    deletion
}

#[tokio::test]
async fn one_write_names_the_messages_of_the_offer_and_the_choice() {
    for (peer, others) in [
        (PERSON, true),
        (PERSON, false),
        (GROUP, true),
        (GROUP, false),
        (ME, false),
        (CHANNEL, false),
    ] {
        let done = confirm(peer, &[43, 44], others, vec![affected(peer, 12, 2)]).await;
        assert_eq!(done.result, Ok(deletion(2, 0)));
        assert_eq!(gone(&done.told, peer), [43, 44]);
        assert_eq!(done.told.len(), 1);
        let [body] = &done.requests[..] else {
            panic!("expected one write")
        };
        let ids = if peer == CHANNEL {
            let sent = f::channels::DeleteMessages::from_boxed_bytes(body).unwrap();
            let e::InputChannel::Channel(target) = sent.channel else {
                panic!("not a channel")
            };
            assert_eq!((target.channel_id, target.access_hash), (99, 9));
            sent.id
        } else {
            let sent = f::messages::DeleteMessages::from_boxed_bytes(body).unwrap();
            assert_eq!(sent.revoke, others);
            sent.id
        };
        assert_eq!(ids, [43, 44]);
    }
}

/// What was gone at the time of the question is not named again.
#[tokio::test]
async fn only_offered_messages_are_deleted() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut messages = all(PERSON, [43, 45]);
    messages.push(empty(44));
    let script = vec![config(), found(PERSON, messages), affected(PERSON, 12, 2)];
    let (script, bodies, ticket) = recorded(script, usize::MAX);
    let mut c = connected(&a, script).await;
    c.command(check(PERSON, &[43, 44, 45], &ticket))
        .await
        .unwrap();
    c.command(delete(PERSON, true, &ticket)).await.unwrap();
    let mut told = drain(&mut events);
    assert_eq!(finished(&mut told, PERSON), deletion(2, 0));
    let sent = &bodies.lock().unwrap()[2];
    let sent = f::messages::DeleteMessages::from_boxed_bytes(sent).unwrap();
    assert_eq!(sent.id, [43, 45]);
}

#[tokio::test]
async fn a_choice_which_was_not_offered_is_never_sent() {
    let robot = || {
        let e::User::User(mut user) = user(6, false) else {
            panic!()
        };
        user.bot = true;
        user.bot_info_version = Some(1);
        vec![user.into()]
    };
    let people = || vec![user(6, false)];
    let chats = || vec![group(|_| {}), channel(|_| {})];
    let foreign = || {
        let mut message = own(GROUP, 43);
        message.out = false;
        vec![message.into()]
    };
    let paid = || {
        let mut message = own(PERSON, 43);
        message.paid_suggested_post_stars = true;
        vec![message.into()]
    };
    let mine = |peer| all(peer, [43]);
    // None of these has a copy at another side which could go.
    for (peer, messages, users) in [
        (PERSON, mine(PERSON), robot()),
        (GROUP, foreign(), people()),
        (ME, mine(ME), people()),
        (CHANNEL, mine(CHANNEL), people()),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let question = || described(peer, messages.clone(), users.clone(), chats());
        let script = vec![config(), question(), question(), affected(peer, 12, 1)];
        let (script, bodies, ticket) = recorded(script, usize::MAX);
        let mut c = connected(&a, script).await;
        c.command(check(peer, &[43], &ticket)).await.unwrap();
        let result = c.command(delete(peer, true, &ticket)).await;
        assert_eq!(result, Err(Failure::Input));
        assert_eq!(bodies.lock().unwrap().len(), 2);
        // The own copy can go, and a bot is not told about it.
        c.command(check(peer, &[43], &ticket)).await.unwrap();
        c.command(delete(peer, false, &ticket)).await.unwrap();
        let done = finished(&mut drain(&mut events), peer);
        assert_eq!(done, deletion(1, 0));
        if peer != CHANNEL {
            let sent = &bodies.lock().unwrap()[3];
            let sent = f::messages::DeleteMessages::from_boxed_bytes(sent).unwrap();
            assert!(!sent.revoke);
        }
    }
    // Nothing at all is offered here, so there is nothing to confirm.
    let refused = {
        let mut message = own(CHANNEL, 43);
        message.out = false;
        vec![message.into()]
    };
    for (peer, messages, reach) in [
        (PERSON, paid(), Reach::Unpaid),
        (CHANNEL, refused, Reach::Refused),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let script = vec![config(), found(peer, messages)];
        let (script, _, ticket) = recorded(script, usize::MAX);
        let mut c = connected(&a, script).await;
        c.command(check(peer, &[43], &ticket)).await.unwrap();
        assert_eq!(offered(&mut drain(&mut events), peer).reach, reach);
        let result = c.command(delete(peer, false, &ticket)).await;
        assert_eq!(result, Err(Failure::Changed));
    }
}

/// One request has one choice for all its messages. What the server would do
/// with a message which has to stay at the other side is not known.
#[tokio::test]
async fn a_mixed_question_never_reaches_the_other_side() {
    let foreign = |peer| {
        let mut message = own(peer, 44);
        message.out = false;
        message
    };
    let dice = || {
        let mut message = own(PERSON, 44);
        let dice = t::MessageMediaDice {
            value: 1,
            emoticon: String::new(),
            game_outcome: None,
        };
        message.media = Some(dice.into());
        message
    };
    // MawGram lets the creator take foreign messages away from everybody, also
    // in a group which the account has left.
    let former = |change: fn(&mut t::Chat)| {
        group(|c| {
            c.creator = true;
            change(c);
        })
    };
    for (peer, second, chat) in [
        (GROUP, foreign(GROUP), group(|_| {})),
        (GROUP, foreign(GROUP), former(|c| c.left = true)),
        (GROUP, foreign(GROUP), former(|c| c.deactivated = true)),
        (
            GROUP,
            foreign(GROUP),
            former(|c| c.migrated_to = Some(e::InputChannel::Empty)),
        ),
        (PERSON, dice(), group(|_| {})),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let question = || {
            let messages = vec![own(peer, 43).into(), second.clone().into()];
            described(peer, messages, vec![user(6, false)], vec![chat.clone()])
        };
        let script = vec![config(), question(), question(), affected(peer, 12, 2)];
        let (script, bodies, ticket) = recorded(script, usize::MAX);
        let mut c = connected(&a, script).await;
        c.command(check(peer, &[43, 44], &ticket)).await.unwrap();
        let offer = offered(&mut drain(&mut events), peer);
        assert_eq!((offer.total, offer.reach), (2, choice(0)));
        let result = c.command(delete(peer, true, &ticket)).await;
        assert_eq!(result, Err(Failure::Input));
        assert_eq!(bodies.lock().unwrap().len(), 2);
        // All of them can still leave the own history.
        c.command(check(peer, &[43, 44], &ticket)).await.unwrap();
        c.command(delete(peer, false, &ticket)).await.unwrap();
        let sent = &bodies.lock().unwrap()[3];
        let sent = f::messages::DeleteMessages::from_boxed_bytes(sent).unwrap();
        assert_eq!((sent.revoke, sent.id), (false, vec![43, 44]));
    }
}

#[tokio::test]
async fn without_the_last_offer_nothing_is_sent() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let question = |id| found(PERSON, all(PERSON, [id]));
    let script = vec![
        config(),
        question(43),
        question(43),
        question(43),
        question(44),
        question(43),
        fails(COMMON, Failure::Server),
    ];
    let (script, _, ticket) = recorded(script, usize::MAX);
    let mut c = connected(&a, script).await;
    let numbered = |mut command: Command, number| {
        if let Command::CheckDeletion { request, .. } | Command::DeleteMessages { request, .. } =
            &mut command
        {
            *request = number;
        }
        command
    };
    let ask = |id| check(PERSON, &[id], &ticket);
    let confirm = || delete(PERSON, true, &ticket);
    let changed = Err(Failure::Changed);
    assert_eq!(c.command(confirm()).await, changed);
    // The answer to another question, and the same number in another chat.
    c.command(ask(43)).await.unwrap();
    assert_eq!(c.command(numbered(confirm(), REQUEST + 1)).await, changed);
    assert_eq!(c.command(confirm()).await, changed);
    c.command(ask(43)).await.unwrap();
    assert_eq!(c.command(delete(GROUP, true, &ticket)).await, changed);
    // A new question takes the place of the old one, also when it fails.
    c.command(ask(43)).await.unwrap();
    c.command(numbered(ask(44), REQUEST + 1)).await.unwrap();
    assert_eq!(c.command(confirm()).await, changed);
    c.command(ask(43)).await.unwrap();
    assert_eq!(c.command(ask(43)).await, Err(Failure::Server));
    assert_eq!(c.command(confirm()).await, changed);
    let told = drain(&mut events);
    assert!(gone(&told, PERSON).is_empty());
    for (number, peer) in [(0, PERSON), (REQUEST, PeerId(0))] {
        let command = numbered(delete(peer, false, &ticket), number);
        assert_eq!(c.command(command).await, Err(Failure::Input));
    }
}

#[tokio::test]
async fn an_offer_ends_with_the_sign_in_it_was_made_for() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let script = vec![config(), found(PERSON, all(PERSON, [43]))];
    let (script, _, ticket) = recorded(script, usize::MAX);
    let mut c = connected(&a, script).await;
    c.command(check(PERSON, &[43], &ticket)).await.unwrap();
    c.transition(Auth::Login).await.unwrap();
    c.transition(Auth::Authorized).await.unwrap();
    c.mutes.observe_server(SERVER, Instant::now());
    let result = c.command(delete(PERSON, true, &ticket)).await;
    assert_eq!(result, Err(Failure::Changed));
}

#[tokio::test]
async fn a_withdrawn_confirmation_stops_the_write() {
    for peer in [PERSON, GROUP, CHANNEL] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let script = vec![config(), found(peer, all(peer, [43]))];
        // The person closes the question after its second request.
        let (script, bodies, ticket) = recorded(script, 2);
        let mut c = connected(&a, script).await;
        c.command(check(peer, &[43], &ticket)).await.unwrap();
        drain(&mut events);
        for expected in [Failure::Stale, Failure::Changed] {
            let result = c.command(delete(peer, false, &ticket)).await;
            assert_eq!(result, Err(expected));
        }
        assert!(events.try_recv().is_err());
        assert_eq!(bodies.lock().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn an_answer_which_comes_too_late_does_not_delete_for_the_others() {
    // The older message is two hours old, and a day is the limit.
    let end = SERVER - 7200 + DAY;
    for (now, others, expected) in [
        (end - 60, true, Ok(())),
        (end, true, Err(Failure::Changed)),
        (end + DAY, true, Err(Failure::Changed)),
        // The own copy can still go.
        (end, false, Ok(())),
    ] {
        let (a, _events) = account(Arc::new(TestVault::default()));
        let mut older = own(PERSON, 43);
        older.date = SERVER - 7200;
        let messages = vec![own(PERSON, 44).into(), older.into()];
        let mut script = vec![config(), found(PERSON, messages)];
        if expected.is_ok() {
            script.push(affected(PERSON, 12, 2));
        }
        let (script, bodies, ticket) = recorded(script, usize::MAX);
        let mut c = connected(&a, script).await;
        c.command(check(PERSON, &[43, 44], &ticket)).await.unwrap();
        c.mutes.observe_server(now, Instant::now());
        let result = c.command(delete(PERSON, others, &ticket)).await;
        assert_eq!(result, expected);
        assert_eq!(
            bodies.lock().unwrap().len(),
            2 + usize::from(result.is_ok())
        );
    }
}

/// A connection does not forget the time today. If that ever changes, nothing
/// may go at the other side by a guess.
#[tokio::test]
async fn without_the_time_nothing_goes_at_the_other_side() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let script = vec![config(), found(PERSON, all(PERSON, [43]))];
    let (script, _, ticket) = recorded(script, usize::MAX);
    let mut c = connected(&a, script).await;
    c.command(check(PERSON, &[43], &ticket)).await.unwrap();
    c.mutes = Default::default();
    let result = c.command(delete(PERSON, true, &ticket)).await;
    assert_eq!(result, Err(Failure::Changed));
}

#[tokio::test]
async fn a_count_which_does_not_fit_is_checked_by_one_read() {
    let there = |peer, ids: &[i32]| {
        let row = |id| {
            if ids.contains(&id) {
                own(peer, id).into()
            } else {
                empty(id)
            }
        };
        found(peer, [43, 44].map(row).to_vec())
    };
    let done = |gone, left| Ok(deletion(gone, left));
    let unknown = Err(Failure::Unconfirmed);
    for (peer, others) in [
        (PERSON, false),
        (PERSON, true),
        (GROUP, false),
        (GROUP, true),
        (CHANNEL, false),
    ] {
        for (pts, count, left, expected) in [
            // Fewer than asked for, and the read tells which.
            (12, 1, &[43][..], done(1, 1)),
            (12, 0, &[43, 44], done(0, 2)),
            // Another device was faster.
            (12, 0, &[], done(2, 0)),
            // The read contradicts the count.
            (12, 1, &[43, 44], unknown),
            // Counts which cannot be. Then the rest may still be on its way.
            (12, 3, &[], done(2, 0)),
            (12, 3, &[43], unknown),
            (12, 3, &[43, 44], unknown),
            (12, -1, &[43], unknown),
            (0, 2, &[43], unknown),
            (-1, 2, &[], done(2, 0)),
        ] {
            let answers = vec![affected(peer, pts, count), there(peer, left)];
            let done = confirm(peer, &[43, 44], others, answers).await;
            // The own copy is gone, but not by this request, so the other side
            // may still have its own.
            let expected = expected.map(|deletion| Deletion {
                others_unknown: others,
                ..deletion
            });
            assert_eq!(done.result, expected, "{others} {pts} {count} {left:?}");
            let mut lost = vec![43, 44];
            lost.retain(|id| !left.contains(id));
            assert_eq!(gone(&done.told, peer), lost);
            // Nobody will name the rest later, so the chat has to load again.
            let reset = usize::from(expected.is_err());
            assert_eq!(resets(&done.told, peer), reset);
            assert_eq!(done.told.len(), usize::from(!lost.is_empty()) + reset);
            assert_eq!(done.requests.len(), 2);
        }
    }
}

/// An error of the server says nothing about what it had done before.
#[tokio::test]
async fn an_error_of_the_server_is_followed_by_one_read_and_no_write() {
    let gone_here = |others_unknown| {
        Ok(Deletion {
            others_unknown,
            ..deletion(2, 0)
        })
    };
    for (others, left, expected) in [
        (false, vec![], gone_here(false)),
        // Nobody has said that the other side has lost them too.
        (true, vec![], gone_here(true)),
        (true, vec![43], Err(Failure::Unconfirmed)),
        (true, vec![43, 44], Err(Failure::Unconfirmed)),
    ] {
        let row = |id| {
            if left.contains(&id) {
                own(PERSON, id).into()
            } else {
                empty(id)
            }
        };
        let answers = vec![
            fails(write(PERSON), Failure::Server),
            found(PERSON, [43, 44].map(row).to_vec()),
        ];
        let done = confirm(PERSON, &[43, 44], others, answers).await;
        assert_eq!(done.result, expected);
        assert_eq!(gone(&done.told, PERSON).len(), 2 - left.len());
        assert_eq!(resets(&done.told, PERSON), 0);
        assert_eq!(done.requests.len(), 2);
    }
}

/// Every other error is told as it is. Those which leave the outcome unknown
/// end the connection, and the next one brings the truth.
#[tokio::test]
async fn a_refusal_changes_nothing_and_asks_nothing() {
    for error in [
        Failure::Denied,
        Failure::FloodWait(60),
        Failure::Timeout,
        Failure::Offline,
        Failure::Protocol,
    ] {
        for peer in [PERSON, CHANNEL] {
            let answers = vec![fails(write(peer), error)];
            let done = confirm(peer, &[43], false, answers).await;
            assert_eq!(done.result, Err(error));
            assert!(done.told.is_empty());
            assert_eq!(done.requests.len(), 1);
        }
    }
}

/// The copy of the answer on the socket has moved the position and names no
/// messages, so only a new history can show what is left.
#[tokio::test]
async fn an_unreadable_result_makes_the_window_load_the_chat_again() {
    let stranger = || {
        let mut message = own(PERSON, 43);
        message.peer_id = peer_of(PeerId(7));
        found(PERSON, vec![message.into(), empty(44)])
    };
    let errors = [
        Failure::Server,
        Failure::Timeout,
        Failure::Denied,
        Failure::Offline,
        Failure::FloodWait(60),
    ];
    let reads = || errors.into_iter().map(|error| fails(COMMON, error));
    for (count, reset) in [(Some(1), 1), (Some(3), 1), (None, 0)] {
        for read in reads().chain([stranger()]) {
            let answer = match count {
                Some(count) => affected(PERSON, 12, count),
                None => fails(write(PERSON), Failure::Server),
            };
            let done = confirm(PERSON, &[43, 44], true, vec![answer, read]).await;
            assert_eq!(done.result, Err(Failure::Unconfirmed));
            assert_eq!(resets(&done.told, PERSON), reset);
            assert_eq!(done.told.len(), reset);
            assert_eq!(done.requests.len(), 2);
        }
    }
}

#[tokio::test]
async fn a_wait_is_kept_for_the_method_which_has_to_wait() {
    for read in [false, true] {
        let (a, _events) = account(Arc::new(TestVault::default()));
        let mut script = vec![config(), found(PERSON, all(PERSON, [43]))];
        if read {
            script.push(affected(PERSON, 12, 0));
            script.push(fails(COMMON, Failure::FloodWait(60)));
        } else {
            script.push(fails(write(PERSON), Failure::FloodWait(60)));
        }
        script.push(found(CHANNEL, all(CHANNEL, [43])));
        let (script, _, ticket) = recorded(script, usize::MAX);
        let mut c = connected(&a, script).await;
        c.command(check(PERSON, &[43], &ticket)).await.unwrap();
        assert!(c.command(delete(PERSON, false, &ticket)).await.is_err());
        let again = c.command(check(PERSON, &[43], &ticket)).await;
        assert!(matches!(again, Err(Failure::FloodWait(1..=60))));
        c.command(check(CHANNEL, &[43], &ticket)).await.unwrap();
        // It outlives the connection.
        let outbox = Outbox::open(a.vault.clone(), a.id).unwrap();
        let method = if read { COMMON } else { write(PERSON) };
        assert!(outbox.limits().ready_at(method).is_some());
    }
}

#[tokio::test]
async fn the_list_learns_about_its_last_message_and_an_unread_mention() {
    let other = PeerId(8);
    let row = |peer, last, has_unread_mention| DialogMetadata {
        peer,
        kind: Kind::Unknown,
        has_unread_mention,
        activity: Some((last, 123)),
    };
    for peer in [PERSON, GROUP, CHANNEL] {
        for (last, mention, expected) in [
            // Neither the last message nor a mention.
            (45, Some(false), None),
            (45, None, None),
            (44, Some(false), Some((None, Some(false)))),
            // Any of these messages may have been the one with the mention.
            (45, Some(true), Some((Some((45, 123)), None))),
            (43, Some(true), Some((None, None))),
        ] {
            let (a, mut events) = account(Arc::new(TestVault::default()));
            let script = vec![
                config(),
                found(peer, all(peer, [43, 44])),
                affected(peer, 12, 2),
            ];
            let (script, _, ticket) = recorded(script, usize::MAX);
            let mut c = connected(&a, script).await;
            c.folders_requested = true;
            let known = [row(peer, last, mention), row(other, 44, Some(true))];
            c.folder_metadata.page(known.to_vec());
            c.command(check(peer, &[43, 44], &ticket)).await.unwrap();
            drain(&mut events);
            c.command(delete(peer, false, &ticket)).await.unwrap();
            let told = drain(&mut events);
            let facts = told.iter().find_map(|event| match event {
                Event::FolderMetadata(rows) => Some(rows),
                _ => None,
            });
            let facts = facts.map(|rows| {
                assert!(rows.len() == 1 && rows[0].peer == peer);
                (rows[0].activity, rows[0].has_unread_mention)
            });
            assert_eq!(facts, expected);
            assert!(c.folder_metadata.snapshot().contains(&known[1]));
        }
    }
}

/// A text which is gone cannot be edited, and its reactions are not shown.
#[tokio::test]
async fn nothing_known_about_a_deleted_message_survives() {
    let text = |id| {
        let mut message = message(id, summary(vec![]));
        message.out = true;
        message
    };
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = vec![
        history(vec![text(44), text(43)]),
        config(),
        found(PERSON, all(PERSON, [43])),
        affected(PERSON, 11, 1),
        // Only the message which is left can be looked at for an edit.
        fails(COMMON, Failure::Server),
    ];
    let (script, _, ticket) = recorded(script, usize::MAX);
    let mut c = connected(&a, script).await;
    load(&mut c).await;
    c.command(check(PERSON, &[43], &ticket)).await.unwrap();
    c.command(delete(PERSON, true, &ticket)).await.unwrap();
    drain(&mut events);
    for (id, shown) in [(43, 0), (44, 1)] {
        let update = live(id, "👍").into();
        c.process(incoming(current() + 1, vec![update]))
            .await
            .unwrap();
        assert_eq!(drain(&mut events).len(), shown);
    }
    for (id, expected) in [(43, Failure::Changed), (44, Failure::Server)] {
        let edit = Command::Edit {
            request: 1,
            peer: PERSON,
            id: MessageId(id),
            expected: "test".into(),
            text: "changed".into(),
        };
        assert_eq!(c.command(edit).await, Err(expected));
    }
}

fn channel_pts(c: &Connected<'_>) -> i32 {
    c.boxes.session_state().channels[0].pts
}

/// Grammers puts the numbers of the request into this copy, whatever Telegram
/// has really deleted. If a new version does it in another way, look here.
#[tokio::test]
async fn the_copy_of_the_answer_for_a_channel_only_moves_the_position() {
    for (count, left) in [(0, vec![43, 44]), (1, vec![43]), (2, vec![])] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut script = vec![
            config(),
            found(CHANNEL, all(CHANNEL, [43, 44])),
            affected(CHANNEL, 5 + count, count),
        ];
        if !left.is_empty() {
            let mut messages = all(CHANNEL, left.iter().copied());
            messages.extend(
                [43, 44]
                    .into_iter()
                    .filter(|id| !left.contains(id))
                    .map(empty),
            );
            script.push(found(CHANNEL, messages));
        }
        let (script, _, ticket) = recorded(script, usize::MAX);
        let mut c = connected(&a, script).await;
        c.boxes.try_set_channel_state(99, 5);
        c.command(check(CHANNEL, &[43, 44], &ticket)).await.unwrap();
        c.command(delete(CHANNEL, false, &ticket)).await.unwrap();
        let mut told = drain(&mut events);
        let deletion = finished(&mut told, CHANNEL);
        assert_eq!(usize::from(deletion.left), left.len());
        assert_eq!(gone(&told, CHANNEL).len(), 2 - left.len());

        let copy = UpdatesLike::AffectedChannelMessages {
            affected: t::messages::AffectedMessages {
                pts: 5 + count,
                pts_count: count,
            },
            channel_id: 99,
            message_ids: vec![43, 44],
        };
        c.process(Input::Update(Box::new(copy))).await.unwrap();
        assert!(events.try_recv().is_err());
        assert_eq!(channel_pts(&c), 5 + count);
        // The same deletion once more, as every other device hears of it.
        if count > 0 {
            let update = t::UpdateDeleteChannelMessages {
                channel_id: 99,
                messages: vec![43, 44],
                pts: 5 + count,
                pts_count: count,
            };
            c.process(incoming(6, vec![update.into()])).await.unwrap();
            assert!(events.try_recv().is_err());
        }
    }
}

/// A gap before the copy makes the account ask for a difference.
#[tokio::test]
async fn a_difference_with_the_same_deletion_changes_nothing_twice() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let update = t::UpdateDeleteChannelMessages {
        channel_id: 99,
        messages: vec![43],
        pts: 6,
        pts_count: 1,
    };
    let page = e::updates::ChannelDifference::Difference(t::updates::ChannelDifference {
        r#final: true,
        pts: 6,
        timeout: None,
        new_messages: vec![],
        other_updates: vec![update.into()],
        chats: vec![],
        users: vec![],
    });
    let script = vec![
        config(),
        found(CHANNEL, all(CHANNEL, [43])),
        affected(CHANNEL, 6, 1),
        (
            f::updates::GetChannelDifference::CONSTRUCTOR_ID,
            Ok(page.to_bytes()),
        ),
    ];
    let (script, _, ticket) = recorded(script, usize::MAX);
    let mut c = connected(&a, script).await;
    c.folders_requested = true;
    c.folder_metadata.page(vec![DialogMetadata {
        peer: CHANNEL,
        kind: Kind::Unknown,
        has_unread_mention: Some(true),
        activity: Some((43, 123)),
    }]);
    c.boxes.try_set_channel_state(99, 5);
    c.command(check(CHANNEL, &[43], &ticket)).await.unwrap();
    c.command(delete(CHANNEL, false, &ticket)).await.unwrap();
    let facts = |told: &[Event]| {
        let facts = |event: &&Event| matches!(event, Event::FolderMetadata(_));
        told.iter().filter(facts).count()
    };
    assert_eq!(facts(&drain(&mut events)), 1);
    let hint = t::UpdateChannelTooLong {
        channel_id: 99,
        pts: None,
    };
    c.process(incoming(6, vec![hint.into()])).await.unwrap();
    c.process(Input::Deadline).await.unwrap();
    let told = drain(&mut events);
    assert_eq!(gone(&told, CHANNEL), [43]);
    assert_eq!(facts(&told), 0);
    assert_eq!(channel_pts(&c), 6);
}

fn reconnected(difference: e::updates::Difference) -> Vec<Answer> {
    vec![
        (
            f::users::GetUsers::CONSTRUCTOR_ID,
            Ok(vec![user(5, true)].to_bytes()),
        ),
        (DIFFERENCE, Ok(difference.to_bytes())),
    ]
}

fn unchanged() -> e::updates::Difference {
    t::updates::DifferenceEmpty {
        date: SERVER,
        seq: 3,
    }
    .into()
}

/// The next event which is not about the connection itself.
async fn next(events: &mut mpsc::Receiver<Event>) -> Event {
    let event = tokio::time::timeout(Duration::from_secs(8), events.recv());
    event.await.unwrap().unwrap()
}

async fn online(events: &mut mpsc::Receiver<Event>) {
    while !matches!(next(events).await, Event::Auth(Auth::Authorized)) {}
}

/// The answer to the write is lost. The offer ends with the connection, and no
/// later connection or start sends the deletion again.
#[tokio::test]
async fn a_lost_answer_is_unknown_and_nothing_is_sent_again() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let mut first = reconnected(unchanged());
    first.extend([
        config(),
        found(PERSON, all(PERSON, [43])),
        fails(write(PERSON), Failure::Timeout),
    ]);
    // Telegram had received it, and says so by itself.
    let update = t::UpdateDeleteMessages {
        messages: vec![43],
        pts: 11,
        pts_count: 1,
    };
    let second = t::updates::Difference {
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: vec![update.into()],
        chats: vec![],
        users: vec![],
        state: t::updates::State {
            pts: 11,
            date: SERVER,
            ..state()
        }
        .into(),
    };
    let mut scripts = VecDeque::from([first, reconnected(second.into())]);
    let ticket = Arc::new(());
    let weak = Arc::downgrade(&ticket);
    let sent = |observed, command| Dispatch {
        observed,
        history_seen: 0,
        command,
    };
    let (tx, commands) = mpsc::channel(4);
    let (ready, mut restored) = mpsc::channel(2);
    let worker = a.run_with_transport(commands, move |session, _, _| {
        let script = scripted(scripts.pop_front().expect("unexpected reconnect"));
        let ready = ready.clone();
        let script = Box::new(move |bytes: Vec<u8>| {
            if bytes[..4] == DIFFERENCE.to_le_bytes() {
                ready.try_send(()).unwrap();
            }
            script(bytes)
        });
        Wire::fixture_active(session, script)
    });
    let ui = async {
        tx.send(sent(0, Command::Connect)).await.unwrap();
        online(&mut events).await;
        // The difference brings Telegram's clock.
        restored.recv().await.unwrap();
        tx.send(sent(1, check(PERSON, &[43], &weak))).await.unwrap();
        assert!(matches!(
            next(&mut events).await,
            Event::DeletionOffer { result: Ok(_), .. }
        ));
        tx.send(sent(1, delete(PERSON, true, &weak))).await.unwrap();
        assert!(matches!(
            next(&mut events).await,
            Event::Auth(Auth::Offline)
        ));
        assert_eq!(next(&mut events).await.failure(), Some(Failure::Timeout));
        tx.send(sent(1, Command::Connect)).await.unwrap();
        online(&mut events).await;
        assert!(matches!(
            next(&mut events).await,
            Event::Deleted { peer: None, ids } if ids == [MessageId(43)]
        ));
        // A click from before the break, and one after it.
        for (observed, expected) in [(1, Failure::Stale), (2, Failure::Changed)] {
            let command = delete(PERSON, true, &weak);
            tx.send(sent(observed, command)).await.unwrap();
            let answer = next(&mut events).await;
            assert!(matches!(
                answer,
                Event::MessagesDeleted {
                    request: REQUEST,
                    peer: PERSON,
                    result: Err(error),
                } if error == expected
            ));
        }
    };
    tokio::select! {
        result = worker => panic!("actor stopped early: {result:?}"),
        () = ui => {}
    }

    let (a, mut events) = account(vault);
    let outbox = Outbox::open(a.vault.clone(), a.id).unwrap();
    assert!(outbox.pending().is_empty());
    drop(outbox);
    let mut scripts = VecDeque::from([reconnected(unchanged())]);
    let (tx, commands) = mpsc::channel(4);
    let worker = a.run_with_transport(commands, move |session, _, _| {
        let script = scripts.pop_front().expect("unexpected reconnect");
        Wire::fixture_active(session, scripted(script))
    });
    let ui = async {
        tx.send(sent(0, Command::Connect)).await.unwrap();
        online(&mut events).await;
        tx.send(sent(1, delete(PERSON, true, &weak))).await.unwrap();
        assert_eq!(next(&mut events).await.failure(), Some(Failure::Changed));
    };
    tokio::select! {
        result = worker => panic!("actor stopped early: {result:?}"),
        () = ui => {}
    }
}
