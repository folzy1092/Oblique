// SPDX-License-Identifier: GPL-3.0-or-later
use super::super::{Auth, Find, fixture};
use super::*;
use oblique_telegram::{
    AccountId, Author, Byline, Event, Extra, Headers, Reply, Scope, Target, TextKind,
};
use std::sync::Arc;

const CHAT: PeerId = PeerId(1);

fn message(id: i32, text: &str) -> Message {
    Message {
        peer: CHAT,
        id: MessageId(id),
        text: text.into(),
        text_kind: TextKind::Plain,
        outgoing: false,
        edited: false,
        date: 1_800_000_000 + id,
        document: None,
        byline: Byline::default(),
        extra: Extra::default(),
    }
}

fn answer(id: i32, to: i32) -> Message {
    let mut row = message(id, "Ответ");
    row.extra.above = Some(Headers::answer(MessageId(to)));
    row
}

fn ids(numbers: impl IntoIterator<Item = i32>) -> impl Iterator<Item = MessageId> {
    numbers.into_iter().map(MessageId)
}

fn model(rows: Vec<Message>) -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 3, 0);
    fixture::history(&mut m, CHAT, None, rows);
    m.commands.clear();
    m
}

impl Model {
    fn asked(&mut self) -> Vec<(u64, Vec<i32>)> {
        let commands = std::mem::take(&mut self.commands);
        let asked = commands.iter().filter_map(|command| match command {
            Command::Answered { request, peer, ids } => {
                assert_eq!(*peer, CHAT);
                Some((*request, ids.iter().map(|id| id.0).collect()))
            }
            _ => None,
        });
        asked.collect()
    }

    /// Asks for one message and returns the number of the request.
    fn ask(&mut self, id: i32) -> u64 {
        self.want_answered(CHAT, ids([id]));
        let asked = self.asked();
        assert_eq!(asked.len(), 1, "{id}");
        asked[0].0
    }

    fn tell(&mut self, request: u64, result: Result<Vec<(i32, Option<Message>)>, Failure>) {
        let answered = |(id, row): (i32, Option<Message>)| {
            (MessageId(id), row.map(|row: Message| row.answered()))
        };
        let result = result.map(|found| found.into_iter().map(answered).collect());
        self.ingest(
            self.scope,
            Event::Answered {
                request,
                peer: CHAT,
                result,
            },
        );
    }

    /// The line of the message, `None` while nobody knows it.
    fn line(&self, id: i32) -> Option<String> {
        match self.timelines[&CHAT].original(MessageId(id)) {
            Original::Unknown => None,
            Original::Gone(_) => Some("-".into()),
            Original::Found(answered) => Some(answered.line.into()),
        }
    }
}

#[test]
fn only_what_nobody_knows_is_asked_for_and_only_once() {
    let mut m = model(vec![message(50, "Загружено")]);
    assert_eq!(m.line(50).unwrap(), "Загружено");
    m.want_answered(CHAT, ids([50]));
    assert!(m.asked().is_empty());

    m.want_answered(CHAT, ids([9, 7, 50, 9]));
    let asked = m.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].1, [7, 9]);
    // One request at a time, also for others.
    m.want_answered(CHAT, ids([7, 9, 11]));
    assert!(m.asked().is_empty());
    assert!(m.line(7).is_none());

    m.tell(
        asked[0].0,
        Ok(vec![(7, Some(message(7, "Семь"))), (9, None)]),
    );
    assert_eq!(m.line(7).unwrap(), "Семь");
    assert_eq!(m.line(9).unwrap(), "-");
    m.want_answered(CHAT, ids([7, 9]));
    assert!(m.asked().is_empty());
    m.want_answered(CHAT, ids([7, 9, 11]));
    assert_eq!(m.asked()[0].1, [11]);
    assert!(m.notice.is_none());
}

#[test]
fn a_request_and_the_memory_are_bounded() {
    let mut m = model(vec![]);
    let mut last = 0;
    while last < LIMIT as i32 + 50 {
        m.want_answered(CHAT, ids(last + 1..last + 1000));
        let (request, asked) = m.asked().remove(0);
        assert_eq!(asked.len(), ANSWERED);
        last = asked[ANSWERED - 1];
        // More than what was asked for is not kept either.
        let more = asked.iter().copied().chain(100_000..100_200);
        let found = more.map(|id| (id, Some(message(id, "Текст"))));
        m.tell(request, Ok(found.collect()));
    }
    let answers = &m.timelines[&CHAT].answers;
    assert_eq!(answers.known.len(), LIMIT);
    assert_eq!(answers.order.len(), LIMIT);
    assert!(m.line(100_000).is_none());
    assert!(m.line(1).is_none());
    assert_eq!(m.line(last).unwrap(), "Текст");
}

