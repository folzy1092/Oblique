// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::{chat_keys, chats, model::fixture, profile::Settings};
use eframe::egui::{self, ImeEvent};
use oblique_telegram::{AccountId, Command, Event as Reply, Scope, SendOptions};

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
        self.pass(events).drop_without_applying_deltas();
    }

    fn pass(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            focused: true,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1440., 840.),
            )),
            events,
            ..Default::default()
        };
        // As in every pass of the program.
        self.m.send_next();
        let mut wallpaper = Default::default();
        let (m, settings) = (&mut self.m, &mut self.settings);
        self.ctx.run_ui(input, |ui| {
            let palette = settings.theme.palette(false);
            chats::render(ui, m, settings, palette, &mut wallpaper);
        })
    }

    fn shows(&mut self, words: &str) -> bool {
        let mut out = self.pass(vec![]);
        out.textures_delta.clear();
        out.shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains(words)))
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

    // Too late to cut the text there, but its parts stay apart.
    let mut s = stand(true, "");
    let mut events = vec![text("раз")];
    events.extend(enter(Modifiers::NONE));
    events.push(text("два"));
    s.draw(events);
    s.draw(vec![]);
    assert!(s.sent().is_empty());
    assert_eq!(s.m.composer(PEER), "раз\nдва");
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

impl Stand {
    fn request(&self, value: &str) -> u64 {
        let request = self.m.commands.iter().rev().find_map(|c| match c {
            Command::Send { request, text, .. } if text == value => Some(*request),
            _ => None,
        });
        request.unwrap()
    }

    /// The worker has put this message into its queue.
    fn staged(&mut self, value: &str) {
        let request = self.request(value);
        let options = self.m.commands.iter().find_map(|c| match c {
            Command::Send {
                request: r,
                options,
                ..
            } if *r == request => Some(*options),
            _ => None,
        });
        let event = Reply::Pending {
            reply_to: None,
            options: options.unwrap(),
            request: Some(request),
            peer: PEER,
            random_id: 70 + request as i64,
            text: value.into(),
        };
        self.m.ingest(self.m.scope, event);
    }

    /// Two messages, the first of which is still being prepared.
    fn two(&mut self) {
        self.draw(vec![text("раз")]);
        self.draw(enter(Modifiers::NONE));
        self.draw(vec![text("два")]);
        self.draw(enter(Modifiers::NONE));
        assert_eq!(self.sent(), ["раз"]);
        assert_eq!(self.m.composer(PEER), "два");
        assert!(self.m.sends_next(PEER) && self.m.notice.is_none());
    }
}

#[test]
fn quick_messages_leave_one_by_one() {
    const NEXT: &str = "Следующее уйдёт сразу за ним";
    let mut s = stand(true, "");
    s.draw(vec![text("раз")]);
    s.draw(enter(Modifiers::NONE));
    assert!(s.shows("Подготовка…") && !s.shows(NEXT));
    let mut s = stand(true, "");
    s.two();
    assert!(s.shows(NEXT));
    // An impatient second press belongs to the same message.
    s.draw(enter(Modifiers::NONE));
    s.draw(vec![]);
    assert_eq!(s.sent(), ["раз"]);
    s.staged("раз");
    s.draw(vec![]);
    assert_eq!(s.sent(), ["раз", "два"]);
    assert_eq!(s.m.composer(PEER), "");
    s.draw(vec![text("три")]);
    s.draw(enter(Modifiers::NONE));
    assert_eq!(s.sent(), ["раз", "два"]);
    s.staged("два");
    for _ in 0..3 {
        s.draw(vec![]);
    }
    s.staged("три");
    for _ in 0..3 {
        s.draw(vec![]);
    }
    assert_eq!(s.sent(), ["раз", "два", "три"]);
    assert_eq!(s.m.composer(PEER), "");
    assert_eq!(s.m.pending.len(), 3);
}

