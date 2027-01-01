// SPDX-License-Identifier: GPL-3.0-or-later
//! The search over all chats in the real window. Synthetic chats only.
use super::*;
use crate::model::global_search::Stage;
use egui::{Key, Modifiers};
use tg::{FoundMessage, GlobalSearchEnd as End, MessageId, PeerId};

const BUTTON: &str = "Поиск по сообщениям";
const CHAT: PeerId = PeerId(1);

fn fixture() -> (tempfile::TempDir, Lab) {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("everywhere"), false);
    crate::model::fixture::load(&mut lab.app.model, 3, 10);
    // The tests give the answers themselves.
    lab.app.model.offline_fixture = false;
    lab.app.go(Page::Chats);
    lab.app.model.notice = None;
    lab.draw(vec![]);
    (dir, lab)
}

fn press(lab: &mut Lab, key: Key, modifiers: Modifiers) {
    for pressed in [true, false] {
        lab.draw(vec![Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        }]);
    }
}

fn plain(lab: &mut Lab, key: Key) {
    press(lab, key, Modifiers::NONE);
}

/// What a person does: the button, the words, Enter.
fn ask(lab: &mut Lab, query: &str) {
    lab.click(BUTTON);
    lab.draw(vec![]);
    lab.draw(vec![Event::Text(query.into())]);
    plain(lab, Key::Enter);
}

fn waits(lab: &Lab) -> Option<u64> {
    match lab.app.model.global_search.stage {
        Stage::Waits { request, .. } => Some(request),
        _ => None,
    }
}

fn found(peer: i64, id: i32, text: &str) -> FoundMessage {
    let m = Model::new(Scope {
        account: AccountId(9),
        generation: 1,
    });
    let mut message = {
        let mut m = m;
        crate::model::fixture::load(&mut m, 1, 1);
        m.timelines[&CHAT].rows[0].clone()
    };
    (message.peer, message.id) = (PeerId(peer), MessageId(id));
    (message.text, message.date) = (text.into(), 1_600_000_000 + id);
    let title = format!("Найденный чат {peer}");
    FoundMessage { title, message }
}

fn page(lab: &mut Lab, rows: Vec<FoundMessage>, end: End, hidden: bool, count: Option<usize>) {
    let request = waits(lab).expect("a request");
    let scope = lab.app.model.scope;
    let answer = tg::Event::GlobalSearch {
        redactions: Default::default(),
        request,
        rows,
        end,
        hidden,
        count,
    };
    lab.app.model.ingest(scope, answer);
}

fn answer(lab: &mut Lab, rows: Vec<FoundMessage>, end: End) {
    page(lab, rows, end, false, None);
}

fn results() -> (tempfile::TempDir, Lab) {
    let (dir, mut lab) = fixture();
    ask(&mut lab, "чай");
    let rows = vec![
        found(1, 3, "первый чай"),
        found(2, 7, "второй чай"),
        found(900_001, 5, "третий чай"),
    ];
    answer(&mut lab, rows, End::Complete);
    lab.draw(vec![]);
    (dir, lab)
}

fn labels(lab: &mut Lab) -> Vec<String> {
    lab.draw(vec![]);
    let shapes = lab.draw(vec![]).shapes;
    let text = |s: egui::epaint::ClippedShape| match s.shape {
        Shape::Text(t) => Some(t.galley.text().to_owned()),
        _ => None,
    };
    shapes.into_iter().filter_map(text).collect()
}

fn says(lab: &mut Lab, words: &str) -> bool {
    labels(lab).iter().any(|label| label.contains(words))
}

fn typing(lab: &Lab) -> bool {
    let id = crate::chats::global_search::query_id();
    lab.ctx.memory(|memory| memory.has_focus(id))
}

fn click_at(lab: &mut Lab, pos: Pos2) {
    let button = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    lab.draw(vec![Event::PointerMoved(pos), button(true)]);
    lab.draw(vec![button(false)]);
    lab.draw(vec![]);
}

#[test]
fn the_words_after_a_click_on_the_button_go_into_the_search_and_nowhere_else() {
    let (_dir, mut lab) = fixture();
    // The field of a chat which was opened with the mouse has the cursor.
    lab.click("Елена");
    lab.draw(vec![]);
    let peer = lab.app.model.primary.unwrap();
    lab.click(BUTTON);
    lab.draw(vec![]);
    lab.draw(vec![Event::Text("тайное слово".into())]);
    assert_eq!(*lab.app.model.global_search.query, "тайное слово");
    assert_eq!(lab.app.model.composer(peer), "");
    lab.draw(vec![]);
    assert!(
        waits(&lab).is_none(),
        "nothing is sent while somebody writes"
    );
    plain(&mut lab, Key::Enter);
    assert!(waits(&lab).is_some() && typing(&lab));
}

#[test]
fn the_button_sends_the_words_as_well_and_gives_the_cursor_back() {
    let (_dir, mut lab) = fixture();
    lab.click(BUTTON);
    lab.draw(vec![]);
    lab.draw(vec![Event::Text("чай".into())]);
    lab.click("Найти");
    lab.draw(vec![]);
    assert!(waits(&lab).is_some() && typing(&lab));
}

