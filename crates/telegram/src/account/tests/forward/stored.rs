// SPDX-License-Identifier: GPL-3.0-or-later
//! A forward is stored before it leaves, and nobody repeats it but the person.
use serde_json::{Value, json};

use super::super::every_message::photo;
use super::*;
use crate::content;
use crate::forward::source::{Fresh, Known as Shown};
use crate::{ForwardRefusal, SourceBar};
use ForwardOutcome::{Known, NotSent, Refused, Sent, Unknown, Waits};

const FRIEND: PeerId = PeerId(7);
const SEND: u32 = f::messages::SendMessage::CONSTRUCTOR_ID;

/// What the window hears about stored forwards.
#[derive(Debug, PartialEq)]
enum Told {
    Pending(Option<u64>, i64, usize),
    Line(i64, Option<usize>, ForwardOutcome),
    Dropped(i64),
    Outcome(ForwardOutcome),
}

fn news(events: &mut mpsc::Receiver<Event>) -> Vec<Told> {
    let all = std::iter::from_fn(|| events.try_recv().ok());
    all.filter_map(line).collect()
}

fn line(event: Event) -> Option<Told> {
    Some(match event {
        Event::ForwardPending {
            request,
            random_id,
            left,
            ..
        } => Told::Pending(request, random_id, left),
        Event::ForwardLine {
            random_id,
            left,
            outcome,
        } => Told::Line(random_id, left, outcome),
        Event::Aborted(id) => Told::Dropped(id),
        Event::Forwarded { outcome, .. } => Told::Outcome(outcome),
        // A copy is a message of the server, never one made up from a receipt.
        Event::Sent { .. } | Event::SentAt { .. } | Event::Message(_) => panic!("invented"),
        _ => return None,
    })
}

/// The answers to the checks of a forward from the channel to the person.
fn reads(rows: Vec<t::Message>) -> Vec<Answer> {
    let rows = rows.into_iter().map(Into::into).collect();
    vec![person(7, |_, _| ()), found(CHANNEL, rows)]
}

fn rows(ids: impl IntoIterator<Item = i32>) -> Vec<t::Message> {
    ids.into_iter().map(|id| own(CHANNEL, id)).collect()
}

fn of_channel(rows: &[t::Message], ticket: &Arc<()>) -> Command {
    let options = ForwardOptions {
        silent: true,
        hide: Hide::Captions,
    };
    Command::Forward {
        request: 91,
        source: CHANNEL,
        rows: rows.iter().map(seen).collect(),
        destination: FRIEND,
        options,
        ticket: Arc::downgrade(ticket),
    }
}

/// The next start of the program, with only what is on the disk.
fn restarted(a: &Account, script: Script) -> Connected<'_> {
    let mut c = fixture(a, script);
    c.outbox.bind(Some(5)).unwrap();
    c.protect_pending().unwrap();
    c.mutes.observe_server(SERVER, Instant::now());
    c.auth = Auth::Authorized;
    c
}

fn record(vault: &TestVault) -> Value {
    let bytes = vault.load(AccountId(2), Record::Outbox).unwrap();
    bytes.map_or(json!({"pending": []}), |bytes| {
        serde_json::from_slice(&bytes).unwrap()
    })
}

fn keep(vault: &TestVault, pending: Value) -> Result<Outbox, Failure> {
    let data = json!({
        "version": 1, "account": 2, "owner": 5, "retry_until": 0, "pending": pending
    });
    let bytes = serde_json::to_vec(&data).unwrap();
    vault.commit(AccountId(2), Record::Outbox, &bytes).unwrap();
    let copy = TestVault::default();
    copy.commit(AccountId(2), Record::Outbox, &bytes).unwrap();
    Outbox::open(Arc::new(copy), AccountId(2))
}

