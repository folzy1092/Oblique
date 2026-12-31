// SPDX-License-Identifier: GPL-3.0-or-later
//! The real side panel and the real window over a chat, with invented people.
use super::*;
use crate::model::profile::fixture;
use egui::{OutputCommand, ViewportId};
use oblique_telegram::profile::{Presence, Profile, Room, Subject};
use oblique_telegram::{Command, Failure};
use std::time::Duration;
use zeroize::Zeroizing;

const PERSON: PeerId = PeerId(2);
const DOCK: Vec2 = vec2(1440., 960.);
const WINDOW: Vec2 = vec2(420., 480.);

struct Screen {
    ctx: Context,
    m: Model,
    s: Settings,
    size: Vec2,
    now: f64,
    focused: bool,
}

impl Screen {
    /// The side panel in a wide window, a separate one in a narrow window.
    fn new(size: Vec2, peer: PeerId) -> Self {
        let mut m = if peer.0 < 0 {
            model(false)
        } else {
            let mut m = Model::new(Scope {
                account: AccountId(1),
                generation: 1,
            });
            crate::model::fixture::load(&mut m, 4, 3);
            m
        };
        m.open(peer);
        list_contacts(&mut m, vec![PERSON]);
        m.commands.clear();
        // The history is not the subject: no spinner and no more pages.
        for t in m.timelines.values_mut() {
            (t.end, t.passive, t.loading) = (true, true, false);
        }
        if size.x < 790. {
            m.details = Some((peer, egui::Id::unique("opener")));
        }
        let ctx = Context::default();
        ctx.enable_accesskit();
        Self {
            ctx,
            m,
            s: Settings::default(),
            size,
            now: 0.,
            focused: true,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.now += 1. / 60.;
        let input = egui::RawInput {
            time: Some(self.now),
            focused: self.focused,
            events,
            ..Default::default()
        };
        draw_input(&self.ctx, &mut self.m, &mut self.s, self.size, input)
    }

    /// Long enough for a request, but a closed answer is still remembered.
    fn settled(&mut self) -> FullOutput {
        self.frame(vec![]);
        self.now += 0.4;
        for _ in 0..2 {
            self.frame(vec![]);
        }
        self.frame(vec![])
    }

    /// Open another chat whose history is already there.
    fn visit(&mut self, peer: PeerId) {
        self.m.open(peer);
        self.m.commands.clear();
        let t = self.m.timelines.get_mut(&peer).unwrap();
        (t.end, t.passive, t.loading) = (true, true, false);
    }

    fn live(&mut self, members: Option<u32>) {
        let mut info = forum();
        info.members = members;
        let live = Network::Groups(vec![(FIRST, GroupInfo::Active(info).into())]);
        self.m.ingest(self.m.scope, live);
    }

    fn click(&mut self, at: Pos2) {
        self.frame(vec![Event::PointerMoved(at)]);
        for pressed in [true, false] {
            self.frame(vec![Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
    }

    /// The one request made since the last call.
    fn asked(&mut self) -> u64 {
        let commands = std::mem::take(&mut self.m.commands);
        let [Command::Profile { request, .. }] = commands[..] else {
            panic!("expected one request for details")
        };
        request
    }

    fn answer(&mut self, peer: PeerId, result: Result<Profile, Failure>) {
        let request = self.asked();
        self.m.ingest(
            self.m.scope,
            Network::Profile {
                request,
                peer,
                result: result.map(Box::new),
            },
        );
    }

    fn shows(&mut self, texts: &[&str]) {
        let out = self.settled();
        let seen = everything(&out);
        for text in texts {
            assert!(seen.iter().any(|s| s == text), "{text} is absent: {seen:?}");
        }
    }

    fn key(&mut self, key: Key) -> FullOutput {
        let event = |pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![event(true)]);
        self.frame(vec![event(false)])
    }

    /// Move the keyboard focus to the button screen readers call this.
    fn focus(&mut self, label: &str) {
        for _ in 0..200 {
            if self.focused().as_deref() == Some(label) {
                return;
            }
            self.key(Key::Tab);
        }
        panic!("Tab never reaches {label}");
    }

    fn focused(&mut self) -> Option<String> {
        let update = self.frame(vec![]).platform_output.accesskit_update?;
        let (_, node) = update.nodes.iter().find(|(id, _)| *id == update.focus)?;
        node.label().map(str::to_owned)
    }
}

fn list_contacts(m: &mut Model, peers: Vec<PeerId>) {
    m.request_contacts();
    let request = m.commands.iter().find_map(|command| match command {
        Command::Contacts { request } => Some(*request),
        _ => None,
    });
    let request = request.unwrap();
    m.commands
        .retain(|command| !matches!(command, Command::Contacts { .. }));
    let contacts = peers.into_iter().map(|peer| oblique_telegram::Contact {
        peer,
        name: "Елена Стенд".into(),
    });
    let contacts = contacts.collect();
    m.ingest(m.scope, Network::Contacts { request, contacts });
}

/// Every text of the frame, even if it is scrolled out of view.
fn everything(out: &FullOutput) -> Vec<String> {
    let update = out.platform_output.accesskit_update.as_ref().unwrap();
    let mut texts: Vec<String> = update
        .nodes
        .iter()
        .flat_map(|(_, node)| [node.label(), node.value()])
        .flatten()
        .map(str::to_owned)
        .collect();
    texts.extend(out.shapes.iter().filter_map(|s| match &s.shape {
        Shape::Text(text) => Some(text.galley.text().to_owned()),
        _ => None,
    }));
    texts
}

fn full(peer: PeerId) -> Profile {
    let mut profile = fixture::person(peer);
    profile.about = Some(Zeroizing::new("Люблю горы".into()));
    profile.usernames = vec!["stand_elena".into(), "stand_second".into()];
    profile.verified = true;
    if let Subject::Person(person) = &mut profile.subject {
        person.phone = Some(Zeroizing::new("70000000002".into()));
        person.contact = true;
        person.common_groups = Some(4);
    }
    profile
}

fn room(broadcast: bool, members: Option<u32>, online: Option<u32>) -> Profile {
    let room = Room {
        broadcast,
        members,
        online,
    };
    fixture::room(FIRST, room)
}

#[test]
fn both_views_ask_once_and_show_every_told_field() {
    for size in [DOCK, WINDOW] {
        let mut screen = Screen::new(size, PERSON);
        screen.shows(&["Сведения", "Загрузка…"]);
        screen.answer(PERSON, Ok(full(PERSON)));
        screen.shows(&[
            "О себе",
            "Люблю горы",
            "Имена пользователя",
            "@stand_elena",
            "@stand_second",
            "Телефон",
            "+70000000002",
            "Есть в контактах",
            "Общие группы",
            "4",
            "Подлинность подтверждена Telegram",
            "Обновить",
        ]);
        assert!(screen.m.commands.is_empty());
    }
}

#[test]
fn a_change_of_contacts_is_visible_without_reading_the_details_again() {
    let mut screen = Screen::new(DOCK, PERSON);
    screen.settled();
    screen.answer(PERSON, Ok(full(PERSON)));
    screen.shows(&["Есть в контактах", "Удалить из контактов"]);
    // Telegram's older answer still calls this person a contact.
    list_contacts(&mut screen.m, vec![]);
    screen.shows(&["Нет в контактах", "Добавить в контакты"]);
}

#[test]
fn streamer_mode_hides_everything_that_names_the_person() {
    use crate::streamer::{EVERYWHERE, MODE, NAMES, TEXTS};
    for (size, kind, names, about) in [
        (DOCK, NAMES, false, false),
        (WINDOW, NAMES, false, false),
        (DOCK, TEXTS, true, false),
        (DOCK, 0, true, true),
    ] {
        let mut screen = Screen::new(size, PERSON);
        screen.settled();
        screen.answer(PERSON, Ok(full(PERSON)));
        let streamer = &mut screen.s.theme.streamer;
        *streamer = Default::default();
        streamer.set(NAMES | TEXTS, false);
        streamer.set(MODE | EVERYWHERE | kind, true);
        let seen = everything(&screen.settled()).join("\n");
        for secret in ["stand_elena", "stand_second", "70000000002"] {
            assert_eq!(seen.contains(secret), names, "{secret}: {seen}");
        }
        assert_eq!(seen.contains("Люблю горы"), about, "{seen}");
        assert_eq!(seen.contains("•••"), kind != 0);
        assert!(seen.contains("Общие группы"));
    }
}

#[test]
fn missing_values_are_called_unknown_and_marks_are_spelled_out() {
    let mut screen = Screen::new(DOCK, PERSON);
    list_contacts(&mut screen.m, vec![]);
    screen.settled();
    let mut profile = fixture::person(PERSON);
    profile.scam = true;
    profile.fake = true;
    if let Subject::Person(person) = &mut profile.subject {
        person.deleted = true;
    }
    screen.answer(PERSON, Ok(profile));
    screen.shows(&[
        "Не указано или скрыто",
        "Не указано",
        "Неизвестен или скрыт",
        "Нет в контактах",
        "Неизвестно",
        "Аккаунт удалён",
        "Telegram предупреждает: это мошенники",
        "Telegram предупреждает: это подделка",
    ]);
    let out = screen.settled();
    let seen = everything(&out);
    assert!(!seen.iter().any(|s| s.starts_with("Копировать")));
    // An unknown number is not zero.
    let painted: Vec<_> = out
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        })
        .collect();
    let title = painted.iter().position(|s| *s == "Общие группы").unwrap();
    assert_eq!(painted[title + 1], "Неизвестно");

    for (own, bot, present, absent) in [
        (true, false, "Ваш номер здесь не показывается", "Контакт"),
        (false, true, "Бот", "Телефон"),
    ] {
        let mut screen = Screen::new(DOCK, PERSON);
        screen.settled();
        let mut profile = fixture::person(PERSON);
        if let Subject::Person(person) = &mut profile.subject {
            (person.own, person.bot) = (own, bot);
        }
        screen.answer(PERSON, Ok(profile));
        screen.shows(&[present]);
        let seen = everything(&screen.settled());
        assert!(!seen.iter().any(|s| s == absent), "{absent}");
    }
}

#[test]
fn told_values_stand_out_from_unknown_ones_in_both_views() {
    for size in [DOCK, vec2(420., 960.)] {
        for night in [true, false] {
            let mut screen = Screen::new(size, PERSON);
            list_contacts(&mut screen.m, vec![]);
            screen.s.theme.night = Some(night);
            screen.settled();
            screen.answer(PERSON, Ok(fixture::person(PERSON)));
            // The separate window appears gradually.
            for _ in 0..30 {
                screen.frame(vec![]);
            }
            let out = screen.settled();
            let color = |label: &str| {
                let found = out.shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(text) if text.galley.text() == label => Some(text),
                    _ => None,
                });
                let text = found.unwrap_or_else(|| panic!("{label} is not painted"));
                match text.galley.job.sections[0].format.color {
                    egui::Color32::PLACEHOLDER => text.fallback_color,
                    color => color,
                }
            };
            let p = screen.s.theme.palette(false);
            assert_eq!(color("Нет в контактах"), p.text);
            assert_eq!(color("Неизвестен или скрыт"), p.muted);
        }
    }
}