#[test]
fn a_found_row_shows_its_chat_its_text_and_its_date() {
    let (_dir, mut lab) = results();
    let labels = labels(&mut lab);
    // The list knows its own chats better than the answer does.
    let title = lab.app.model.dialog(PeerId(2)).unwrap().title.clone();
    for text in [&*title, "Найденный чат 900001", "третий чай", "Найдено 3"]
    {
        assert!(labels.iter().any(|label| label == text), "{text}");
    }
    assert!(!labels.iter().any(|label| label == "Найденный чат 2"));
    assert!(labels.iter().any(|label| label.ends_with(".09.2020")));
}

#[test]
fn a_protected_row_can_be_read_but_not_taken_out_of_the_window() {
    let (_dir, mut lab) = fixture();
    ask(&mut lab, "чай");
    let mut row = found(900_001, 5, "закрытый чай");
    row.message.extra.protected = true;
    answer(&mut lab, vec![row], End::Complete);
    assert!(says(&mut lab, "закрытый чай"));
    lab.click("закрытый чай");
    let out = lab.draw(vec![Event::Key {
        key: Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    }]);
    assert!(out.platform_output.commands.is_empty());
    let out = lab.draw(vec![Event::Copy]);
    assert!(out.platform_output.commands.is_empty());
}

#[test]
fn a_glance_at_another_window_keeps_the_results() {
    let (_dir, mut lab) = results();
    let mut covered = RawInput {
        focused: false,
        events: vec![Event::WindowFocused(false)],
        ..Default::default()
    };
    let id = covered.viewport_id;
    covered.viewports.get_mut(&id).unwrap().occluded = Some(true);
    lab.draw_input(covered);
    lab.draw(vec![Event::WindowFocused(true)]);
    assert_eq!(lab.app.model.global_search.rows.len(), 3);
    assert_eq!(*lab.app.model.global_search.query, "чай");
}

#[test]
fn before_other_eyes_nothing_of_the_search_stays() {
    type Step = fn(&mut Lab);
    let steps: [(&str, Step); 6] = [
        ("streamer", |lab| {
            let mode = crate::streamer::MODE;
            lab.app.settings.theme.streamer.set(mode, true);
        }),
        ("lock", |lab| {
            let ctx = lab.ctx.clone();
            lab.app.lock(&ctx);
        }),
        ("lock of the system", |lab| {
            lab.app.desk.screen_locked = true
        }),
        ("tray", |lab| lab.app.desk.hidden = true),
        ("another page", |lab| lab.app.go(Page::Settings)),
        ("another account", |lab| {
            let ctx = lab.ctx.clone();
            lab.app.settings.slots = vec![1, 2];
            lab.app.switch(&ctx, 2);
        }),
    ];
    for (name, step) in steps {
        let (_dir, mut lab) = results();
        step(&mut lab);
        let out = lab.draw(vec![]);
        let search = &lab.app.model.global_search;
        assert!(!search.is_open() && search.rows.is_empty(), "{name}");
        assert!(search.query.is_empty(), "{name}");
        let id = crate::chats::global_search::query_id();
        assert!(TextEdit::load_state(&lab.ctx, id).is_none(), "{name}");
        let seen = |s: &egui::epaint::ClippedShape| matches!(&s.shape, Shape::Text(t) if t.galley.text().contains("третий чай"));
        assert!(!out.shapes.iter().any(seen), "{name}");
    }
}

#[test]
fn a_minimised_window_forgets_the_search() {
    let (_dir, mut lab) = results();
    let mut input = RawInput::default();
    let id = input.viewport_id;
    input.viewports.get_mut(&id).unwrap().minimized = Some(true);
    lab.draw_input(input);
    assert!(!lab.app.model.global_search.is_open());
}

#[test]
fn undo_does_not_bring_back_the_words_of_a_closed_search() {
    for closed in [false, true] {
        let (_dir, mut lab) = results();
        // The field remembers what has stood in it for a while.
        for time in [100., 110.] {
            lab.draw_input(RawInput {
                time: Some(time),
                ..Default::default()
            });
        }
        if closed {
            lab.click("Закрыть");
            lab.draw(vec![]);
            assert!(!lab.app.model.global_search.is_open());
            lab.click(BUTTON);
            lab.draw(vec![]);
        } else {
            press(&mut lab, Key::A, Modifiers::COMMAND);
            plain(&mut lab, Key::Backspace);
        }
        assert!(typing(&lab) && lab.app.model.global_search.query.is_empty());
        press(&mut lab, Key::Z, Modifiers::COMMAND);
        assert_eq!(lab.app.model.global_search.query.is_empty(), closed);
    }
}

#[test]
fn the_keys_open_one_result_after_the_other() {
    let (_dir, mut lab) = results();
    for (peer, id) in [(1, 3), (2, 7)] {
        plain(&mut lab, Key::ArrowDown);
        plain(&mut lab, Key::Enter);
        lab.draw(vec![]);
        let m = &lab.app.model;
        assert_eq!(m.primary, Some(PeerId(peer)));
        let shown = m.timelines[&PeerId(peer)].search.context;
        assert_eq!(shown, Some(MessageId(id)));
        assert!(typing(&lab), "the next result is one key away");
    }
    plain(&mut lab, Key::ArrowUp);
    assert_eq!(
        lab.app.model.global_search.chosen,
        Some((CHAT, MessageId(3)))
    );
    assert_eq!(lab.app.model.global_search.rows.len(), 3);
}

