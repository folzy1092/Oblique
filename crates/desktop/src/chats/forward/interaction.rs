// SPDX-License-Identifier: GPL-3.0-or-later
//! Exercise the real chat, context menu and modal at the minimum window size.
use super::*;
use crate::{chats, model::fixture, profile::Settings};
use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, Rect, Shape, Vec2};
use oblique_telegram::{AccountId, Command, GroupDetails, GroupInfo, GroupKind, Kind, Limits};

struct Chat {
    ctx: Context,
    model: Model,
    settings: Settings,
    size: Vec2,
    time: f64,
    /// Between two frames. Long enough that two clicks are not a double click.
    step: f64,
    focused: bool,
}

const SCREEN: Rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(420., 480.));

impl Chat {
    fn new(size: Vec2, chats: usize) -> Self {
        let mut model = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut model, chats, 2);
        model.dialogs[0].read_inbox_max_id = MessageId(2);
        model.drafts.insert(1, "Черновик".into());
        Self {
            ctx: Context::default(),
            model,
            settings: Settings::default(),
            size,
            time: 0.,
            step: 0.2,
            focused: true,
        }
    }

    fn open_picker() -> Self {
        let mut chat = Self::new(SCREEN.size(), 3);
        let body = chat.model.timelines[&PeerId(1)].rows[0].text.clone();
        chat.click_with(&body, PointerButton::Secondary);
        chat.click("Переслать…");
        assert!(chat.model.forward.is_some() && chat.model.commands.is_empty());
        chat
    }

    fn draw(&mut self, events: Vec<Event>) -> egui::FullOutput {
        self.time += self.step;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            focused: self.focused,
            events,
            ..Default::default()
        };
        let frame = self.ctx.run_ui(input, |ui| {
            let p = self.settings.theme.palette(false);
            p.apply(ui);
            chats::render(
                ui,
                &mut self.model,
                &mut self.settings,
                p,
                &mut Default::default(),
            );
        });
        assert_eq!(self.model.composer(PeerId(1)), "Черновик");
        assert!(self.model.send_requested.is_empty());
        frame
    }

    fn click(&mut self, label: &str) {
        self.click_with(label, PointerButton::Primary);
    }

    /// The middle of every such text which can be seen as a whole.
    fn places(&mut self, wanted: impl Fn(&str) -> bool) -> Vec<Pos2> {
        // Let the modal settle after egui measures the new contents.
        for _ in 0..3 {
            self.draw(vec![]).drop_without_applying_deltas();
        }
        let frame = self.draw(vec![]);
        let place = |s: &egui::epaint::ClippedShape| {
            let Shape::Text(t) = &s.shape else {
                return None;
            };
            let bounds = t.visual_bounding_rect();
            (wanted(t.galley.text()) && s.clip_rect.contains_rect(bounds)).then(|| bounds.center())
        };
        let places = frame.shapes.iter().filter_map(place).collect();
        frame.drop_without_applying_deltas();
        places
    }

    fn place(&mut self, label: &str) -> Pos2 {
        let places = self.places(|text| text == label);
        *places
            .last()
            .unwrap_or_else(|| panic!("missing visible control: {label}"))
    }

    fn press(&mut self, pos: Pos2, pressed: bool, button: PointerButton) {
        let event = Event::PointerButton {
            pos,
            pressed,
            button,
            modifiers: Default::default(),
        };
        self.draw(vec![Event::PointerMoved(pos), event])
            .drop_without_applying_deltas();
    }

    fn click_with(&mut self, label: &str, button: PointerButton) {
        let pos = self.place(label);
        self.press(pos, true, button);
        assert!(self.model.commands.is_empty());
        self.press(pos, false, button);
    }

    /// Two clicks in a sixth of a second.
    fn double_click(&mut self, pos: Pos2) {
        let step = std::mem::replace(&mut self.step, 0.016);
        for _ in 0..2 {
            self.press(pos, true, PointerButton::Primary);
            self.draw(vec![]).drop_without_applying_deltas();
            self.press(pos, false, PointerButton::Primary);
            for _ in 0..3 {
                self.draw(vec![]).drop_without_applying_deltas();
            }
        }
        self.step = step;
    }

    fn forwards(&self) -> usize {
        let forward = |c: &&Command| matches!(c, Command::Forward { .. });
        self.model.commands.iter().filter(forward).count()
    }
}

#[test]
fn a_double_click_on_a_name_neither_sends_nor_closes() {
    let mut names = 0;
    for size in [(420., 480.), (700., 600.), (1000., 700.), (1360., 860.)] {
        let mut chat = Chat::new(size.into(), 30);
        for row in 0.. {
            chat.model.forward = None;
            begin(&mut chat.model, PeerId(1), MessageId(1));
            // The window grows again from the size of the question.
            for _ in 0..2 {
                chat.texts();
            }
            let list = chat.places(|text| text.contains(" · "));
            // Only the window has numbers before the names.
            let Some(&pos) = list.get(row) else { break };
            chat.double_click(pos);
            let f = chat.model.forward.as_ref();
            let f = f.unwrap_or_else(|| panic!("{size:?}, row {row} has closed it"));
            assert!(
                f.recipient.is_some(),
                "{size:?}, row {row} {pos:?} {list:?}"
            );
            assert!(!f.silent && f.hide == Hide::Nothing);
            assert_eq!(chat.forwards(), 0, "{size:?}, row {row}");
            names += 1;
        }
    }
    assert!(names > 20, "{names}");
}

#[test]
fn a_double_click_on_the_answer_sends_once_and_takes_nothing_back() {
    let mut chat = Chat::open_picker();
    chat.click("2 · Елена");
    let pos = chat.place("Переслать");
    chat.double_click(pos);
    let [Command::Forward { ticket, .. }] = &chat.model.commands[..] else {
        panic!("expected one forward");
    };
    assert!(chat.model.forward.is_some() && ticket.strong_count() == 1);
}

