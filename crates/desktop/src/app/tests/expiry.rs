// SPDX-License-Identifier: GPL-3.0-or-later
//! The timers of messages, with the whole window around them.
use super::*;

const PEER: tg::PeerId = tg::PeerId(1);

fn stand() -> (tempfile::TempDir, Lab) {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("lab"), false);
    crate::model::fixture::load(&mut lab.app.model, 3, 5);
    lab.app.go(Page::Chats);
    lab.app.model.clock.set(1_900_000_000, Instant::now());
    (dir, lab)
}

fn arrive(lab: &mut Lab, expires: i32) {
    let m = &mut lab.app.model;
    let mut row = m.timelines[&PEER].rows[4].clone();
    row.id = tg::MessageId(6);
    row.text = "Скоро исчезнет".into();
    row.text_kind = tg::TextKind::Other;
    row.extra.expires = Some(expires);
    m.ingest(m.scope, tg::Event::Message(row));
}

fn shown(lab: &mut Lab) -> bool {
    let out = lab.draw(vec![]);
    let text = |s: &egui::epaint::ClippedShape| matches!(&s.shape, Shape::Text(t) if t.galley.text() == "Скоро исчезнет");
    out.shapes.iter().any(text)
}

#[test]
fn an_expired_message_is_never_drawn_and_a_visible_one_leaves_in_time() {
    let (_dir, mut lab) = stand();
    arrive(&mut lab, 1_900_000_000);
    assert!(!shown(&mut lab));
    arrive(&mut lab, 1_900_000_100);
    // Removed messages do not return with the same number.
    assert!(!shown(&mut lab));

    let (_dir, mut lab) = stand();
    arrive(&mut lab, 1_900_000_100);
    assert!(shown(&mut lab));
    lab.app.model.clock.set(1_900_000_100, Instant::now());
    assert!(!shown(&mut lab));
}

#[test]
fn a_hidden_window_wakes_up_for_the_next_timer() {
    let (_dir, mut lab) = stand();
    arrive(&mut lab, 1_900_000_100);
    let woken = Arc::new(std::sync::Mutex::new(vec![]));
    let asked = woken.clone();
    lab.ctx.set_request_repaint_callback(move |info| {
        asked.lock().unwrap().push(info.delay);
    });
    let hidden = |lab: &mut Lab| {
        let (ctx, app) = (lab.ctx.clone(), &mut lab.app);
        let mut frame = eframe::Frame::_new_kittest();
        woken.lock().unwrap().clear();
        let _ = ctx.run_logic(&RawInput::default(), |ctx| app.logic(ctx, &mut frame));
        let timer = Duration::from_secs(90)..=Duration::from_secs(100);
        woken
            .lock()
            .unwrap()
            .iter()
            .any(|wait| timer.contains(wait))
    };
    // The first frames ask for another one at once.
    assert!((0..4).any(|_| hidden(&mut lab)));
    lab.app.model.clock.set(1_900_000_100, Instant::now());
    assert!((0..4).all(|_| !hidden(&mut lab)));
    assert_eq!(lab.app.model.timelines[&PEER].rows.len(), 5);
}