#[test]
fn a_group_and_a_channel_show_the_newer_size_everywhere() {
    for (profile, expected) in [
        (
            room(false, Some(120), Some(7)),
            &["Форум · 120 участников", "120 участников", "Участники", "7"][..],
        ),
        (
            room(true, Some(121), None),
            &["Подписчики", "121", "Сейчас в сети", "Неизвестно"][..],
        ),
        (
            // Without a new number the one from the chat list stays.
            room(false, None, None),
            &["Форум · 114 участников", "114 участников", "Неизвестно"][..],
        ),
    ] {
        let mut screen = Screen::new(DOCK, FIRST);
        screen.shows(&["Форум · 114 участников", "114 участников"]);
        screen.answer(FIRST, Ok(profile));
        screen.shows(expected);
    }
}

#[test]
fn a_refusal_is_explained_and_only_a_press_asks_again() {
    for size in [DOCK, WINDOW] {
        for error in [
            Failure::Denied,
            Failure::Timeout,
            Failure::FloodWait(41),
            Failure::Unsupported,
            Failure::UnknownPeer,
        ] {
            let mut screen = Screen::new(size, PERSON);
            screen.settled();
            screen.answer(PERSON, Err(error));
            let text = super::super::profile::refusal(error);
            assert!(!text.is_empty());
            screen.shows(&[&text, "Повторить"]);
            assert!(screen.m.commands.is_empty());
            assert!(screen.m.notice.is_none(), "only these details failed");
            screen.focus("Повторить");
            screen.key(Key::Enter);
            // The same button waits for the answer and keeps the focus.
            assert_eq!(screen.focused().as_deref(), Some("Загрузка…"));
            screen.key(Key::Enter);
            screen.answer(PERSON, Ok(full(PERSON)));
            assert_eq!(screen.focused().as_deref(), Some("Обновить"));
            screen.shows(&["Люблю горы"]);
        }
    }
    assert!(super::super::profile::refusal(Failure::FloodWait(41)).contains("41"));
}

