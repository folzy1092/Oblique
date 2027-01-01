// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use egui::{Context, Key, Modifiers, RawInput, vec2};

struct Lab {
    ctx: Context,
    width: f32,
}

impl Default for Lab {
    fn default() -> Self {
        Self {
            ctx: Context::default(),
            width: 348.,
        }
    }
}

fn new_player() -> (tempfile::TempDir, Player) {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let root = dir.path().canonicalize().unwrap();
    #[cfg(not(unix))]
    let root = dir.path().to_owned();
    let mut player = Player::default();
    player.add(vec![root.join("first.wav"), root.join("second.wav")]);
    let mut state = player.control.lock();
    assert_eq!(state.queue.current, Some(1));
    state.status = Status::Paused;
    state.duration = Some(120_000);
    state.position = 10_000;
    drop(state);
    (dir, player)
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

impl Lab {
    fn run(
        &self,
        player: &mut Player,
        events: Vec<Event>,
        visible: bool,
        focused: bool,
        minimized: bool,
    ) {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.width, 360.))),
            events,
            focused,
            ..Default::default()
        };
        input.viewports.get_mut(&ViewportId::ROOT).unwrap().focused = Some(focused);
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .minimized = Some(minimized);
        let mut output = self.ctx.run_ui(input, |ui| {
            if visible {
                assert!(!player.compact_ui(ui), "seek must not open the full player");
            }
        });
        output.textures_delta.clear();
    }

    fn draw(&self, player: &mut Player, events: Vec<Event>) {
        self.run(player, events, true, true, false);
    }

    fn rect(&self) -> Rect {
        self.ctx
            .data(|data| data.get_temp(compact_rect_id()).unwrap())
    }

    fn slider(&self) -> egui::Id {
        self.ctx
            .data(|data| data.get_temp(compact_slider_id()).unwrap())
    }

    fn at(&self, fraction: f32) -> Pos2 {
        let rect = self.rect();
        Pos2::new(rect.left() + fraction * rect.width(), rect.center().y)
    }

    fn start(&self, player: &mut Player) -> Pos2 {
        self.draw(player, vec![]);
        self.draw(player, vec![]);
        let pos = self.at(0.30);
        self.draw(player, vec![Event::PointerMoved(pos), button(pos, true)]);
        assert_eq!(player.control.lock().position, 10_000);
        assert_eq!(player.control.lock().revision, 0);
        pos
    }

    fn release(&self, player: &mut Player, pos: Pos2) {
        self.draw(player, vec![Event::PointerMoved(pos), button(pos, false)]);
    }
}

#[test]
fn compact_seek_uses_real_native_pointer_and_commits_once_without_opening_or_playing() {
    let (_dir, mut player) = new_player();
    let lab = Lab::default();
    lab.start(&mut player);
    let far = lab.at(0.75);
    lab.draw(&mut player, vec![Event::PointerMoved(far)]);
    assert_eq!(player.control.lock().position, 10_000);
    assert_eq!(player.control.lock().revision, 0);
    lab.release(&mut player, far);
    let state = player.control.lock().clone();
    assert!(
        (85_000..=95_000).contains(&state.position),
        "{}",
        state.position
    );
    assert_eq!(state.revision, 1);
    assert_eq!(state.status, Status::Paused);
    assert_eq!(state.queue.current, Some(1));
    assert!(player.worker.is_none());
    lab.draw(&mut player, vec![]);
    assert_eq!(player.control.lock().revision, 1);

    // A normal click is a one-frame press and a release, not autoplay.
    let near = lab.at(0.40);
    lab.draw(
        &mut player,
        vec![Event::PointerMoved(near), button(near, true)],
    );
    assert_eq!(player.control.lock().revision, 1);
    lab.release(&mut player, near);
    let state = player.control.lock().clone();
    assert!((43_000..=53_000).contains(&state.position));
    assert_eq!(state.revision, 2);
    assert_eq!(state.status, Status::Paused);
    assert!(player.worker.is_none());
}

#[test]
fn compact_seek_fast_click_in_one_native_pass() {
    let (_dir, mut player) = new_player();
    let lab = Lab::default();
    lab.draw(&mut player, vec![]);
    lab.draw(&mut player, vec![]);
    let at = lab.at(0.60);
    lab.draw(
        &mut player,
        vec![Event::PointerMoved(at), button(at, true), button(at, false)],
    );
    let state = player.control.lock().clone();
    assert_eq!(state.revision, 1);
    assert!(
        (67_000..=77_000).contains(&state.position),
        "{}",
        state.position
    );
    assert_eq!(state.status, Status::Paused);
    assert!(player.worker.is_none());
}

