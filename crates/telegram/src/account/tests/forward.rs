// SPDX-License-Identifier: GPL-3.0-or-later
use super::chat_removal::{Answer, CHANNEL, GROUP, channel, group, watched};
use super::message_delete::{described, found, own, peer_of};
use super::profile::{about_person, user_reply};
use super::*;
use crate::{ForwardOptions, ForwardOutcome, ForwardStop, Hide, Seen};
use std::cell::Cell;
use std::collections::HashSet;
use std::sync::Weak;

mod source;
mod stored;
mod target;

const ME: PeerId = PeerId(5);
const PERSON: PeerId = PeerId(6);
/// Telegram's clock, far from the clock of any computer.
const SERVER: i32 = 1_000_000;
const SEEN: Seen = Seen {
    id: MessageId(20),
    mark: 0,
};

const USER: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;
const ROWS: u32 = f::messages::GetMessages::CONSTRUCTOR_ID;
const FORWARD: u32 = f::messages::ForwardMessages::CONSTRUCTOR_ID;

fn command(ticket: &Arc<()>, destination: i64) -> Command {
    Command::Forward {
        request: 91,
        source: PERSON,
        rows: vec![seen(&text(11))],
        destination: PeerId(destination),
        options: ForwardOptions {
            silent: true,
            hide: Hide::Nothing,
        },
        ticket: Arc::downgrade(ticket),
    }
}

fn seen(raw: &t::Message) -> Seen {
    let row = chats::project(raw.clone().into(), None).unwrap().unwrap();
    row.seen()
}

/// Without any option.
fn order(source: PeerId, rows: Vec<Seen>, destination: PeerId) -> impl FnOnce(Weak<()>) -> Command {
    move |ticket| Command::Forward {
        request: 91,
        source,
        rows,
        destination,
        options: Default::default(),
        ticket,
    }
}

type About = fn(&mut t::UserFull, &mut t::User);

/// The whole record of one person.
fn person(id: i64, change: impl FnOnce(&mut t::UserFull, &mut t::User)) -> Answer {
    let mut info = about_person(id);
    let e::User::User(mut record) = user(id, false) else {
        unreachable!()
    };
    change(&mut info, &mut record);
    user_reply(info, vec![record.into()])
}

struct Asked {
    result: Result<(), Failure>,
    outcome: ForwardOutcome,
    written: Option<f::messages::ForwardMessages>,
    /// The answers which there were for the checks, and all requests.
    checks: usize,
    requests: usize,
    waits: Option<Failure>,
}

impl Asked {
    /// Whether the messages have left. The answers are the complete list of
    /// what the checks have to ask for, and a refusal can come earlier.
    fn passed(&self) -> Result<(), ForwardStop> {
        match self.outcome {
            ForwardOutcome::Sent => {
                assert_eq!(self.requests, self.checks + 1);
                assert!(self.written.is_some() && self.result == Ok(()));
                Ok(())
            }
            ForwardOutcome::NotSent(stop) => {
                assert!(self.written.is_none() && self.result == Err(stop.into()));
                Err(stop)
            }
            outcome => panic!("{outcome:?}"),
        }
    }
}

async fn connected(a: &Account, script: Script) -> Connected<'_> {
    let mut c = live(a, script).await;
    let service = crate::notify_defaults::SERVICE_CHATS;
    let users = service.map(|peer| user(peer.0, false));
    let chats = [group(|_| {}), channel(|_| {})];
    chats::cache(&c.wire, &users, &chats).await.unwrap();
    c.mutes.observe_server(SERVER, Instant::now());
    c
}

fn dice(peer: PeerId, id: i32) -> t::Message {
    let mut raw = own(peer, id);
    raw.message.clear();
    let dice = t::MessageMediaDice {
        value: 4,
        emoticon: "🎲".into(),
        game_outcome: None,
    };
    raw.media = Some(dice.into());
    raw
}

/// These answers to the checks, and to the write whatever `answer` makes of
/// its random ids.
fn replying(
    reads: Vec<Answer>,
    answer: impl Fn(&[i64]) -> Result<Vec<u8>, RpcFailure> + 'static,
) -> Script {
    let reads = scripted(reads);
    let sent = Cell::new(false);
    Box::new(move |bytes| {
        if u32::from_le_bytes(bytes[..4].try_into().unwrap()) != FORWARD {
            return reads(bytes);
        }
        assert!(!sent.replace(true));
        let f = f::messages::ForwardMessages::from_boxed_bytes(&bytes).unwrap();
        answer(&f.random_id)
    })
}