#[test]
fn right_after_a_name_only_escape_does_something() {
    let mods = Modifiers::COMMAND | Modifiers::CTRL;
    for (key, mods, open) in [
        (Key::Enter, mods, true),
        (Key::Escape, Modifiers::NONE, false),
    ] {
        let mut chat = Chat::open_picker();
        let pos = chat.place("2 · Елена");
        chat.step = 0.016;
        for pressed in [true, false] {
            chat.press(pos, pressed, PointerButton::Primary);
        }
        assert_eq!(chat.recipient(), Some(PeerId(2)));
        chat.key(key, mods, false);
        assert_eq!(chat.model.forward.is_some(), open);
        assert!(chat.model.commands.is_empty());
    }
}

/// What stands under the pointer or the key has just changed.
#[test]
fn no_step_hears_what_was_meant_for_the_one_before() {
    // The list comes back below the second click.
    let mut chat = Chat::open_picker();
    chat.click("2 · Елена");
    let back = chat.place("Назад");
    let outside = Pos2::new(5., 475.);
    chat.step = 0.016;
    for pos in [back, outside] {
        for pressed in [true, false] {
            chat.press(pos, pressed, PointerButton::Primary);
        }
    }
    assert!(chat.recipient().is_none() && chat.model.forward.is_some());

    // The answer to the question, and then the refusal of the worker.
    let mut chat = Chat::open_picker();
    chat.click("2 · Елена");
    let answer = chat.place("Переслать");
    chat.click("Переслать");
    let close = chat.place("Закрыть");
    let Some(Command::Forward { request, .. }) = chat.model.commands.pop() else {
        panic!("expected a forward");
    };
    let failed = ForwardOutcome::NotSent(ForwardStop::Failed(Failure::Offline));
    finished(&mut chat.model, request, failed);
    chat.step = 0.016;
    for pos in [close, answer] {
        for pressed in [true, false] {
            chat.press(pos, pressed, PointerButton::Primary);
        }
    }
    let mods = Modifiers::COMMAND | Modifiers::CTRL;
    chat.key(Key::Enter, mods, false);
    assert!(chat.model.forward.is_some() && chat.model.commands.is_empty());

    let mut chat = Chat::open_picker();
    chat.click("2 · Елена");
    chat.texts();
    chat.step = 0.016;
    chat.key(Key::Enter, mods, false);
    let close = chat.place("Закрыть");
    for pressed in [true, false] {
        chat.press(close, pressed, PointerButton::Primary);
    }
    assert!(chat.model.forward.is_some() && chat.forwards() == 1);
}

/// Another program in front, or a narrow window in which the chat has no place.
#[test]
fn a_chat_out_of_sight_ends_the_question_but_not_a_confirmed_forward() {
    for narrow in [false, true] {
        for confirmed in [false, true] {
            let mut chat = Chat::new(Vec2::new(1360., 860.), 3);
            let m = &mut chat.model;
            (m.primary, m.secondary) = (Some(PeerId(2)), Some(PeerId(1)));
            begin(m, PeerId(1), MessageId(1));
            chat.click("3 · Поход выходного дня");
            if confirmed {
                chat.click("Переслать");
                assert_eq!(chat.forwards(), 1);
            }
            if narrow {
                chat.size = SCREEN.size();
            } else {
                chat.focused = false;
            }
            chat.draw(vec![]).drop_without_applying_deltas();
            assert_eq!(chat.model.forward.is_some(), confirmed, "narrow: {narrow}");
            assert!(chat.model.notice.is_none());
            let mut tickets = chat.model.commands.iter().filter_map(|c| match c {
                Command::Forward { ticket, .. } => Some(ticket.strong_count()),
                _ => None,
            });
            assert_eq!(tickets.next(), confirmed.then_some(1));
        }
    }
}

#[test]
fn nothing_goes_while_the_mode_for_streamers_hides_the_words() {
    let mods = Modifiers::COMMAND | Modifiers::CTRL;
    let hidden = "Сообщение скрыто. Чтобы переслать его, выключите режим стримера.";
    let mut chat = Chat::open_picker();
    chat.click("2 · Елена");
    let mode = crate::streamer::MODE | crate::streamer::EVERYWHERE | crate::streamer::TEXTS;
    // The names stay, so the question does too.
    chat.settings.theme.streamer = mode.into();
    let texts = chat.texts();
    assert!(texts.iter().any(|t| t == hidden), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "Переслать"));
    let frame = chat.draw(vec![]);
    assert!(visible(&frame, hidden) && visible(&frame, "Отмена"));
    frame.drop_without_applying_deltas();
    chat.key(Key::Enter, mods, false);
    assert!(chat.model.commands.is_empty());
    chat.settings.theme.streamer = 0.into();
    chat.texts();
    chat.key(Key::Enter, mods, false);
    assert_eq!(chat.forwards(), 1);
}

#[test]
fn narrow_picker_and_confirmation_can_each_be_cancelled_without_sending() {
    for pick in [false, true] {
        let mut chat = Chat::open_picker();
        if pick {
            chat.click("2 · Елена");
            assert!(chat.model.forward.as_ref().unwrap().recipient.is_some());
        }
        chat.click("Отмена");
        assert!(chat.model.forward.is_none() && chat.model.commands.is_empty());
        assert!(!chat.model.error);
    }
}

