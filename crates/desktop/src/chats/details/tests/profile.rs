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
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        draw_with_actions(&self.ctx, &mut self.m, &mut self.s, self.size, events)
    }

    fn settled(&mut self) -> FullOutput {
        for _ in 0..3 {
            self.frame(vec![]);
        }
        self.frame(vec![])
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
fn missing_values_are_called_unknown_and_marks_are_spelled_out() {
    let mut screen = Screen::new(DOCK, PERSON);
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