#[test]
fn a_waiting_press_keeps_the_choices_of_its_message() {
    let mut s = stand(true, "");
    s.two();
    s.draw(enter(CTRL | Modifiers::SHIFT));
    s.staged("раз");
    s.draw(vec![]);
    let quiet = |c: &Command| match c {
        Command::Send { options, .. } => Some(options.silent),
        _ => None,
    };
    let sent: Vec<_> = s.m.commands.iter().filter_map(quiet).collect();
    assert_eq!(sent, [false, true]);
}

#[test]
fn a_waiting_press_dies_with_everything_it_was_meant_for() {
    let other = PeerId(2);
    type Change = fn(&mut Stand);
    let changes: [(&str, Change); 9] = [
        ("text", |s| s.draw(vec![text("!")])),
        ("choices", |s| {
            let options = SendOptions {
                silent: true,
                ..Default::default()
            };
            s.m.set_send_options(PEER, options);
        }),
        ("reply", |s| {
            s.m.replies.insert(PEER, oblique_telegram::MessageId(3));
        }),
        ("chat", |s| s.m.open(PeerId(2))),
        ("correction", |s| {
            let row = s.m.timelines[&PEER]
                .rows
                .iter()
                .find(|row| crate::actions::Change::eligible(row, crate::actions::Operation::Edit));
            let row = row.unwrap().clone();
            s.m.change =
                crate::actions::Change::new(s.m.scope, &row, crate::actions::Operation::Edit);
            assert!(s.m.change.is_some());
        }),
        ("lock", |s| s.m.forget_next_sends()),
        ("failure", |s| {
            let request = s.request("раз");
            let error = oblique_telegram::Failure::Server;
            let event = Reply::SendFailed {
                peer: PEER,
                request,
                error,
            };
            s.m.ingest(s.m.scope, event);
        }),
        ("connection", |s| {
            let (scope, dialogs) = (s.m.scope, s.m.dialogs.clone());
            s.m.ingest(scope, Reply::Auth(oblique_telegram::Auth::Offline));
            s.m.ingest(scope, Reply::Auth(oblique_telegram::Auth::Authorized));
            let event = Reply::Dialogs {
                archived: false,
                dialogs,
                more: false,
            };
            s.m.ingest(scope, event);
        }),
        ("nothing", |_| ()),
    ];
    for (what, change) in changes {
        let mut s = stand(true, "");
        s.m.timelines.entry(other).or_default().passive = true;
        s.two();
        let first = s.request("раз");
        change(&mut s);
        // Back to what it was does not bring the press back.
        s.draw(vec![]);
        if what == "text" {
            s.draw(vec![press(Key::Backspace, Modifiers::NONE)]);
            assert_eq!(s.m.composer(PEER), "два");
        }
        s.m.change = None;
        s.m.open(PEER);
        s.m.commands.retain(|c| matches!(c, Command::Send { .. }));
        let event = Reply::Pending {
            reply_to: None,
            options: Default::default(),
            request: Some(first),
            peer: PEER,
            random_id: 77,
            text: "раз".into(),
        };
        s.m.ingest(s.m.scope, event);
        for _ in 0..3 {
            s.draw(vec![]);
        }
        let left = s.sent().contains(&"два");
        assert_eq!(left, what == "nothing", "{what}");
        assert!(!s.m.sends_next(PEER), "{what}");
    }
}

#[test]
fn a_waiting_press_still_meets_the_paste_guard() {
    let mut s = stand(true, "");
    s.draw(vec![text("раз")]);
    s.draw(enter(Modifiers::NONE));
    s.draw(vec![text("пароль: А3бв")]);
    s.draw(enter(Modifiers::NONE));
    assert!(s.m.guard.pending.is_none());
    s.staged("раз");
    s.draw(vec![]);
    assert!(s.m.guard.pending.is_some());
    assert_eq!(s.sent(), ["раз"]);
}