#[test]
fn only_confirmation_for_the_last_picked_recipient_submits_and_close_revokes_the_ticket() {
    let mut chat = Chat::open_picker();
    chat.click("3 · Поход выходного дня");
    chat.click("Назад");
    chat.click("2 · Елена");
    chat.click("Без звука");
    assert!(chat.model.commands.is_empty());
    chat.click("Переслать");
    assert_eq!(chat.model.commands.len(), 1);
    let Some(Command::Forward {
        source,
        ref rows,
        destination,
        options,
        ref ticket,
        request,
    }) = chat.model.commands.pop()
    else {
        panic!("expected exactly one forward");
    };
    let row = &chat.model.timelines[&PeerId(1)].rows[0];
    assert!(source == PeerId(1) && *rows == [row.seen()]);
    assert!(destination == PeerId(2) && options.silent && ticket.strong_count() == 1);
    chat.click("Закрыть");
    assert!(chat.model.forward.is_none() && ticket.strong_count() == 0);
    assert_eq!(chat.model.notice.as_deref(), Some(UNCERTAIN));
    let late = ForwardOutcome::NotSent(ForwardStop::Failed(Failure::Stale));
    finished(&mut chat.model, request, late);
    let notice = chat.model.notice.as_deref().unwrap();
    assert!(notice.starts_with(NOT_FORWARDED) && !notice.contains(UNCERTAIN));
    assert!(chat.model.commands.is_empty());
}

#[test]
fn a_refusal_stands_in_the_window_which_still_fits_the_screen() {
    let mut chat = Chat::open_picker();
    chat.click("2 · Елена");
    chat.click("Переслать");
    let Some(Command::Forward { request, .. }) = chat.model.commands.pop() else {
        panic!("expected a forward");
    };
    // The longest reason of all.
    let failed = ForwardOutcome::NotSent(ForwardStop::Failed(Failure::ConflictingSession));
    finished(&mut chat.model, request, failed);
    let reason = chat.model.notice.clone().unwrap();
    for _ in 0..3 {
        chat.draw(vec![]).drop_without_applying_deltas();
    }
    let frame = chat.draw(vec![]);
    for wanted in [reason.as_str(), "Отмена", "Переслать"] {
        assert!(visible(&frame, wanted), "{wanted}");
    }
    frame.drop_without_applying_deltas();
    chat.click("Переслать");
    assert_eq!(chat.model.commands.len(), 1);
}

fn visible(frame: &egui::FullOutput, wanted: &str) -> bool {
    frame.shapes.iter().any(|s| match &s.shape {
        Shape::Text(t) if t.galley.text() == wanted => {
            let bounds = t.visual_bounding_rect();
            SCREEN.contains_rect(bounds) && s.clip_rect.contains_rect(bounds)
        }
        _ => false,
    })
}

fn group(kind: GroupKind, barred: &[GroupAction]) -> GroupInfo {
    GroupInfo::Active(GroupDetails {
        kind,
        members: None,
        role: None,
        protected: false,
        admin: Box::new([]),
        personal: None,
        defaults: Some(Limits {
            actions: barred.into(),
            until_date: 0,
        }),
        community: false,
    })
}

impl Chat {
    /// Every caption of the last frame, from the top.
    fn texts(&mut self) -> Vec<String> {
        for _ in 0..3 {
            self.draw(vec![]).drop_without_applying_deltas();
        }
        let frame = self.draw(vec![]);
        let text = |s: &egui::epaint::ClippedShape| match &s.shape {
            Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        };
        let texts = frame.shapes.iter().filter_map(text).collect();
        frame.drop_without_applying_deltas();
        texts
    }

    /// The rows of the list, below its search.
    fn list(&mut self) -> Vec<String> {
        let texts = self.texts();
        let from = texts.iter().position(|t| t == "Все загруженные чаты");
        let rows = texts[from.expect("the list")..].iter();
        let row = |t: &&String| t.contains(" · ") || *t == targets::SAVED;
        rows.filter(row).cloned().collect()
    }

    fn key(&mut self, key: Key, modifiers: Modifiers, repeat: bool) {
        let event = |pressed, repeat| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat,
            modifiers,
        };
        // egui itself calls a second press without a release a repeated one.
        let mut events = vec![Event::PointerGone, event(true, repeat)];
        if repeat {
            self.ctx.input_mut(|i| i.keys_down.insert(key));
        } else {
            events.push(event(false, false));
        }
        self.draw(events).drop_without_applying_deltas();
        self.draw(vec![]).drop_without_applying_deltas();
    }

    fn recipient(&self) -> Option<PeerId> {
        let f = self.model.forward.as_ref()?;
        f.recipient.as_ref().map(|r| r.peer)
    }
}

#[test]
fn the_list_begins_with_saved_messages_and_does_not_move() {
    let mut chat = Chat::open_picker();
    let m = &mut chat.model;
    m.forward = None;
    // The person themself, Replies and an archived chat among the others.
    m.notify_defaults.owner = Some(PeerId(3));
    let mut more = m.dialogs[1].clone();
    (more.peer, more.title) = (PeerId(1271266957), "Replies".into());
    let mut old = m.dialogs[1].clone();
    (old.peer, old.title, old.archived) = (PeerId(-9), "Архивный".into(), true);
    old.group = Some(GroupInfo::Partial.into());
    m.dialogs.insert(0, old);
    m.dialogs.insert(1, more);
    m.indices = m
        .dialogs
        .iter()
        .enumerate()
        .map(|(i, d)| (d.peer, i))
        .collect();
    begin(m, PeerId(1), MessageId(1));
    let expected = ["Избранное", "1 · Студия", "2 · Елена", "-9 · Архивный"];
    assert_eq!(chat.list(), expected);

    let m = &mut chat.model;
    let mut new = m.dialogs[3].clone();
    (new.peer, new.title) = (PeerId(8), "Новый".into());
    m.dialogs.reverse();
    m.dialogs.insert(0, new);
    m.indices = m
        .dialogs
        .iter()
        .enumerate()
        .map(|(i, d)| (d.peer, i))
        .collect();
    let expected = [&expected[..], &["8 · Новый"]].concat();
    assert_eq!(chat.list(), expected);

    // The own chat stays even without a place in the list of chats.
    let m = &mut chat.model;
    m.dialogs.retain(|d| d.peer != PeerId(3));
    m.indices = m
        .dialogs
        .iter()
        .enumerate()
        .map(|(i, d)| (d.peer, i))
        .collect();
    assert_eq!(chat.list(), expected);
    // A message would bring a chat back which is being deleted.
    #[cfg(feature = "lab")]
    {
        chats::removal::confirmed(&mut chat.model, PeerId(8));
        assert_eq!(chat.list(), expected[..4]);
    }
    chat.click("Избранное");
    assert_eq!(chat.recipient(), Some(PeerId(3)));
    let texts = chat.texts();
    assert!(texts.iter().any(|t| t == "Избранное"));
    assert!(!texts.iter().any(|t| t.starts_with("ID ")));
}

