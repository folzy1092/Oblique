// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::{chat_keys, chats, model::fixture, profile::Settings};
use eframe::egui::{self, ImeEvent};
use oblique_telegram::{AccountId, Command, Scope, SendOptions};

const PEER: PeerId = PeerId(1);
const CTRL: Modifiers = Modifiers::CTRL.plus(Modifiers::COMMAND);

struct Stand {
    ctx: Context,
    m: Model,
    settings: Settings,
}

/// The composer of the first chat has the focus and a draft.
fn stand(enter_sends: bool, draft: &str) -> Stand {
    let mut m = Model::new(Scope {
        account: AccountId(3),
        generation: 4,
    });
    fixture::load(&mut m, 10, 5);
    m.timelines.get_mut(&PEER).unwrap().passive = true;
    m.drafts.insert(PEER.0, draft.into());
    let ctx = Context::default();
    ctx.set_os(egui::os::OperatingSystem::Windows);
    let mut stand = Stand {
        ctx,
        m,
        settings: Settings {
            profile: false,
            enter_sends,
            ..Default::default()
        },
    };
    stand.draw(vec![]);
    let id = composer_id(stand.m.scope, PEER);
    stand.ctx.memory_mut(|mem| mem.request_focus(id));
    stand.draw(vec![]);
    stand
}

impl Stand {
    fn draw(&mut self, events: Vec<Event>) {
        let input = egui::RawInput {
            focused: true,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1440., 840.),
            )),
            events,
            ..Default::default()
        };
        let mut wallpaper = Default::default();
        let (m, settings) = (&mut self.m, &mut self.settings);
        self.ctx
            .run_ui(input, |ui| {
                let palette = settings.theme.palette(false);
                chats::render(ui, m, settings, palette, &mut wallpaper);
            })
            .drop_without_applying_deltas();
    }

    /// Texts which have left, and nothing may leave twice.
    fn sent(&self) -> Vec<&str> {
        let texts = self.m.commands.iter().filter_map(|c| match c {
            Command::Send { peer, text, .. } => {
                assert_eq!(*peer, PEER);
                Some(text.as_str())
            }
            _ => None,
        });
        texts.collect()
    }
}

