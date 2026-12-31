// SPDX-License-Identifier: GPL-3.0-or-later
//! The window from the break to the return, or to the end of the chats.
use super::super::{idle_lock, start};
use super::*;
use tg::{Event as Update, Failure, Link};

pub(super) const WORKS: &str = "Соединение…";
pub(super) const STOP: &str = "Остановить подключение";
pub(super) const NOT_SENT: &str = "Не отправлено: нет соединения. Текст остался в поле.";

pub(super) fn receive(lab: &mut Lab, event: Update) {
    let ctx = lab.ctx.clone();
    lab.app.receive(&ctx, event);
}

/// The break has lasted for so long.
pub(super) fn lasts(lab: &mut Lab, seconds: u64) {
    let since = Instant::now().checked_sub(Duration::from_secs(seconds));
    lab.app.model.held.as_mut().unwrap().since = since.unwrap();
}

/// Every text and its place. A new area is measured in its first frame.
fn places(lab: &mut Lab) -> Vec<(String, Pos2)> {
    seen(lab, vec![]);
    let out = lab.draw_input(RawInput {
        focused: true,
        ..Default::default()
    });
    let texts = out.shapes.iter().filter_map(|s| match &s.shape {
        Shape::Text(t) => Some((t.galley.text().to_owned(), t.pos)),
        _ => None,
    });
    texts.collect()
}

fn says(lab: &mut Lab, label: &str) -> bool {
    places(lab).iter().any(|(text, _)| text.contains(label))
}

/// A signed-in account with its chats and a worker which nobody has asked to
/// connect.
pub(super) fn account(temp: &tempfile::TempDir) -> (Lab, start::Dials) {
    let root = crate::lab_dir(temp).unwrap().join("repair");
    let (mut lab, dials) = start::stand(&root);
    start::open(&mut lab, 4);
    receive(&mut lab, Update::Auth(Auth::Authorized));
    crate::model::fixture::load(&mut lab.app.model, 6, 20);
    lab.app.model.open(CHAT);
    lab.app.model.commands.clear();
    seen(&mut lab, vec![]);
    assert_eq!(lab.app.page, Page::Chats);
    (lab, dials)
}

pub(super) fn finish(mut lab: Lab) {
    if let Some(client) = lab.app.client.take() {
        client.shutdown().unwrap();
    }
    lab.app.model.draft_changed = false;
    if let Some(local) = lab.app.local.take() {
        local.finish();
    }
}

#[test]
fn a_short_break_draws_nothing_and_the_line_of_a_long_one_moves_no_row() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    receive(&mut lab, Update::Repairing);
    let before = places(&mut lab);
    assert!(!before.iter().any(|(text, _)| text == WORKS));
    lasts(&mut lab, 2);
    let after = places(&mut lab);
    assert!(after.iter().any(|(text, _)| text == WORKS));
    // Only the last rows of the list have made room for it.
    let line = after.iter().find(|(text, _)| text == WORKS).unwrap().1;
    let gone = before.iter().filter(|row| !after.contains(row));
    for (text, place) in gone {
        assert!(place.x < 400. && place.y > line.y - 60., "{text} {place}");
    }
    // It waits before it offers anything.
    assert!(!after.iter().any(|(text, _)| text == STOP));
    lasts(&mut lab, 11);
    assert!(says(&mut lab, STOP));
    // The other pages have no line, and the return takes it away.
    lab.app.go(Page::Settings);
    assert!(!says(&mut lab, WORKS));
    lab.app.back();
    assert!(says(&mut lab, WORKS));
    receive(&mut lab, Update::Auth(Auth::Authorized));
    assert!(!says(&mut lab, WORKS) && lab.app.page == Page::Chats);
}

#[test]
fn the_line_lies_above_the_editor_of_a_narrow_window() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    lab.viewport = egui::vec2(420., 640.);
    receive(&mut lab, Update::Repairing);
    lasts(&mut lab, 2);
    let texts = places(&mut lab);
    let at = |label: &str| texts.iter().find(|(text, _)| text == label).unwrap().1;
    assert!(at(WORKS).y + 10. < at("Без звука").y);
}

#[test]
fn the_line_says_what_the_worker_does() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, _) = account(&temp);
    receive(&mut lab, Update::Repairing);
    lasts(&mut lab, 2);
    let mut waits = |left, demanded, minutes: u64| {
        lab.app.start.link = Some(Link::Waiting {
            at: Instant::now() + Duration::from_secs(minutes * 60 - 5),
            left,
            demanded,
        });
        let texts = places(&mut lab);
        let line = [
            format!("Нет соединения. Следующая попытка через {minutes} мин."),
            "Осталось попыток: 3. Потом Oblique ждёт вас.".into(),
            format!("Telegram просит подождать {minutes} мин. Потом Oblique подключится сам."),
            "Подключиться сейчас".into(),
            STOP.into(),
        ];
        line.map(|line| texts.iter().any(|(text, _)| *text == line))
    };
    assert_eq!(waits(None, false, 5), [true, false, false, true, true]);
    assert_eq!(waits(Some(3), false, 5), [true, true, false, true, true]);
    assert_eq!(waits(None, true, 7), [false, false, true, false, true]);
    finish(lab);
}