#[test]
fn a_chat_which_cannot_take_it_is_grey_for_the_pointer_and_the_keys() {
    let mut chat = Chat::open_picker();
    let m = &mut chat.model;
    m.forward = None;
    let photo = &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows[0];
    photo.extra.kind = Kind::Photo;
    let mute = [GroupAction::SendPhotos];
    m.dialogs[1].group = Some(group(GroupKind::Supergroup, &mute).into());
    m.dialogs[2].group = Some(group(GroupKind::Supergroup, &[GroupAction::SendPolls]).into());
    begin(m, PeerId(1), MessageId(1));
    let rows = [m.forward.as_ref().unwrap().rows[0].clone()];
    let grey = targets::Row::of(m, PeerId(2), &rows).unwrap();
    assert_eq!(
        grey.as_deref(),
        Some("В этом чате вам нельзя отправлять фотографии.")
    );
    // The reason stands beside the name, also for a screen reader.
    chat.click("2 · Елена · В этом чате вам нельзя отправлять фотографии.");
    assert_eq!(chat.recipient(), None);
    // The keys step over it, and the first row does not come after the last.
    for steps in 1..=2 {
        for _ in 0..steps {
            chat.key(Key::ArrowDown, Modifiers::NONE, false);
        }
        chat.key(Key::Enter, Modifiers::NONE, false);
        assert_eq!(chat.recipient(), Some(PeerId(3)), "{steps}");
        if steps == 1 {
            chat.click("Назад");
            chat.key(Key::ArrowUp, Modifiers::NONE, false);
        }
    }
    // It is closed for pictures while the question is open.
    let closed = group(GroupKind::Supergroup, &mute);
    chat.model.dialogs[2].group = Some(closed.into());
    chat.draw(vec![]).drop_without_applying_deltas();
    assert!(chat.model.forward.is_none() && chat.model.commands.is_empty());
}

#[test]
fn the_keys_search_choose_and_send_once() {
    let mut chat = Chat::open_picker();
    for _ in 0..3 {
        chat.draw(vec![]).drop_without_applying_deltas();
    }
    // Held since the menu which has opened the window.
    chat.key(Key::Enter, Modifiers::NONE, true);
    assert_eq!(chat.recipient(), None);
    chat.ctx.input_mut(|i| i.keys_down.clear());
    // Nobody can have seen what the letter of the same frame finds.
    let enter = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    chat.draw(vec![Event::Text("п".into()), enter])
        .drop_without_applying_deltas();
    chat.ctx.input_mut(|i| i.keys_down.clear());
    chat.draw(vec![Event::Text("оход".into())])
        .drop_without_applying_deltas();
    assert_eq!(chat.recipient(), None);
    assert_eq!(chat.list(), ["3 · Поход выходного дня"]);
    // An input method takes its keys first.
    let preedit = |text: &str| {
        Event::Ime(egui::ImeEvent::Preedit {
            text: text.into(),
            active_range_chars: None,
        })
    };
    // What it shows so far still finds the chat.
    chat.draw(vec![preedit(" в")])
        .drop_without_applying_deltas();
    assert_eq!(chat.list(), ["3 · Поход выходного дня"]);
    chat.key(Key::Enter, Modifiers::NONE, false);
    chat.key(Key::Escape, Modifiers::NONE, false);
    assert!(chat.recipient().is_none() && chat.model.forward.is_some());
    chat.draw(vec![preedit("")]).drop_without_applying_deltas();
    chat.key(Key::Enter, Modifiers::NONE, false);
    assert_eq!(chat.recipient(), Some(PeerId(3)));
    // The search has the cursor again after a step back.
    chat.click("Назад");
    chat.draw(vec![]).drop_without_applying_deltas();
    let end = Event::Text(" выходного".into());
    chat.draw(vec![end]).drop_without_applying_deltas();
    assert!(chat.texts().iter().any(|t| t == "поход выходного"));
    assert_eq!(chat.list(), ["3 · Поход выходного дня"]);
    chat.key(Key::Enter, Modifiers::NONE, false);
    assert_eq!(chat.recipient(), Some(PeerId(3)));
    chat.texts();
    let mods = Modifiers::COMMAND | Modifiers::CTRL;
    // A held one is no answer.
    chat.key(Key::Enter, Modifiers::NONE, true);
    chat.key(Key::Enter, mods, true);
    chat.ctx.input_mut(|i| i.keys_down.clear());
    assert!(chat.model.commands.is_empty() && chat.recipient().is_some());
    chat.key(Key::Enter, mods, false);
    chat.key(Key::Enter, mods, false);
    let silent = |c: &Chat| match c.model.commands[..] {
        [Command::Forward { options, .. }] => {
            assert_eq!(options.hide, Hide::Nothing);
            options.silent
        }
        _ => panic!("expected one forward"),
    };
    assert!(!silent(&chat));

    // A press which began elsewhere is no answer of the button.
    let mut chat = Chat::open_picker();
    chat.click("2 · Елена");
    chat.texts();
    chat.key(Key::Tab, Modifiers::NONE, false);
    chat.key(Key::Enter, Modifiers::NONE, true);
    assert!(chat.model.commands.is_empty() && chat.recipient().is_some());
    chat.ctx.input_mut(|i| i.keys_down.clear());
    chat.key(Key::Enter, Modifiers::NONE, false);
    assert_eq!(chat.forwards(), 1);

    let mut chat = Chat::open_picker();
    chat.click("2 · Елена");
    chat.texts();
    // The focused button hears nothing of it.
    chat.key(Key::Tab, Modifiers::NONE, false);
    chat.key(Key::Enter, mods | Modifiers::SHIFT, false);
    assert!(silent(&chat) && chat.model.forward.as_ref().unwrap().silent);

    let mut chat = Chat::open_picker();
    chat.key(Key::Escape, Modifiers::NONE, false);
    assert!(chat.model.forward.is_none() && chat.model.commands.is_empty());
}