#[test]
fn a_held_enter_opens_and_asks_only_once() {
    let (_dir, mut lab) = fixture();
    lab.click(BUTTON);
    lab.draw(vec![]);
    lab.draw(vec![Event::Text("чай".into())]);
    let mut held = || {
        let key = Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        lab.draw(vec![key]);
        let request = waits(&lab);
        if request.is_some() {
            answer(&mut lab, vec![], End::Complete);
        }
        request.is_some()
    };
    // Without a release in between egui knows the second one for a repeat.
    assert_eq!([held(), held()], [true, false]);
    assert!(typing(&lab));
}

#[test]
fn enter_which_ends_the_composing_of_a_word_sends_nothing() {
    let (_dir, mut lab) = fixture();
    lab.click(BUTTON);
    lab.draw(vec![]);
    let enter = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let word = egui::ImeEvent::Commit("чай".into());
    lab.draw(vec![Event::Ime(word), enter]);
    assert!(waits(&lab).is_none() && typing(&lab));
}

#[test]
fn a_chosen_row_below_the_edge_comes_into_view() {
    let (_dir, mut lab) = fixture();
    ask(&mut lab, "чай");
    let rows = (1..=40)
        .map(|n| found(1, n, &format!("чай №{n}.")))
        .collect();
    answer(&mut lab, rows, End::Complete);
    assert!(says(&mut lab, "чай №1.") && !says(&mut lab, "чай №40."));
    plain(&mut lab, Key::ArrowUp);
    assert!(says(&mut lab, "чай №40.") && !says(&mut lab, "чай №1."));
}

#[test]
fn a_clicked_result_opens_its_chat_and_reads_nothing() {
    for control in [true, false] {
        let (_dir, mut lab) = fixture();
        let two = PeerId(2);
        lab.app.model.open(two);
        crate::model::fixture::populate(&mut lab.app.model, two, 40);
        lab.app.model.open(CHAT);
        for dialog in &mut lab.app.model.dialogs {
            dialog.unread = 5;
        }
        for timeline in lab.app.model.timelines.values_mut() {
            timeline.passive = true;
        }
        if control {
            lab.app.model.open(two);
            lab.app.model.timelines.get_mut(&two).unwrap().passive = false;
        } else {
            ask(&mut lab, "чай");
            let rows = vec![found(2, 39, "один чай"), found(2, 7, "другой чай")];
            answer(&mut lab, rows, End::Complete);
            lab.click("один чай");
            assert_eq!(lab.app.model.global_search.rows.len(), 2);
        }
        for _ in 0..10 {
            lab.draw(vec![]);
        }
        let m = &lab.app.model;
        assert_eq!(m.primary, Some(two));
        // Without a worker a receipt fails, which the model remembers.
        let read = m.read_failed(two) || m.dialog(two).unwrap().unread != 5;
        assert_eq!(read, control);
    }
}

#[test]
fn the_keys_of_the_chat_work_beside_the_results() {
    let (_dir, mut lab) = results();
    // Into the history, away from the field.
    click_at(&mut lab, egui::pos2(900., 400.));
    assert!(!typing(&lab));
    press(&mut lab, Key::F, Modifiers::COMMAND);
    let scope = lab.app.model.scope;
    let open = |lab: &Lab| crate::chat_keys::search_open(&lab.ctx, scope, CHAT);
    assert!(open(&lab));
    // First everything in the chat is closed, then the chat, then the results.
    plain(&mut lab, Key::Escape);
    assert!(!open(&lab) && lab.app.model.global_search.is_open());
    while lab.app.model.primary.is_some() {
        assert!(lab.app.model.global_search.is_open());
        plain(&mut lab, Key::Escape);
    }
    assert!(lab.app.model.global_search.is_open());
    // Without a chat the key for a search leads to this one.
    press(&mut lab, Key::F, Modifiers::COMMAND);
    lab.draw(vec![]);
    assert!(typing(&lab));
    click_at(&mut lab, egui::pos2(900., 400.));
    assert!(!typing(&lab));
    plain(&mut lab, Key::Escape);
    assert!(!lab.app.model.global_search.is_open());
}

#[test]
fn escape_in_the_field_closes_the_search_and_not_the_chat() {
    let (_dir, mut lab) = results();
    plain(&mut lab, Key::Escape);
    assert!(!lab.app.model.global_search.is_open());
    assert_eq!(lab.app.model.primary, Some(CHAT));
}

#[test]
fn a_narrow_window_goes_back_from_the_chat_to_the_results() {
    let (_dir, mut lab) = fixture();
    lab.viewport = vec2(600., 800.);
    lab.app.model.primary = None;
    ask(&mut lab, "чай");
    let rows = vec![found(1, 3, "первый чай"), found(2, 7, "второй чай")];
    answer(&mut lab, rows, End::Complete);
    lab.click("второй чай");
    assert_eq!(lab.app.model.primary, Some(PeerId(2)));
    assert!(!says(&mut lab, "первый чай"));
    lab.app.model.primary = None;
    assert!(says(&mut lab, "первый чай"));
}

