// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::{
    chat_keys,
    chats::list,
    model::{Model, fixture},
    profile::Settings,
    streamer::{MODE, NAMES},
};
use eframe::egui::{Context, RawInput, Rect, Shape, vec2};
use oblique_telegram::{
    AccountId, Author, Brief, Byline, Event, Message, MessageId, PeerId, Scope, Who,
};

/// 12 January 2027, a Tuesday, 09:00 in Moscow.
const NOW: i64 = 1_799_733_600;
const HOUR: i64 = 3600;
const PEER: PeerId = PeerId(2);

#[test]
fn a_date_is_as_short_as_it_can_be() {
    let zone = TimeZone::fixed(jiff::tz::offset(3));
    for (ago, wanted) in [
        (0, "09:00"),
        (9 * HOUR, "00:00"),
        // Another day, but not long ago.
        (9 * HOUR + 60, "23:59"),
        (20 * HOUR - 60, "13:01"),
        (20 * HOUR, "Пн"),
        (6 * 24 * HOUR, "Ср"),
        (6 * 24 * HOUR + 9 * HOUR, "Ср"),
        (6 * 24 * HOUR + 9 * HOUR + 60, "05.01.2027"),
        (365 * 24 * HOUR, "12.01.2026"),
        // The clock of the computer is slow.
        (-60, "09:01"),
        (-24 * HOUR, "Ср"),
    ] {
        let date = i32::try_from(NOW - ago).unwrap();
        assert_eq!(label(date, NOW, &zone).as_deref(), Some(wanted), "{ago}");
    }
    assert_eq!(label(0, NOW, &zone), None);
    assert_eq!(label(-5, NOW, &zone), None);
}

struct Row {
    texts: Vec<(String, Rect, Rect)>,
    pins: Vec<Pos2>,
    row: Rect,
}

impl Row {
    fn text(&self, text: &str) -> Option<(Rect, Rect)> {
        let found = self.texts.iter().find(|(line, ..)| line == text)?;
        Some((found.1, found.2))
    }
}

fn model() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 3, 5);
    let d = m.dialogs.iter_mut().find(|d| d.peer == PEER).unwrap();
    (d.unread, d.pinned) = (0, false);
    (d.title, d.preview) = ("Очень длинное название группы".into(), "Кто идёт?".into());
    d.head = Head {
        id: Some(MessageId(5)),
        // The same day in every zone.
        date: 1_599_994_800,
        who: Who::Person("Анна Мария Петрова".into(), "Анна Мария".len() as u16),
        ..Default::default()
    };
    m
}

fn draw(m: &mut Model, settings: &Settings) -> Row {
    let ctx = Context::default();
    let p = settings.theme.palette(false);
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(260., 360.))),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| list(ui, m, settings, p, None));
    out.textures_delta.clear();
    let row = ctx.read_response(chat_keys::row_id(m.scope, PEER));
    let row = row.unwrap().rect;
    let (mut texts, mut pins) = (vec![], vec![]);
    for s in &out.shapes {
        match &s.shape {
            Shape::Text(t) if row.contains(t.pos) => {
                let place = Rect::from_min_size(t.pos, t.galley.size());
                texts.push((t.galley.text().to_owned(), place, s.clip_rect));
            }
            Shape::Circle(c) if c.radius == 3. && row.contains(c.center) => pins.push(c.center),
            _ => (),
        }
    }
    Row { texts, pins, row }
}

fn dialog(m: &mut Model) -> &mut oblique_telegram::Dialog {
    m.dialogs.iter_mut().find(|d| d.peer == PEER).unwrap()
}

#[test]
fn a_row_says_when_and_who() {
    let mut m = model();
    let settings = Settings::default();
    let row = draw(&mut m, &settings);
    let (time, _) = row.text("13.09.2020").unwrap();
    assert!((row.row.right() - 10. - time.right()).abs() < 1.);
    // The title ends before the time, and the line begins after the name.
    let (title, clip) = row.text("Очень длинное название группы").unwrap();
    assert!(title.right() > time.left() && clip.right() < time.left());
    let (name, _) = row.text("Анна Мария: ").unwrap();
    let (line, _) = row.text("Кто идёт?").unwrap();
    assert_eq!(name.left(), title.left());
    assert!((name.right() - line.left()).abs() < 1.);

    dialog(&mut m).head.who = Who::You;
    assert!(draw(&mut m, &settings).text("Вы: ").is_some());
    // The server has described nobody.
    for who in [Who::Nobody, Who::Person("".into(), 0)] {
        dialog(&mut m).head.who = who;
        let row = draw(&mut m, &settings);
        assert_eq!(row.text("Кто идёт?").unwrap().0.left(), title.left());
    }
}

#[test]
fn a_long_name_leaves_room_for_the_message() {
    let mut m = model();
    let settings = Settings::default();
    let long = "Объявления жителей дома на улице Академика Королёва";
    let wide = "\u{1f469}\u{200d}\u{1f4bb}東京の日本語チャンネル".repeat(4);
    for name in [long, &wide, "Ы".repeat(128).as_str()] {
        for unread in [0, 7, 12_345] {
            let d = dialog(&mut m);
            d.head.who = Who::Person(name.into(), name.len() as u16);
            (d.unread, d.pinned) = (unread, unread == 0);
            m.refilter();
            let row = draw(&mut m, &settings);
            let (shown, clip) = row.text(name).unwrap();
            let (line, _) = row.text("Кто идёт?").unwrap();
            assert!(shown.width() > 40. && shown.right() < line.left());
            // Where the name begins, up to the number or the pin.
            let room = clip.right() - shown.left();
            assert!(clip.right() - line.left() > room * 0.35, "{unread}: {line}");
        }
    }
}