#[test]
fn a_failure_is_quiet_and_waits_before_the_next_attempt() {
    let mut m = model(vec![]);
    let request = m.ask(7);
    m.tell(request, Err(Failure::FloodWait(40)));
    assert!(m.notice.is_none() && !m.error);
    assert_eq!(m.auth, Auth::Authorized);
    let wait = m.want_answered(CHAT, ids([7])).unwrap();
    assert!(wait > Duration::from_secs(39) && wait <= Duration::from_secs(41));
    assert!(m.asked().is_empty());
    assert!(m.want_answered(CHAT, ids([])).is_none());

    // The wait grows, but not without an end.
    let over = |m: &mut Model| {
        let now = Some(Instant::now());
        m.timelines.get_mut(&CHAT).unwrap().answers.later = now;
    };
    let mut waits = vec![];
    for _ in 0..9 {
        over(&mut m);
        let request = m.ask(7);
        m.tell(request, Err(Failure::Timeout));
        let wait = m.want_answered(CHAT, ids([7])).unwrap();
        waits.push(wait.as_secs_f32().ceil() as u64);
    }
    assert_eq!(waits, [20, 40, 80, 160, 320, 600, 600, 600, 600]);
    over(&mut m);
    let request = m.ask(7);
    m.tell(request, Ok(vec![(7, Some(message(7, "Семь")))]));
    let request = m.ask(8);
    m.tell(request, Err(Failure::Timeout));
    assert!(m.want_answered(CHAT, ids([8])).unwrap() <= FIRST_WAIT);
}

#[test]
fn an_answer_to_an_earlier_request_changes_nothing() {
    let mut m = model(vec![]);
    let old = m.ask(7);
    m.reset_history(Some(CHAT));
    m.asked();
    fixture::history(&mut m, CHAT, None, vec![]);
    let new = m.ask(7);
    m.tell(old, Ok(vec![(7, Some(message(7, "Старое")))]));
    m.tell(old, Err(Failure::Offline));
    assert!(m.line(7).is_none());
    m.want_answered(CHAT, ids([7]));
    assert!(m.asked().is_empty());
    m.tell(new, Ok(vec![(7, Some(message(7, "Новое")))]));
    assert_eq!(m.line(7).unwrap(), "Новое");
}

#[test]
fn a_gap_and_the_end_of_a_session_forget_everything() {
    let known = || {
        let mut m = model(vec![answer(50, 7)]);
        let request = m.ask(7);
        m.tell(request, Ok(vec![(7, Some(message(7, "Семь")))]));
        assert!(m.line(7).is_some());
        m.want_answered(CHAT, ids([8]));
        m
    };
    let mut m = known();
    m.reset_history(Some(CHAT));
    assert!(m.line(7).is_none());
    assert!(m.asked().is_empty());

    // A lock, a sign-out and a change of the account begin a new model.
    let mut m = known();
    m.ingest(m.scope, Event::Auth(Auth::Login));
    assert!(m.timelines.is_empty());
    m.want_answered(CHAT, ids([7]));
    assert!(m.asked().is_empty());
}

#[test]
fn nothing_is_asked_for_without_a_session() {
    let mut m = model(vec![]);
    m.auth = Auth::Offline;
    m.want_answered(CHAT, ids([7]));
    assert!(m.asked().is_empty());
    m.auth = Auth::Authorized;
    m.ask(7);
}

#[test]
fn edits_and_deletions_reach_the_header() {
    let mut m = model(vec![answer(50, 7), answer(51, 30), message(60, "Есть")]);
    let request = m.ask(7);
    m.tell(request, Ok(vec![(7, Some(message(7, "Было")))]));
    m.ingest(m.scope, Event::Message(message(7, "Стало")));
    m.timelines.get_mut(&CHAT).unwrap().rows.pop_front();
    assert_eq!(m.line(7).unwrap(), "Стало");
    // The history can forget its oldest rows again.
    let t = m.timelines.get_mut(&CHAT).unwrap();
    t.page(CHAT, vec![message(7, "Снова другое")]);
    t.rows.pop_front();
    assert_eq!(m.line(7).unwrap(), "Снова другое");

    // Of those which nothing here names, nothing is noted.
    let deleted = Event::Deleted {
        peer: Some(CHAT),
        ids: ids([7, 30, 31, 60]).collect(),
    };
    m.ingest(m.scope, deleted);
    assert_eq!(m.line(7).unwrap(), "-");
    assert_eq!(m.line(30).unwrap(), "-");
    assert!(m.line(31).is_none());
    assert!(m.line(60).is_none());
    m.want_answered(CHAT, ids([7, 30]));
    assert!(m.asked().is_empty());
}