#[test]
fn a_copy_without_its_caption_never_names_the_sender() {
    let mut chat = Chat::open_picker();
    let m = &mut chat.model;
    m.forward = None;
    let row = &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows[0];
    row.extra.kind = Kind::Photo;
    row.extra.more = true;
    begin(m, PeerId(1), MessageId(1));
    chat.click("2 · Елена");
    let (names, captions) = ("Показать имя отправителя", "Показать подпись");
    let hide = |chat: &Chat| chat.model.forward.as_ref().unwrap().hide;
    for (press, expected) in [
        (names, Hide::Names),
        (names, Hide::Nothing),
        (captions, Hide::Captions),
        (captions, Hide::Names),
        (captions, Hide::Captions),
        // The name comes only with the words.
        (names, Hide::Nothing),
        (captions, Hide::Captions),
    ] {
        chat.click(press);
        assert_eq!(hide(&chat), expected);
    }
    // Even with everything below each other it fits the smallest window.
    let long = "Очень длинная подпись. ".repeat(80);
    let m = &mut chat.model;
    let row = &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows[0];
    row.text = long.clone();
    let f = m.forward.as_mut().unwrap();
    f.rows[0].text = long;
    assert!(!chat.texts().iter().any(|t| t == PART));
    let f = chat.model.forward.as_mut().unwrap();
    f.part = true;
    let trouble = not_sent(ForwardStop::Failed(Failure::ConflictingSession));
    f.trouble = Some(trouble.clone());
    chat.texts();
    let frame = chat.draw(vec![]);
    for wanted in [
        "Елена",
        "ID 2",
        "1 фотография",
        MORE,
        PART,
        names,
        captions,
        "Без звука",
        &trouble,
        "Назад",
        "Отмена",
        "Переслать",
    ] {
        assert!(visible(&frame, wanted), "{wanted}");
    }
    frame.drop_without_applying_deltas();
    chat.click("Переслать");
    let [Command::Forward { options, .. }] = &chat.model.commands[..] else {
        panic!()
    };
    assert_eq!(options.hide, Hide::Captions);
}

const CHORD: Modifiers = Modifiers {
    command: true,
    ctrl: true,
    ..Modifiers::NONE
};

fn key(key: Key, modifiers: Modifiers, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    }
}

/// A whole click.
fn tap(pos: Pos2) -> Vec<Event> {
    let button = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Default::default(),
    };
    vec![Event::PointerMoved(pos), button(true), button(false)]
}

impl Chat {
    /// All of it has come while the window was busy.
    fn busy(&mut self, events: Vec<Event>) {
        self.draw(events).drop_without_applying_deltas();
    }

    fn question(size: Vec2) -> Self {
        let mut chat = Self::new(size, 3);
        begin(&mut chat.model, PeerId(1), MessageId(1));
        chat.click("2 · Елена");
        chat.texts();
        chat
    }
}

#[test]
fn a_double_click_on_the_way_to_the_list_chooses_nobody() {
    let mut met = [0; 2];
    for size in [(420., 480.), (700., 600.), (1000., 700.), (1360., 860.)] {
        for (back, met) in [false, true].into_iter().zip(&mut met) {
            let mut chat = Chat::new(size.into(), 30);
            chat.texts();
            chat.model.commands.clear();
            let from = if back {
                begin(&mut chat.model, PeerId(1), MessageId(1));
                chat.click("2 · Елена");
                "Назад"
            } else {
                let body = chat.model.timelines[&PeerId(1)].rows[1].text.clone();
                chat.click_with(&body, PointerButton::Secondary);
                "Переслать…"
            };
            let pos = chat.place(from);
            chat.double_click(pos);
            assert!(chat.model.forward.is_some(), "{size:?} {from}");
            assert_eq!(chat.recipient(), None, "{size:?} {from}");
            let rows = chat.places(|text| text.contains(" · "));
            let inside = (pos.x - size.0 / 2.).abs() < 190.;
            let below = |row: &&Pos2| inside && (row.y - pos.y).abs() < 14.;
            *met += rows.iter().filter(below).count();
        }
    }
    // Otherwise it says nothing.
    assert!(met.iter().all(|met| *met > 0), "{met:?}");
}

#[test]
fn enter_right_after_the_way_back_chooses_nobody() {
    let enter = || [true, false].map(|pressed| key(Key::Enter, Modifiers::NONE, pressed));
    let mut chat = Chat::question(SCREEN.size());
    let back = chat.place("Назад");
    chat.step = 0.016;
    chat.busy(tap(back));
    for _ in 0..3 {
        chat.busy(enter().into());
    }
    assert!(chat.model.forward.is_some() && chat.recipient().is_none());
    chat.step = 0.2;
    chat.texts();
    chat.busy(enter().into());
    assert!(chat.recipient().is_some());
}