/// What the record keeps of a message.
fn digest(line: i64, raw: &t::Message) -> u64 {
    let known = Shown::Mark(content::extra(raw).0.mark);
    let fresh = Fresh::new(raw.clone().into(), MessageId(raw.id), known);
    fresh.unwrap().stored(line)
}

/// A line with messages which have not changed since.
fn stored(line: i64, mut rows: Value) -> Value {
    for row in rows.as_array_mut().unwrap() {
        let id = row["id"].as_i64().unwrap() as i32;
        row["mark"] = digest(line, &own(CHANNEL, id)).into();
    }
    json!({
        "peer": 7, "random_id": line, "text": "", "reply_to": null,
        "forward": {"source": -1_000_000_000_099_i64, "hide": "Nothing", "rows": rows}
    })
}

#[tokio::test]
async fn the_record_names_the_messages_and_holds_nothing_of_them() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let mut shown = rows([20, 21]);
    shown[0].message = "a secret".into();
    shown[1].edit_date = Some(77);
    let check = vault.clone();
    let sent = Rc::new(Cell::new(None));
    let trace = sent.clone();
    let script = replying(reads(shown.clone()), move |ids| {
        // It is on the disk before it leaves.
        let record = record(&check);
        let rows = &record["pending"][0]["forward"]["rows"];
        assert_eq!([&rows[0]["random_id"], &rows[1]["random_id"]], ids);
        trace.set(Some((ids[0], ids[1])));
        Err(RpcFailure::Other(Failure::Offline))
    });
    let mut c = connected(&a, script).await;
    let ticket = Arc::new(());
    let result = c.command(of_channel(&shown, &ticket)).await;
    assert_eq!(result, Err(Failure::Offline));
    let (first, second) = sent.take().unwrap();
    let record = record(&vault);
    let line = record["pending"][0]["random_id"].as_i64().unwrap();
    assert!(line != 0 && line != first && line != second);
    assert_eq!(
        record["pending"],
        json!([{
            "peer": 7, "random_id": line, "text": "", "reply_to": null,
            "options": {"silent": true, "no_webpage": false},
            "forward": {
                "source": CHANNEL.0, "hide": "Captions",
                "rows": [
                    {"id": 20, "random_id": first, "mark": digest(line, &shown[0])},
                    {"id": 21, "random_id": second, "mark": digest(line, &shown[1])}
                ]
            }
        }])
    );
    assert_eq!(
        news(&mut events),
        [
            Told::Pending(Some(91), line, 2),
            Told::Line(line, None, Unknown),
            Told::Outcome(Unknown)
        ]
    );
}

#[test]
fn a_text_keeps_its_old_record_and_a_wrong_forward_is_refused() {
    let vault = Arc::new(TestVault::default());
    let old = br#"{"version":1,"account":2,"owner":5,"retry_until":0,"pending":[{"peer":6,"random_id":42,"text":"old","reply_to":null}]}"#;
    vault.commit(AccountId(2), Record::Outbox, old).unwrap();
    let mut outbox = Outbox::open(vault.clone(), AccountId(2)).unwrap();
    let id = outbox.stage(PeerId(6), "new".into(), None, Default::default(), None);
    outbox.finish(id.unwrap()).unwrap();
    let now = vault.load(AccountId(2), Record::Outbox).unwrap().unwrap();
    assert!(now.as_slice() == old);

    let row = |id: i32, random_id: i64| json!({"id": id, "random_id": random_id});
    let text = json!({"peer": 6, "random_id": 42, "text": "old", "reply_to": null});
    let good = stored(9, json!([row(20, 1), row(21, 2)]));
    let outbox = keep(&vault, json!([text, good])).unwrap();
    let peers: Vec<_> = outbox.peers().collect();
    assert_eq!(peers, [PeerId(6), FRIEND, CHANNEL]);
    let many = |count| (1..=count).map(|id| row(id, id.into())).collect::<Vec<_>>();
    assert!(keep(&vault, json!([stored(900, many(100).into())])).is_ok());

    let mut named = good.clone();
    named["text"] = "words".into();
    let mut nowhere = good.clone();
    nowhere["forward"]["source"] = 0.into();
    let mut unknown = good.clone();
    unknown["forward"]["title"] = "x".into();
    for wrong in [
        json!([named]),
        json!([nowhere]),
        json!([unknown]),
        json!([stored(9, json!([]))]),
        json!([stored(900, many(101).into())]),
        json!([stored(9, json!([row(21, 1), row(20, 2)]))]),
        json!([stored(9, json!([row(20, 1), row(20, 2)]))]),
        json!([stored(9, json!([row(0, 1)]))]),
        json!([stored(9, json!([row(20, 0)]))]),
        // Every random id of the record is another one.
        json!([stored(9, json!([row(20, 1), row(21, 1)]))]),
        json!([stored(9, json!([row(20, 9)]))]),
        json!([text, stored(9, json!([row(20, 42)]))]),
        json!([
            stored(9, json!([row(20, 1)])),
            stored(8, json!([row(20, 1)]))
        ]),
    ] {
        let refused = keep(&vault, wrong.clone()).err();
        let corrupt = Failure::Vault(VaultError::Corrupt);
        assert_eq!(refused, Some(corrupt), "{wrong}");
    }
}

