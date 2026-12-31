// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::model::{Model, fixture};
use eframe::egui::{Context, FullOutput, Pos2, RawInput, Rect, Shape, ViewportId};
use oblique_telegram::{AccountId, Event, GroupRole, Scope};

const PERSON: PeerId = PeerId(2);

fn zone() -> TimeZone {
    TimeZone::fixed(jiff::tz::offset(3))
}

/// 10 March 2026, 15:00:00 in the test's time zone.
fn now() -> i64 {
    jiff::civil::date(2026, 3, 10)
        .at(15, 0, 0, 0)
        .to_zoned(zone())
        .unwrap()
        .timestamp()
        .as_second()
}

fn seen(ago: i64) -> Presence {
    Presence::LastSeen {
        at: i32::try_from(now() - ago).unwrap(),
    }
}

fn told(presence: Presence, now: i64, form: Form) -> (String, Option<i64>) {
    describe(presence, now, form, false, &zone())
}

#[test]
fn the_header_rounds_down_and_switches_exactly_at_each_boundary() {
    for (ago, expected, next) in [
        // The computer's clock may be a little behind the server's.
        (-5, "был(а) только что", Some(65)),
        (0, "был(а) только что", Some(60)),
        (59, "был(а) только что", Some(1)),
        (60, "был(а) 1 минуту назад", Some(60)),
        (119, "был(а) 1 минуту назад", Some(1)),
        (2 * MINUTE, "был(а) 2 минуты назад", Some(60)),
        (5 * MINUTE + 20, "был(а) 5 минут назад", Some(40)),
        (11 * MINUTE, "был(а) 11 минут назад", Some(60)),
        (21 * MINUTE, "был(а) 21 минуту назад", Some(60)),
        (HOUR - 1, "был(а) 59 минут назад", Some(1)),
        (HOUR, "был(а) 1 час назад", Some(HOUR)),
        (4 * HOUR + 7, "был(а) 4 часа назад", Some(HOUR - 7)),
        (12 * HOUR - 1, "был(а) 11 часов назад", Some(1)),
        (12 * HOUR, "был(а) сегодня в 03:00", Some(9 * HOUR)),
        (15 * HOUR, "был(а) сегодня в 00:00", Some(9 * HOUR)),
        (15 * HOUR + 1, "был(а) вчера в 23:59", Some(9 * HOUR)),
        (39 * HOUR, "был(а) вчера в 00:00", Some(9 * HOUR)),
        (39 * HOUR + 1, "был(а) 08.03.2026", None),
        (400 * DAY, "был(а) 03.02.2025", None),
    ] {
        let (text, change) = told(seen(ago), now(), Form::Header);
        assert_eq!((text.as_str(), change), (expected, next), "{ago} s ago");
    }
}

#[test]
fn details_name_the_exact_time_at_once() {
    for (ago, expected, next) in [
        (30, "был(а) сегодня в 14:59", Some(9 * HOUR)),
        (15 * HOUR + 1, "был(а) вчера в 23:59", Some(9 * HOUR)),
        (39 * HOUR + 1, "был(а) 08.03.2026 в 23:59", None),
    ] {
        let (text, change) = told(seen(ago), now(), Form::Details);
        assert_eq!((text.as_str(), change), (expected, next), "{ago} s ago");
    }
    let (text, _) = describe(seen(30), now(), Form::Details, true, &zone());
    assert_eq!(text, "был(а) сегодня в 14:59:30");
}

#[test]
fn every_text_lasts_exactly_until_the_announced_change() {
    let online = Presence::Online {
        expires: i32::try_from(now() + 300).unwrap(),
    };
    for form in [Form::Header, Form::Details] {
        for start in (0..50 * HOUR).step_by(607).map(seen).chain([online]) {
            let mut time = now();
            let mut steps = 0;
            // Follow one visit until its text stops changing.
            loop {
                let (text, change) = told(start, time, form);
                let Some(change) = change else { break };
                assert!(change > 0);
                assert_eq!(told(start, time + change - 1, form).0, text);
                assert_ne!(told(start, time + change, form).0, text);
                time += change;
                steps += 1;
                assert!(steps <= 1 + 60 + 12 + 3, "too many wakeups: {text}");
            }
        }
    }
}

#[test]
fn online_becomes_a_visit_by_itself_and_hidden_kinds_never_change() {
    let expires = i32::try_from(now() + 300).unwrap();
    let online = Presence::Online { expires };
    let after = |seconds| told(online, now() + seconds, Form::Header);
    assert_eq!(after(0), ("в сети".into(), Some(300)));
    assert_eq!(after(299), ("в сети".into(), Some(1)));
    assert_eq!(after(300), ("был(а) только что".into(), Some(60)));
    assert_eq!(after(360).0, "был(а) 1 минуту назад");
    assert_eq!(
        told(online, now() + 300, Form::Details).0,
        "был(а) сегодня в 15:05"
    );
    let bot = |users| Presence::Bot { users };
    for (presence, expected) in [
        (Presence::Recently, "был(а) недавно"),
        (Presence::LastWeek, "был(а) на этой неделе"),
        (Presence::LastMonth, "был(а) в этом месяце"),
        (Presence::LongAgo, "был(а) давно"),
        (Presence::Support, "поддержка"),
        (Presence::Service, "служебные уведомления"),
        (bot(None), "бот"),
        (bot(Some(1)), "1 пользователь в месяц"),
        (bot(Some(3)), "3 пользователя в месяц"),
        (bot(Some(1_212)), "1212 пользователей в месяц"),
    ] {
        for form in [Form::Header, Form::Details] {
            assert_eq!(told(presence, now(), form), (expected.into(), None));
        }
    }
}