#[test]
fn about_usernames_and_phone_can_be_copied_from_the_keyboard() {
    for size in [DOCK, WINDOW] {
        let mut screen = Screen::new(size, PERSON);
        screen.settled();
        screen.answer(PERSON, Ok(full(PERSON)));
        for (button, expected) in [
            ("Копировать описание", "Люблю горы"),
            ("Копировать @stand_elena", "@stand_elena"),
            ("Копировать @stand_second", "@stand_second"),
            ("Копировать телефон", "+70000000002"),
        ] {
            screen.focus(button);
            let event = |pressed| Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            let mut copied = Vec::new();
            for pressed in [true, false] {
                let out = screen.frame(vec![event(pressed)]);
                copied.extend(
                    out.platform_output
                        .commands
                        .into_iter()
                        .filter_map(|c| match c {
                            OutputCommand::CopyText(text) => Some(text),
                            _ => None,
                        }),
                );
            }
            assert_eq!(copied, [expected]);
        }
    }
}

#[test]
fn nothing_is_asked_or_kept_unless_details_are_open() {
    let mut screen = Screen::new(DOCK, PERSON);
    screen.s.profile = false;
    screen.settled();
    assert!(screen.m.commands.is_empty());
    // A narrow window has no side panel, even if it is switched on.
    let mut narrow = Screen::new(WINDOW, PERSON);
    narrow.m.details = None;
    narrow.settled();
    assert!(narrow.m.commands.is_empty());

    screen.s.profile = true;
    screen.settled();
    screen.answer(PERSON, Ok(full(PERSON)));
    // Resizing the window is not a reason to ask again.
    screen.size = WINDOW;
    screen.settled();
    screen.size = DOCK;
    screen.shows(&["Люблю горы"]);
    assert!(screen.m.commands.is_empty());
    // Another chat gets its own request, and the first person is forgotten.
    screen.m.open(PeerId(3));
    screen.m.commands.clear();
    let seen = everything(&screen.settled());
    assert!(!seen.iter().any(|s| s.contains("Люблю горы")));
    screen.asked();
    assert!(screen.m.profile.details(PERSON).is_none());
    screen.s.profile = false;
    screen.settled();
    assert!(screen.m.profile.details(PeerId(3)).is_none());
}