/// A receipt for every message.
fn answering(reads: Vec<Answer>) -> Script {
    replying(reads, |ids| {
        let receipts: Vec<_> = ids.iter().copied().zip(33..).collect();
        Ok(self::receipts(&receipts))
    })
}

/// One forward on a connection which has nothing asked yet. The person takes it
/// back after `keep` requests.
async fn asked(
    command: impl FnOnce(Weak<()>) -> Command,
    reads: Vec<Answer>,
    keep: usize,
) -> Asked {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let checks = reads.len();
    let (script, bodies, ticket) = watched(answering(reads), keep);
    let mut c = connected(&a, script).await;
    let command = command(ticket);
    let Command::Forward { destination, .. } = command else {
        unreachable!()
    };
    let result = c.command(command).await;
    let outcome = std::iter::from_fn(|| events.try_recv().ok()).find_map(|event| match event {
        Event::Forwarded { outcome, .. } => Some(outcome),
        _ => None,
    });
    let bodies = bodies.lock().unwrap();
    let written = bodies
        .last()
        .and_then(|bytes| f::messages::ForwardMessages::from_boxed_bytes(bytes).ok());
    Asked {
        result,
        outcome: outcome.unwrap(),
        written,
        checks,
        requests: bodies.len(),
        waits: c.wire.limits.check(FORWARD, Some(destination)).err(),
    }
}

pub(super) fn destination(change: impl FnOnce(&mut t::UserFull)) -> Vec<u8> {
    let e::users::UserFull::Full(mut full) =
        e::users::UserFull::from_bytes(&documents::full(false)).unwrap();
    let e::UserFull::Full(info) = &mut full.full_user;
    info.id = 7;
    change(info);
    full.users = vec![user(7, false)];
    e::users::UserFull::Full(full).to_bytes()
}

pub(super) async fn live(a: &Account, rpc: Script) -> Connected<'_> {
    let c = authorized_fixture(a, rpc).await;
    c.wire
        .session
        .cache_peers(vec![PeerInfo::from(user(7, false))])
        .await
        .unwrap();
    c
}

/// The checks before the write.
fn checks() -> Vec<(u32, Result<Vec<u8>, RpcFailure>)> {
    vec![
        (USER, Ok(destination(|_| {}))),
        (USER, Ok(documents::full(false))),
        (ROWS, Ok(shot::batch(vec![text(11)]))),
    ]
}

/// The checks succeed, and then this is the answer to the only write.
fn written(answer: impl Fn(i64) -> Result<Vec<u8>, RpcFailure> + 'static) -> Script {
    replying(checks(), move |ids| answer(ids[0]))
}

fn receipts(ids: &[(i64, i32)]) -> Vec<u8> {
    let receipt = |&(random_id, id)| t::UpdateMessageId { random_id, id }.into();
    e::Updates::Updates(t::Updates {
        updates: ids.iter().map(receipt).collect(),
        users: vec![],
        chats: vec![],
        date: 125,
        seq: 0,
    })
    .to_bytes()
}

fn outcome(events: &mut mpsc::Receiver<Event>) -> ForwardOutcome {
    loop {
        match events.try_recv() {
            Ok(Event::Forwarded {
                request: 91,
                outcome,
            }) => return outcome,
            // The checks have also learned whether the chat is protected. The
            // line of a stored forward has tests of its own.
            Ok(Event::Sharing(_) | Event::Aborted(_)) => (),
            Ok(Event::ForwardPending { .. } | Event::ForwardLine { .. }) => (),
            _ => panic!("no outcome"),
        }
    }
}

