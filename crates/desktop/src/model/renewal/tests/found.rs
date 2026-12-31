// SPDX-License-Identifier: GPL-3.0-or-later
//! What was found before a break: the panel, its links and its photographs.
use super::*;
use crate::model::Find;
use oblique_telegram::{Mark, Marks, Style};

const OLD: MessageId = MessageId(7);

/// The rows of a request of the panel, or of the page of results.
fn find(s: &mut Stand) -> Vec<(u64, Option<i32>, Option<MessageId>)> {
    let mut asked = vec![];
    s.m.commands.retain(|command| match command {
        Command::SearchContext {
            request, around, ..
        } => {
            asked.push((*request, Some(around.0), None));
            false
        }
        Command::Search {
            request, before, ..
        } => {
            asked.push((*request, None, *before));
            false
        }
        _ => true,
    });
    asked
}

/// Telegram answers with what it has now.
fn answer(s: &mut Stand, request: u64, ids: impl IntoIterator<Item = i32>) {
    let rows = ids.into_iter().filter_map(|id| s.server.get(&id).cloned());
    let page = Reply::Search {
        peer: PEER,
        request,
        next: None,
        messages: rows.collect(),
    };
    s.m.ingest(s.m.scope, page);
}

fn panel(s: &mut Stand) -> Vec<String> {
    let rows = s.t().search.neighbors.iter();
    rows.map(|row| row.text.clone()).collect()
}

/// The panel with an answered message which is far above the loaded rows.
fn opened() -> Stand {
    let mut s = stand(300);
    s.m.find(PEER, Find::Answered(OLD));
    let asked = find(&mut s);
    assert_eq!((asked.len(), asked[0].1), (1, Some(7)));
    answer(&mut s, asked[0].0, 1..12);
    s.rest();
    assert_eq!(panel(&mut s).len(), 11);
    s
}

#[test]
fn the_panel_shows_the_answered_message_as_it_is_after_the_break() {
    for deleted in [true, false] {
        let mut s = opened();
        s.cut();
        assert_eq!(panel(&mut s).len(), 11, "it can still be read");
        if deleted {
            s.server.remove(&7);
        } else {
            s.server.get_mut(&7).unwrap().text = "Новые слова".into();
        }
        s.back(0);
        let asked = find(&mut s);
        assert_eq!((asked.len(), asked[0].1), (1, Some(7)));
        // Until the answer it stays, and nothing moves.
        s.rest();
        assert_eq!(panel(&mut s).len(), 11);
        answer(&mut s, asked[0].0, 1..12);
        assert!(!s.t().search.center);
        let rows = panel(&mut s);
        assert_eq!(rows.is_empty(), deleted);
        assert_eq!(rows.iter().any(|text| text == "Новые слова"), !deleted);
        let gone = s.m.notice.as_deref() == Some(crate::model::answered::GONE);
        assert_eq!(gone, deleted);
        assert!(!s.t().finding);
    }
}

#[test]
fn found_messages_are_looked_up_again_after_each_return() {
    let mut s = stand(300);
    s.t().query = "слово".into();
    s.m.find(PEER, Find::First);
    let request = find(&mut s)[0].0;
    answer(&mut s, request, [5, 7, 9]);
    s.cut();
    s.server.remove(&7);
    s.back(0);
    // Another break comes before the answer.
    assert_eq!(find(&mut s).len(), 1);
    assert!(s.t().results.len() == 3 && s.t().finding);
    s.cut();
    assert!(!s.t().finding && s.t().search.retry.is_none());
    s.back(0);
    let asked = find(&mut s);
    assert_eq!((asked.len(), asked[0].1, asked[0].2), (1, None, None));
    answer(&mut s, asked[0].0, [5, 7, 9]);
    let ids: Vec<_> = s.t().results.iter().map(|row| row.id.0).collect();
    assert!(ids == [9, 5] && !s.t().finding);
}

#[test]
fn results_behind_an_answered_message_are_looked_up_as_well() {
    let mut s = stand(300);
    s.t().query = "слово".into();
    s.m.find(PEER, Find::First);
    let request = find(&mut s)[0].0;
    answer(&mut s, request, [5, 7, 9]);
    s.m.find(PEER, Find::Around(MessageId(9)));
    let request = find(&mut s)[0].0;
    answer(&mut s, request, 1..12);
    s.cut();
    s.server.remove(&5);
    s.server.remove(&9);
    s.back(0);
    let asked = find(&mut s);
    assert_eq!(asked.len(), 2);
    answer(&mut s, asked[1].0, [5, 7, 9]);
    answer(&mut s, asked[0].0, 1..12);
    let ids: Vec<_> = s.t().results.iter().map(|row| row.id.0).collect();
    assert!(ids == [7] && s.t().search.unavailable);
    assert!(panel(&mut s).is_empty() && !s.t().finding);
}