#[test]
fn a_draft_which_is_being_saved_waits_for_the_disk() {
    let stand = || {
        #[cfg_attr(not(feature = "lab"), allow(unused_mut))]
        let mut s = stand(true, "");
        #[cfg(feature = "lab")]
        {
            // The fixture has no disk to wait for.
            s.m.offline_fixture = false;
        }
        s
    };
    let mut s = stand();
    s.draw(vec![text("раз")]);
    s.draw(enter(Modifiers::NONE));
    s.draw(vec![text("два")]);
    // Both texts are on their way to the disk.
    s.m.draft_marks().unwrap();
    s.draw(enter(Modifiers::NONE));
    s.staged("раз");
    for _ in 0..3 {
        s.draw(vec![]);
    }
    assert_eq!(s.sent(), ["раз"]);
    s.m.confirm_saved_pairs();
    s.draw(vec![]);
    assert_eq!(s.sent(), ["раз", "два"]);

    // The key can also come in the middle of it.
    let mut s = stand();
    s.draw(vec![text("раз")]);
    s.draw(enter(Modifiers::NONE));
    s.draw(vec![text("два")]);
    s.m.draft_marks().unwrap();
    s.staged("раз");
    s.draw(enter(Modifiers::NONE));
    s.draw(vec![]);
    assert!(s.sent() == ["раз"] && s.m.notice.is_none());
    s.m.confirm_saved_pairs();
    for _ in 0..3 {
        s.draw(vec![]);
    }
    assert_eq!(s.sent(), ["раз", "два"]);
}

/// Three messages, one in each state, and a connection which breaks.
#[test]
fn a_break_loses_neither_a_text_nor_sends_one_twice() {
    let mut s = stand(true, "");
    s.two();
    s.staged("раз");
    s.draw(vec![]);
    let second = s.request("два");
    s.draw(vec![text("три")]);
    s.draw(enter(Modifiers::NONE));
    let (scope, dialogs) = (s.m.scope, s.m.dialogs.clone());
    s.m.ingest(scope, Reply::Auth(oblique_telegram::Auth::Offline));
    let failed = Reply::SendFailed {
        peer: PEER,
        request: second,
        error: oblique_telegram::Failure::Offline,
    };
    s.m.ingest(scope, failed);
    s.m.ingest(scope, Reply::Auth(oblique_telegram::Auth::Authorized));
    let event = Reply::Dialogs {
        archived: false,
        dialogs,
        more: false,
    };
    s.m.ingest(scope, event);
    for _ in 0..3 {
        s.draw(vec![]);
    }
    assert!(s.sent().is_empty());
    assert_eq!(s.m.draft_pair(PEER), Some(("два", "три")));
}

/// Clicks on the first place where the list shows this chat.
fn click_chat(s: &mut Stand, peer: PeerId, touch: bool) {
    let title = s.m.dialog(peer).unwrap().title.clone();
    let mut out = s.pass(vec![]);
    out.textures_delta.clear();
    let pos = out.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(t) if t.galley.text().contains(&title) => {
            Some(crate::text_layout_bounds(t).center())
        }
        _ => None,
    });
    let pos = pos.unwrap();
    for pressed in [true, false] {
        let mut events = vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: Modifiers::NONE,
            },
        ];
        if touch {
            events.push(Event::Touch {
                device_id: egui::TouchDeviceId(1),
                id: egui::TouchId(1),
                phase: if pressed {
                    egui::TouchPhase::Start
                } else {
                    egui::TouchPhase::End
                },
                pos,
                force: None,
            });
        }
        s.draw(events);
    }
}

#[test]
fn a_chat_opened_with_the_mouse_takes_the_next_words() {
    let other = PeerId(2);
    let mut s = stand(true, "");
    click_chat(&mut s, other, false);
    assert_eq!(s.m.primary, Some(other));
    s.draw(vec![text("Привет")]);
    assert_eq!(s.m.composer(other), "Привет");
    assert_eq!(s.m.composer(PEER), "");

    // The keys of the list go on from there, as long as nothing is written.
    let mut s = stand(true, "");
    click_chat(&mut s, other, false);
    s.draw(vec![press(Key::ArrowDown, Modifiers::ALT)]);
    let next = s.m.primary.unwrap();
    assert!(next != other && next != PEER);
    let row = chat_keys::row_id(s.m.scope, next);
    assert!(s.ctx.memory(|mem| mem.has_focus(row)));
    s.m.drafts.insert(other.0, "Черновик".into());
    click_chat(&mut s, other, false);
    s.draw(vec![press(Key::ArrowDown, Modifiers::ALT)]);
    assert_eq!(s.m.primary, Some(other));
}