#[tokio::test]
async fn forward_rechecks_both_peers_and_exact_row_then_requires_its_own_receipt() {
    for expected in [Ok(()), Err(Failure::Unconfirmed), Err(Failure::Timeout)] {
        let told = match expected {
            Ok(()) => ForwardOutcome::Sent,
            Err(_) => ForwardOutcome::Unknown,
        };
        let vault = Arc::new(TestVault::default());
        let (a, mut events) = account(vault.clone());
        let sent = Rc::new(Cell::new(false));
        let trace = sent.clone();
        let reads = scripted(checks());
        let rpc = Box::new(move |bytes: Vec<u8>| {
            if u32::from_le_bytes(bytes[..4].try_into().unwrap()) != FORWARD {
                return reads(bytes);
            }
            assert!(!trace.replace(true));
            let f = f::messages::ForwardMessages::from_boxed_bytes(&bytes).unwrap();
            assert!(matches!(f.from_peer, e::InputPeer::User(u) if u.user_id == 6));
            assert!(matches!(f.to_peer, e::InputPeer::User(u) if u.user_id == 7));
            assert_eq!(f.id, [11]);
            assert!(f.silent && !f.drop_author && !f.background && !f.from_ephemeral);
            assert!(f.allow_paid_stars.is_none() && !f.allow_paid_floodskip);
            assert!(f.send_as.is_none() && f.reply_to.is_none() && f.schedule_date.is_none());
            let [random_id] = f.random_id.as_slice() else {
                panic!("one message only")
            };
            assert_ne!(*random_id, 0);
            let random_id = match expected {
                Err(Failure::Timeout) => return Err(RpcFailure::Other(Failure::Timeout)),
                Err(_) => 0,
                Ok(()) => *random_id,
            };
            Ok(e::Updates::UpdateShort(t::UpdateShort {
                update: t::UpdateMessageId { random_id, id: 33 }.into(),
                date: 125,
            })
            .to_bytes())
        });
        let mut c = live(&a, rpc).await;
        let ticket = Arc::new(());
        assert_eq!(c.command(command(&ticket, 7)).await, expected);
        assert_eq!(outcome(&mut events), told);
        assert!(sent.get());
        assert!(events.try_recv().is_err());
        let stored = Outbox::open(vault, a.id).unwrap();
        assert_eq!(stored.pending().is_empty(), expected.is_ok());
    }
}

#[tokio::test]
async fn forward_stops_before_writing_on_cancel_and_scopes_stale_failures() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let ticket = Arc::new(());
    let mut c = live(&a, scripted(vec![])).await;
    let cancelled = command(&Arc::new(()), 7);
    assert_eq!(c.command(cancelled).await, Err(Failure::Stale));
    let stale = ForwardOutcome::NotSent(Failure::Stale.into());
    assert_eq!(outcome(&mut events), stale);
    c.process(Input::Stale(command(&ticket, 7).failure_scope()))
        .await
        .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Forwarded {
            request: 91,
            outcome: ForwardOutcome::NotSent(ForwardStop::Failed(Failure::Stale))
        })
    ));
}