#[tokio::test]
async fn what_cannot_be_stored_does_not_leave() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let answers = scripted(reads(rows([20])));
    let disk = vault.clone();
    let script: Script = Box::new(move |bytes| {
        // The disk is full from now on.
        disk.reject.store(true, Ordering::Relaxed);
        answers(bytes)
    });
    let mut c = connected(&a, script).await;
    c.wire.session.checkpoint(vault.as_ref()).unwrap();
    for peer in [CHANNEL, FRIEND] {
        let ready = c.wire.session.prepare_recipient(peer, vault.as_ref());
        ready.unwrap();
    }
    let ticket = Arc::new(());
    let full = Failure::Vault(VaultError::Unavailable);
    let result = c.command(of_channel(&rows([20]), &ticket)).await;
    assert_eq!(result, Err(full));
    assert_eq!(news(&mut events), [Told::Outcome(NotSent(full.into()))]);
    assert!(c.outbox.pending().is_empty());
}

#[tokio::test]
async fn whoever_takes_it_back_after_the_storing_leaves_no_record() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    // No answer to a write.
    let mut c = connected(&a, scripted(reads(rows([20])))).await;
    let ticket = Arc::new(());
    let command = c.command(of_channel(&rows([20]), &ticket));
    let window = async {
        let mut told = vec![];
        let mut ticket = Some(ticket);
        while told.len() < 3 {
            told.extend(line(events.recv().await.unwrap()));
            if matches!(told.last(), Some(Told::Pending(..))) {
                ticket.take();
            }
        }
        told
    };
    let (result, told) = tokio::join!(command, window);
    assert_eq!(result, Err(Failure::Stale));
    let Told::Pending(Some(91), id, 1) = told[0] else {
        panic!("{told:?}")
    };
    let stale = Told::Outcome(NotSent(Failure::Stale.into()));
    assert_eq!(told[1..], [Told::Dropped(id), stale]);
    assert_eq!(record(&vault)["pending"], json!([]));
}

type Reply = fn(&[i64]) -> Result<Vec<u8>, RpcFailure>;