#[test]
fn closing_the_window_recalls_an_unanswered_request() {
    let mut screen = Screen::new(WINDOW, PERSON);
    screen.settled();
    let commands = std::mem::take(&mut screen.m.commands);
    let [Command::Profile { ticket, .. }] = &commands[..] else {
        panic!("expected one request for details")
    };
    assert_eq!(ticket.strong_count(), 1);
    // Also when the side panel is on, but the window has no room for it.
    assert!(screen.s.profile);
    screen.key(Key::Escape);
    assert!(screen.m.details.is_none() && screen.m.profile.details(PERSON).is_none());
    assert_eq!(ticket.strong_count(), 0);
    screen.settled();
    assert!(screen.m.commands.is_empty());
}

#[test]
fn revoked_access_replaces_the_details_at_once() {
    let mut screen = Screen::new(DOCK, FIRST);
    screen.settled();
    let mut profile = room(false, Some(120), None);
    profile.about = Some(Zeroizing::new("Только для своих".into()));
    screen.answer(FIRST, Ok(profile));
    screen.shows(&["Только для своих"]);
    let revoked = Network::Groups(vec![(FIRST, GroupInfo::Unavailable.into())]);
    screen.m.ingest(screen.m.scope, revoked);
    let seen = everything(&screen.settled());
    assert!(!seen.iter().any(|s| s == "Только для своих"));
    screen.shows(&["Доступ ограничен", "Чат сейчас недоступен.", "Повторить"]);
    assert!(screen.m.commands.is_empty());
}