/// The question was on its way when the message was deleted.
#[test]
fn a_late_answer_does_not_bring_a_deleted_message_back() {
    for late in [None, Some(message(7, "Было"))] {
        let mut m = model(vec![answer(50, 7)]);
        let request = m.ask(7);
        let deleted = Event::Deleted {
            peer: Some(CHAT),
            ids: vec![MessageId(7)],
        };
        m.ingest(m.scope, deleted);
        m.tell(request, Ok(vec![(7, late)]));
        let original = m.timelines[&CHAT].original(MessageId(7));
        assert!(matches!(original, Original::Gone(Gone::Removed)));
    }
}

#[test]
fn a_line_does_not_outlive_its_disappearing_message() {
    let mut m = model(vec![answer(50, 7)]);
    m.clock.set(1_800_000_000, Instant::now());
    let request = m.ask(7);
    let mut row = message(7, "Исчезнет");
    row.extra.expires = Some(1_800_000_060);
    m.tell(request, Ok(vec![(7, Some(row))]));
    m.expire();
    assert_eq!(m.line(7).unwrap(), "Исчезнет");
    m.clock.set(1_800_000_061, Instant::now());
    m.expire();
    assert_eq!(m.line(7).unwrap(), "-");
}

#[test]
fn a_sent_answer_has_its_header_at_once_and_keeps_it() {
    let mut m = model(vec![message(50, "Вопрос")]);
    m.primary = Some(CHAT);
    m.ingest(
        m.scope,
        Event::Pending {
            peer: CHAT,
            request: None,
            random_id: 5,
            text: "Ответ".into(),
            reply_to: Some(MessageId(50)),
            options: Default::default(),
        },
    );
    assert_eq!(m.pending[0].reply_to, Some(MessageId(50)));
    m.ingest(
        m.scope,
        Event::Sent {
            peer: CHAT,
            random_id: 5,
            id: MessageId(51),
        },
    );
    let above = |m: &Model| m.timelines[&CHAT].rows.back().unwrap().extra.answers();
    assert_eq!(above(&m), Some(MessageId(50)));
    m.ingest(
        m.scope,
        Event::SentAt {
            peer: CHAT,
            id: MessageId(51),
            date: 1_800_000_100,
            byline: Byline::default(),
            marks: Default::default(),
        },
    );
    assert_eq!(above(&m), Some(MessageId(50)));
}

#[test]
fn an_update_without_users_keeps_the_name_for_the_header() {
    let named = |name: &str| {
        let mut row = message(50, "Вопрос");
        let author = |name: &str| Author {
            name: name.into(),
            color: 3,
        };
        row.byline.group = 9;
        row.byline.speaker = Some(author(name));
        row
    };
    let mut m = model(vec![named("Анна")]);
    let name = |m: &Model| match m.timelines[&CHAT].original(MessageId(50)) {
        Original::Found(answered) => answered.author.unwrap().name.to_string(),
        _ => unreachable!(),
    };
    m.ingest(m.scope, Event::Message(named("")));
    assert_eq!(name(&m), "Анна");
    m.ingest(m.scope, Event::Message(named("Вера")));
    assert_eq!(name(&m), "Вера");
}

#[test]
fn an_answered_message_is_shown_without_a_search() {
    let mut m = model(vec![answer(50, 7)]);
    m.primary = Some(CHAT);
    m.find(CHAT, Find::Answered(MessageId(7)));
    let Some(Command::SearchContext {
        request, around, ..
    }) = m.commands.pop()
    else {
        panic!("nothing is asked for");
    };
    assert_eq!(around, MessageId(7));
    let page = |request, rows| Event::Search {
        peer: CHAT,
        request,
        next: None,
        messages: rows,
    };
    m.ingest(
        m.scope,
        page(request, vec![message(8, "После"), message(7, "Семь")]),
    );
    let search = &m.timelines[&CHAT].search;
    assert!(search.answered());
    assert_eq!(search.context, Some(MessageId(7)));
    assert_eq!(search.neighbors[0].id, MessageId(7));
    // Somebody reads it, so an edit renews it. A deletion closes it.
    m.ingest(m.scope, Event::Message(message(7, "Другое")));
    let search = &m.timelines[&CHAT].search;
    assert!(search.answered() && search.neighbors[0].text == "Другое");
    let deleted = Event::Deleted {
        peer: Some(CHAT),
        ids: vec![MessageId(7)],
    };
    m.ingest(m.scope, deleted);
    let search = &m.timelines[&CHAT].search;
    assert!(!search.answered() && search.context.is_none());
    assert_eq!(m.notice.take().as_deref(), Some(GONE));

    // The server does not show it, so the header has to say the same.
    m.find(CHAT, Find::Answered(MessageId(5)));
    let request = m.next_request;
    m.ingest(m.scope, page(request, vec![message(8, "После")]));
    assert_eq!(m.line(5).unwrap(), "-");
    assert_eq!(m.notice.as_deref(), Some(GONE));
    assert!(!m.timelines[&CHAT].search.answered());

    m.find(CHAT, Find::Answered(MessageId(9)));
    let request = m.next_request;
    let failed = Event::SearchFailed {
        peer: CHAT,
        request,
        error: Failure::Timeout,
    };
    m.ingest(m.scope, failed);
    let search = &m.timelines[&CHAT].search;
    assert!(search.answered());
    assert!(search.retry == Some(Find::Answered(MessageId(9))));
}