const REPLIES: [(Reply, ForwardOutcome); 11] = [
    (
        |_| Err(RpcFailure::Other(Failure::Denied)),
        Refused(ForwardRefusal::Other),
    ),
    (
        |_| Err(RpcFailure::Forward(ForwardRefusal::Protected)),
        Refused(ForwardRefusal::Protected),
    ),
    (
        |_| Err(RpcFailure::Other(Failure::FloodWait(30))),
        Waits(30),
    ),
    (|_| Err(RpcFailure::SlowMode(30)), Waits(30)),
    // `RANDOM_ID_DUPLICATE`.
    (|_| Err(RpcFailure::Other(Failure::Unconfirmed)), Known),
    (|_| Err(RpcFailure::Other(Failure::Timeout)), Unknown),
    (|_| Err(RpcFailure::Other(Failure::Server)), Unknown),
    // 401 and `AUTH_KEY_DUPLICATED` prove nothing either.
    (|_| Err(RpcFailure::Other(Failure::Revoked)), Unknown),
    (
        |_| Err(RpcFailure::Other(Failure::ConflictingSession)),
        Unknown,
    ),
    (|_| Ok(vec![1, 2, 3, 4]), Unknown),
    (|_| Ok(receipts(&[])), Unknown),
];

#[tokio::test]
async fn only_a_refusal_of_the_first_attempt_ends_a_stored_forward() {
    for (case, (reply, expected)) in REPLIES.into_iter().enumerate() {
        let vault = Arc::new(TestVault::default());
        let (a, mut events) = account(vault.clone());
        let mut c = connected(&a, replying(reads(rows([20, 21])), reply)).await;
        let ticket = Arc::new(());
        let failed = c.command(of_channel(&rows([20, 21]), &ticket)).await;
        assert!(failed.is_err());
        let told = news(&mut events);
        let Told::Pending(Some(91), line, 2) = told[0] else {
            panic!("{case} {told:?}")
        };
        let refused = matches!(expected, Refused(_));
        let news_of_line = if refused {
            Told::Dropped(line)
        } else {
            Told::Line(line, None, expected)
        };
        assert_eq!(told[1..], [news_of_line, Told::Outcome(expected)], "{case}");
        let before = record(&vault)["pending"].clone();
        assert_eq!(before.as_array().unwrap().is_empty(), refused, "{case}");

        // The same answers to another attempt change nothing on the disk.
        drop(c);
        let line = 9;
        let again = json!([stored(line, json!([{"id": 20, "random_id": 1}]))]);
        keep(&vault, again.clone()).unwrap();
        let mut c = restarted(&a, replying(reads(rows([20])), reply));
        assert_eq!(c.command(Command::RetryForward(line)).await, failed);
        assert_eq!(news(&mut events), [Told::Line(line, None, expected)]);
        assert_eq!(record(&vault)["pending"], again, "{case}");
        // During a wait another press asks for nothing.
        if let Waits(seconds) = expected {
            let wait = c.command(Command::RetryForward(line)).await;
            assert!(matches!(wait, Err(Failure::FloodWait(left)) if left <= seconds));
            let limits = &c.wire.limits;
            assert!(limits.check(FORWARD, Some(FRIEND)).is_err());
            // A text has a limit of its own, except for the slow mode.
            let text = limits.check(SEND, Some(FRIEND));
            assert_eq!(text.is_ok(), case == 2);
        }
    }
}