/// The buttons of a line lie behind the window.
#[test]
fn a_double_click_which_closes_the_window_reaches_no_line_behind_it() {
    let mut met = 0;
    for size in [(420., 480.), (700., 600.), (1000., 700.), (1360., 860.)] {
        for chats in [3, 30] {
            for from in ["Отмена", "Повторить", "Отменить повтор"] {
                let mut chat = Chat::new(size.into(), chats);
                let line = oblique_telegram::Event::ForwardPending {
                    request: None,
                    peer: PeerId(1),
                    random_id: 7,
                    left: 1,
                    options: Default::default(),
                };
                chat.model.ingest(chat.model.scope, line);
                let line = ["Повторить", "Отменить повтор"].map(|label| chat.place(label));
                chat.model.commands.clear();
                begin(&mut chat.model, PeerId(1), MessageId(1));
                chat.texts();
                let pos = match from {
                    "Повторить" => line[0],
                    "Отменить повтор" => line[1],
                    cancel => chat.place(cancel),
                };
                chat.double_click(pos);
                let lines = |c: &Command| matches!(c, Command::RetryForward(_) | Command::Abort(_));
                assert!(!chat.model.commands.iter().any(lines), "{size:?} {from}");
                let below = |button: &Pos2| (*button - pos).abs().x < 30. && button.y == pos.y;
                if chat.model.forward.is_none() && line.iter().any(below) {
                    met += 1;
                    // A while later it is meant.
                    chat.texts();
                    chat.click(from);
                    assert!(chat.model.commands.iter().any(lines), "{size:?} {from}");
                }
            }
        }
    }
    assert!(met > 4, "{met}");
}

/// In a narrow window the chat takes the place of the list, and its lines were
/// seen before.
#[test]
fn a_double_click_which_opens_a_chat_reaches_no_line_in_it() {
    for size in [(360., 480.), (420., 480.), (600., 560.), (780., 900.)] {
        let mut chat = Chat::new(size.into(), 30);
        for peer in 1..=30 {
            let line = oblique_telegram::Event::ForwardPending {
                request: None,
                peer: PeerId(peer),
                random_id: 100 + peer,
                left: 1,
                options: Default::default(),
            };
            chat.model.ingest(chat.model.scope, line);
        }
        // The rail covers the place of the first button up to its last letters.
        let buttons = [
            Pos2::new(80., chat.place("Повторить").y),
            chat.place("Отменить повтор"),
        ];
        for peer in 1..=30 {
            chat.model.open(PeerId(peer));
            for _ in 0..4 {
                chat.draw(vec![]).drop_without_applying_deltas();
            }
        }
        for button in buttons {
            chat.model.primary = None;
            for _ in 0..5 {
                chat.draw(vec![]).drop_without_applying_deltas();
            }
            chat.double_click(button);
            assert!(chat.model.primary.is_some(), "{size:?}");
            let line = |c: &Command| matches!(c, Command::RetryForward(_) | Command::Abort(_));
            assert!(!chat.model.commands.iter().any(line), "{size:?}");
        }
        // Half a second later the same button does what it says.
        chat.model.commands.clear();
        chat.click("Отменить повтор");
        let abort = |c: &Command| matches!(c, Command::Abort(_));
        assert!(chat.model.commands.iter().any(abort), "{size:?}");
    }
}

/// Whoever clicks and goes on has not clicked where the pointer is by now.
#[test]
fn a_click_and_the_way_to_something_else_in_one_frame_do_nothing() {
    let on = |chat: &mut Chat, from: &str, to: Pos2| {
        let mut events = tap(chat.place(from));
        events.push(Event::PointerMoved(to));
        chat.busy(events);
        chat.busy(vec![]);
        let f = chat.model.forward.as_ref().expect("the window is open");
        assert!(!f.silent && f.hide == Hide::Nothing);
    };
    let outside = Pos2::new(5., 475.);
    let mut chat = Chat::open_picker();
    let other = chat.place("3 · Поход выходного дня");
    for to in [other, outside] {
        on(&mut chat, "2 · Елена", to);
        assert_eq!(chat.recipient(), None);
    }

    let mut chat = Chat::question(SCREEN.size());
    for from in [
        "Назад",
        "Без звука",
        "Показать имя отправителя",
        "Переслать",
    ] {
        for to in [
            "Назад",
            "Без звука",
            "Показать имя отправителя",
            "Переслать",
        ] {
            if from == to {
                continue;
            }
            let to = chat.place(to);
            on(&mut chat, from, to);
            assert!(chat.recipient().is_some() && chat.model.commands.is_empty());
        }
        on(&mut chat, from, outside);
        // Nothing else has heard of this click.
        let to = chat.place(from);
        on(&mut chat, "Переслать?", to);
        assert!(chat.recipient().is_some() && chat.model.commands.is_empty());
    }
    // Nothing can be lost on the way out.
    let mut events = tap(chat.place("Отмена"));
    events.push(Event::PointerMoved(chat.place("Переслать")));
    chat.busy(events);
    assert!(chat.model.forward.is_none() && chat.model.commands.is_empty());

    let mut chat = Chat::question(SCREEN.size());
    chat.click("Переслать");
    chat.model.commands.clear();
    let close = chat.place("Закрыть");
    let mut events = tap(outside);
    events.push(Event::PointerMoved(close));
    chat.busy(events);
    assert!(chat.model.forward.is_some());
    chat.click("Закрыть");
    assert!(chat.model.forward.is_none());
}

