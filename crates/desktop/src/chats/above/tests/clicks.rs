// SPDX-License-Identifier: GPL-3.0-or-later
//! The way from an answer to its message, and what else is open meanwhile.
use super::*;
use crate::{chat_keys, model::Find};

const OLD: &str = "Давний вопрос";

impl Stand {
    fn contexts(&mut self) -> Vec<u64> {
        let commands = std::mem::take(&mut self.m.commands);
        let around = commands.iter().filter_map(|command| match command {
            Command::SearchContext {
                request, around, ..
            } if around.0 % 1000 == 7 => Some(*request),
            _ => None,
        });
        around.collect()
    }

    fn found_page(&mut self, request: u64, rows: Vec<Message>) {
        let page = Network::Search {
            peer: PEER,
            request,
            next: None,
            messages: rows,
        };
        self.m.ingest(self.m.scope, page);
        self.rest();
    }

    fn told_message(&mut self, row: Message) {
        self.m.ingest(self.m.scope, Network::Message(row));
        self.rest();
    }

    pub(super) fn enter(&mut self, repeat: bool) {
        self.draw(vec![Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers: Modifiers::NONE,
        }]);
    }

    fn search_open(&self) -> bool {
        chat_keys::search_open(&self.ctx, self.m.scope, PEER)
    }
}

/// An answer to a message which is known but not loaded.
fn unloaded() -> Stand {
    let mut x = Stand::new(vec![answer(50, 7, None), message(51, "Строка")]);
    x.tell(vec![(7, Some(message(7, OLD)))]);
    x.m.commands.clear();
    x
}

fn neighbours() -> Vec<Message> {
    vec![message(8, "Рядом"), message(7, OLD)]
}

/// The message with its neighbours above the conversation.
fn shown() -> Stand {
    let mut x = unloaded();
    x.click(OLD);
    let request = x.contexts()[0];
    x.found_page(request, neighbours());
    assert!(x.text("Рядом").is_some());
    x
}

#[test]
fn a_held_key_and_impatient_clicks_ask_once() {
    let mut held = unloaded();
    let at = held.texts(OLD).pop().unwrap().center();
    let focused = (0..60).any(|_| {
        held.key(Key::Tab);
        let id = held.ctx.memory(|mem| mem.focused());
        let rect = id.and_then(|id| held.ctx.read_response(id)).map(|r| r.rect);
        rect.is_some_and(|rect| rect.contains(at) && rect.height() < 45.)
    });
    assert!(focused);
    for repeat in 0..30 {
        held.enter(repeat > 0);
    }
    let mut clicked = unloaded();
    for _ in 0..3 {
        clicked.click(OLD);
        for _ in 0..12 {
            clicked.draw(vec![]);
        }
    }
    for x in [&mut held, &mut clicked] {
        let asked = x.contexts();
        assert_eq!(asked.len(), 1);
        x.found_page(asked[0], neighbours());
        assert!(x.text("Рядом").is_some());
        // It is there already.
        x.m.find(PEER, Find::Answered(MessageId(7)));
        assert!(x.contexts().is_empty() && x.text("Рядом").is_some());
    }
}

#[test]
fn an_unsent_answer_shows_its_own_words_and_asks_for_the_others() {
    let mut x = Stand::new(vec![message(50, "Строка")]);
    let pending = Network::Pending {
        peer: PEER,
        request: None,
        random_id: 5,
        text: "Уже иду".into(),
        reply_to: Some(MessageId(7)),
        options: Default::default(),
    };
    x.m.ingest(x.m.scope, pending);
    x.rest();
    let line = |shown: &str| format!("Ожидает подтверждения  Уже иду · ответ на «{shown}»");
    assert!(x.text(&line(WAITING)).is_some());
    x.tell(vec![(7, Some(message(7, OLD)))]);
    assert!(x.text(&line("Анна: Давний вопрос")).is_some());
    assert!(x.asked().is_empty());
}