#[tokio::test]
async fn a_retry_after_a_restart_asks_for_the_rest_with_the_same_random_ids() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let shown = rows([20, 21, 22]);
    let first = Rc::new(RefCell::new(vec![]));
    let trace = first.clone();
    let script = replying(reads(shown.clone()), move |ids| {
        *trace.borrow_mut() = ids.to_vec();
        Ok(receipts(&[(ids[1], 33)]))
    });
    let mut c = connected(&a, script).await;
    // Only the key of the source is not on the disk yet.
    c.wire.session.checkpoint(vault.as_ref()).unwrap();
    let source = [channel(|c| c.access_hash = Some(18))];
    chats::cache(&c.wire, &[], &source).await.unwrap();
    let ticket = Arc::new(());
    let result = c.command(of_channel(&shown, &ticket)).await;
    assert_eq!(result, Err(Failure::Unconfirmed));
    // Nothing else is saved before the crash.
    drop(c);
    let told = news(&mut events);
    let Told::Pending(Some(91), line, 3) = told[0] else {
        panic!("{told:?}")
    };
    let rest = [
        Told::Line(line, Some(2), Unknown),
        Told::Line(line, None, Unknown),
        Told::Outcome(Unknown),
    ];
    assert_eq!(told[1..], rest);

    let random = first.take();
    let written = Rc::new(Cell::new(false));
    let trace = written.clone();
    let answers = scripted(reads(rows([20, 22])));
    let script: Script = Box::new(move |bytes| {
        if u32::from_le_bytes(bytes[..4].try_into().unwrap()) != FORWARD {
            return answers(bytes);
        }
        trace.set(true);
        let f = f::messages::ForwardMessages::from_boxed_bytes(&bytes).unwrap();
        assert!(matches!(f.from_peer, e::InputPeer::Channel(c)
            if (c.channel_id, c.access_hash) == (99, 18)));
        assert!(matches!(f.to_peer, e::InputPeer::User(u) if u.user_id == 7));
        assert_eq!(
            (f.id, &f.random_id),
            (vec![20, 22], &vec![random[0], random[2]])
        );
        assert!(f.silent && f.drop_author && f.drop_media_captions);
        Ok(receipts(&[(f.random_id[1], 35), (f.random_id[0], 34)]))
    });
    let mut c = restarted(&a, script);
    // It is no text, whatever a command calls it.
    assert_eq!(c.command(Command::Retry(line)).await, Err(Failure::State));
    c.command(Command::RetryForward(line)).await.unwrap();
    assert!(written.get());
    assert_eq!(news(&mut events), [Told::Line(line, Some(0), Sent)]);
    assert_eq!(record(&vault)["pending"], json!([]));
    let gone = c.command(Command::RetryForward(line)).await;
    assert_eq!(gone, Err(Failure::State));
}

#[tokio::test]
async fn a_retry_checks_everything_again() {
    type Change = fn(&mut t::Message);
    let changed = SourceBar::Changed;
    let cases: [(Change, Option<SourceBar>); 8] = [
        (|_| (), None),
        // Somebody has reacted to it.
        (|m| (m.edit_date, m.edit_hide) = (Some(5), true), None),
        (|m| (m.views, m.forwards) = (Some(700), Some(1)), None),
        (|m| m.edit_date = Some(5), Some(changed)),
        // Nobody sees that it was edited, but the person has confirmed other
        // words, or no picture.
        (
            |m| (m.edit_date, m.edit_hide, m.message) = (Some(5), true, "other".into()),
            Some(changed),
        ),
        (
            |m| (m.edit_date, m.edit_hide, m.media) = (Some(5), true, Some(photo(None))),
            Some(changed),
        ),
        (|m| m.noforwards = true, Some(SourceBar::Protected)),
        (|m| m.ttl_period = Some(60), Some(SourceBar::Timer)),
    ];
    for (case, (change, bar)) in cases.into_iter().enumerate() {
        let vault = Arc::new(TestVault::default());
        let (a, mut events) = account(vault.clone());
        let c = connected(&a, scripted(vec![])).await;
        c.wire.session.checkpoint(vault.as_ref()).unwrap();
        drop(c);
        let kept = json!([stored(9, json!([{"id": 20, "random_id": 1}]))]);
        keep(&vault, kept.clone()).unwrap();
        let mut now = rows([20]);
        change(&mut now[0]);
        let script = match bar {
            Some(_) => scripted(reads(now)),
            None => answering(reads(now)),
        };
        let mut c = restarted(&a, script);
        let result = c.command(Command::RetryForward(9)).await;
        let Some(bar) = bar else {
            assert_eq!(result, Ok(()), "{case}");
            continue;
        };
        let stop = ForwardStop::Message(MessageId(20), bar);
        assert_eq!(result, Err(stop.into()));
        assert_eq!(news(&mut events), [Told::Line(9, None, NotSent(stop))]);
        assert_eq!(record(&vault)["pending"], kept, "{case}");
    }
}