#[test]
fn stopping_from_the_line_leads_to_the_sign_in_page() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, dials) = account(&temp);
    receive(&mut lab, Update::Repairing);
    lasts(&mut lab, 11);
    // Only then a press is meant for it.
    for _ in 0..70 {
        seen(&mut lab, vec![]);
    }
    lab.click(STOP);
    wait_for_slot(&mut lab);
    lab.draw(vec![]);
    assert_eq!(lab.app.page, Page::Login);
    let m = &lab.app.model;
    assert!(lab.app.client.is_none() && m.held.is_none() && m.dialogs.is_empty());
    // Whoever has stopped it wants no other attempt.
    assert_eq!(dials.lock().unwrap().len(), 1);
    finish(lab);
}

#[test]
fn settings_return_to_held_chats_and_closing_the_connection_clears_them() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, _) = account(&temp);
    lab.app.go(Page::Settings);
    receive(&mut lab, Update::Repairing);
    let labels = places(&mut lab);
    assert_eq!(lab.app.page, Page::Settings);
    let has = |label: &str| labels.iter().any(|(text, _)| text == label);
    assert!(has("Отключиться от сети") && !has("Завершить этот сеанс…"));
    lab.click("Готово");
    assert!(lab.app.page == Page::Chats && lab.app.model.held.is_some());
    lab.app.go(Page::Settings);
    lab.click("Отключиться от сети");
    wait_for_slot(&mut lab);
    assert_eq!(lab.app.page, Page::Login);
    assert!(lab.app.client.is_none() && lab.app.model.dialogs.is_empty());
    finish(lab);
}

#[test]
fn only_the_pages_which_need_a_connection_give_way() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    for (page, then) in [
        (Page::Contacts, Page::Chats),
        (Page::SignOut, Page::Chats),
        (Page::Chats, Page::Chats),
        (Page::Settings, Page::Settings),
        (Page::About, Page::About),
        (Page::Accounts, Page::Accounts),
        (Page::Player, Page::Player),
    ] {
        lab.app.go(page);
        receive(&mut lab, Update::Repairing);
        assert_eq!(lab.app.page, then, "{page:?}");
        assert!(lab.app.model.held.is_some());
        receive(&mut lab, Update::Auth(Auth::Authorized));
        assert_eq!(lab.app.page, then, "{page:?}");
    }
    // Without chats there is nothing to keep.
    lab.app.go(Page::Chats);
    receive(&mut lab, Update::Auth(Auth::Offline));
    receive(&mut lab, Update::Repairing);
    assert!(lab.app.page == Page::Login && lab.app.model.held.is_none());
}

#[test]
fn a_sign_out_cut_off_by_the_break_is_told() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    receive(&mut lab, Update::Repairing);
    assert_eq!(lab.app.model.notice, None);
    receive(&mut lab, Update::Auth(Auth::Authorized));
    lab.app.go(Page::SignOut);
    lab.app.desk.submitted(&Command::Logout);
    receive(&mut lab, Update::Repairing);
    // The worker refuses the sign-out after that.
    receive(&mut lab, Update::Failed(Failure::Offline));
    let told = "Вы не вышли из аккаунта: нет соединения. Повторите выход позже.";
    assert_eq!(lab.app.model.notice.as_deref(), Some(told));
    assert!(lab.app.page == Page::Chats && lab.app.model.held.is_some());
}

/// The selected part of the text, if its editor has the focus.
fn selection(lab: &Lab) -> Option<std::ops::Range<usize>> {
    let editor = crate::chat_keys::composer_id(lab.app.model.scope, CHAT);
    let state = egui::TextEdit::load_state(&lab.ctx, editor)?;
    let range = state.cursor.char_range()?;
    let focused = lab.ctx.memory(|mem| mem.has_focus(editor));
    focused.then_some(range.secondary.index.0..range.primary.index.0)
}