#[test]
fn impatient_clicks_on_one_place_cancel_nothing() {
    // The header lies where the panel with its button appears.
    let mut tried = 0;
    for skip in (0..40).step_by(8) {
        for dx in [4., 20., 40., 60., 80.] {
            let mut x = Stand::long(vec![answer(20, 1007, None)]);
            let t = x.m.timelines.get_mut(&PEER).unwrap();
            t.begin_at(MessageId(20));
            t.anchor = Some((MessageId(20), skip as f32));
            x.rest();
            x.tell(vec![(1007, Some(message(1007, OLD)))]);
            let Some(rect) = x.text(OLD) else { continue };
            let at = pos2(rect.left() + dx, rect.center().y);
            x.draw(vec![Event::PointerMoved(at)]);
            for _ in 0..4 {
                x.at(at, PointerButton::Primary);
                x.draw(vec![]);
                assert!(x.m.timelines[&PEER].finding, "{skip} {dx}");
            }
            tried += 1;
        }
    }
    assert!(tried > 10);
}

#[test]
fn a_click_answers_the_header_as_well() {
    let mut x = Stand::new(vec![answer(50, 7, None), message(51, "Строка")]);
    let (request, _) = x.asked().remove(0);
    let failed = Network::Answered {
        request,
        peer: PEER,
        result: Err(oblique_telegram::Failure::Timeout),
    };
    x.m.ingest(x.m.scope, failed);
    x.rest();
    x.click(WAITING);
    let request = x.contexts()[0];
    x.found_page(request, neighbours());
    assert!(x.text(WAITING).is_none() && x.texts(OLD).len() == 2);
}

#[test]
fn a_search_goes_on_behind_an_answered_message() {
    let searching = |rows, known: Option<Message>| {
        let mut x = Stand::long(rows);
        if let Some(row) = known {
            x.tell(vec![(row.id.0, Some(row))]);
        }
        chat_keys::show_search(&x.ctx, x.m.scope, PEER, true);
        x.rest();
        x.m.timelines.get_mut(&PEER).unwrap().query = "строка".into();
        x.m.commands.clear();
        x.m.find(PEER, Find::First);
        let Some(Command::Search { request, .. }) = x.m.commands.pop() else {
            panic!()
        };
        let hits = [20, 21].map(|id| message(id, &format!("Строка {id}")));
        x.found_page(request, hits.into());
        assert!(x.text("Найдено 2").is_some());
        x
    };
    let mut x = searching(vec![message(5, "Вопрос"), answer(60, 5, None)], None);
    x.click("Вопрос");
    x.rest();
    assert_eq!(x.found(), Some(5));
    assert!(x.search_open() && x.text("Найдено 2").is_some());

    let mut x = searching(vec![answer(60, 1007, None)], Some(message(1007, OLD)));
    for button in ["Отмена", "К результатам"] {
        x.time += 1.;
        x.click(OLD);
        let request = x.contexts()[0];
        if button != "Отмена" {
            x.found_page(request, vec![message(1007, OLD)]);
        }
        x.time += 1.;
        x.rest();
        x.click(button);
        x.rest();
        assert!(x.search_open() && x.text("Найдено 2").is_some(), "{button}");
    }
}

#[test]
fn results_on_their_way_come_behind_an_answered_message() {
    // Whether the results or the answered message come first, or no message.
    for (first, button) in [
        ("results", "К результатам"),
        ("message", "Закрыть"),
        ("nothing", "Отмена"),
        ("gone", ""),
        ("refusal", "Закрыть"),
    ] {
        let mut x = Stand::long(vec![answer(60, 1007, None)]);
        x.tell(vec![(1007, Some(message(1007, OLD)))]);
        chat_keys::show_search(&x.ctx, x.m.scope, PEER, true);
        x.m.timelines.get_mut(&PEER).unwrap().query = "строка".into();
        x.m.commands.clear();
        x.m.find(PEER, Find::First);
        let Some(Command::Search { request, .. }) = x.m.commands.pop() else {
            panic!()
        };
        x.rest();
        let hits = [20, 21].map(|id| message(id, &format!("Строка {id}")));
        x.click(OLD);
        let context = x.contexts()[0];
        if first == "results" {
            x.found_page(request, hits.clone().into());
            assert!(x.m.timelines[&PEER].finding);
        }
        match first {
            "results" | "message" => {
                x.found_page(context, vec![message(1007, OLD)]);
                assert!(x.texts(OLD).len() == 2);
            }
            "gone" => x.found_page(context, vec![message(1006, "Рядом")]),
            "refusal" => {
                let refused = Network::SearchFailed {
                    peer: PEER,
                    request: context,
                    error: oblique_telegram::Failure::Timeout,
                };
                x.m.ingest(x.m.scope, refused);
            }
            _ => (),
        }
        x.time += 1.;
        x.rest();
        if !button.is_empty() {
            x.click(button);
            x.rest();
        }
        if first != "results" {
            assert!(x.m.timelines[&PEER].finding, "{first}");
            x.found_page(request, hits.into());
        }
        assert!(x.search_open() && x.text("Найдено 2").is_some(), "{first}");
    }
}