#[test]
fn the_panel_says_what_is_the_matter() {
    let (_dir, mut lab) = fixture();
    ask(&mut lab, &"ж".repeat(300));
    assert!(waits(&lab).is_none());
    assert!(says(&mut lab, "Слишком длинный запрос"));
    let (_dir, mut lab) = fixture();
    lab.click(BUTTON);
    assert!(says(&mut lab, "только по Enter или кнопке «Найти»"));
    lab.draw(vec![Event::Text("чай".into())]);
    for (error, words) in [
        (tg::Failure::FloodWait(30), "Telegram просит подождать"),
        (tg::Failure::Slow, "Telegram отвечает слишком медленно"),
    ] {
        lab.click("Найти");
        assert!(says(&mut lab, "Поиск…"));
        let scope = lab.app.model.scope;
        let request = waits(&lab).unwrap();
        let failed = tg::Event::GlobalSearchFailed { request, error };
        lab.app.model.ingest(scope, failed);
        assert!(says(&mut lab, words) && says(&mut lab, "Повторить"));
    }
    lab.click("Повторить");
    lab.draw(vec![]);
    answer(&mut lab, vec![], End::Complete);
    assert!(says(&mut lab, "Ничего не найдено"));
}

/// Telegram says that there is more behind this page.
fn more() -> End {
    End::More(tg::GlobalSearchCursor {
        rate: 7,
        peer: CHAT,
        id: MessageId(3),
    })
}

#[test]
fn the_panel_says_whether_the_results_are_everything() {
    let all = "Найдено 1";
    let hidden = "Часть найденного скрыта или недоступна.";
    for (rows, end, left_out, count, words) in [
        (1, more(), false, None, "Показано 1, есть ещё"),
        (1, more(), false, Some(312), "Показано 1 из 312"),
        (1, more(), false, Some(1), "Показано 1, есть ещё"),
        (1, End::Complete, false, None, all),
        (1, End::Complete, true, None, hidden),
        (1, End::Partial, false, None, "уточните запрос"),
        (0, End::Complete, false, None, "Ничего не найдено"),
        (0, End::Complete, true, None, "Показать можно не всё"),
        (0, End::Partial, false, None, "Показать можно не всё"),
    ] {
        let (_dir, mut lab) = fixture();
        ask(&mut lab, "чай");
        let rows = (0..rows).map(|_| found(1, 3, "первый чай")).collect();
        page(&mut lab, rows, end, left_out, count);
        assert!(says(&mut lab, words), "{words}");
        assert_eq!(says(&mut lab, all), words == all);
    }
    // What an earlier page has left out is still missing at the end.
    let (_dir, mut lab) = fixture();
    ask(&mut lab, "чай");
    let rows = vec![found(1, 3, "первый чай")];
    page(&mut lab, rows, more(), true, None);
    lab.click("Ещё сообщения");
    answer(&mut lab, vec![], End::Complete);
    assert!(says(&mut lab, hidden));
}

#[test]
fn the_next_page_can_withdraw_a_rendered_and_keyboard_selected_hit() {
    for invalidated in [false, true] {
        let (_dir, mut lab) = fixture();
        ask(&mut lab, "чай");
        answer(
            &mut lab,
            vec![found(1, 3, "первый чай"), found(2, 7, "второй чай")],
            more(),
        );
        assert!(says(&mut lab, "первый чай"));
        plain(&mut lab, Key::ArrowDown);
        let hit = (CHAT, MessageId(3));
        assert_eq!(lab.app.model.global_search.chosen, Some(hit));
        lab.click("Ещё сообщения");
        let request = waits(&lab).unwrap();
        let scope = lab.app.model.scope;
        lab.app.model.ingest(
            scope,
            tg::Event::GlobalSearch {
                request,
                rows: vec![],
                end: if invalidated {
                    End::Invalidated
                } else {
                    End::Complete
                },
                redactions: tg::SearchRedactions {
                    messages: vec![hit],
                    peers: vec![],
                },
                hidden: true,
                count: None,
            },
        );
        assert!(!says(&mut lab, "первый чай"));
        assert_eq!(says(&mut lab, "второй чай"), !invalidated);
        assert!(lab.app.model.global_search.chosen.is_none() && waits(&lab).is_none());
    }
}

/// Tab does not get to the button behind fifty rows.
#[test]
fn the_key_down_on_the_last_row_asks_for_the_next_page() {
    let (_dir, mut lab) = fixture();
    ask(&mut lab, "чай");
    let rows = vec![found(1, 3, "первый чай"), found(2, 7, "второй чай")];
    answer(&mut lab, rows, more());
    lab.draw(vec![]);
    for _ in 0..2 {
        plain(&mut lab, Key::ArrowDown);
        assert!(waits(&lab).is_none());
    }
    plain(&mut lab, Key::ArrowDown);
    assert!(waits(&lab).is_some());
    answer(&mut lab, vec![found(3, 1, "третий чай")], End::Complete);
    plain(&mut lab, Key::ArrowDown);
    let chosen = lab.app.model.global_search.chosen;
    assert_eq!(chosen, Some((PeerId(3), MessageId(1))));
    plain(&mut lab, Key::ArrowDown);
    assert!(waits(&lab).is_none(), "these are all");
}