#[test]
fn long_values_stay_inside_small_windows() {
    // The smallest window, and the same one at a large interface scale.
    for size in [DOCK, WINDOW, vec2(280., 320.)] {
        let mut screen = Screen::new(size, PERSON);
        let long = "Ж".repeat(120);
        let index = screen.m.indices[&PERSON];
        screen.m.dialogs[index].title = long.clone();
        screen.settled();
        let mut profile = full(PERSON);
        profile.about = Some(Zeroizing::new(format!("{long} {long}")));
        profile.usernames = vec!["w".repeat(32), "m".repeat(32)];
        screen.answer(PERSON, Ok(profile));
        screen.settled();
        let mut checked = 0;
        for step in 0..12 {
            let out = screen.frame(vec![
                Event::PointerMoved(if size == DOCK {
                    egui::pos2(size.x - 100., size.y / 2.)
                } else {
                    (size / 2.).to_pos2()
                }),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., if step == 0 { 0. } else { -120. }),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
            ]);
            for shape in &out.shapes {
                let Shape::Text(text) = &shape.shape else {
                    continue;
                };
                let value = text.galley.text();
                let ours = value.starts_with(['w', 'm', 'Ж', '@', '+'])
                    || ["Копировать", "Телефон", "Обновить", "Есть в контактах"].contains(&value);
                let bounds = crate::text_layout_bounds(text);
                // The chat list on the left shortens long titles its own way.
                let ours = ours && (size != DOCK || shape.clip_rect.left() > size.x / 2.);
                if ours && shape.clip_rect.intersects(bounds) {
                    assert!(
                        shape.clip_rect.left() <= bounds.left() + 0.5
                            && bounds.right() <= shape.clip_rect.right() + 0.5,
                        "{value} is cut off at {size:?}"
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 20, "only {checked} texts at {size:?}");
    }
}

#[test]
fn open_details_let_the_window_sleep_until_the_text_changes() {
    for size in [DOCK, WINDOW] {
        let mut screen = Screen::new(size, PERSON);
        screen.settled();
        screen.answer(PERSON, Ok(full(PERSON)));
        for (presence, text) in [
            (Presence::Recently, "был(а) недавно"),
            (Presence::LastSeen { at: 1_700_000_000 }, "был(а) 1"),
        ] {
            let event = Network::Presence(vec![(PERSON, presence)]);
            screen.m.ingest(screen.m.scope, event);
            // Let the scroll bars and the window finish their animations.
            let mut out = screen.settled();
            for _ in 0..60 {
                out = screen.frame(vec![]);
            }
            let seen = everything(&out);
            assert!(seen.iter().filter(|s| s.starts_with(text)).count() >= 2);
            let delay = out.viewport_output[&ViewportId::ROOT].repaint_delay;
            assert!(delay > Duration::from_secs(5), "{delay:?} at {size:?}");
        }
    }
}

/// Every place where this text is painted.
fn places(out: &FullOutput, label: &str) -> Vec<Pos2> {
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == label => {
                Some(crate::text_layout_bounds(t).center())
            }
            _ => None,
        })
        .collect()
}