#[test]
fn a_shown_message_follows_its_edits_and_goes_with_a_word() {
    let mut x = shown();
    let mut edited = message(7, "Новый вопрос");
    edited.edited = true;
    x.told_message(edited.clone());
    // In the panel and in the header.
    assert!(x.texts(OLD).is_empty() && x.texts("Новый вопрос").len() >= 2);
    assert!(x.text("Рядом").is_some() && x.m.notice.is_none());
    let deleted = Network::Deleted {
        peer: Some(PEER),
        ids: vec![MessageId(7)],
    };
    x.m.ingest(x.m.scope, deleted);
    x.rest();
    assert!(x.text("Рядом").is_none() && x.text(GONE).is_some());
    assert_eq!(x.m.notice.as_deref(), Some(answered::GONE));
}

#[test]
fn the_word_about_a_deletion_disturbs_nobody() {
    for warned in [false, true] {
        let mut x = shown();
        if warned {
            x.m.warn("Сообщение не отправлено.");
        } else {
            x.m.open(PeerId(2));
            x.m.notice = None;
        }
        let before = x.m.notice.clone();
        let deleted = Network::Deleted {
            peer: Some(PEER),
            ids: vec![MessageId(7)],
        };
        x.m.ingest(x.m.scope, deleted);
        assert_eq!((&x.m.notice, x.m.error), (&before, warned));
        assert!(!x.m.timelines[&PEER].search.answered());
    }
}

/// Nobody else has this row.
#[test]
fn a_timer_which_comes_with_an_edit_is_watched() {
    for id in [7, 8] {
        let mut x = shown();
        let t = x.m.timelines.get_mut(&PEER).unwrap();
        (t.end, t.before) = (false, Some(MessageId(50)));
        let start = std::time::Instant::now();
        x.m.clock.set(1_800_000_000, start);
        x.told_message(message(51, "Строка"));
        x.m.dialogs[0].top_message = MessageId(51);
        let mut row = message(id, "Исчезнет");
        row.edited = true;
        row.extra.expires = Some(1_800_000_060);
        x.told_message(row);
        assert!(x.text("Исчезнет").is_some());
        x.m.clock.set(1_800_000_100, start);
        x.m.expire();
        x.rest();
        assert!(x.text("Исчезнет").is_none(), "{id}");
    }
}

#[test]
fn a_kept_answer_is_sent_when_its_message_is_known() {
    for (found, sent) in [(Some(message(50, "Строка")), true), (None, false)] {
        let mut x = Stand::new(vec![message(50, "Строка"), message(51, "Ещё")]);
        let ctx = x.ctx.clone();
        x.m.drafts_ready = true;
        x.m.update_composer(&ctx, PEER, "Мой ответ".into());
        x.m.replies.insert(PEER, MessageId(50));
        let dialogs = x.m.dialogs.clone();
        for auth in [
            oblique_telegram::Auth::Offline,
            oblique_telegram::Auth::Authorized,
        ] {
            x.m.ingest(x.m.scope, Network::Auth(auth));
        }
        let list = Network::Dialogs {
            archived: false,
            dialogs,
            more: false,
        };
        x.m.ingest(x.m.scope, list);
        x.m.open(PEER);
        // The first page is newer than the answered message.
        x.m.commands.clear();
        let rows = (60..80).map(|n| message(n, &format!("Новое {n}")));
        fixture::history(&mut x.m, PEER, None, rows.collect());
        x.rest();
        let sends = |x: &mut Stand| {
            x.m.request_send(PEER);
            let send = |c: &Command| matches!(c, Command::Send { .. });
            x.m.commands.iter().any(send)
        };
        assert!(!sends(&mut x));
        assert!(x.m.notice.as_ref().unwrap().contains("ещё загружается"));
        x.tell(vec![(50, found)]);
        assert_eq!(sends(&mut x), sent);
    }
}