#[tokio::test]
async fn a_hidden_edit_after_an_unknown_answer_is_noticed_without_a_restart() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let shown = rows([20]);
    let mut now = shown.clone();
    now[0].message = "quite another text".into();
    (now[0].edit_date, now[0].edit_hide) = (Some(5), true);
    let answers = scripted(
        [reads(shown.clone()), reads(now)]
            .into_iter()
            .flatten()
            .collect(),
    );
    let sent = Cell::new(false);
    let script: Script = Box::new(move |bytes| {
        if u32::from_le_bytes(bytes[..4].try_into().unwrap()) != FORWARD {
            return answers(bytes);
        }
        assert!(!sent.replace(true));
        Err(RpcFailure::Other(Failure::Server))
    });
    let mut c = connected(&a, script).await;
    let ticket = Arc::new(());
    let unknown = c.command(of_channel(&shown, &ticket)).await;
    assert_eq!(unknown, Err(Failure::Server));
    let Told::Pending(_, line, 1) = news(&mut events)[0] else {
        panic!()
    };
    let result = c.command(Command::RetryForward(line)).await;
    assert_eq!(result, Err(Failure::Changed));
    let stop = ForwardStop::Message(MessageId(20), SourceBar::Changed);
    assert_eq!(news(&mut events), [Told::Line(line, None, NotSent(stop))]);
}

/// The program can start again between the two, so nothing in the digest may
/// come from this run. If a new compiler or a new kind of message changes the
/// number, forwards which wait over that update are refused as changed.
#[test]
fn the_digest_on_the_disk_is_the_same_at_every_start() {
    let raw = own(CHANNEL, 20);
    assert_eq!(digest(9, &raw), 4_854_962_500_711_081_780);
    assert_ne!(digest(9, &raw), digest(10, &raw));
}

#[tokio::test]
async fn a_rest_of_dice_goes_with_the_choice_for_the_whole() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let shown = [own(CHANNEL, 20), dice(CHANNEL, 21)];
    let left = vec![shown[1].clone()];
    let answers = scripted(
        [reads(shown.to_vec()), reads(left)]
            .into_iter()
            .flatten()
            .collect(),
    );
    let writes = Rc::new(Cell::new(0));
    let trace = writes.clone();
    let script: Script = Box::new(move |bytes| {
        let Ok(f) = f::messages::ForwardMessages::from_boxed_bytes(&bytes) else {
            return answers(bytes);
        };
        trace.set(trace.get() + 1);
        assert!(f.drop_author);
        Ok(receipts(&[(f.random_id[0], 33)]))
    });
    let mut c = connected(&a, script).await;
    let ticket = Arc::new(());
    let part = c.command(of_channel(&shown, &ticket)).await;
    assert_eq!(part, Err(Failure::Unconfirmed));
    let Told::Pending(_, line, 2) = news(&mut events)[0] else {
        panic!()
    };
    c.command(Command::RetryForward(line)).await.unwrap();
    assert_eq!(news(&mut events), [Told::Line(line, Some(0), Sent)]);
    assert_eq!(writes.get(), 2);
}