/// What the person has seen is what goes.
#[test]
fn the_keys_answer_only_alone_and_for_what_was_shown() {
    let chord = |pressed| key(Key::Enter, CHORD, pressed);
    let silent = |pressed| key(Key::Enter, CHORD | Modifiers::SHIFT, pressed);
    let space = |pressed| key(Key::Space, Modifiers::NONE, pressed);
    let held = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: true,
        modifiers: CHORD,
    };
    let shown = |chat: &Chat| {
        let f = chat.model.forward.as_ref().expect("the window is open");
        assert!(!f.silent && f.hide == Hide::Nothing);
    };
    // The focus stands on «Без звука».
    let question = || {
        let mut chat = Chat::question(SCREEN.size());
        for _ in 0..2 {
            chat.key(Key::Tab, Modifiers::SHIFT, false);
        }
        chat
    };
    let mut chat = question();
    chat.key(Key::Space, Modifiers::NONE, false);
    assert!(chat.model.forward.as_ref().unwrap().silent);
    let beside = |pressed| Event::PointerButton {
        pos: Pos2::new(5., 475.),
        pressed,
        button: PointerButton::Secondary,
        modifiers: Default::default(),
    };
    for events in [
        vec![chord(true), chord(false), silent(true), silent(false)],
        vec![space(true), space(false), chord(true), chord(false)],
        vec![chord(true), chord(false), space(true), space(false)],
        vec![beside(true), beside(false), chord(true), chord(false)],
    ] {
        let mut chat = question();
        chat.busy(events);
        shown(&chat);
        assert!(chat.model.commands.is_empty());
        // The question waits for a deliberate answer again.
        chat.step = 0.016;
        chat.key(Key::Enter, CHORD, false);
        assert!(chat.model.commands.is_empty());
        chat.step = 0.2;
        chat.texts();
        chat.key(Key::Enter, CHORD, false);
        assert_eq!(chat.forwards(), 1);
        shown(&chat);
    }
    // One which is held still means the same, and changes no box.
    let mut chat = question();
    chat.busy(vec![chord(true), held.clone(), held]);
    let [Command::Forward { options, .. }] = &chat.model.commands[..] else {
        panic!("expected one forward");
    };
    assert_eq!(*options, ForwardOptions::default());
    shown(&chat);
}

/// Otherwise nobody would read why nothing has gone.
#[test]
fn a_held_chord_does_not_press_the_button_below_the_reason() {
    let mut chat = Chat::question(SCREEN.size());
    chat.busy(vec![key(Key::Enter, CHORD, true)]);
    let Some(Command::Forward { request, .. }) = chat.model.commands.pop() else {
        panic!("expected a forward");
    };
    let failed = ForwardOutcome::NotSent(ForwardStop::Failed(Failure::Offline));
    finished(&mut chat.model, request, failed);
    for _ in 0..10 {
        let held = Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: true,
            modifiers: CHORD,
        };
        chat.busy(vec![held]);
    }
    let f = chat.model.forward.as_ref().expect("the window is open");
    assert!(f.trouble.is_some() && chat.model.commands.is_empty());
}

#[test]
fn a_hang_is_no_time_in_which_the_question_was_seen() {
    let answers = |chat: &mut Chat| {
        let send = chat.place("Переслать");
        let out = chat.place("Отмена");
        let chord = vec![key(Key::Enter, CHORD, true), key(Key::Enter, CHORD, false)];
        [tap(send), tap(out), tap(Pos2::new(5., 475.)), chord]
    };
    let answers = answers(&mut Chat::question(SCREEN.size()));
    for events in answers {
        let mut chat = Chat::open_picker();
        chat.click("2 · Елена");
        // It is drawn for the first time, and then nothing for a second.
        chat.busy(vec![]);
        chat.step = 1.;
        chat.busy(events);
        assert!(chat.recipient().is_some() && chat.model.commands.is_empty());
    }
}

#[test]
fn enter_leaves_the_question_but_not_the_one_which_has_opened_it() {
    let mut chat = Chat::open_picker();
    chat.texts();
    let enter = |repeat| Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat,
        modifiers: Modifiers::NONE,
    };
    let up = key(Key::Enter, Modifiers::NONE, false);
    // The first row, and the key stays down.
    chat.busy(vec![enter(false)]);
    for _ in 0..5 {
        chat.busy(vec![enter(true)]);
    }
    assert_eq!(chat.recipient(), Some(PeerId(1)));
    // Another press comes too early.
    chat.step = 0.016;
    chat.busy(vec![up.clone()]);
    chat.busy(vec![enter(false)]);
    chat.busy(vec![up.clone()]);
    assert!(chat.recipient().is_some());
    chat.step = 0.2;
    chat.texts();
    chat.busy(vec![enter(false)]);
    assert!(chat.model.forward.is_none() && chat.model.commands.is_empty());
}

#[test]
fn an_input_method_which_never_ends_does_not_keep_escape_from_the_question() {
    let preedit = egui::ImeEvent::Preedit {
        text: "е".into(),
        active_range_chars: None,
    };
    for (late, back) in [(false, false), (true, false), (false, true)] {
        let mut chat = Chat::open_picker();
        chat.texts();
        chat.busy(vec![Event::Ime(preedit.clone())]);
        chat.click("2 · Елена");
        assert_eq!(chat.recipient(), Some(PeerId(2)));
        if late {
            chat.busy(vec![Event::Ime(preedit.clone())]);
        }
        if back {
            chat.click("Назад");
            assert!(chat.recipient().is_none());
        }
        chat.key(Key::Escape, Modifiers::NONE, false);
        assert!(chat.model.forward.is_none(), "late: {late}, back: {back}");
    }
}

/// An arrow behind Enter must not choose the next chat.
#[test]
fn enter_takes_the_chat_which_was_marked() {
    let down = || key(Key::ArrowDown, Modifiers::NONE, true);
    let enter = || key(Key::Enter, Modifiers::NONE, true);
    for (events, chosen) in [(vec![enter(), down()], 1), (vec![down(), enter()], 2)] {
        let mut chat = Chat::open_picker();
        chat.texts();
        chat.busy(events);
        assert_eq!(chat.recipient(), Some(PeerId(chosen)));
    }
}