/// Two messages of Pyotr and Maria, forwarded together by Anna.
#[test]
fn a_copied_conversation_keeps_its_names() {
    let mut words = forwarded(10, "Пётр");
    words.text = "Слова Петра".into();
    let mut copy = answer(11, 10, None);
    let mut headers = Headers::clone(copy.extra.above.as_ref().unwrap());
    headers.forward = Some(person("Мария", 2));
    headers.copied = true;
    copy.extra.above = Some(Arc::new(headers));
    let mut x = Stand::new(vec![words, copy, answer(12, 10, None)]);
    x.rest();
    let label = |name: &str| format!("Ответ на сообщение. {name}: Слова Петра");
    assert!(x.nodes.iter().any(|(_, n, _)| *n == label("Пётр")));
    // Anna has written nothing of that, but she is the one who is answered.
    assert!(x.nodes.iter().any(|(_, n, _)| *n == label("Анна")));
}

/// There the name of the bubble says already who has written it.
#[test]
fn saved_messages_keep_the_names_as_well() {
    let mut words = forwarded(10, "Пётр");
    words.text = "Слова Петра".into();
    let mut copy = answer(11, 10, None);
    let mut headers = Headers::clone(copy.extra.above.as_ref().unwrap());
    headers.copied = true;
    copy.extra.above = Some(Arc::new(headers));
    let x = Stand::new(vec![words, copy]);
    let label = "Ответ на сообщение. Пётр: Слова Петра";
    assert!(x.nodes.iter().any(|(_, n, _)| n == label));
}

/// The page of results is another list, but the message stands before it.
#[test]
fn results_behind_an_answered_message_do_not_move_it() {
    let mut x = Stand::long(vec![answer(60, 1007, None)]);
    x.tell(vec![(1007, Some(message(1007, OLD)))]);
    chat_keys::show_search(&x.ctx, x.m.scope, PEER, true);
    x.m.timelines.get_mut(&PEER).unwrap().query = "строка".into();
    x.m.commands.clear();
    x.m.find(PEER, Find::First);
    let Some(Command::Search { request, .. }) = x.m.commands.pop() else {
        panic!()
    };
    x.rest();
    x.click(OLD);
    let context = x.contexts()[0];
    let near = |id| message(id, &format!("Рядом {id} ").repeat(25));
    let mut around: Vec<_> = (1000..1015).map(near).collect();
    around[7] = message(1007, OLD);
    x.found_page(context, around);
    for _ in 0..20 {
        x.draw(vec![]);
    }
    let places = x.texts(OLD);
    assert_eq!(places.len(), 2);
    x.found_page(request, vec![message(20, "Строка 20")]);
    for _ in 0..20 {
        x.draw(vec![]);
    }
    assert_eq!(x.texts(OLD), places);
}

/// Nobody has seen the page which came behind the message.
#[test]
fn a_page_behind_an_answered_message_begins_at_its_top() {
    let mut x = Stand::long(vec![answer(60, 1007, None)]);
    x.tell(vec![(1007, Some(message(1007, OLD)))]);
    chat_keys::show_search(&x.ctx, x.m.scope, PEER, true);
    x.m.timelines.get_mut(&PEER).unwrap().query = "строка".into();
    let ask = |x: &mut Stand, find| {
        x.m.commands.clear();
        x.m.find(PEER, find);
        let Some(Command::Search { request, .. }) = x.m.commands.pop() else {
            panic!()
        };
        x.rest();
        request
    };
    let page = |ids: std::ops::Range<i32>| ids.map(|id| message(id, &format!("Найдено {id}")));
    let first = ask(&mut x, Find::First);
    let found = Network::Search {
        peer: PEER,
        request: first,
        next: Some(MessageId(400)),
        messages: page(400..430).collect(),
    };
    x.m.ingest(x.m.scope, found);
    x.rest();
    let at = x.text("Найдено 428").unwrap().center();
    x.draw(vec![Event::PointerMoved(at)]);
    let turn = Event::MouseWheel {
        unit: eframe::egui::MouseWheelUnit::Point,
        delta: vec2(0., -300.),
        source: eframe::egui::MouseWheelSource::Unknown,
        phase: eframe::egui::TouchPhase::Move,
        modifiers: Default::default(),
    };
    x.draw(vec![turn]);
    x.rest();
    assert!(x.text("Найдено 429").is_none());
    let second = ask(&mut x, Find::Older);
    x.click(OLD);
    let context = x.contexts()[0];
    x.found_page(second, page(370..400).collect());
    let refused = Network::SearchFailed {
        peer: PEER,
        request: context,
        error: oblique_telegram::Failure::Timeout,
    };
    x.m.ingest(x.m.scope, refused);
    x.rest();
    assert!(x.text("Найдено 399").is_some());
}