#[tokio::test]
async fn a_stored_date_stays_the_date() {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let now = i32::try_from(now.unwrap().as_secs()).unwrap();
    for (date, goes) in [(now + 86_400, true), (now - 1, false)] {
        let vault = Arc::new(TestVault::default());
        let (a, mut events) = account(vault.clone());
        let c = connected(&a, scripted(vec![])).await;
        c.wire.session.checkpoint(vault.as_ref()).unwrap();
        drop(c);
        let mut kept = stored(9, json!([{"id": 20, "random_id": 1}]));
        kept["options"] = json!({"silent": false, "no_webpage": false, "schedule_date": date});
        keep(&vault, json!([kept])).unwrap();
        let answers = scripted(if goes { reads(rows([20])) } else { vec![] });
        let script: Script = Box::new(move |bytes| {
            let Ok(f) = f::messages::ForwardMessages::from_boxed_bytes(&bytes) else {
                return answers(bytes);
            };
            assert_eq!(f.schedule_date, Some(date));
            Ok(receipts(&[(1, 33)]))
        });
        let mut c = restarted(&a, script);
        let result = c.command(Command::RetryForward(9)).await;
        let late = Failure::Schedule;
        let expected = if goes { Ok(()) } else { Err(late) };
        assert_eq!(result, expected);
        let told = if goes {
            Told::Line(9, Some(0), Sent)
        } else {
            Told::Line(9, None, NotSent(late.into()))
        };
        assert_eq!(news(&mut events), [told]);
    }
}

fn packet(receipts: impl IntoIterator<Item = (i64, i32)>) -> Input {
    let receipt = |(random_id, id)| t::UpdateMessageId { random_id, id }.into();
    let packet = t::Updates {
        updates: receipts.into_iter().map(receipt).collect(),
        date: 99,
        seq: 0,
        users: vec![],
        chats: vec![],
    };
    let packet = e::Updates::Updates(packet).to_bytes();
    Input::Update(Box::new(UpdatesLike::from_bytes(&packet).unwrap()))
}

#[tokio::test]
async fn late_receipts_settle_a_line_with_one_commit() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let row = |id: i32| json!({"id": id, "random_id": id});
    let many: Vec<_> = (1..=100).map(row).collect();
    let text = json!({"peer": 6, "random_id": 142, "text": "old", "reply_to": null});
    let other = stored(901, json!([{"id": 5, "random_id": 200}]));
    let kept = json!([text, stored(900, many.into()), other]);
    keep(&vault, kept.clone()).unwrap();
    let now = t::updates::State {
        date: 100,
        ..state()
    };
    // What a break has kept back comes with the difference.
    let receipt = |id: i32| {
        t::UpdateMessageId {
            random_id: id.into(),
            id: 300 + id,
        }
        .into()
    };
    let late = e::updates::Difference::Difference(t::updates::Difference {
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: (61..=100).map(receipt).collect(),
        chats: vec![],
        users: vec![],
        state: now.into(),
    });
    let difference = f::updates::GetDifference::CONSTRUCTOR_ID;
    let mut c = authorized_fixture(&a, scripted(vec![(difference, Ok(late.to_bytes()))])).await;
    let commits = || vault.commits.load(Ordering::Relaxed);

    // A full disk keeps them all.
    vault.reject.store(true, Ordering::Relaxed);
    let full = Failure::Vault(VaultError::Unavailable);
    let sixty = || (1..=60).map(|id| (id, 400 + id as i32));
    assert_eq!(c.process(packet(sixty())).await, Err(full));
    vault.reject.store(false, Ordering::Relaxed);
    assert_eq!(record(&vault)["pending"], kept);
    let line = c.outbox.lookup(900).unwrap().pending(None);
    assert!(matches!(line, Event::ForwardPending { left: 100, .. }));

    let before = commits();
    c.process(packet(sixty().chain([(7777, 5)]))).await.unwrap();
    assert_eq!(commits(), before + 1);
    assert_eq!(news(&mut events), [Told::Line(900, Some(40), Unknown)]);
    let left = &record(&vault)["pending"][1]["forward"]["rows"];
    assert_eq!(left.as_array().unwrap().len(), 40);
    assert_eq!(left[0], kept[1]["forward"]["rows"][60]);
    // Once more they mean nothing.
    c.process(packet(sixty())).await.unwrap();
    assert_eq!((commits(), news(&mut events)), (before + 1, vec![]));

    let long = UpdatesLike::Updates(e::Updates::TooLong);
    c.process(Input::Update(Box::new(long))).await.unwrap();
    c.process(Input::Deadline).await.unwrap();
    assert_eq!(news(&mut events), [Told::Line(900, Some(0), Sent)]);
    let rest = &record(&vault)["pending"];
    assert_eq!(
        (&rest[0], &rest[1], &rest[2]),
        (&kept[0], &kept[2], &Value::Null)
    );

    // No message has such a number.
    let odd = c.process(packet([(200, 0)])).await;
    assert_eq!(odd, Err(Failure::Protocol));
    assert!(c.outbox.lookup(901).is_some());
}

