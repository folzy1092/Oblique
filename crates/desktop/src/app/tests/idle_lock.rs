// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use egui::{ImeEvent, Key, Modifiers, vec2};
use tg::PeerId;

const MINUTE: Duration = Duration::from_secs(60);

fn stand(root: &std::path::Path, seconds: u32) -> Lab {
    let mut lab = slot_lab(root, true);
    lab.app.settings.auto_lock = seconds;
    lab.draw(vec![]);
    lab
}

pub(super) fn locked(lab: &mut Lab) -> bool {
    wait_for_slot(lab);
    let locked = lab.app.page == Page::Unlock;
    assert_eq!(locked, lab.app.local.is_none());
    locked
}

fn unlock(lab: &mut Lab) {
    *lab.app.entry = "synthetic-local-pass".into();
    lab.click("Разблокировать");
    wait_for_slot(lab);
    assert_eq!(lab.app.page, Page::Login);
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn an_untouched_profile_locks_after_the_chosen_time() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&crate::lab_dir(&temp).unwrap().join("times"), 60);
    for minutes in [1, 5, 60, 300] {
        let limit = MINUTE * minutes;
        // The second clock alone goes on while the computer sleeps.
        for clock in [0, 1] {
            lab.app.settings.auto_lock = 60 * minutes;
            // The passphrase alone can take a busy machine half a minute.
            lab.draw(vec![Event::Text(" ".into())]);
            lab.app.idle.passed[clock] = limit - MINUTE / 2;
            lab.draw(vec![]);
            assert!(!locked(&mut lab), "{minutes} {clock}");
            lab.app.idle.passed[clock] = limit;
            lab.draw(vec![]);
            assert!(locked(&mut lab), "{minutes} {clock}");
            unlock(&mut lab);
            lab.draw(vec![]);
            assert!(!locked(&mut lab));
        }
    }
    lab.app.settings.auto_lock = 0;
    lab.app.idle.passed = [MINUTE * 9000; 2];
    lab.draw(vec![]);
    assert!(!locked(&mut lab));
    lab.app.local.take().unwrap().finish();
}

#[test]
fn only_a_person_at_this_window_puts_the_lock_off() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&crate::lab_dir(&temp).unwrap().join("input"), 60);
    let pos = Pos2::new(5., 5.);
    lab.draw(vec![Event::PointerMoved(pos)]);
    let touch = Event::Touch {
        device_id: egui::TouchDeviceId(1),
        id: egui::TouchId(1),
        phase: egui::TouchPhase::Start,
        pos,
        force: None,
    };
    for event in [
        key(Key::ArrowDown),
        Event::Text("а".into()),
        Event::Ime(ImeEvent::Commit("字".into())),
        Event::PointerMoved(Pos2::new(6., 5.)),
        Event::PointerButton {
            pos,
            button: PointerButton::Secondary,
            pressed: false,
            modifiers: Modifiers::NONE,
        },
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., 1.),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        },
        touch,
    ] {
        lab.app.idle.passed = [MINUTE / 2; 2];
        let name = format!("{event:?}");
        lab.draw(vec![event]);
        assert_eq!(lab.app.idle.passed, [Duration::ZERO; 2], "{name}");
    }
    // The pointer rests, the window changes and the player plays.
    lab.app.idle.passed = [MINUTE / 2; 2];
    lab.draw(vec![
        Event::PointerMoved(Pos2::new(6., 5.)),
        Event::PointerGone,
        Event::WindowFocused(true),
        Event::ModifiersChanged(Modifiers::NONE),
        Event::Ime(ImeEvent::Preedit {
            text: String::new(),
            active_range_chars: None,
        }),
    ]);
    assert_eq!(lab.app.idle.passed, [MINUTE / 2; 2]);
    lab.app.local.take().unwrap().finish();
}

#[test]
fn the_first_key_after_the_time_is_lost_and_the_draft_is_not() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&crate::lab_dir(&temp).unwrap().join("draft"), 60);
    let store = lab.app.local.as_ref().unwrap().store.clone();
    assert!(store.lease(1).unwrap().bind_owner(101).unwrap());
    drop(store);
    crate::model::fixture::load(&mut lab.app.model, 4, 3);
    lab.app.go(Page::Chats);
    lab.app.model.drafts.insert(1, "Черновик".into());
    lab.app.model.draft_changed = true;
    lab.app.model.primary = Some(PeerId(1));
    let composer = crate::chat_keys::composer_id(lab.app.model.scope, PeerId(1));
    lab.draw(vec![]);
    lab.ctx.memory_mut(|mem| mem.request_focus(composer));
    lab.draw(vec![Event::Text("!".into())]);
    let written = lab.app.model.composer(PeerId(1)).to_owned();
    assert!(written.contains('!'), "{written}");
    lab.app.idle.passed[1] = MINUTE;
    lab.draw(vec![Event::Text("?".into()), key(Key::Enter)]);
    assert!(locked(&mut lab));
    unlock(&mut lab);
    // The texts stay out of sight until Telegram confirms the owner.
    let m = &mut lab.app.model;
    m.ingest(m.scope, tg::Event::Auth(Auth::Authorized));
    assert_eq!(m.drafts[&1], written);
    lab.app.local.take().unwrap().finish();
}

#[test]
fn work_under_way_ends_before_the_lock() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&crate::lab_dir(&temp).unwrap().join("work"), 60);
    let (done, wait) = std::sync::mpsc::channel::<()>();
    lab.app.run(&lab.ctx, move || {
        let _ = wait.recv();
        Ok(Completion::SwitchCancelled)
    });
    lab.app.idle.passed = [MINUTE; 2];
    for _ in 0..3 {
        // Coming back does not help any more.
        lab.draw(vec![key(Key::ArrowDown)]);
        assert!(lab.app.protection.is_none() && lab.app.local.is_some());
    }
    done.send(()).unwrap();
    wait_for_slot(&mut lab);
    lab.draw(vec![]);
    assert!(locked(&mut lab));
}