/// The window was opened in a narrow chat, then the panel joined it.
fn both() -> Screen {
    let mut screen = Screen::new(WINDOW, PERSON);
    screen.settled();
    screen.answer(PERSON, Ok(fixture::person(PERSON)));
    screen.settled();
    screen.size = DOCK;
    // The window appears and moves gradually.
    for _ in 0..30 {
        screen.frame(vec![]);
    }
    screen
}

#[test]
fn the_window_works_over_the_panel_with_the_same_chat() {
    let mut screen = both();
    let mut buttons = places(&screen.frame(vec![]), "Обновить");
    assert_eq!(buttons.len(), 2);
    let middle = DOCK.x / 2.;
    buttons.sort_by(|a, b| (a.x - middle).abs().total_cmp(&(b.x - middle).abs()));
    screen.click(buttons[0]);
    screen.asked();
}

#[test]
fn closing_the_window_keeps_what_the_panel_shows() {
    let mut screen = both();
    screen.key(Key::Escape);
    assert!(screen.m.details.is_none());
    let out = screen.settled();
    assert_eq!(places(&out, "Обновить").len(), 1);
    assert!(screen.m.commands.is_empty());
    // Also a request which is still on its way.
    let mut screen = both();
    screen.m.request_profile(PERSON);
    screen.key(Key::Escape);
    screen.answer(PERSON, Ok(full(PERSON)));
    screen.shows(&["Люблю горы"]);
    // Another dialog takes the window's place.
    let mut screen = both();
    screen.m.request_profile(PERSON);
    screen.m.guard.pending = Some(crate::paste_guard::Prompt::new(&screen.m, PERSON, false));
    screen.settled();
    assert!(screen.m.details.is_none());
    screen.answer(PERSON, Ok(full(PERSON)));
    screen.shows(&["Люблю горы"]);
}

/// The spinner keeps the window awake only where it can be seen.
#[test]
fn a_request_is_made_in_time_even_out_of_view() {
    let mut screen = Screen::new(vec2(1440., 240.), PERSON);
    // The scroll bar appears gradually first.
    for _ in 0..18 {
        screen.frame(vec![]);
    }
    let out = screen.frame(vec![]);
    let delay = out.viewport_output[&ViewportId::ROOT].repaint_delay;
    assert!(delay > Duration::ZERO && delay < Duration::from_millis(400));
    screen.now += delay.as_secs_f64();
    screen.frame(vec![]);
    screen.asked();
}

#[test]
fn the_newest_size_wins_and_a_missing_one_keeps_the_last() {
    let mut screen = Screen::new(DOCK, FIRST);
    screen.settled();
    screen.answer(FIRST, Ok(room(false, Some(120), Some(7))));
    screen.shows(&["Форум · 120 участников", "120 участников"]);
    for (live, line, number) in [
        (Some(125), "Форум · 125 участников", "125"),
        (None, "Форум · 125 участников", "125"),
    ] {
        screen.live(live);
        screen.shows(&[line, "125 участников", number]);
        let seen = everything(&screen.settled());
        assert!(!seen.iter().any(|s| s.contains("120")));
    }
    screen.s.profile = false;
    screen.live(None);
    screen.shows(&["125 участников"]);
}