#[test]
fn an_opened_chat_leaves_the_focus_where_it_belongs() {
    let other = PeerId(2);
    let focus = |s: &Stand| s.ctx.memory(|mem| mem.focused());
    // A finger may only want to read.
    let mut s = stand(true, "");
    click_chat(&mut s, other, true);
    assert_eq!((s.m.primary, focus(&s)), (Some(other), None));
    // Nobody can write here.
    let mut s = stand(true, "");
    let index = s.m.dialogs.iter().position(|d| d.peer == other).unwrap();
    s.m.dialogs[index].group = Some(std::sync::Arc::new(
        oblique_telegram::GroupInfo::Unavailable,
    ));
    click_chat(&mut s, other, false);
    assert_eq!((s.m.primary, focus(&s)), (Some(other), None));
    // A field which was not on the screen in time does not get it later.
    let mut s = stand(true, "");
    s.m.take_focus = Some(other);
    s.draw(vec![]);
    s.m.open(other);
    s.draw(vec![]);
    assert_ne!(focus(&s), Some(composer_id(s.m.scope, other)));
    // The search was left open in this chat.
    let mut s = stand(true, "");
    let search = chat_keys::search_id(s.m.scope, other);
    chat_keys::show_search(&s.ctx, s.m.scope, other, true);
    s.ctx.memory_mut(|mem| mem.surrender_focus(search));
    click_chat(&mut s, other, false);
    assert_eq!((s.m.primary, focus(&s)), (Some(other), Some(search)));
}

impl Stand {
    fn all(&self) -> Vec<(PeerId, &str, bool)> {
        let all = self.m.commands.iter().filter_map(|c| match c {
            Command::Send {
                peer,
                text,
                options,
                ..
            } => Some((*peer, text.as_str(), options.silent)),
            _ => None,
        });
        all.collect()
    }

    fn type_and_send(&mut self, value: &str) {
        self.draw(vec![text(value)]);
        self.draw(enter(Modifiers::NONE));
    }
}

/// Three messages, each with its Enter, before the first is on its way.
#[test]
fn three_messages_in_one_wait_do_not_become_one_word() {
    let mut s = stand(true, "");
    s.type_and_send("раз");
    s.type_and_send("два");
    s.type_and_send("три");
    s.staged("раз");
    s.draw(vec![]);
    assert_eq!(s.sent(), ["раз", "два\nтри"]);
}

/// Enter, and then another chat before the one before is on its way.
#[test]
fn a_message_left_behind_in_its_chat_is_told() {
    let mut s = stand(true, "");
    s.m.timelines.entry(PeerId(2)).or_default().passive = true;
    s.two();
    click_chat(&mut s, PeerId(2), false);
    s.staged("раз");
    for _ in 0..3 {
        s.draw(vec![]);
    }
    assert_eq!(s.sent(), ["раз"]);
    let notice = s.m.notice.as_deref().unwrap_or_default();
    assert!(notice.contains("вы ушли из чата"), "{notice}");
    assert_eq!(s.m.stored_composer(PEER), "два");
}

fn focus_field(s: &mut Stand, peer: PeerId) {
    let id = composer_id(s.m.scope, peer);
    s.ctx.memory_mut(|mem| mem.request_focus(id));
    s.draw(vec![]);
}