fn press(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn enter(modifiers: Modifiers) -> Vec<Event> {
    let mut release = press(Key::Enter, modifiers);
    if let Event::Key { pressed, .. } = &mut release {
        *pressed = false;
    }
    vec![press(Key::Enter, modifiers), release]
}

fn text(value: &str) -> Event {
    Event::Text(value.into())
}

#[test]
fn enter_sends_once_and_shift_enter_starts_a_line() {
    let mut s = stand(true, "Привет");
    s.draw(enter(Modifiers::SHIFT));
    assert_eq!(s.m.composer(PEER), "Привет\n");
    assert!(s.sent().is_empty());
    // Held down, it is still one press.
    let mut held = enter(Modifiers::NONE);
    held.pop();
    s.draw(held.clone());
    assert_eq!(s.sent().len(), 1);
    assert!(s.sent()[0].starts_with("Привет"));
    s.draw(held);
    s.draw(enter(Modifiers::NONE));
    s.draw(enter(Modifiers::NONE));
    assert_eq!(s.sent().len(), 1);
    assert_eq!(s.m.composer(PEER), "");
}

#[test]
fn a_key_which_is_still_down_does_not_send_the_next_text() {
    let mut s = stand(true, "");
    let mut held = enter(Modifiers::NONE);
    held.pop();
    s.draw(held.clone());
    s.draw(vec![text("Дальше")]);
    s.draw(held);
    s.draw(vec![]);
    assert!(s.sent().is_empty());
    assert_eq!(s.m.composer(PEER), "Дальше");
    // This one ends with a release, so the next press is a new one.
    s.draw(enter(Modifiers::NONE));
    assert!(s.sent().is_empty());
    s.draw(enter(Modifiers::NONE));
    assert_eq!(s.sent(), ["Дальше"]);
}

#[test]
fn a_deferred_press_does_not_send_the_text_of_another_chat() {
    let mut s = stand(true, "");
    let other = PeerId(2);
    s.m.timelines.entry(other).or_default().passive = true;
    s.m.secondary = Some(other);
    s.m.drafts.insert(other.0, "Другому".into());
    s.draw(vec![]);
    let mut events = vec![text("текст")];
    events.extend(enter(Modifiers::NONE));
    s.draw(events);
    let id = composer_id(s.m.scope, other);
    s.ctx.memory_mut(|mem| mem.request_focus(id));
    s.draw(vec![]);
    s.draw(vec![]);
    assert_eq!(s.ctx.memory(|mem| mem.focused()), Some(id));
    let sent = |s: &Stand| {
        let to = |c: &Command| matches!(c, Command::Send { peer, .. } if *peer == other);
        s.m.commands.iter().filter(|c| to(c)).count()
    };
    assert_eq!(sent(&s), 0);
    assert_eq!(s.m.composer(other), "Другому");
    // Its own press does.
    s.draw(enter(Modifiers::NONE));
    assert_eq!(sent(&s), 1);
}

#[test]
fn an_empty_composer_gets_neither_a_message_nor_a_line() {
    let mut s = stand(true, "");
    s.draw(enter(Modifiers::NONE));
    assert!(s.sent().is_empty() && s.m.composer(PEER).is_empty());
}

#[test]
fn the_other_choice_keeps_enter_for_lines() {
    let mut s = stand(false, "Привет");
    s.draw(enter(Modifiers::NONE));
    assert_eq!(s.m.composer(PEER), "Привет\n");
    assert!(s.sent().is_empty());
    s.draw(enter(CTRL));
    assert_eq!(s.sent().len(), 1);
    // Command and Enter sends with either choice.
    let mut s = stand(true, "Привет");
    s.draw(enter(CTRL));
    assert_eq!(s.sent(), ["Привет"]);
}

#[test]
fn text_of_the_same_frame_belongs_to_the_message_only_before_enter() {
    let mut s = stand(true, "При");
    let mut events = vec![press(Key::V, Modifiers::NONE), text("вет")];
    events.extend(enter(Modifiers::NONE));
    s.draw(events);
    assert!(s.sent().is_empty());
    assert_eq!(s.m.composer(PEER), "Привет");
    s.draw(vec![text("дальше")]);
    assert_eq!(s.sent(), ["Привет"]);
    assert_eq!(s.m.composer(PEER), "дальше");

    let mut s = stand(true, "Раз");
    let mut events = enter(Modifiers::NONE);
    events.push(text("два"));
    s.draw(events);
    assert_eq!(s.sent(), ["Раз"]);
    assert_eq!(s.m.composer(PEER), "два");

    // Nobody can tell where to cut a text which has already joined.
    let mut s = stand(true, "");
    let mut events = vec![text("раз")];
    events.extend(enter(Modifiers::NONE));
    events.push(text("два"));
    s.draw(events);
    s.draw(vec![]);
    assert!(s.sent().is_empty());
    assert_eq!(s.m.composer(PEER), "раздва");
}

#[test]
fn a_deferred_press_dies_with_the_focus() {
    let mut s = stand(true, "");
    let mut events = vec![text("текст")];
    events.extend(enter(Modifiers::NONE));
    s.draw(events);
    let id = composer_id(s.m.scope, PEER);
    s.ctx.memory_mut(|mem| mem.surrender_focus(id));
    s.draw(vec![]);
    s.ctx.memory_mut(|mem| mem.request_focus(id));
    s.draw(vec![]);
    s.draw(vec![]);
    assert!(s.sent().is_empty());
    assert_eq!(s.m.composer(PEER), "текст");
}

#[test]
fn an_input_method_keeps_enter_for_itself() {
    let preedit = |text: &str| {
        Event::Ime(ImeEvent::Preedit {
            text: text.into(),
            active_range_chars: None,
        })
    };
    let mut s = stand(true, "Ответ");
    s.draw(vec![preedit("あ")]);
    s.draw(enter(Modifiers::NONE));
    assert!(s.sent().is_empty() && !s.m.composer(PEER).contains('\n'));
    let mut events = enter(Modifiers::NONE);
    events.push(Event::Ime(ImeEvent::Commit("あ".into())));
    s.draw(events);
    assert!(s.sent().is_empty());
    assert_eq!(s.m.composer(PEER), "Ответあ");
    s.draw(enter(Modifiers::NONE));
    assert_eq!(s.sent(), ["Ответあ"]);
}

#[test]
fn enter_passes_every_guard_of_the_send_button() {
    // A password asks first, and a second Enter is not the answer.
    let mut s = stand(true, "");
    s.m.update_composer(&s.ctx, PEER, "пароль: А3бв".into());
    for _ in 0..3 {
        s.draw(enter(Modifiers::NONE));
        assert!(s.sent().is_empty() && s.m.guard.pending.is_some());
    }
    // The drafts have not been read yet.
    let mut s = stand(true, "Текст");
    s.m.drafts_ready = false;
    s.draw(enter(Modifiers::NONE));
    s.m.drafts_ready = true;
    s.draw(vec![]);
    assert!(s.sent().is_empty());
    // The chosen time stays with the message.
    let mut s = stand(true, "Текст");
    let options = SendOptions {
        schedule_date: Some(i32::MAX),
        ..Default::default()
    };
    s.m.set_send_options(PEER, options);
    s.draw(enter(Modifiers::NONE));
    assert!(s.m.commands.iter().all(|c| !matches!(c,
        Command::Send { options, .. } if options.schedule_date.is_none())));
    // Without the window in front nothing may leave.
    let mut s = stand(true, "Текст");
    let events = enter(Modifiers::NONE);
    let (m, settings) = (&mut s.m, &mut s.settings);
    let input = egui::RawInput {
        focused: false,
        events,
        ..Default::default()
    };
    s.ctx
        .run_ui(input, |ui| {
            let palette = settings.theme.palette(false);
            chats::render(ui, m, settings, palette, &mut Default::default());
        })
        .drop_without_applying_deltas();
    assert!(s.sent().is_empty());
}

#[test]
fn enter_outside_the_composer_is_left_to_its_owner() {
    let s = stand(true, "Текст");
    let other = chat_keys::list_id(s.m.scope);
    s.ctx.memory_mut(|mem| mem.request_focus(other));
    let input = egui::RawInput {
        focused: true,
        events: enter(Modifiers::NONE),
        ..Default::default()
    };
    s.ctx
        .run_ui(input, |ui| {
            assert_eq!(take(ui.ctx(), &s.m, true), None);
            assert!(ui.input(|i| i.key_pressed(Key::Enter)));
        })
        .drop_without_applying_deltas();
}

#[test]
fn an_open_menu_or_list_never_sends() {
    let mut s = stand(true, "Текст");
    let popup = Id::unique("menu");
    egui::Popup::open_id(&s.ctx, popup);
    let input = egui::RawInput {
        focused: true,
        events: enter(Modifiers::NONE),
        ..Default::default()
    };
    let m = &s.m;
    s.ctx
        .run_ui(input, |ui| {
            assert!(egui::Popup::is_any_open(ui.ctx()));
            assert_eq!(chat_keys::take(ui.ctx(), m), None);
            assert!(!ui.input(|i| i.key_pressed(Key::Enter)));
        })
        .drop_without_applying_deltas();
    egui::Popup::close_id(&s.ctx, popup);
    s.draw(vec![]);
    assert!(s.sent().is_empty());
}

#[test]
fn a_modifier_which_went_down_in_the_same_frame_is_not_a_plain_enter() {
    let shift = || press(Key::ShiftLeft, Modifiers::NONE);
    let release = |event: Event| match event {
        Event::Key {
            key,
            physical_key,
            modifiers,
            ..
        } => Event::Key {
            key,
            physical_key,
            pressed: false,
            repeat: false,
            modifiers,
        },
        _ => unreachable!(),
    };
    let plain = || press(Key::Enter, Modifiers::NONE);
    assert_eq!(judge(&[shift(), plain()], false), Press::Lost);
    assert_eq!(
        judge(&[shift(), release(shift()), plain()], false),
        Press::Now
    );
    assert_eq!(judge(&[plain(), shift(), text("Б")], false), Press::Now);
    for other in [Event::Cut, Event::Paste("текст".into())] {
        assert_eq!(judge(&[other.clone(), plain()], false), Press::Lost);
        assert_eq!(judge(&[plain(), other], false), Press::Lost);
    }
    assert_eq!(judge(&[press(Key::A, CTRL), plain()], false), Press::Lost);
    assert_eq!(judge(&[], false), Press::Lost);
    assert_eq!(judge(&[], true), Press::Now);
}