#[test]
fn compact_seek_focus_viewport_hidden_and_replaced_owner_cancel_old_release() {
    for case in 0..8 {
        let (_dir, mut player) = new_player();
        let mut lab = Lab::default();
        let pos = lab.start(&mut player);
        match case {
            0 => lab.run(
                &mut player,
                vec![Event::WindowFocused(false)],
                true,
                false,
                false,
            ),
            1 => lab.run(&mut player, vec![], true, true, true),
            2 => {
                lab.width = 300.;
                lab.draw(&mut player, vec![]);
            }
            3 => lab.run(&mut player, vec![], false, true, false),
            4 => {
                let (_new_dir, replacement) = new_player();
                player = replacement;
            }
            5 => lab.draw(&mut player, vec![Event::PointerGone]),
            6 => lab.draw(
                &mut player,
                vec![Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
            ),
            7 => lab.draw(
                &mut player,
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Secondary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                }],
            ),
            _ => unreachable!(),
        }
        lab.release(&mut player, pos);
        let state = player.control.lock().clone();
        assert_eq!(state.position, 10_000, "case {case}");
        assert_eq!(state.revision, 0, "case {case}");
        assert_eq!(state.status, Status::Paused);
        assert!(player.worker.is_none());
        if case <= 4 {
            // A cancelled gesture must not disable later, fresh input.
            let fresh = lab.at(0.55);
            lab.draw(
                &mut player,
                vec![Event::PointerMoved(fresh), button(fresh, true)],
            );
            lab.release(&mut player, fresh);
            assert_eq!(player.control.lock().revision, 1, "fresh case {case}");
        }
    }
}

#[test]
fn compact_seek_revised_same_item_and_duration_or_status_change_cancel_old_drag() {
    for case in 0..4 {
        let (_dir, mut player) = new_player();
        let lab = Lab::default();
        lab.start(&mut player);
        {
            let mut state = player.control.lock();
            match case {
                0 => player.control.invalidate(&mut state),
                1 => state.duration = Some(90_000),
                2 => state.queue.current = Some(2),
                3 => state.status = Status::Finished,
                _ => unreachable!(),
            }
            state.position = 20_000;
        }
        let current = player.control.lock().clone();
        lab.release(&mut player, lab.at(0.8));
        let state = player.control.lock().clone();
        assert_eq!(state.position, current.position, "case {case}");
        assert_eq!(state.revision, current.revision);
        assert_eq!(state.queue.current, current.queue.current);
        assert_eq!(state.status, current.status);
        assert_eq!(state.duration, current.duration);
    }
}

#[test]
fn compact_seek_admission_rechecks_epoch_status_and_duration_under_the_action_lock() {
    for case in 0..4 {
        let (_dir, mut player) = new_player();
        let target = Target::from_state(&player.control.lock()).unwrap();
        {
            let mut state = player.control.lock();
            match case {
                // A repeated queue ID (e.g. Clear/Add or repeat) cannot reuse the old action.
                0 => player.control.invalidate(&mut state),
                1 => state.duration = Some(target.duration - 1),
                2 => state.status = Status::Finished,
                3 => state.queue.current = Some(2),
                _ => unreachable!(),
            }
        }
        player.notice = Some(crate::Failure::Read);
        let before = player.control.lock().clone();
        player.seek_compact_target(target, 80_000);
        let after = player.control.lock().clone();
        assert_eq!(after.position, before.position);
        assert_eq!(after.revision, before.revision);
        assert_eq!(after.status, before.status);
        assert_eq!(player.notice, Some(crate::Failure::Read));
        assert!(player.worker.is_none());
    }
}

#[test]
fn compact_seek_keyboard_is_native_focused_slider_and_narrow_unknown_is_disabled() {
    let (_dir, mut player) = new_player();
    let lab = Lab {
        width: 166.,
        ..Lab::default()
    };
    lab.draw(&mut player, vec![]);
    lab.draw(&mut player, vec![]);
    assert!(lab.rect().left() >= 0.);
    assert!(lab.rect().right() <= lab.width);
    assert!(lab.rect().width() >= 24.);
    let id = lab.slider();
    lab.ctx.memory_mut(|m| m.request_focus(id));
    lab.draw(
        &mut player,
        vec![Event::Key {
            key: Key::ArrowRight,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    let state = player.control.lock().clone();
    assert!(state.position > 10_000);
    assert_eq!(state.revision, 1);
    assert_eq!(state.status, Status::Paused);
    assert!(player.worker.is_none());
    player.control.lock().duration = None;
    lab.draw(&mut player, vec![]);
    let rect = lab.rect();
    let pos = rect.center();
    lab.draw(
        &mut player,
        vec![Event::PointerMoved(pos), button(pos, true)],
    );
    lab.release(&mut player, pos);
    assert_eq!(player.control.lock().position, state.position);
    assert_eq!(player.control.lock().revision, 1);
    assert!(player.worker.is_none());
}