#[test]
fn a_file_ends_before_the_lock_but_cannot_hold_it_for_ever() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&crate::lab_dir(&temp).unwrap().join("file"), 60);
    crate::model::fixture::load(&mut lab.app.model, 4, 3);
    lab.app.go(Page::Chats);
    crate::attachment::fixture::install(&mut lab.app.model, PeerId(1));
    let answer = crate::attachment::fixture::write(&mut lab.app.model, PeerId(1));
    lab.app.idle.passed = [MINUTE; 2];
    lab.draw(vec![]);
    assert!(lab.app.protection.is_none() && lab.app.pending.is_none());
    assert!(lab.app.model.save_document.is_some());
    lab.app.idle.passed = [MINUTE + crate::attachment::PATIENCE; 2];
    lab.draw(vec![]);
    assert!(locked(&mut lab));
    drop(answer);
}

/// eframe draws nothing in a minimised window and calls `logic` alone.
pub(super) fn minimised(lab: &mut Lab) {
    let mut raw = RawInput::default();
    let root = raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
    root.minimized = Some(true);
    let (ctx, app) = (lab.ctx.clone(), &mut lab.app);
    let mut frame = eframe::Frame::_new_kittest();
    let _ = ctx.run_logic(&raw, |ctx| app.logic(ctx, &mut frame));
}

#[test]
fn a_minimised_window_locks_and_wakes_itself_for_it() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&crate::lab_dir(&temp).unwrap().join("minimised"), 60);
    let (tx, wakes) = mpsc::channel();
    lab.ctx.set_request_repaint_callback(move |info| {
        let _ = tx.send(info.delay);
    });
    // The key which has put the window away stays in the last picture.
    lab.draw(vec![key(Key::M)]);
    lab.app.idle.passed = [MINUTE / 2; 2];
    // A drawn frame leaves some repaints of its own behind.
    for _ in 0..5 {
        minimised(&mut lab);
    }
    while wakes.try_recv().is_ok() {}
    minimised(&mut lab);
    assert_eq!(lab.app.idle.passed, [MINUTE / 2; 2]);
    let next = wakes.try_iter().min().unwrap();
    assert!(next <= Duration::from_secs(20), "{next:?}");
    lab.app.idle.passed = [MINUTE; 2];
    minimised(&mut lab);
    // Everything after it follows from wakes, never from a drawn frame.
    while lab.app.page != Page::Unlock || lab.app.job.is_some() {
        let delay = wakes.recv_timeout(Duration::from_secs(10)).unwrap();
        if delay < Duration::from_secs(1) {
            minimised(&mut lab);
        }
    }
    assert!(lab.app.local.is_none() && lab.app.client.is_none());
}

#[test]
fn a_lock_which_waits_for_the_disk_is_not_started_again() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&crate::lab_dir(&temp).unwrap().join("shield"), 60);
    lab.app.shield = Some(AfterSave::Lock);
    lab.app.idle.passed = [MINUTE; 2];
    lab.draw(vec![]);
    assert!(lab.app.protection.is_none() && lab.app.pending.is_none());
    lab.app.shield = None;
    lab.app.local.take().unwrap().finish();
}

#[test]
fn signing_in_is_not_interrupted() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&crate::lab_dir(&temp).unwrap().join("login"), 60);
    for auth in [Auth::Login, Auth::Code, Auth::Password, Auth::Qr] {
        lab.app.model.auth = auth;
        lab.app.idle.passed = [MINUTE; 2];
        lab.draw(vec![]);
        assert!(lab.app.protection.is_none() && lab.app.local.is_some());
    }
    lab.app.model.auth = Auth::Offline;
    lab.draw(vec![]);
    assert!(!locked(&mut lab));
    lab.app.idle.passed = [MINUTE; 2];
    lab.draw(vec![]);
    assert!(locked(&mut lab));
}

#[test]
fn profiles_stay_open_until_a_choice_which_is_saved() {
    // A locked profile gets no messages, so no profile starts with a time.
    assert_eq!(Settings::default().auto_lock, 0);
    let old = serde_json::to_value(Settings::default()).unwrap();
    assert!(old.get("auto_lock").is_none());
    let kept = serde_json::from_value::<Settings>(old.clone()).unwrap();
    assert_eq!(kept.auto_lock, 0);
    assert_eq!(serde_json::to_value(kept).unwrap(), old);

    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&crate::lab_dir(&temp).unwrap().join("choice"), 0);
    lab.viewport.y = 2400.;
    lab.app.go(Page::Settings);
    lab.wait_for_labels(
        "Пока Oblique заблокирован, он не подключён к Telegram. Сообщения и уведомления придут только после разблокировки.",
        &[("Выключено", 1)],
    );
    for (label, seconds) in [
        ("1 минута", 60),
        ("5 минут", 300),
        ("1 час", 3600),
        ("5 часов", 18_000),
        ("Выключено", 0),
        ("5 минут", 300),
    ] {
        lab.click(label);
        assert_eq!(lab.app.settings.auto_lock, seconds);
    }
    lab.app.lock(&lab.ctx);
    assert!(locked(&mut lab));
    unlock(&mut lab);
    assert_eq!(lab.app.settings.auto_lock, 300);
    lab.app.local.take().unwrap().finish();
}