/// The warning says that the text is still in its field.
#[test]
fn the_warning_goes_when_no_text_is_left_behind_any_more() {
    let other = PeerId(2);
    let left = || {
        let mut s = stand(true, "");
        for n in 2..=3 {
            s.m.timelines.entry(PeerId(n)).or_default().passive = true;
        }
        s.two();
        click_chat(&mut s, other, false);
        s.staged("раз");
        s.draw(vec![]);
        assert!(s.m.notice.is_some());
        s
    };
    // The person takes it back.
    let mut s = left();
    click_chat(&mut s, PEER, false);
    focus_field(&mut s, PEER);
    s.draw(vec![press(Key::A, CTRL)]);
    s.draw(vec![text("Д")]);
    assert!(s.m.notice.is_some());
    s.draw(vec![press(Key::Backspace, Modifiers::NONE)]);
    assert_eq!((s.m.composer(PEER), &s.m.notice), ("", &None));

    // Two chats, and one of them is settled.
    let mut s = left();
    s.m.next_sends.lab_left(PeerId(3));
    focus_field(&mut s, other);
    s.m.update_composer(&s.ctx.clone(), PEER, String::new());
    assert!(s.m.notice.is_some());
    s.m.update_composer(&s.ctx.clone(), PeerId(3), "а".into());
    s.m.update_composer(&s.ctx.clone(), PeerId(3), String::new());
    assert!(s.m.notice.is_none());
}

/// Silent first, then an impatient Enter for the same text.
#[test]
fn an_impatient_enter_keeps_a_silent_press_silent() {
    let mut s = stand(true, "");
    s.type_and_send("раз");
    s.draw(vec![text("два")]);
    s.draw(enter(CTRL | Modifiers::SHIFT));
    s.draw(enter(Modifiers::NONE));
    s.staged("раз");
    s.draw(vec![]);
    let waited = s.all()[1].2;
    // Without a wait the first press alone would have decided.
    let mut s = stand(true, "два");
    s.draw(enter(CTRL | Modifiers::SHIFT));
    s.draw(enter(Modifiers::NONE));
    assert!(
        waited && s.all()[0].2,
        "the silent press has become a loud one"
    );
}

/// Two open chats, each with a press which waits.
#[test]
fn two_panes_with_a_waiting_press_each_send_to_their_own_chat() {
    let other = PeerId(2);
    let mut s = stand(true, "");
    s.m.timelines.entry(other).or_default().passive = true;
    s.m.secondary = Some(other);
    s.type_and_send("раз");
    s.type_and_send("два");
    let id = composer_id(s.m.scope, other);
    s.draw(vec![]);
    s.ctx.memory_mut(|mem| mem.request_focus(id));
    s.draw(vec![]);
    s.type_and_send("one");
    s.type_and_send("two");
    for (peer, value) in [(other, "one"), (PEER, "раз")] {
        let request = s.request(value);
        let event = Reply::Pending {
            reply_to: None,
            options: Default::default(),
            request: Some(request),
            peer,
            random_id: 900 + request as i64,
            text: value.into(),
        };
        s.m.ingest(s.m.scope, event);
        s.draw(vec![]);
    }
    let texts: Vec<_> = s.all().iter().map(|a| (a.0, a.1)).collect();
    let expected = [(PEER, "раз"), (other, "one"), (other, "two"), (PEER, "два")];
    assert_eq!(texts, expected);
}

/// One letter of the next message, while the one before still waits.
#[test]
fn one_letter_behind_a_waiting_message_starts_a_line() {
    let mut s = stand(true, "");
    s.two();
    s.draw(vec![text("т")]);
    s.staged("раз");
    s.draw(vec![]);
    // The cursor stays behind the letter.
    s.draw(vec![text("ри")]);
    s.draw(enter(Modifiers::NONE));
    assert_eq!(s.sent(), ["раз", "два\nтри"]);
    // A sign corrects the message which waits, and starts nothing.
    let mut s = stand(true, "");
    s.two();
    s.draw(vec![text("!")]);
    assert_eq!(s.m.composer(PEER), "два!");
}