#[tokio::test]
async fn a_full_outbox_names_twice_as_many_chats_and_takes_no_more() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let kept = |line: i64| {
        let mut item = stored(line, json!([{"id": 20, "random_id": 5000 + line}]));
        item["peer"] = (1000 + line).into();
        item["forward"]["source"] = (2000 + line).into();
        item
    };
    let all: Vec<_> = (1..=128).map(kept).collect();
    let mut outbox = keep(&vault, all.into()).unwrap();
    assert_eq!(outbox.peers().collect::<HashSet<_>>().len(), 256);
    assert_eq!(outbox.bind(Some(6)), Err(Failure::Identity));
    let mut c = connected(&a, scripted(vec![])).await;
    c.outbox.bind(Some(5)).unwrap();
    c.protect_pending().unwrap();
    let ticket = Arc::new(());
    let result = c.command(of_channel(&rows([20]), &ticket)).await;
    assert_eq!(result, Err(Failure::Busy));
    let busy = Told::Outcome(NotSent(Failure::Busy.into()));
    assert_eq!(news(&mut events), [busy]);
}

/// A break in the moment of the write, and the next connection.
#[tokio::test(start_paused = true)]
async fn a_new_connection_shows_the_line_and_repeats_nothing() {
    let (actor, mut events) = account(Arc::new(TestVault::default()));
    let before = live(&actor, scripted(vec![])).await;
    let session = &before.wire.session;
    session.publish(actor.vault.as_ref(), 5).unwrap();
    drop(before);
    let writes = Rc::new(Cell::new(0));
    let trace = writes.clone();
    let (commands, incoming) = mpsc::channel(8);
    let worker = actor.run_with_transport(incoming, move |session, _, _| {
        let reads = scripted(checks());
        let trace = trace.clone();
        let reply = move |bytes: Vec<u8>| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
            f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
            f::updates::GetDifference::CONSTRUCTOR_ID => {
                let empty = t::updates::DifferenceEmpty { date: 6, seq: 3 };
                Ok(e::updates::Difference::Empty(empty).to_bytes())
            }
            FORWARD => {
                trace.set(trace.get() + 1);
                Err(RpcFailure::Other(Failure::Offline))
            }
            _ => reads(bytes),
        };
        Wire::fixture_active(session, Box::new(reply))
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
        while told.len() < 5 {
            told.extend(line(events.recv().await.unwrap()));
        }
        submit(2, Command::Logout).await.unwrap();
        loop {
            match events.recv().await.unwrap() {
                Event::Failed(error) => return (told, error),
                event => assert!(line(event).is_none()),
            }
        }
    };
    let (told, refused) = tokio::select! {
        biased;
        told = window => told,
        () = tokio::time::sleep(Duration::from_secs(3600)) => panic!("nothing happens"),
        result = worker => panic!("the worker ended: {result:?}"),
    };
    let Told::Pending(Some(91), id, 1) = told[0] else {
        panic!("{told:?}")
    };
    let offline = Told::Outcome(NotSent(Failure::Offline.into()));
    let rest = [
        Told::Line(id, None, Unknown),
        Told::Outcome(Unknown),
        offline,
        Told::Pending(None, id, 1),
    ];
    assert_eq!(told[1..], rest);
    // The account cannot be left while it is open.
    assert_eq!((refused, writes.get()), (Failure::Pending, 1));
}