/// The page was on its way when they were deleted.
#[test]
fn a_late_page_does_not_show_a_deleted_message() {
    let mut m = model(vec![answer(50, 7), message(60, "Есть")]);
    m.primary = Some(CHAT);
    for (id, named) in [(7, true), (5, false)] {
        m.find(CHAT, Find::Answered(MessageId(id)));
        let request = m.next_request;
        let deleted = Event::Deleted {
            peer: Some(CHAT),
            ids: vec![MessageId(id)],
        };
        m.ingest(m.scope, deleted);
        let page = Event::Search {
            peer: CHAT,
            request,
            next: None,
            messages: vec![message(id + 1, "Рядом"), message(id, "Удалено")],
        };
        m.ingest(m.scope, page);
        let search = &m.timelines[&CHAT].search;
        assert!(!search.answered() && search.neighbors.is_empty(), "{named}");
        assert_eq!(m.notice.take().as_deref(), Some(GONE));
        assert_eq!(m.line(id).unwrap(), "-");
    }
}

#[test]
fn a_message_of_another_chat_is_never_asked_for() {
    let mut row = message(50, "Ответ");
    let to = Target::Elsewhere(Answered {
        author: None,
        origin: None,
        outgoing: false,
        line: "Сообщение из другого чата".into(),
        people: false,
        expires: None,
    });
    row.extra.above = Some(Arc::new(Headers {
        reply: Some(Reply {
            to,
            quote: None,
            spare: false,
        }),
        ..Default::default()
    }));
    assert!(row.extra.answers().is_none());
}

/// The words stay on the screen, and the new connection is asked for them.
#[test]
fn a_break_asks_again_for_what_can_have_changed() {
    let rows = vec![answer(50, 7), answer(51, 8), answer(52, 9), answer(53, 6)];
    let mut m = model(rows);
    m.want_answered(CHAT, ids([7, 8, 9]));
    let request = m.asked().remove(0).0;
    let known = vec![(7, Some(message(7, "Было"))), (8, None), (9, None)];
    m.tell(request, Ok(known));
    let deleted = Event::Deleted {
        peer: Some(CHAT),
        ids: vec![MessageId(9)],
    };
    m.ingest(m.scope, deleted);
    m.want_answered(CHAT, ids([6]));
    let lost = m.asked().remove(0).0;

    m.ingest(m.scope, Event::Repairing);
    assert_eq!(m.line(7).unwrap(), "Было");
    m.want_answered(CHAT, ids([6, 7, 8, 9]));
    assert!(m.asked().is_empty());

    m.ingest(m.scope, Event::Auth(Auth::Authorized));
    // This connection has not described the chat yet.
    m.want_answered(CHAT, ids([6, 7, 8, 9]));
    assert!(m.asked().is_empty());
    m.untold.clear();
    m.want_answered(CHAT, ids([6, 7, 8, 9]));
    let (request, asked) = m.asked().remove(0);
    assert_eq!(asked, [6, 7, 8]);
    m.tell(lost, Ok(vec![(6, Some(message(6, "Поздно")))]));
    assert!(m.line(6).is_none());
    assert_eq!(m.line(7).unwrap(), "Было");
    let t = &m.timelines[&CHAT];
    assert!(matches!(t.told_original(MessageId(7)), Original::Unknown));
    m.tell(request, Ok(vec![(6, None), (7, None), (8, None)]));
    assert_eq!(m.line(7).unwrap(), "-");
    m.want_answered(CHAT, ids([6, 7, 8, 9]));
    assert!(m.asked().is_empty());
}