/// Somebody has written a text and selected the middle of it.
fn write(lab: &mut Lab) {
    use egui::text::{CCursor, CCursorRange};
    let ctx = lab.ctx.clone();
    lab.app.model.update_composer(&ctx, CHAT, "Привет".into());
    let editor = crate::chat_keys::composer_id(lab.app.model.scope, CHAT);
    ctx.memory_mut(|mem| mem.request_focus(editor));
    seen(lab, vec![]);
    let mut state = egui::TextEdit::load_state(&ctx, editor).unwrap();
    let range = CCursorRange::two(CCursor::new(1), CCursor::new(3));
    state.cursor.set_char_range(Some(range));
    state.store(&ctx, editor);
    seen(lab, vec![]);
    assert_eq!(selection(lab), Some(1..3));
}

#[test]
fn focus_selection_and_cursor_survive_a_short_break() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    write(&mut lab);
    receive(&mut lab, Update::Repairing);
    for _ in 0..3 {
        seen(&mut lab, vec![]);
    }
    assert_eq!(selection(&lab), Some(1..3));
    receive(&mut lab, Update::Auth(Auth::Authorized));
    for _ in 0..3 {
        seen(&mut lab, vec![]);
    }
    assert_eq!(selection(&lab), Some(1..3));
    seen(&mut lab, vec![Event::Text("а".into())]);
    assert_eq!(lab.app.model.composer(CHAT), "Павет");
}

#[test]
fn held_chats_go_with_their_inputs_when_the_worker_gives_up() {
    for auth in [Auth::Offline, Auth::RestoreRejected, Auth::Login] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = stand(&temp);
        write(&mut lab);
        receive(&mut lab, Update::Repairing);
        seen(&mut lab, vec![]);
        receive(&mut lab, Update::Auth(auth));
        assert_eq!(lab.app.page, Page::Login, "{auth:?}");
        assert_eq!(selection(&lab), None);
        let m = &lab.app.model;
        assert!(m.auth == auth && m.held.is_none() && m.dialogs.is_empty());
        assert!(m.timelines.is_empty() && m.composer(CHAT).is_empty());
        // The words of the other person are not on the screen either.
        assert!(!says(&mut lab, "Привет"));
    }
}

#[test]
fn the_answer_to_enter_stands_in_the_line_for_a_moment() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    receive(&mut lab, Update::Repairing);
    // There is nothing to send.
    lab.app.model.request_send(CHAT);
    assert!(!says(&mut lab, NOT_SENT));
    write(&mut lab);
    assert!(!says(&mut lab, NOT_SENT));
    lab.app.model.request_send(CHAT);
    assert!(says(&mut lab, NOT_SENT));
    let rest = lab.app.model.held.as_ref().unwrap().refusal().unwrap();
    assert!(rest > Duration::from_secs(1) && rest <= Duration::from_secs(4));
    assert_eq!(lab.app.model.composer(CHAT), "Привет");
}

/// The lock takes a profile whose chats wait for the connection as any other,
/// and its text is there after the next sign-in.
#[test]
fn the_lock_comes_at_once_during_a_break_and_keeps_the_draft() {
    for by_itself in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (mut lab, _) = account(&temp);
        write(&mut lab);
        receive(&mut lab, Update::Repairing);
        seen(&mut lab, vec![]);
        if by_itself {
            lab.app.settings.auto_lock = 60;
            lab.app.idle.passed = [Duration::from_secs(60); 2];
            seen(&mut lab, vec![]);
        } else {
            let ctx = lab.ctx.clone();
            lab.app.lock(&ctx);
        }
        assert!(idle_lock::locked(&mut lab));
        assert!(!says(&mut lab, "Привет"));
        let m = &lab.app.model;
        assert!(m.held.is_none() && m.dialogs.is_empty() && m.timelines.is_empty());
        lab.app.settings.auto_lock = 0;
        *lab.app.entry = "synthetic-local-pass".into();
        lab.click("Разблокировать");
        wait_for_slot(&mut lab);
        receive(&mut lab, Update::Auth(Auth::Authorized));
        crate::model::fixture::load(&mut lab.app.model, 6, 20);
        assert_eq!(lab.app.model.composer(CHAT), "Привет");
        finish(lab);
    }
}

#[test]
fn switching_the_account_during_a_break_leaves_nothing_behind() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, _) = account(&temp);
    write(&mut lab);
    let scope = lab.app.model.scope;
    receive(&mut lab, Update::Repairing);
    seen(&mut lab, vec![]);
    let ctx = lab.ctx.clone();
    lab.app.switch(&ctx, 2);
    wait_for_slot(&mut lab);
    let m = &lab.app.model;
    assert!(m.scope != scope && m.held.is_none() && !m.shows_chats());
    assert!(m.dialogs.is_empty() && m.timelines.is_empty() && m.notice.is_none());
    assert!(m.composer(CHAT).is_empty() && lab.app.page == Page::Login);
    assert!(!says(&mut lab, "Привет"));
    finish(lab);
}