/// The system can be dark while Oblique is light.
#[test]
fn both_steps_have_the_colours_of_oblique() {
    for night in [true, false] {
        for step in ["Кому переслать?", "Переслать?"] {
            let mut chat = Chat::new(SCREEN.size(), 3);
            chat.settings.theme.night = Some(night);
            chat.ctx.set_theme(if night {
                egui::Theme::Light
            } else {
                egui::Theme::Dark
            });
            begin(&mut chat.model, PeerId(1), MessageId(1));
            if step == "Переслать?" {
                chat.click("2 · Елена");
            }
            chat.texts();
            let p = chat.settings.theme.palette(false);
            let frame = chat.draw(vec![]);
            let heading = |s: &egui::epaint::ClippedShape| match &s.shape {
                Shape::Text(t) if t.galley.text() == step => Some(t.fallback_color),
                _ => None,
            };
            let at = frame.shapes.iter().rposition(|s| heading(s).is_some());
            let at = at.expect("the heading");
            assert_eq!(heading(&frame.shapes[at]), Some(p.text));
            // The nearest ground below it.
            let ground = frame.shapes[..at]
                .iter()
                .rev()
                .find_map(|s| match &s.shape {
                    Shape::Rect(r) if r.fill.a() == 255 => Some(r.fill),
                    _ => None,
                });
            assert_eq!(ground, Some(p.surface), "{step} {night}");
            frame.drop_without_applying_deltas();
        }
    }
}

/// The ordinary context menu, not a stand-alone synthetic entry control, is
/// the first witness. Use confirmed synthetic messages in a real native pane.
fn multi_menu() -> Chat {
    let mut chat = Chat::new((900., 700.).into(), 3);
    let peer = PeerId(1);
    chat.model.notify_defaults.owner = Some(PeerId(77));
    fixture::populate(&mut chat.model, peer, 4);
    chat.model.dialogs[0].read_inbox_max_id = MessageId(4);
    let timeline = chat.model.timelines.get_mut(&peer).unwrap();
    for row in &mut timeline.rows {
        row.extra.mark = (100 + row.id.0) as u64;
        if (2..=3).contains(&row.id.0) {
            row.extra.album = Some(17);
        }
    }
    let body = timeline.rows[1].text.clone();
    chat.model.commands.clear();
    chat.click_with(&body, PointerButton::Secondary);
    chat.click("Выбрать сообщения");
    assert!(chat.model.forward_selection.blocking());
    assert!(chat.model.forward.is_none() && chat.forwards() == 0);
    chat
}

fn choose_multi(chat: &mut Chat) {
    let labels = chat.texts();
    assert!(
        labels.iter().any(|t| t == "Выбрано: 2 из 100"),
        "{labels:?}"
    );
    // Select at least one other individually visible message. Both checkbox
    // labels describe ordinary messages, not the already selected album.
    chat.click("Выбрать");
    let labels = chat.texts();
    assert!(
        labels.iter().any(|t| t == "Выбрано: 3 из 100"),
        "{labels:?}"
    );
    assert_eq!(chat.model.drawn, [None; 2]);
    assert!(
        !chat
            .model
            .commands
            .iter()
            .any(|c| matches!(c, Command::Read { .. } | Command::Typing(_)))
    );
    chat.click("Выбрать получателя");
    assert!(chat.model.forward.is_some() && chat.forwards() == 0);
    chat.click("2 · Елена");
    assert!(chat.model.forward.as_ref().is_some_and(|f| f.asks()));
    assert_eq!(chat.forwards(), 0);
}

#[test]
fn actual_multi_context_menu_album_and_other_row_then_explicit_recipient_confirmation() {
    let mut chat = multi_menu();
    choose_multi(&mut chat);
    let chosen: Vec<_> = chat
        .model
        .forward
        .as_ref()
        .unwrap()
        .rows
        .iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(chosen.len(), 3);
    assert!(chosen.contains(&MessageId(2)) && chosen.contains(&MessageId(3)));
    chat.click("Переслать");
    let commands: Vec<_> = chat
        .model
        .commands
        .iter()
        .filter(|c| matches!(c, Command::Forward { .. }))
        .collect();
    let [
        Command::Forward {
            source,
            destination,
            rows,
            ticket,
            ..
        },
    ] = commands.as_slice()
    else {
        panic!("expected one explicit forward command")
    };
    assert_eq!((*source, *destination), (PeerId(1), PeerId(2)));
    assert_eq!(rows.iter().map(|s| s.id).collect::<Vec<_>>(), chosen);
    assert_eq!(ticket.strong_count(), 1);
}

#[test]
fn actual_multi_recipient_question_rejects_late_source_owner_album_gap_raw_or_streamer() {
    for mode in 0..6 {
        let mut chat = multi_menu();
        choose_multi(&mut chat);
        let pos = chat.place("Переслать");
        chat.press(pos, true, PointerButton::Primary);
        let scope = chat.model.scope;
        let peer = PeerId(1);
        let mut raw = vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                pressed: false,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            },
        ];
        match mode {
            0 => {
                chat.model
                    .ingest(scope, oblique_telegram::Event::Owner(PeerId(88)));
                chat.model
                    .ingest(scope, oblique_telegram::Event::Owner(PeerId(77)));
            }
            1 => {
                chat.model.timelines.get_mut(&peer).unwrap().rows[3]
                    .extra
                    .album = Some(17);
            }
            2 => {
                let t = chat.model.timelines.get_mut(&peer).unwrap();
                t.rows.pop_front();
                t.end = false;
            }
            3 => {
                chat.model.primary = Some(PeerId(2));
            }
            4 => raw.push(Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }),
            5 => {
                chat.settings.theme.streamer =
                    (crate::streamer::MODE | crate::streamer::EVERYWHERE | crate::streamer::TEXTS)
                        .into()
            }
            _ => unreachable!(),
        }
        chat.draw(raw).drop_without_applying_deltas();
        assert_eq!(chat.forwards(), 0, "mode {mode}");
        assert!(chat.model.forward.is_none(), "mode {mode}");
    }
}