#[test]
fn what_has_to_wait_for_the_connection_or_the_chat_says_so() {
    let mut s = stand(300);
    s.t().query = "слово".into();
    let says = |s: &mut Stand, words: &str| {
        for intent in [Find::First, Find::Answered(OLD)] {
            s.m.notice = None;
            s.m.find(PEER, intent);
            assert!(find(s).is_empty());
            assert!(s.m.notice.as_deref().unwrap().starts_with(words));
        }
    };
    s.cut();
    says(&mut s, "Нет соединения.");
    s.m.ingest(s.m.scope, Reply::Auth(Auth::Authorized));
    says(&mut s, "Чат ещё не обновлён.");
}

#[test]
fn a_press_on_a_message_which_has_to_wait_says_so() {
    let mut s = stand(300);
    let mut row = message(299);
    row.text = "Опрос · Открыть".into();
    row.text_kind = TextKind::Poll;
    s.t().upsert(row);
    s.rest();
    s.cut();
    s.rest();
    s.click("Опрос · Открыть");
    s.frame(vec![]);
    assert!(s.m.poll.is_none());
    let told = s.m.notice.as_deref();
    assert!(told.is_some_and(|told| told.starts_with("Нет соединения.")));
}

/// A message with a link whose words are not its address.
fn linked(style: Style, text: &str) -> Message {
    let mut row = message(299);
    row.text = text.into();
    row.text_kind = TextKind::Formatted;
    row.extra.marks = Marks::lab(vec![Mark::lab(0..row.text.len(), style)]);
    row
}

#[test]
fn a_link_of_an_old_copy_opens_like_its_text_is_read() {
    let mut s = stand(300);
    let row = linked(Style::Address, "https://example.org/a");
    s.t().upsert(row.clone());
    s.server.insert(299, row);
    s.rest();
    let opens = |s: &mut Stand| {
        s.rest();
        s.click("https://example.org/a");
        s.m.notice = None;
        // The stand opens nothing, but it says that it was asked to.
        let ctx = s.ctx.clone();
        chats::links::open_chosen(&ctx, &mut s.m, true);
        s.m.notice.take().is_some()
    };
    assert!(opens(&mut s));
    s.cut();
    assert!(opens(&mut s));
    s.back(600);
    s.serve_all();
    assert!(!s.m.confirmed(PEER, MessageId(299)) && opens(&mut s));
}

#[test]
fn the_keyboard_goes_back_when_the_break_closes_a_question() {
    let key = |s: &mut Stand, key| {
        for pressed in [true, false] {
            s.frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Default::default(),
            }]);
        }
    };
    let mut s = stand(300);
    let row = linked(Style::Hidden("https://example.org/b".into()), "сюда");
    s.t().upsert(row);
    s.rest();
    let at = s.find("сюда").unwrap();
    let mut row = None;
    for _ in 0..200 {
        key(&mut s, egui::Key::Tab);
        let id = s.ctx.memory(|mem| mem.focused());
        let area = id.and_then(|id| s.ctx.read_response(id)).map(|r| r.rect);
        if area.is_some_and(|area| area.contains(at) && area.height() < 80.) {
            row = id;
            break;
        }
    }
    assert!(row.is_some(), "the keyboard reaches the message");
    key(&mut s, egui::Key::Enter);
    s.rest();
    assert!(s.find("Открыть ссылку?").is_some());
    s.m.hold();
    s.rest();
    assert!(s.find("Открыть ссылку?").is_none());
    assert_eq!(s.ctx.memory(|mem| mem.focused()), row);
}

#[test]
fn a_photograph_says_what_it_waits_for() {
    let file = oblique_telegram::PictureFile::lab(b'x', 800, 600, 10_000);
    let picture = oblique_telegram::Picture::lab_with_files(5, (800, 600), &[], false, &[file]);
    let mut s = stand(300);
    let mut row = message(300);
    row.text.clear();
    row.extra.kind = oblique_telegram::Kind::Photo;
    row.extra.picture = Some(picture);
    s.t().upsert(row);
    let says = |s: &mut Stand| {
        // Only a longer wait is worth a word.
        for _ in 0..12 {
            s.frame(vec![]);
            std::thread::sleep(Duration::from_millis(100));
        }
        let words = ["Загрузка…", crate::model::held::OFFLINE, "Не обновлено"];
        words.map(|word| s.find(word).is_some())
    };
    assert_eq!(says(&mut s), [true, false, false]);
    s.cut();
    assert_eq!(says(&mut s), [false, true, false]);
    // Nor above a hole, where nothing asks for the picture of an old message.
    s.back(600);
    s.serve_all();
    assert_eq!(says(&mut s), [false, false, true]);
}