fn focused(lab: &Lab, id: egui::Id) -> bool {
    lab.ctx.memory(|memory| memory.has_focus(id))
}

/// Goes on with Tab until a screen reader hears these words. Returns all of
/// what it hears there.
fn tab_to(lab: &mut Lab, words: &str) -> String {
    let key = Event::Key {
        key: Key::Tab,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    for _ in 0..60 {
        for event in lab.draw(vec![key.clone()]).platform_output.events {
            let label = event.widget_info().label.clone().unwrap_or_default();
            if label.contains(words) {
                return label;
            }
        }
    }
    panic!("no {words}");
}

#[test]
fn escape_on_a_result_closes_the_search_and_not_the_chat() {
    let (_dir, mut lab) = results();
    tab_to(&mut lab, "первый чай");
    plain(&mut lab, Key::Escape);
    assert!(!lab.app.model.global_search.is_open());
    assert_eq!(lab.app.model.primary, Some(CHAT));
}

#[test]
fn a_screen_reader_hears_who_has_written_a_result_and_when() {
    let (_dir, mut lab) = fixture();
    ask(&mut lab, "чай");
    let mut row = found(2, 7, "второй чай");
    row.message.outgoing = false;
    row.message.byline.brief = tg::Brief::Speaker(8);
    row.message.byline.speaker = Some(tg::Author {
        name: "Анна Синтетическая".into(),
        color: 0,
    });
    answer(&mut lab, vec![row], End::Complete);
    let heard = tab_to(&mut lab, "второй чай");
    assert!(heard.contains("Анна") && heard.contains("2020"), "{heard}");
}

/// As after the search inside of a chat.
#[test]
fn whoever_was_writing_goes_on_in_the_message_after_the_search() {
    let closings: [fn(&mut Lab); 2] = [|lab| plain(lab, Key::Escape), |lab| lab.click("Закрыть")];
    for close in closings {
        for wrote in [true, false] {
            let (_dir, mut lab) = fixture();
            let message = crate::chat_keys::composer_id(lab.app.model.scope, CHAT);
            if wrote {
                lab.ctx.memory_mut(|memory| memory.request_focus(message));
            }
            lab.draw(vec![]);
            ask(&mut lab, "чай");
            assert!(typing(&lab));
            close(&mut lab);
            lab.draw(vec![]);
            assert_eq!(focused(&lab, message), wrote);
        }
        // A result has taken the place of the chat. Nobody was writing there.
        let (_dir, mut lab) = fixture();
        let message = crate::chat_keys::composer_id(lab.app.model.scope, CHAT);
        lab.ctx.memory_mut(|memory| memory.request_focus(message));
        lab.draw(vec![]);
        ask(&mut lab, "чай");
        answer(&mut lab, vec![found(2, 7, "второй чай")], End::Complete);
        plain(&mut lab, Key::ArrowDown);
        plain(&mut lab, Key::Enter);
        assert_eq!(lab.app.model.primary, Some(PeerId(2)));
        close(&mut lab);
        lab.draw(vec![]);
        assert!(!lab.app.model.global_search.is_open());
        assert_eq!(lab.ctx.memory(|memory| memory.focused()), None);
    }
}

#[test]
fn the_search_waits_for_the_connection_and_says_so() {
    let (_dir, mut lab) = results();
    lab.app.model.hold();
    assert!(says(
        &mut lab,
        "Нет соединения. Найденное могло измениться."
    ));
    assert!(says(&mut lab, "второй чай") && !says(&mut lab, "Повторите поиск"));
    lab.click("Найти");
    assert!(waits(&lab).is_none() && lab.app.model.notice.is_none());
    lab.app
        .model
        .ingest(lab.app.model.scope, tg::Event::Auth(Auth::Authorized));
    assert!(says(&mut lab, "История обновилась. Повторите поиск."));
    lab.click("Найти");
    assert!(waits(&lab).is_some());
}

#[test]
fn nobody_can_write_in_a_group_which_has_become_a_supergroup() {
    let (_dir, mut lab) = fixture();
    let m = &mut lab.app.model;
    m.dialogs[0].group = Some(tg::GroupInfo::Migrated.into());
    let peer = m.dialogs[0].peer;
    m.open(peer);
    let message = crate::chat_keys::composer_id(lab.app.model.scope, peer);
    assert!(says(&mut lab, "Группа стала супергруппой"));
    lab.ctx.memory_mut(|memory| memory.request_focus(message));
    lab.draw(vec![]);
    lab.draw(vec![Event::Text("привет".into())]);
    assert_eq!(lab.app.model.composer(peer), "");
}

/// The results, and two open chats beside them.
fn beside_two_chats() -> (tempfile::TempDir, Lab) {
    let (dir, mut lab) = results();
    lab.app.model.split_pick = true;
    lab.app.model.open(PeerId(2));
    lab.draw(vec![]);
    assert_eq!(lab.app.model.drawn, [Some(CHAT), Some(PeerId(2))]);
    (dir, lab)
}

/// A window of half the screen has no room for the second chat.
#[test]
fn a_result_opens_where_it_can_be_seen() {
    let clicks = |lab: &mut Lab| lab.click("второй чай");
    let keys = |lab: &mut Lab| {
        plain(lab, Key::ArrowDown);
        plain(lab, Key::ArrowDown);
        plain(lab, Key::Enter);
    };
    for choose in [clicks as fn(&mut Lab), keys] {
        for (width, panes) in [
            (1340., [Some(CHAT), Some(PeerId(2))]),
            (960., [Some(PeerId(2)), None]),
        ] {
            let (_dir, mut lab) = beside_two_chats();
            lab.viewport.x = width;
            lab.draw(vec![]);
            assert_eq!(lab.app.model.drawn[1].is_some(), width > 1000.);
            choose(&mut lab);
            lab.draw(vec![]);
            let m = &lab.app.model;
            assert_eq!([m.primary, m.secondary], panes, "{width}");
            assert_eq!(m.drawn, panes, "{width}");
            let shown = m.timelines[&PeerId(2)].search.context;
            assert_eq!(shown, Some(MessageId(7)));
        }
    }
}

/// Where the key for a search inside of a chat leads to.
fn searched_chat(lab: &mut Lab) -> Option<PeerId> {
    press(lab, Key::F, Modifiers::COMMAND);
    let scope = lab.app.model.scope;
    let open = |peer: &PeerId| crate::chat_keys::search_open(&lab.ctx, scope, *peer);
    [CHAT, PeerId(2)].into_iter().find(open)
}

#[test]
fn whatever_happens_in_the_other_chat_makes_it_the_active_one_again() {
    let (left, right) = (egui::pos2(600., 400.), egui::pos2(1100., 400.));
    for (pressed, peer) in [(left, CHAT), (right, PeerId(2))] {
        let (_dir, mut lab) = beside_two_chats();
        lab.click("второй чай");
        // Beside the chats nothing happens to them.
        click_at(&mut lab, egui::pos2(200., 900.));
        assert_eq!(lab.app.model.global_search.led, Some(PeerId(2)));
        click_at(&mut lab, pressed);
        assert!(!typing(&lab));
        assert_eq!(searched_chat(&mut lab), Some(peer));
    }
    // Whoever goes to the field of a chat with the keys and writes there.
    for peer in [CHAT, PeerId(2)] {
        let (_dir, mut lab) = beside_two_chats();
        lab.click("второй чай");
        let message = crate::chat_keys::composer_id(lab.app.model.scope, peer);
        lab.ctx.memory_mut(|memory| memory.request_focus(message));
        lab.draw(vec![]);
        lab.draw(vec![Event::Text("привет".into())]);
        assert_eq!(lab.app.model.composer(peer), "привет");
        plain(&mut lab, Key::Escape);
        assert!(!focused(&lab, message));
        assert_eq!(searched_chat(&mut lab), Some(peer));
    }
    // A result which was only chosen has led nowhere.
    let (_dir, mut lab) = beside_two_chats();
    plain(&mut lab, Key::ArrowDown);
    plain(&mut lab, Key::ArrowDown);
    let chosen = lab.app.model.global_search.chosen;
    assert_eq!(chosen, Some((PeerId(2), MessageId(7))));
    assert_eq!(searched_chat(&mut lab), Some(CHAT));
}

#[test]
fn the_key_for_a_second_chat_leads_to_the_search_which_stands_there() {
    let (_dir, mut lab) = results();
    click_at(&mut lab, egui::pos2(900., 400.));
    for picks in [true, false] {
        press(&mut lab, Key::F6, Modifiers::COMMAND | Modifiers::SHIFT);
        lab.draw(vec![]);
        assert!(typing(&lab) && lab.app.model.split_pick == picks);
    }
    plain(&mut lab, Key::Escape);
    press(&mut lab, Key::F6, Modifiers::COMMAND | Modifiers::SHIFT);
    let row = crate::chat_keys::row_id(lab.app.model.scope, CHAT);
    assert!(focused(&lab, row));
}

/// The cursor stays in the field while the arrows go through the rows.
#[test]
fn a_screen_reader_hears_the_chosen_row_and_what_came_out() {
    let (_dir, mut lab) = results();
    lab.ctx.enable_accesskit();
    let nodes = |lab: &mut Lab| {
        let out = lab.draw(vec![]).platform_output;
        out.accesskit_update.expect("a tree of nodes").nodes
    };
    let field = crate::chats::global_search::query_id().accesskit_id();
    for chosen in [
        None,
        Some((CHAT, MessageId(3))),
        Some((PeerId(2), MessageId(7))),
    ] {
        if chosen.is_some() {
            plain(&mut lab, Key::ArrowDown);
        }
        assert_eq!(lab.app.model.global_search.chosen, chosen);
        let nodes = nodes(&mut lab);
        let node = |id| nodes.iter().find(|(own, _)| *own == id);
        let row = node(field).unwrap().1.active_descendant();
        let result = |key| crate::chats::global_search::result_id(key).accesskit_id();
        assert_eq!(row, chosen.map(result));
        assert!(row.is_none_or(|row| node(row).is_some()));
        let says = |node: &egui::accesskit::Node| {
            let words = Some("Найдено 3");
            node.value() == words || node.label() == words
        };
        let (_, status) = nodes.iter().find(|(_, node)| says(node)).unwrap();
        assert_eq!(status.live(), Some(egui::accesskit::Live::Polite));
    }
}

/// The keys of a chat mean the one which was looked at last.
#[test]
fn a_result_makes_the_second_chat_the_active_one() {
    for (words, peer) in [("второй чай", PeerId(2)), ("первый чай", CHAT)] {
        let (_dir, mut lab) = results();
        let m = &mut lab.app.model;
        m.split_pick = true;
        m.open(PeerId(2));
        let scope = m.scope;
        lab.click(words);
        press(&mut lab, Key::F, Modifiers::COMMAND);
        for chat in [CHAT, PeerId(2)] {
            let open = crate::chat_keys::search_open(&lab.ctx, scope, chat);
            assert_eq!(open, chat == peer, "{words}");
        }
    }
}

#[test]
fn the_button_in_the_rail_leads_to_the_field_which_is_shown() {
    for open in [false, true] {
        let (_dir, mut lab) = if open { results() } else { fixture() };
        let navigation = &mut lab.app.settings.theme.navigation;
        let mut saved = serde_json::to_value(*navigation).unwrap();
        saved["main"] = serde_json::json!(["Chats", "Search"]);
        *navigation = serde_json::from_value(saved).unwrap();
        lab.draw(vec![]);
        tab_to(&mut lab, "Поиск диалога");
        let button = lab.ctx.memory(|memory| memory.focused()).unwrap();
        let place = lab.ctx.read_response(button).unwrap().rect.center();
        click_at(&mut lab, place);
        lab.draw(vec![]);
        let list = crate::chat_keys::list_id(lab.app.model.scope);
        assert_eq!((typing(&lab), focused(&lab, list)), (open, !open));
    }
}

#[test]
fn the_stand_answers_from_what_is_loaded() {
    let (_dir, mut lab) = fixture();
    lab.app.model.offline_fixture = true;
    let row = lab.app.model.timelines[&CHAT].rows[0].clone();
    let word = row.text.split_whitespace().next().unwrap().to_owned();
    ask(&mut lab, &word);
    lab.draw(vec![]);
    let rows = &lab.app.model.global_search.rows;
    assert!(rows.iter().any(|found| found.key == (CHAT, row.id)));
}

/// What the second click of a double one meets, and what a group leaves behind
/// when it has become a supergroup.
mod again {
    use super::*;
    use tg::GroupInfo;

    fn place(lab: &mut Lab, label: &str) -> Pos2 {
        lab.draw(vec![]);
        let out = lab.draw(vec![]);
        let text = out.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == label => {
                Some(crate::text_layout_bounds(t).center())
            }
            _ => None,
        });
        text.expect("a button with this name")
    }

    /// Quick clicks at one place, with something between two of them.
    fn clicks(lab: &mut Lab, pos: Pos2, n: usize, between: impl Fn(&mut Lab)) {
        for i in 0..n {
            if i > 0 {
                between(lab);
                lab.draw(vec![]);
                lab.draw(vec![]);
            }
            for pressed in [true, false] {
                lab.draw(vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        pressed,
                        button: PointerButton::Primary,
                        modifiers: Modifiers::NONE,
                    },
                ]);
            }
        }
        lab.draw(vec![]);
        lab.draw(vec![]);
    }

    const DRAFT: &str = "неготовое письмо";

    /// A narrow window full of chats or of results, and words in every chat.
    fn drafted(rows: bool, size: egui::Vec2) -> (tempfile::TempDir, Lab) {
        let (dir, mut lab) = fixture();
        crate::model::fixture::load(&mut lab.app.model, 12, 10);
        lab.app.model.offline_fixture = false;
        lab.viewport = size;
        let peers: Vec<_> = lab.app.model.dialogs.iter().map(|d| d.peer).collect();
        let ctx = lab.ctx.clone();
        for peer in peers {
            lab.app.model.open(peer);
            lab.app.model.update_composer(&ctx, peer, DRAFT.into());
        }
        lab.app.model.primary = None;
        lab.app.model.secondary = None;
        lab.app.model.take_focus = None;
        lab.app.model.commands.clear();
        if rows {
            ask(&mut lab, "чай");
            let rows = (1..=20)
                .map(|n| found(1, n, &format!("чай №{n}.")))
                .collect();
            answer(&mut lab, rows, End::Complete);
        }
        lab.draw(vec![]);
        lab.draw(vec![]);
        (dir, lab)
    }

    #[test]
    fn a_double_click_which_opens_a_chat_sends_no_draft() {
        for rows in [true, false] {
            for size in [vec2(360., 480.), vec2(600., 800.), vec2(780., 900.)] {
                let sender = {
                    let (_dir, mut lab) = drafted(rows, size);
                    lab.app.model.open(CHAT);
                    lab.ctx.enable_accesskit();
                    lab.draw(vec![]);
                    let out = lab.draw(vec![]);
                    let update = out.platform_output.accesskit_update.unwrap();
                    let mut nodes = update.nodes.iter().map(|(_, node)| node);
                    let node = nodes.find(|node| node.label() == Some("Отправить"));
                    let bounds = node.unwrap().bounds().unwrap();
                    let middle = egui::pos2(
                        (bounds.x0 + bounds.x1) as f32 / 2.,
                        (bounds.y0 + bounds.y1) as f32 / 2.,
                    );
                    // One click there sends, so the place is the right one.
                    clicks(&mut lab, middle, 1, |_| ());
                    assert!(lab.app.model.composer(CHAT).is_empty());
                    middle
                };
                let (_dir, mut lab) = drafted(rows, size);
                clicks(&mut lab, sender, 2, |_| ());
                let peer = lab.app.model.primary.expect("the first click opens a chat");
                assert_eq!(lab.app.model.composer(peer), DRAFT, "{rows} {size:?}");
                assert!(lab.app.model.pending.is_empty());
            }
        }
    }

    #[test]
    fn a_double_click_on_more_opens_no_result() {
        let (_dir, mut lab) = fixture();
        ask(&mut lab, "чай");
        let rows = vec![found(1, 3, "первый чай"), found(1, 4, "второй чай")];
        answer(&mut lab, rows, more());
        let before = lab.app.model.primary;
        let pos = place(&mut lab, "Ещё сообщения");
        clicks(&mut lab, pos, 2, |lab| {
            let rows = (10..20)
                .map(|n| found(2, n, &format!("чай №{n}")))
                .collect();
            answer(lab, rows, End::Complete);
        });
        assert_eq!(lab.app.model.primary, before);
    }

    #[test]
    fn a_double_click_on_close_opens_no_menu() {
        for size in [vec2(1340., 950.), vec2(600., 800.), vec2(360., 480.)] {
            let (_dir, mut lab) = results();
            lab.viewport = size;
            if size.x < 790. {
                lab.app.model.primary = None;
            }
            let pos = place(&mut lab, "Закрыть");
            clicks(&mut lab, pos, 2, |_| ());
            assert!(!lab.app.model.global_search.is_open());
            assert!(!egui::Popup::is_any_open(&lab.ctx), "{size:?}");
        }
    }

    #[test]
    fn a_double_click_which_opens_the_search_leaves_the_cursor_in_it() {
        for size in [vec2(1340., 950.), vec2(360., 480.)] {
            let (_dir, mut lab) = fixture();
            lab.viewport = size;
            if size.x < 790. {
                lab.app.model.primary = None;
            }
            let pos = place(&mut lab, BUTTON);
            clicks(&mut lab, pos, 2, |_| ());
            assert!(lab.app.model.global_search.is_open());
            assert!(typing(&lab), "{size:?}");
        }
    }

    /// From the result into its chat and back, again and again.
    #[test]
    fn the_keyboard_alone_goes_back_to_the_results_of_a_narrow_window() {
        let (_dir, mut lab) = results();
        lab.viewport = vec2(360., 480.);
        lab.app.model.primary = None;
        lab.draw(vec![]);
        // The chats of the first two rows are in the list.
        for _ in 0..2 {
            assert!(typing(&lab));
            plain(&mut lab, Key::ArrowDown);
            plain(&mut lab, Key::Enter);
            assert!(lab.app.model.primary.is_some());
            for _ in 0..3 {
                if lab.app.model.primary.is_some() {
                    plain(&mut lab, Key::Escape);
                }
            }
            assert!(lab.app.model.primary.is_none());
            lab.draw(vec![]);
        }
    }

    /// Nobody can read it there any more, so no number speaks of it.
    #[test]
    fn a_group_which_has_moved_is_neither_counted_nor_in_the_quick_bar() {
        let (_dir, mut lab) = fixture();
        lab.app.settings.quick = true;
        lab.app.settings.theme.quick_names = true;
        let peer = PeerId(3);
        for dialog in &mut lab.app.model.dialogs {
            dialog.unread = 0;
            dialog.unread_mark = Some(false);
        }
        let i = lab.app.model.indices[&peer];
        lab.app.model.dialogs[i].unread = 7;
        let title = lab.app.model.dialogs[i].title.clone();
        let now = tg::dialog_mute::UnixTime::new(1_800_000_000).unwrap();
        for (group, count) in [(GroupInfo::Partial, 7), (GroupInfo::Migrated, 0)] {
            lab.app.model.dialogs[i].group = Some(GroupInfo::Partial.into());
            let scope = lab.app.model.scope;
            let news = vec![(peer, group.into())];
            lab.app.model.ingest(scope, tg::Event::Groups(news));
            assert_eq!(lab.app.model.unread_total(now, true).0, count);
            let seen = labels(&mut lab).iter().any(|l| l.contains(&title));
            assert_eq!(seen, count > 0);
        }
    }
}
