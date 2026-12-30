// SPDX-License-Identifier: GPL-3.0-or-later
//! Further probes. Each test states the expected behaviour.
use super::*;
use eframe::egui::ImeEvent;

fn texts(ctx: &Context, m: &mut Model) -> Vec<String> {
    let mut settings = Settings {
        active: m.scope.account.0,
        paste_guard: m.guard.enabled,
        ..Settings::default()
    };
    let mut wallpaper = Default::default();
    let input = egui::RawInput {
        focused: true,
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1440., 840.),
        )),
        ..Default::default()
    };
    let out = ctx.run_ui(input, |ui| {
        let p = settings.theme.palette(false);
        chats::render(ui, m, &mut settings, p, &mut wallpaper);
    });
    fn walk(s: &egui::Shape, v: &mut Vec<String>) {
        match s {
            egui::Shape::Text(t) => v.push(t.galley.text().to_owned()),
            egui::Shape::Vec(l) => l.iter().for_each(|s| walk(s, v)),
            _ => (),
        }
    }
    let mut v = vec![];
    for s in &out.shapes {
        walk(&s.shape, &mut v);
    }
    out.drop_without_applying_deltas();
    v
}

/// One key that changes nothing visible in an empty field.
#[test]
fn s01_backspace_in_the_blank_field_keeps_the_refused_message() {
    let mut lost = vec![];
    for key in [egui::Key::Backspace, egui::Key::Delete] {
        let mut m = model();
        let ctx = ready(&mut m);
        frame(&ctx, &mut m, vec![Input::Text("Привет".into())]);
        m.replies.insert(A, MessageId(3));
        frame(&ctx, &mut m, press(egui::Key::Enter, CTRL));
        assert_eq!(sends(&m).len(), 1);
        println!("field before {key:?}: {:?}", m.composer(A));
        frame(&ctx, &mut m, press(key, Modifiers::NONE));
        println!("drafts after {key:?}: {:?}", m.drafts.get(&A.0));
        refuse(&mut m, 0);
        println!(
            "after refusal {:?} reply {:?}",
            m.composer(A),
            m.replies.get(&A)
        );
        if !recoverable(&m, A, "При") {
            lost.push(key);
        }
    }
    assert!(lost.is_empty(), "lost after {lost:?}");
}

#[test]
fn s02_backspace_after_a_secret_send_keeps_the_saved_safe_draft() {
    let mut m = model();
    let ctx = ready(&mut m);
    set(&mut m, A, "Сохранённый черновик");
    set(&mut m, A, "pin=0000");
    frame(&ctx, &mut m, vec![]);
    m.request_send(A);
    m.confirm_send();
    assert_eq!(sends(&m).len(), 1);
    frame(&ctx, &mut m, vec![]);
    m.draft_changed = false;
    println!("field: {:?} drafts {:?}", m.composer(A), m.drafts.get(&A.0));
    frame(&ctx, &mut m, press(egui::Key::Backspace, Modifiers::NONE));
    pend(&mut m, 0);
    println!(
        "after: {:?} drafts {:?} save={}",
        m.composer(A),
        m.drafts.get(&A.0),
        m.draft_changed
    );
    assert!(recoverable(&m, A, "Сохранённый черновик"));
}

/// Order of events proven by the worker test sk_second_send_is_rejected_when_the_first_times_out.
#[test]
fn s03_second_message_survives_the_first_ones_timeout_while_typing_a_third() {
    let mut m = model();
    let ctx = ready(&mut m);
    frame(&ctx, &mut m, vec![Input::Text("раз".into())]);
    frame(&ctx, &mut m, press(egui::Key::Enter, CTRL));
    pend(&mut m, 0);
    frame(&ctx, &mut m, vec![Input::Text("два".into())]);
    frame(&ctx, &mut m, press(egui::Key::Enter, CTRL));
    assert_eq!(sends(&m).len(), 2);
    frame(&ctx, &mut m, vec![Input::Text("т".into())]);
    m.ingest(m.scope, Event::Auth(Auth::Offline));
    for (request, error) in [(1, Failure::Timeout), (2, Failure::Offline)] {
        m.ingest(
            m.scope,
            Event::SendFailed {
                peer: A,
                request,
                error,
            },
        );
    }
    println!("notice {:?}", m.notice);
    m.ingest(m.scope, Event::Auth(Auth::Authorized));
    println!("drafts {:?}", m.drafts);
    assert!(
        m.drafts.values().any(|d| d.contains("два")),
        "message 2 is gone"
    );
}

#[test]
fn s04_a_message_in_flight_is_not_called_a_draft_and_is_visible_in_the_chat() {
    let mut m = model();
    let ctx = ready(&mut m);
    frame(&ctx, &mut m, vec![Input::Text("Уникальный текст".into())]);
    frame(&ctx, &mut m, press(egui::Key::Enter, CTRL));
    let t = texts(&ctx, &mut m);
    let hits: Vec<_> = t.iter().filter(|s| s.contains("Уникальный")).collect();
    println!("in flight, shown as {hits:?}");
    assert!(!hits.iter().any(|s| s.contains("Черновик")), "{hits:?}");
}

#[test]
fn s05_second_identical_text_is_sent_after_pending() {
    let mut m = model();
    set(&mut m, A, "ок");
    m.request_send(A);
    set(&mut m, A, "pin=0000");
    set(&mut m, A, "о");
    set(&mut m, A, "ок");
    println!("before pending {:?}", m.composer(A));
    pend(&mut m, 0);
    println!("after pending {:?}", m.composer(A));
    assert_eq!(m.composer(A), "ок");
}