/// Hold the arrow key across chats whose history is already loaded.
#[test]
fn passing_many_chats_asks_only_about_the_last() {
    for size in [DOCK, WINDOW] {
        let mut screen = Screen::new(size, PERSON);
        crate::model::fixture::load(&mut screen.m, 60, 3);
        screen.m.commands.clear();
        for id in (1..=20).rev() {
            screen.visit(PeerId(id));
            if size == WINDOW {
                screen.m.details = Some((PeerId(id), egui::Id::unique("opener")));
            }
            for _ in 0..3 {
                screen.frame(vec![]);
            }
            assert!(screen.m.commands.is_empty(), "chat {id}");
        }
        // The window wakes up by itself for the request.
        let out = screen.frame(vec![]);
        let delay = out.viewport_output[&ViewportId::ROOT].repaint_delay;
        assert!(delay < Duration::from_millis(400));
        screen.now += 0.4;
        screen.frame(vec![]);
        screen.answer(PeerId(1), Ok(full(PeerId(1))));
        screen.shows(&["Люблю горы"]);
    }
}

#[test]
fn going_to_and_fro_asks_once_per_chat() {
    const OTHER: PeerId = PeerId(3);
    let mut screen = Screen::new(DOCK, PERSON);
    screen.settled();
    screen.answer(PERSON, Ok(full(PERSON)));
    screen.settled();
    screen.visit(OTHER);
    screen.settled();
    screen.answer(OTHER, Ok(fixture::person(OTHER)));
    screen.settled();
    for peer in [PERSON, OTHER, PERSON] {
        screen.visit(peer);
        let seen = everything(&screen.settled());
        assert_eq!(seen.iter().any(|s| s == "Люблю горы"), peer == PERSON);
        assert!(screen.m.commands.is_empty());
    }
    // The window wakes up to forget the other chat, then sleeps.
    let mut out = screen.frame(vec![]);
    for _ in 0..60 {
        out = screen.frame(vec![]);
    }
    let delay = |out: &FullOutput| out.viewport_output[&ViewportId::ROOT].repaint_delay;
    assert!(delay(&out) < Duration::from_secs(5));
    screen.now += 5.;
    assert!(delay(&screen.frame(vec![])) > Duration::from_secs(5));
    screen.visit(OTHER);
    screen.settled();
    screen.asked();
}

#[test]
fn copying_is_off_behind_another_dialog_and_in_an_inactive_window() {
    use crate::actions::{Change, Operation};
    type Prepare = fn(&mut Screen);
    let cases: [(Prepare, bool); 5] = [
        (|_| (), true),
        (|screen| screen.focused = false, false),
        (|screen| screen.m.split_pick = true, false),
        (
            |Screen { m, .. }| {
                m.guard.pending = Some(crate::paste_guard::Prompt::new(m, PERSON, false));
            },
            false,
        ),
        (
            |Screen { m, .. }| {
                crate::model::fixture::populate(m, PERSON, 5);
                let mut rows = m.timelines[&PERSON].rows.iter();
                m.change = rows.find_map(|row| Change::new(m.scope, row, Operation::Edit));
                assert!(m.change.is_some());
            },
            false,
        ),
    ];
    for (index, (prepare, expected)) in cases.into_iter().enumerate() {
        let mut screen = Screen::new(DOCK, PERSON);
        screen.settled();
        screen.answer(PERSON, Ok(full(PERSON)));
        screen.settled();
        prepare(&mut screen);
        let update = screen.frame(vec![]).platform_output.accesskit_update;
        let buttons: Vec<_> = update
            .unwrap()
            .nodes
            .iter()
            .filter(|(_, node)| node.label().is_some_and(|l| l.starts_with("Копировать")))
            .map(|(_, node)| !node.is_disabled())
            .collect();
        assert_eq!(buttons, [expected; 4], "case {index}");
    }
}