#[tokio::test]
async fn whoever_takes_it_back_before_the_write_stops_it() {
    let checks = || {
        vec![
            person(7, |_, _| ()),
            person(6, |_, _| ()),
            found(PERSON, vec![own(PERSON, 20).into()]),
        ]
    };
    for keep in 0..=4 {
        let rows = vec![seen(&own(PERSON, 20))];
        let asked = asked(order(PERSON, rows, PeerId(7)), checks(), keep).await;
        if keep > 3 {
            assert_eq!(asked.passed(), Ok(()));
        } else {
            let stale = ForwardOutcome::NotSent(Failure::Stale.into());
            assert_eq!(asked.outcome, stale);
            assert!(asked.written.is_none() && asked.result == Err(Failure::Stale));
            assert!(keep > 0 || asked.requests == 0);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn slow_checks_stop_before_the_message_and_keep_the_connection() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let answer = |call: Vec<u8>| match u32::from_le_bytes(call[..4].try_into().unwrap()) {
        USER => {
            let get = f::users::GetFullUser::from_boxed_bytes(&call).unwrap();
            let source = matches!(get.id, e::InputUser::User(u) if u.user_id == 6);
            Ok(if source {
                documents::full(false)
            } else {
                destination(|_| ())
            })
        }
        ROWS => Ok(shot::batch(vec![text(11)])),
        _ => panic!("the message left"),
    };
    let mut c = live(&a, Box::new(answer)).await;
    let consent = Arc::new(());
    c.wire.delay = Duration::from_secs(5);
    assert_eq!(c.command(command(&consent, 7)).await, Err(Failure::Slow));
    let slow = ForwardOutcome::NotSent(Failure::Slow.into());
    assert_eq!(outcome(&mut events), slow);
}

#[tokio::test]
async fn whatever_fails_before_the_write_is_reported_as_not_sent() {
    use Failure::*;
    let ticket = Arc::new(());
    for at in 0..3 {
        for error in [Timeout, Offline, Server, Revoked, FloodWait(30), Denied] {
            let (a, mut events) = account(Arc::new(TestVault::default()));
            let mut script = checks();
            script.truncate(at + 1);
            script[at].1 = Err(RpcFailure::Other(error));
            let mut c = live(&a, scripted(script)).await;
            // The loop needs the original error to store a wait and to end a
            // lost connection. One late answer alone ends nothing.
            let told = if error == Timeout { Server } else { error };
            assert_eq!(c.command(command(&ticket, 7)).await, Err(told));
            assert_eq!(outcome(&mut events), ForwardOutcome::NotSent(told.into()));
            if error == FloodWait(30) {
                // A method, not this chat.
                let method = [USER, USER, ROWS][at];
                assert_eq!(c.wire.limits.check(method, None), Err(error));
            }
        }
    }
}

#[tokio::test]
async fn an_answer_to_the_write_is_a_receipt_a_refusal_or_unknown() {
    use crate::ForwardRefusal::{Other, Protected};
    use Failure::*;
    use ForwardOutcome::{Known, Refused, Sent, Unknown, Waits};
    type Answer = fn(i64) -> Result<Vec<u8>, RpcFailure>;
    let cases: [(Answer, ForwardOutcome, Result<(), Failure>); 15] = [
        (|id| Ok(receipts(&[(id, 33)])), Sent, Ok(())),
        (|id| Ok(receipts(&[(id ^ 1, 32), (id, 33)])), Sent, Ok(())),
        // A flag of a later layer beside the receipt.
        (
            |id| {
                let mut news = text(33);
                news.message = "a later flag".into();
                let e::Updates::Updates(mut answer) =
                    e::Updates::from_bytes(&receipts(&[(id, 33)])).unwrap()
                else {
                    panic!()
                };
                answer.updates.push(
                    t::UpdateNewMessage {
                        message: news.clone().into(),
                        pts: 11,
                        pts_count: 1,
                    }
                    .into(),
                );
                let mut body = e::Updates::Updates(answer).to_bytes();
                let news = e::Message::Message(news).to_bytes();
                let at = body.windows(news.len()).position(|part| part == news);
                body[at.unwrap() + 11] |= 0x40;
                Ok(body)
            },
            Sent,
            Ok(()),
        ),
        (|_| Ok(receipts(&[])), Unknown, Err(Unconfirmed)),
        (|id| Ok(receipts(&[(id, 0)])), Unknown, Err(Unconfirmed)),
        (
            |id| Ok(receipts(&[(id, 33), (id, 34)])),
            Unknown,
            Err(Unconfirmed),
        ),
        (|_| Ok(vec![1, 2, 3, 4]), Unknown, Err(Protocol)),
        (|_| Err(RpcFailure::Other(Offline)), Unknown, Err(Offline)),
        (|_| Err(RpcFailure::Other(Server)), Unknown, Err(Server)),
        (|_| Err(RpcFailure::Other(Revoked)), Unknown, Err(Revoked)),
        // Telegram has already seen this random id.
        (
            |_| Err(RpcFailure::Other(Unconfirmed)),
            Known,
            Err(Unconfirmed),
        ),
        (
            |_| Err(RpcFailure::Other(Denied)),
            Refused(Other),
            Err(Denied),
        ),
        (
            |_| Err(RpcFailure::Forward(Protected)),
            Refused(Protected),
            Err(Denied),
        ),
        (
            |_| Err(RpcFailure::Other(FloodWait(30))),
            Waits(30),
            Err(FloodWait(30)),
        ),
        (
            |_| Err(RpcFailure::SlowMode(30)),
            Waits(30),
            Err(FloodWait(30)),
        ),
    ];
    let ticket = Arc::new(());
    for (case, (answer, expected, result)) in cases.into_iter().enumerate() {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = live(&a, written(answer)).await;
        let given = c.command(command(&ticket, 7)).await;
        assert_eq!((given, outcome(&mut events)), (result, expected), "{case}");
        assert!(events.try_recv().is_err());
        if let Err(FloodWait(_)) = result {
            let waits = |peer| c.wire.limits.check(FORWARD, Some(PeerId(peer))).is_err();
            // The slow mode is a matter of one chat.
            assert_eq!((waits(7), waits(8)), (true, case == 13));
        }
    }
}

#[tokio::test]
async fn one_request_names_every_message_and_only_what_was_chosen() {
    let send = |rows: Vec<t::Message>, options| {
        let shown = rows.iter().map(seen).collect();
        let now = found(GROUP, rows.into_iter().map(Into::into).collect());
        let command = move |ticket| Command::Forward {
            request: 91,
            source: GROUP,
            rows: shown,
            destination: ME,
            options,
            ticket,
        };
        asked(command, vec![now], usize::MAX)
    };
    for count in [1, 2, 100] {
        let ids: Vec<_> = (20..20 + count).collect();
        let rows = ids.iter().map(|id| own(GROUP, *id)).collect();
        let written = send(rows, Default::default()).await.written.unwrap();
        assert_eq!(written.id, ids);
        let random: HashSet<_> = written.random_id.iter().filter(|id| **id != 0).collect();
        assert_eq!(random.len(), ids.len());
    }
    for (silent, hide, author, captions) in [
        (false, Hide::Nothing, false, false),
        (true, Hide::Nothing, false, false),
        (false, Hide::Names, true, false),
        (true, Hide::Captions, true, true),
    ] {
        let asked = send(vec![own(GROUP, 20)], ForwardOptions { silent, hide }).await;
        assert_eq!(asked.passed(), Ok(()));
        let written = asked.written.unwrap();
        let expected = f::messages::ForwardMessages {
            silent,
            background: false,
            with_my_score: false,
            drop_author: author,
            drop_media_captions: captions,
            noforwards: false,
            allow_paid_floodskip: false,
            from_ephemeral: false,
            from_peer: t::InputPeerChat { chat_id: 34 }.into(),
            id: vec![20],
            random_id: written.random_id.clone(),
            to_peer: e::InputPeer::PeerSelf,
            top_msg_id: None,
            reply_to: None,
            schedule_date: None,
            schedule_repeat_period: None,
            send_as: None,
            quick_reply_shortcut: None,
            effect: None,
            video_timestamp: None,
            allow_paid_stars: None,
            suggested_post: None,
        };
        assert!(written.to_bytes() == expected.to_bytes());
    }
    // There is no name to hide, and MawGram does not offer it for a rich page.
    let mut rich = own(GROUP, 21);
    let page = t::RichMessage {
        rtl: false,
        part: false,
        blocks: vec![],
        photos: vec![],
        documents: vec![],
    };
    rich.rich_message = Some(page.into());
    let refused = Err(Failure::Input.into());
    for (rows, hidden) in [
        (vec![dice(GROUP, 20), dice(GROUP, 21)], refused),
        (vec![dice(GROUP, 20), own(GROUP, 21)], Ok(())),
        (vec![own(GROUP, 20), rich], refused),
    ] {
        for (hide, expected) in [
            (Hide::Nothing, Ok(())),
            (Hide::Names, hidden),
            (Hide::Captions, hidden),
        ] {
            let silent = false;
            let asked = send(rows.clone(), ForwardOptions { silent, hide }).await;
            assert_eq!(asked.passed(), expected);
        }
    }
}

#[tokio::test]
async fn an_impossible_order_is_refused_before_anything_is_asked() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = connected(&a, scripted(vec![])).await;
    let ticket = Arc::new(());
    let rows = |ids: &[i32]| {
        let row = |id: &i32| Seen {
            id: MessageId(*id),
            mark: 1,
        };
        ids.iter().map(row).collect::<Vec<_>>()
    };
    let many: Vec<_> = (1..=101).collect();
    for (request, source, ids, destination) in [
        (0, 6, &[20][..], 7),
        (1, 0, &[20], 7),
        (1, 6, &[20], 0),
        (1, 6, &[], 7),
        (1, 6, &many, 7),
        (1, 6, &[0], 7),
        (1, 6, &[-1, 20], 7),
        (1, 6, &[20, 20], 7),
        (1, 6, &[21, 20], 7),
    ] {
        let command = Command::Forward {
            request,
            source: PeerId(source),
            rows: rows(ids),
            destination: PeerId(destination),
            options: Default::default(),
            ticket: Arc::downgrade(&ticket),
        };
        assert_eq!(c.command(command).await, Err(Failure::Input));
    }
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn every_message_needs_exactly_one_receipt() {
    type Change = fn(&mut Vec<(i64, i32)>);
    let cases: [(Change, bool); 9] = [
        (|_| (), true),
        (|all| all.reverse(), true),
        // Of another request.
        (|all| all.push((1, 99)), true),
        (|all| all.clear(), false),
        (|all| all.truncate(2), false),
        (|all| all[1].1 = 0, false),
        (|all| all[1].1 = -5, false),
        (|all| all[2].0 = all[1].0, false),
        (|all| all.push(all[0]), false),
    ];
    for (case, (change, sent)) in cases.into_iter().enumerate() {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let raw: Vec<_> = (20..23).map(|id| own(GROUP, id)).collect();
        let rows = raw.iter().map(seen).collect();
        let now = found(GROUP, raw.into_iter().map(Into::into).collect());
        let script = replying(vec![now], move |ids| {
            let mut all: Vec<_> = ids.iter().copied().zip(33..).collect();
            change(&mut all);
            Ok(receipts(&all))
        });
        let mut c = connected(&a, script).await;
        let ticket = Arc::new(());
        let command = order(GROUP, rows, ME)(Arc::downgrade(&ticket));
        let expected = if sent {
            (Ok(()), ForwardOutcome::Sent)
        } else {
            (Err(Failure::Unconfirmed), ForwardOutcome::Unknown)
        };
        let result = c.command(command).await;
        assert_eq!((result, outcome(&mut events)), expected, "{case}");
    }
}

/// The window hears the outcome before the connection ends, and then the error
/// of the command once more.
#[tokio::test(start_paused = true)]
async fn the_outcome_comes_before_the_end_of_the_connection() {
    for write in [false, true] {
        let (actor, mut events) = account(Arc::new(TestVault::default()));
        // The next connection needs the way to both people.
        let before = live(&actor, scripted(vec![])).await;
        let session = &before.wire.session;
        session.publish(actor.vault.as_ref(), 5).unwrap();
        drop(before);
        let (commands, incoming) = mpsc::channel(8);
        let worker = actor.run_with_transport(incoming, move |session, _, _| {
            let mut script = checks();
            if !write {
                script.pop();
            }
            script.push((
                if write { FORWARD } else { ROWS },
                Err(RpcFailure::Other(Failure::Offline)),
            ));
            let reads = scripted(script);
            Wire::fixture_active(
                session,
                Box::new(
                    move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                        f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                        f::updates::GetDifference::CONSTRUCTOR_ID => {
                            let empty = t::updates::DifferenceEmpty { date: 6, seq: 3 };
                            Ok(e::updates::Difference::Empty(empty).to_bytes())
                        }
                        _ => reads(bytes),
                    },
                ),
            )
        });
        let ticket = Arc::new(());
        let window = async {
            let submit = |observed, command| {
                commands.send(Dispatch {
                    observed,
                    history_seen: 0,
                    command,
                })
            };
            submit(0, Command::Resume).await.unwrap();
            while !matches!(events.recv().await, Some(Event::Auth(Auth::Authorized))) {}
            submit(1, command(&ticket, 7)).await.unwrap();
            let mut told = vec![];
            while told.len() < 3 {
                match events.recv().await.unwrap() {
                    Event::Forwarded { outcome, .. } => told.push(Some(outcome)),
                    Event::Repairing => told.push(None),
                    Event::Auth(_) | Event::Failed(_) => panic!("the break is repaired"),
                    _ => (),
                }
            }
            told
        };
        let told = tokio::select! {
            biased;
            told = window => told,
            () = tokio::time::sleep(Duration::from_secs(3600)) => panic!("nothing happens"),
            result = worker => panic!("the worker ended: {result:?}"),
        };
        let failed = ForwardOutcome::NotSent(Failure::Offline.into());
        let first = if write {
            ForwardOutcome::Unknown
        } else {
            failed
        };
        assert_eq!(told, [Some(first), None, Some(failed)]);
    }
}