/// The next message, written with an input method or pasted, behind a press
/// which still waits.
#[test]
fn every_way_to_write_behind_a_waiting_message_starts_a_line() {
    let ways: [(&str, Vec<Event>); 4] = [
        ("typed", vec![text("три")]),
        (
            "input method",
            vec![Event::Ime(ImeEvent::Commit("три".into()))],
        ),
        ("pasted", vec![Event::Paste("https://example.org/a".into())]),
        ("typed with Enter in one frame", {
            let mut all = vec![text("три")];
            all.extend(enter(Modifiers::NONE));
            all
        }),
    ];
    let mut wrong = vec![];
    for (what, events) in ways {
        let mut s = stand(true, "");
        s.two();
        s.draw(events);
        s.draw(enter(Modifiers::NONE));
        s.staged("раз");
        for _ in 0..3 {
            s.draw(vec![]);
        }
        if !s.sent().get(1).is_some_and(|t| t.starts_with("два\n")) {
            wrong.push(what);
        }
    }
    assert!(wrong.is_empty(), "one word: {wrong:?}");
}

/// The undo of the field after the line which nobody has typed.
#[test]
fn the_undo_behind_a_waiting_message_glues_no_words() {
    let mut s = stand(true, "");
    s.two();
    for c in ["т", "р", "и"] {
        s.draw(vec![text(c)]);
    }
    for _ in 0..80 {
        s.draw(vec![]);
    }
    let mut seen = vec![s.m.composer(PEER).to_owned()];
    for _ in 0..4 {
        s.draw(vec![press(Key::Z, CTRL)]);
        s.draw(vec![]);
        seen.push(s.m.composer(PEER).to_owned());
    }
    assert_eq!(seen[0], "два\nтри");
    assert!(
        !seen
            .iter()
            .any(|t| t.starts_with("двт") || t == "дват" || t == "дватри")
    );
}

/// Leave and come back while the first message is still on its way.
#[test]
fn a_message_which_waited_leaves_with_the_next_enter() {
    let mut s = stand(true, "");
    s.m.timelines.entry(PeerId(2)).or_default().passive = true;
    s.two();
    click_chat(&mut s, PeerId(2), false);
    click_chat(&mut s, PEER, false);
    s.staged("раз");
    for _ in 0..3 {
        s.draw(vec![]);
    }
    s.draw(enter(Modifiers::NONE));
    assert_eq!(s.sent(), ["раз", "два"]);
}

/// The message has left in the end, and Telegram has it.
#[test]
fn the_warning_goes_when_the_message_has_been_sent() {
    let mut s = stand(true, "");
    s.m.timelines.entry(PeerId(2)).or_default().passive = true;
    s.two();
    click_chat(&mut s, PeerId(2), false);
    s.staged("раз");
    s.draw(vec![]);
    assert!(s.m.notice.is_some());
    click_chat(&mut s, PEER, false);
    s.draw(vec![]);
    s.draw(enter(Modifiers::NONE));
    s.staged("два");
    for (id, request) in [(500, "раз"), (501, "два")].map(|(id, t)| (id, s.request(t))) {
        let event = Reply::Sent {
            peer: PEER,
            random_id: 70 + request as i64,
            id: oblique_telegram::MessageId(id),
        };
        s.m.ingest(s.m.scope, event);
        s.draw(vec![]);
    }
    assert_eq!(s.sent(), ["раз", "два"]);
    assert!(
        s.m.notice.is_none(),
        "the message is there, and the screen denies it"
    );
}

#[test]
fn the_warning_stays_when_another_chat_sends() {
    let mut s = stand(true, "");
    let other = PeerId(2);
    s.m.timelines.entry(other).or_default().passive = true;
    s.two();
    click_chat(&mut s, other, false);
    s.staged("раз");
    s.draw(vec![]);
    let warning = s.m.notice.clone();
    assert!(warning.is_some());
    let id = composer_id(s.m.scope, other);
    s.ctx.memory_mut(|mem| mem.request_focus(id));
    s.draw(vec![]);
    s.type_and_send("привет");
    s.draw(vec![]);
    assert_eq!(s.m.composer(PEER), "два");
    assert_eq!(s.m.notice, warning);
}