#[test]
fn a_draft_and_an_unknown_message_have_no_name() {
    let mut m = model();
    let settings = Settings::default();
    m.drafts.insert(PEER.0, "Я иду".into());
    let row = draw(&mut m, &settings);
    assert!(row.text("Черновик  Я иду").is_some() && row.text("Анна Мария: ").is_none());
    assert!(row.text("13.09.2020").is_some());
    m.drafts.clear();
    dialog(&mut m).preview.clear();
    let row = draw(&mut m, &settings);
    assert!(row.text("13.09.2020").is_none() && row.text("Анна Мария: ").is_none());
}

#[test]
fn the_mode_for_streamers_hides_the_name() {
    let mut m = model();
    let mut settings = Settings::default();
    settings.theme.streamer.set(MODE | NAMES, true);
    let row = draw(&mut m, &settings);
    assert!(row.texts.iter().all(|(line, ..)| !line.contains("Анна")));
}

#[test]
fn a_number_of_new_messages_takes_the_place_of_the_pin() {
    let mut m = model();
    let settings = Settings::default();
    dialog(&mut m).pinned = true;
    m.refilter();
    let row = draw(&mut m, &settings);
    let [pin] = row.pins[..] else {
        panic!("{:?}", row.pins)
    };
    // On the lower line, which ends before it.
    assert!(pin.y > row.row.center().y);
    assert!(row.text("Кто идёт?").unwrap().1.right() < pin.x);
    dialog(&mut m).unread = 7;
    let row = draw(&mut m, &settings);
    assert!(row.pins.is_empty() && row.text("7").is_some());
}

fn byline(name: &str, brief: Brief) -> Byline {
    let author = Author {
        name: name.into(),
        color: 1,
    };
    Byline {
        group: 77,
        author: Some(author.clone()),
        speaker: Some(author),
        brief,
        ..Default::default()
    }
}

/// The answer to a send comes in two parts: the number, then the date.
#[test]
fn the_answer_to_a_send_completes_the_line() {
    for loaded in [false, true] {
        let mut m = model();
        if loaded {
            m.open(PEER);
            fixture::populate(&mut m, PEER, 5);
        }
        let (scope, id) = (m.scope, MessageId(6));
        let pending = Event::Pending {
            reply_to: None,
            options: Default::default(),
            request: None,
            peer: PEER,
            random_id: 9,
            text: "Уже иду".into(),
        };
        let sent = Event::Sent {
            peer: PEER,
            random_id: 9,
            id,
        };
        let dated = |id| Event::SentAt {
            peer: PEER,
            id,
            date: 1_599_994_800,
            byline: byline("Я Сам", Brief::You),
            marks: Default::default(),
        };
        m.ingest(scope, pending);
        m.ingest(scope, sent);
        m.ingest(scope, dated(id));
        let row = draw(&mut m, &Settings::default());
        assert!(row.text("13.09.2020").is_some() && row.text("Вы: ").is_some());
        assert!(row.text("Уже иду").is_some());
        // It says nothing about any other message.
        dialog(&mut m).head.date = 0;
        m.ingest(scope, dated(MessageId(5)));
        assert_eq!(dialog(&mut m).head.date, 0);
    }
}

/// A new message in the group.
fn line() -> Message {
    let mut other = model();
    other.open(PEER);
    fixture::populate(&mut other, PEER, 5);
    let mut line = other.timelines[&PEER].rows.back().unwrap().clone();
    (line.id, line.outgoing, line.text) = (MessageId(900), false, "Раз".into());
    line
}

/// Such an edit has come without its people.
#[test]
fn an_edit_which_describes_nobody_keeps_the_name() {
    for loaded in [false, true] {
        let mut m = model();
        let scope = m.scope;
        if loaded {
            m.open(PEER);
            fixture::populate(&mut m, PEER, 5);
        }
        let mut last = line();
        last.byline = byline(
            "Анна Мария Петрова",
            Brief::Speaker("Анна Мария".len() as u16),
        );
        m.ingest(scope, Event::Message(last.clone()));
        let settings = Settings::default();
        assert!(draw(&mut m, &settings).text("Анна Мария: ").is_some());
        (last.text, last.edited) = ("Два".into(), true);
        last.byline = byline("", Brief::Speaker(0));
        m.ingest(scope, Event::Message(last.clone()));
        let row = draw(&mut m, &settings);
        assert!(row.text("Анна Мария: ").is_some() && row.text("Два").is_some());
        if loaded {
            let row = m.timelines[&PEER].rows.back().unwrap();
            assert_eq!(row.head().who.name(), Some("Анна Мария"));
        }
        // Another message can be from anybody.
        last.id = MessageId(901);
        m.ingest(scope, Event::Message(last));
        assert!(draw(&mut m, &settings).text("Анна Мария: ").is_none());
    }
}