#[test]
fn s06_undo_after_a_fast_pending() {
    let mut m = model();
    let ctx = ready(&mut m);
    for c in ["П", "р", "и"] {
        frame(&ctx, &mut m, vec![Input::Text(c.into())]);
    }
    // The send button runs after the editor; Pending is polled before the next frame.
    m.request_send(A);
    pend(&mut m, 0);
    frame(&ctx, &mut m, press(egui::Key::Z, CTRL));
    println!("after undo {:?}", m.composer(A));
    assert_eq!(m.composer(A), "");
}

fn preedit(text: &str) -> Vec<Input> {
    vec![Input::Ime(ImeEvent::Preedit {
        text: text.into(),
        active_range_chars: None,
    })]
}

#[test]
fn s07_ime_composition_across_pending() {
    let mut m = model();
    let ctx = ready(&mut m);
    frame(&ctx, &mut m, vec![Input::Text("Привет".into())]);
    frame(&ctx, &mut m, press(egui::Key::Enter, CTRL));
    frame(&ctx, &mut m, preedit("に"));
    frame(&ctx, &mut m, preedit("にほ"));
    println!("composing {:?}", m.composer(A));
    pend(&mut m, 0);
    frame(&ctx, &mut m, preedit("にほん"));
    frame(
        &ctx,
        &mut m,
        vec![Input::Ime(ImeEvent::Commit("日本".into()))],
    );
    println!("committed {:?}", m.composer(A));
    assert_eq!(m.composer(A), "日本");
    assert!(m.resume.view.valid(&m.drafts));
}

#[test]
fn s08_ime_cancelled_composition_keeps_the_refused_message() {
    let mut m = model();
    let ctx = ready(&mut m);
    frame(&ctx, &mut m, vec![Input::Text("Привет".into())]);
    frame(&ctx, &mut m, press(egui::Key::Enter, CTRL));
    frame(&ctx, &mut m, preedit("に"));
    frame(&ctx, &mut m, preedit(""));
    assert_eq!(m.composer(A), "");
    refuse(&mut m, 0);
    assert!(recoverable(&m, A, "Привет"));
}

#[test]
fn s09_reply_for_the_next_message_does_not_attach_to_the_restored_one() {
    let mut m = model();
    set(&mut m, A, FIRST);
    m.request_send(A);
    m.replies.insert(A, MessageId(5));
    refuse(&mut m, 0);
    println!("{:?} reply {:?}", m.composer(A), m.replies.get(&A));
    assert!(m.composer(A).is_empty() || !m.replies.contains_key(&A));
}

#[test]
fn s10_switching_chats_during_a_send() {
    let mut m = model();
    let ctx = ready(&mut m);
    frame(&ctx, &mut m, vec![Input::Text("Привет".into())]);
    frame(&ctx, &mut m, press(egui::Key::Enter, CTRL));
    m.open(B);
    frame(&ctx, &mut m, vec![]);
    ctx.memory_mut(|mem| mem.request_focus(chat_keys::composer_id(m.scope, B)));
    frame(&ctx, &mut m, vec![]);
    frame(&ctx, &mut m, vec![Input::Text("Б".into())]);
    assert_eq!(m.composer(B), "Б");
    m.open(A);
    frame(&ctx, &mut m, vec![]);
    ctx.memory_mut(|mem| mem.request_focus(chat_keys::composer_id(m.scope, A)));
    frame(&ctx, &mut m, vec![]);
    assert_eq!(m.composer(A), "");
    frame(&ctx, &mut m, vec![Input::Text("Далее".into())]);
    pend(&mut m, 0);
    frame(&ctx, &mut m, vec![Input::Text("!".into())]);
    assert_eq!(m.composer(A), "Далее!");
    assert_eq!(m.composer(B), "Б");
    assert!(m.resume.view.valid(&m.drafts));
}

/// The secret under a blank field is not a warning any more: is the next plain
/// text really plain, and does a secret sent twice still ask twice?
#[test]
fn s11_same_secret_pasted_again_asks_again() {
    let mut m = model();
    let ctx = ready(&mut m);
    frame(&ctx, &mut m, vec![Input::Paste("TestWord1".into())]);
    m.request_send(A);
    m.confirm_send();
    assert_eq!(sends(&m).len(), 1);
    frame(&ctx, &mut m, vec![Input::Paste("TestWord1".into())]);
    assert_eq!(m.composer(A), "TestWord1");
    assert!(m.guard.transient(A) && m.needs_warning(A));
    pend(&mut m, 0);
    assert_eq!(m.composer(A), "TestWord1");
    m.request_send(A);
    assert_eq!(sends(&m).len(), 1);
    assert!(m.guard.pending.is_some());
    assert!(m.drafts.is_empty());
}

/// The same single key also removes the unsent text from the saved record.
#[test]
fn s12_backspace_in_the_blank_field_does_not_erase_the_unsent_text_on_disk() {
    let mut m = model();
    let ctx = ready(&mut m);
    frame(&ctx, &mut m, vec![Input::Text("Privet".into())]);
    frame(&ctx, &mut m, press(egui::Key::Enter, CTRL));
    m.draft_changed = false;
    frame(&ctx, &mut m, press(egui::Key::Backspace, Modifiers::NONE));
    let data = profile::encode_drafts(4, m.resume.drafts(&m.drafts), &m.resume.view).unwrap();
    println!(
        "save={} record={}",
        m.draft_changed,
        String::from_utf8_lossy(&data)
    );
    assert!(String::from_utf8_lossy(&data).contains("Prive"));
}