struct Header {
    ctx: Context,
    m: Model,
}

impl Header {
    fn new() -> Self {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 4, 3);
        let ctx = Context::default();
        ctx.enable_accesskit();
        Self { ctx, m }
    }

    fn frame(&mut self, width: f32) -> FullOutput {
        let p = crate::theme::Theme::default().palette(true);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400., 60.))),
            focused: true,
            ..Default::default()
        };
        let mut out = self.ctx.run_ui(input, |ui| {
            heading(ui, &mut self.m, p, PERSON, "Елена", width);
        });
        out.textures_delta.clear();
        out
    }

    /// The second line once the first frames have settled.
    fn line(&mut self, width: f32) -> (Option<String>, Duration) {
        for _ in 0..3 {
            self.frame(width);
        }
        let out = self.frame(width);
        let texts: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(texts[0].galley.job.text, "Елена");
        for text in &texts {
            let bounds = crate::text_layout_bounds(text);
            assert!(bounds.width() <= width + 1. && bounds.bottom() <= 60.);
        }
        let spoken = |label: &str| {
            let update = out.platform_output.accesskit_update.as_ref().unwrap();
            update
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
        };
        let line = texts.get(1).map(|text| text.galley.job.text.clone());
        if let Some(line) = &line {
            assert!(spoken(line), "{line} is not announced");
        }
        (line, out.viewport_output[&ViewportId::ROOT].repaint_delay)
    }

    fn tell(&mut self, presence: Presence) {
        let event = Event::Presence(vec![(PERSON, presence)]);
        self.m.ingest(self.m.scope, event);
    }
}

fn clock() -> i32 {
    Timestamp::now().as_second().try_into().unwrap()
}

#[test]
fn a_wrong_clock_of_the_computer_does_not_move_a_visit() {
    let mut header = Header::new();
    // The computer runs two hours late.
    let server = clock() + 2 * 3600;
    header.tell(Presence::LastSeen {
        at: server - 5 * 60 - 10,
    });
    header.m.clock.set(server, std::time::Instant::now());
    let (text, delay) = header.line(300.);
    assert_eq!(text.as_deref(), Some("был(а) 5 минут назад"));
    assert!((40..=50).contains(&delay.as_secs()), "{delay:?}");
}

#[test]
fn the_window_wakes_only_for_the_next_change_of_the_text() {
    let mut header = Header::new();
    assert_eq!(header.line(300.), (None, Duration::MAX));
    header.tell(Presence::LastWeek);
    let week = Some("был(а) на этой неделе".to_owned());
    assert_eq!(header.line(300.), (week, Duration::MAX));
    header.tell(Presence::LastSeen {
        at: clock() - 5 * 60 - 10,
    });
    let (text, delay) = header.line(300.);
    assert_eq!(text.as_deref(), Some("был(а) 5 минут назад"));
    assert!((40..=50).contains(&delay.as_secs()), "{delay:?}");
    header.tell(Presence::Online {
        expires: clock() + 200,
    });
    let (text, delay) = header.line(300.);
    assert_eq!(text.as_deref(), Some("в сети"));
    assert!((190..=200).contains(&delay.as_secs()), "{delay:?}");
}

#[test]
fn typing_replaces_presence_and_gives_it_back() {
    let mut header = Header::new();
    header.tell(Presence::Recently);
    let start = std::time::Instant::now();
    header
        .m
        .typing
        .sync(header.m.scope, Some(PERSON), None, start);
    for (active, expected) in [(true, "печатает…"), (false, "был(а) недавно")]
    {
        header.m.typing.apply(
            PERSON,
            active,
            std::time::Instant::now(),
            std::time::Instant::now(),
        );
        // Also where there was no room for it beside the title.
        for width in [300., 90.] {
            assert_eq!(header.line(width).0.as_deref(), Some(expected));
        }
    }
}

#[test]
fn groups_show_their_size_and_never_a_visit() {
    let mut header = Header::new();
    header.tell(Presence::Recently);
    let index = header.m.indices[&PERSON];
    let group = |kind, members| {
        GroupInfo::Active(GroupDetails {
            kind,
            community: false,
            members,
            role: Some(GroupRole::Member),
            protected: false,
            admin: Box::new([]),
            personal: None,
            defaults: None,
        })
    };
    for (info, expected) in [
        (group(GroupKind::Forum, Some(1)), Some("1 участник")),
        (group(GroupKind::Group, Some(23)), Some("23 участника")),
        (group(GroupKind::Broadcast, Some(5)), Some("5 подписчиков")),
        (group(GroupKind::Broadcast, None), Some("канал")),
        (group(GroupKind::Supergroup, None), Some("группа")),
        (group(GroupKind::Community, None), Some("сообщество")),
        (GroupInfo::Left, None),
        (GroupInfo::Partial, None),
        (GroupInfo::Unavailable, None),
    ] {
        // Without a size from an earlier update.
        header.m.dialogs[index].group = Some(GroupInfo::Partial.into());
        let event = Event::Groups(vec![(PERSON, info.into())]);
        header.m.ingest(header.m.scope, event);
        let (text, delay) = header.line(300.);
        assert_eq!((text.as_deref(), delay), (expected, Duration::MAX));
    }
}
