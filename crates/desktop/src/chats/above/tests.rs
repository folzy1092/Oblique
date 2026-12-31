// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::{
    chats,
    model::{Model, answered, fixture},
    profile::Settings,
    streamer::{EVERYWHERE, MODE, NAMES, TEXTS},
    theme::{DoubleClick, Mode},
};
use eframe::egui::{
    Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Shape, accesskit::Role,
};
use oblique_telegram::{
    AccountId, Byline, Command, Event as Network, Extra, Headers, Kind, PeerId, Picture, Reply,
    Scope, TextKind,
};

const PEER: PeerId = PeerId(1);
const LONG: &str = "Очень длинный ответ, который не помещается в одну строку и потому \
                    обрезается, а не переносится на следующую строку, что бы ни случилось";

fn person(name: &str, color: u8) -> Author {
    let name = name.into();
    Author { name, color }
}

fn message(id: i32, text: &str) -> Message {
    Message {
        peer: PEER,
        id: MessageId(id),
        text: text.into(),
        text_kind: TextKind::Plain,
        outgoing: false,
        edited: false,
        date: 1_800_000_000 + id * 7_000,
        document: None,
        byline: Byline {
            speaker: Some(person("Анна", 3)),
            ..Default::default()
        },
        extra: Extra::default(),
    }
}

fn reply(to: Target, quote: Option<&str>) -> Option<Arc<Headers>> {
    let quote = quote.map(Into::into);
    Some(Arc::new(Headers {
        reply: Some(Reply {
            to,
            quote,
            spare: false,
        }),
        ..Default::default()
    }))
}

fn answer(id: i32, to: i32, quote: Option<&str>) -> Message {
    let mut row = message(id, &format!("Ответ {id}"));
    row.extra.above = reply(Target::Here(MessageId(to)), quote);
    row
}

fn elsewhere(id: i32) -> Message {
    let mut row = message(id, &format!("Ответ {id}"));
    let answered = Answered {
        author: Some(person("Вера", 5)),
        origin: None,
        outgoing: false,
        line: "Фотография".into(),
        people: false,
        expires: None,
    };
    row.extra.above = reply(Target::Elsewhere(answered), None);
    row
}

fn forwarded(id: i32, name: &str) -> Message {
    let mut row = message(id, &format!("Копия {id}"));
    row.extra.above = Some(Arc::new(Headers {
        reply: None,
        forward: Some(person(name, 1)),
        copied: true,
    }));
    row
}

fn photo(mut row: Message) -> Message {
    row.extra.kind = Kind::Photo;
    row.extra.picture = Some(Picture::lab(800, 600, &[], false));
    row.text_kind = TextKind::Other;
    row
}

struct Stand {
    ctx: Context,
    m: Model,
    s: Settings,
    time: f64,
    size: Vec2,
    texts: Vec<(String, Rect, Color32)>,
    bars: Vec<(Rect, Color32)>,
    nodes: Vec<(Role, String, Rect)>,
    /// The texts of which no edge cuts off a part.
    whole: Vec<String>,
}

impl Stand {
    fn new(rows: Vec<Message>) -> Self {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 3, 0);
        fixture::history(&mut m, PEER, None, rows);
        m.commands.clear();
        let t = m.timelines.get_mut(&PEER).unwrap();
        (t.end, t.passive) = (true, true);
        let mut s = Settings {
            profile: false,
            ..Default::default()
        };
        s.theme.double_click_incoming = DoubleClick::Reply;
        s.theme.double_click_outgoing = DoubleClick::Reply;
        let mut stand = Self {
            ctx: Context::default(),
            m,
            s,
            time: 0.,
            size: vec2(1100., 760.),
            texts: vec![],
            bars: vec![],
            nodes: vec![],
            whole: vec![],
        };
        stand.rest();
        stand
    }

    /// Enough rows above and below for the history to move.
    fn long(mut rows: Vec<Message>) -> Self {
        for id in 1..=60 {
            if !rows.iter().any(|row| row.id.0 == id) {
                rows.push(message(id, &format!("Строка {id}")));
            }
        }
        rows.sort_by_key(|row| row.id.0);
        Self::new(rows)
    }

    fn draw(&mut self, events: Vec<Event>) {
        self.ctx.enable_accesskit();
        // Two clicks in a row are a double one.
        self.time += 0.05;
        let input = RawInput {
            focused: true,
            time: Some(self.time),
            events,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            ..Default::default()
        };
        let p = self.s.theme.palette(false);
        let mut out = self.ctx.run_ui(input, |ui| {
            p.apply(ui);
            crate::chat_keys::handle(ui.ctx(), &mut self.m, false);
            chats::render(ui, &mut self.m, &mut self.s, p, &mut Default::default());
        });
        out.textures_delta.clear();
        self.texts.clear();
        self.bars.clear();
        self.whole.clear();
        for shape in &out.shapes {
            match &shape.shape {
                Shape::Text(t) => {
                    let bounds = Rect::from_min_size(t.pos, t.galley.size());
                    let ink = t.galley.job.sections.last().map(|s| s.format.color);
                    let text = t.galley.text().to_owned();
                    if shape.clip_rect.contains_rect(bounds) {
                        self.whole.push(text.clone());
                    }
                    self.texts.push((text, bounds, ink.unwrap_or_default()));
                }
                Shape::Rect(r) if r.rect.width() == BAR => self.bars.push((r.rect, r.fill)),
                _ => (),
            }
        }
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let nodes = nodes.iter().filter_map(|(_, node)| {
            let name = node.label().or(node.value())?.to_owned();
            let b = node.bounds()?;
            let (min, max) = ((b.x0, b.y0), (b.x1, b.y1));
            let [min, max] = [min, max].map(|(x, y)| pos2(x as f32, y as f32));
            Some((node.role(), name, Rect::from_min_max(min, max)))
        });
        self.nodes = nodes.collect();
    }

    fn rest(&mut self) {
        for _ in 0..4 {
            self.draw(vec![]);
        }
    }

    fn texts(&self, text: &str) -> Vec<Rect> {
        let shown = self.texts.iter().filter(|(t, ..)| t == text);
        let rects = shown.map(|(_, rect, _)| *rect);
        // A narrow window has no list of chats at the left.
        let left = if self.size.x < 800. { 0. } else { 300. };
        rects.filter(|rect| rect.left() > left).collect()
    }

    /// In the history or above it, not in the list of chats.
    fn text(&self, text: &str) -> Option<Rect> {
        self.texts(text).pop()
    }

    fn at(&mut self, at: Pos2, button: PointerButton) {
        for pressed in [true, false] {
            self.draw(vec![Event::PointerButton {
                pos: at,
                button,
                pressed,
                modifiers: Default::default(),
            }]);
        }
    }

    fn click(&mut self, text: &str) {
        let at = self.text(text).expect(text).center();
        self.draw(vec![Event::PointerMoved(at)]);
        self.at(at, PointerButton::Primary);
    }

    fn key(&mut self, key: Key) {
        for pressed in [true, false] {
            self.draw(vec![Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
        }
    }

    /// The row which is shown for a moment.
    fn found(&self) -> Option<i32> {
        let id = chats::found_row(self.m.scope, PEER);
        let row = self.ctx.data(|d| d.get_temp::<(i32, f64)>(id));
        row.filter(|(_, end)| *end > self.time).map(|(id, _)| id)
    }

    fn heights(&self) -> Vec<f32> {
        let t = &self.m.timelines[&PEER];
        (0..t.rows.len())
            .map(|i| t.heights.top(i + 1) - t.heights.top(i))
            .collect()
    }

    fn asked(&mut self) -> Vec<(u64, Vec<i32>)> {
        let commands = std::mem::take(&mut self.m.commands);
        let asked = commands.iter().filter_map(|command| match command {
            Command::Answered { request, ids, .. } => {
                Some((*request, ids.iter().map(|id| id.0).collect()))
            }
            _ => None,
        });
        asked.collect()
    }

    /// The request for the neighbours of a message.
    fn context(&mut self) -> Option<(u64, MessageId)> {
        match self.m.commands.pop()? {
            Command::SearchContext {
                request, around, ..
            } => Some((request, around)),
            _ => None,
        }
    }

    fn tell(&mut self, found: Vec<(i32, Option<Message>)>) {
        let (request, _) = self.asked().remove(0);
        let found = found.into_iter();
        let found = found.map(|(id, row)| (MessageId(id), row.map(|row| row.answered())));
        let answer = Network::Answered {
            request,
            peer: PEER,
            result: Ok(found.collect()),
        };
        self.m.ingest(self.m.scope, answer);
        self.rest();
    }
}

#[test]
fn an_answer_names_the_message_above_its_text() {
    let mut own = answer(12, 10, None);
    own.outgoing = true;
    let mut x = Stand::new(vec![message(10, "Вопрос"), answer(11, 10, None), own]);
    x.s.theme.mode = Mode::Base;
    x.rest();
    let p = x.s.theme.palette(false);
    assert_ne!(p.names[3], p.own_names[3]);
    for (i, (text, tones)) in [("Ответ 11", p.names), ("Ответ 12", p.own_names)]
        .into_iter()
        .enumerate()
    {
        let name = x.texts("Анна")[i];
        // The first one is the message itself.
        let line = x.texts("Вопрос")[i + 1];
        let text = x.text(text).unwrap();
        assert!(name.bottom() <= line.top() + 0.5 && line.bottom() < text.top());
        assert_eq!(name.left(), line.left());
        let (bar, tone) = x.bars[i];
        assert_eq!(tone, tones[3]);
        assert!(bar.right() < name.left() && bar.left() == text.left());
        assert!(bar.top() <= name.top() && bar.bottom() >= line.bottom() - 0.5);
    }
    let ink = x.texts.iter().find(|(t, ..)| t == "Анна").unwrap().2;
    assert_eq!(ink, p.names[3]);
}

#[test]
fn a_header_has_its_height_before_the_message_is_known() {
    let rows = |to: i32, quote| {
        vec![
            answer(50, to, quote),
            photo(answer(51, to, quote)),
            message(52, "Строка"),
        ]
    };
    for size in [vec2(1100., 760.), vec2(700., 1200.)] {
        for quote in [None, Some("Цитата"), Some(LONG)] {
            let mut x = Stand::new(rows(7, quote));
            x.size = size;
            x.rest();
            let before = x.heights();
            assert!(x.text(WAITING).is_some());
            let widths = |x: &Stand| x.text("Ответ 50").unwrap().left();
            let left = widths(&x);
            let mut known = message(7, LONG);
            known.byline.speaker = Some(person(LONG, 2));
            x.tell(vec![(7, Some(known))]);
            assert!(x.text(WAITING).is_none());
            assert_eq!(x.heights(), before, "{quote:?}");
            assert_eq!(widths(&x), left);
            let deleted = Network::Deleted {
                peer: Some(PEER),
                ids: vec![MessageId(7)],
            };
            x.m.ingest(x.m.scope, deleted);
            x.rest();
            assert!(x.text(GONE).is_some());
            assert_eq!(x.heights(), before, "{quote:?}");
            // The heights which were kept are those which are painted now.
            let mut fresh = Stand::new(rows(7, quote));
            fresh.size = size;
            fresh.rest();
            assert_eq!(fresh.heights(), before);
        }
    }
}

#[test]
fn nothing_of_a_header_leaves_its_bubble() {
    let mut known = message(7, LONG);
    known.byline.speaker = Some(person(LONG, 2));
    let mut long = forwarded(53, LONG);
    long.text = "Да".into();
    let rows = vec![
        known,
        answer(50, 7, None),
        photo(answer(51, 7, None)),
        photo(answer(52, 7, Some(LONG))),
        long,
    ];
    for size in [vec2(1100., 1800.), vec2(620., 1800.)] {
        let mut x = Stand::new(rows.clone());
        x.size = size;
        x.rest();
        let shown: Vec<_> = x
            .texts
            .iter()
            .filter(|(t, ..)| t.starts_with("Очень") || t.starts_with("Переслано"))
            .collect();
        assert_eq!(shown.len(), 8);
        let message = |name: &str| {
            // After a photograph the name also says how its loading goes.
            let texts = ["Ответ 50", "Ответ 51", "Ответ 52"];
            let whole = ["Да", LONG].iter().any(|text| name.ends_with(text));
            !name.starts_with("Ответ на") && (whole || texts.iter().any(|t| name.contains(t)))
        };
        let bubbles = x.nodes.iter().filter(|(_, name, _)| message(name));
        let bubbles: Vec<_> = bubbles
            .map(|(.., rect)| rect.shrink2(vec2(12., 0.)))
            .collect();
        assert_eq!(bubbles.len(), 5);
        for (text, rect, _) in shown {
            let inside = bubbles.iter().any(|bubble| bubble.contains_rect(*rect));
            assert!(inside, "{text} {rect:?} {bubbles:?}");
        }
    }
}

#[test]
fn a_quote_stands_instead_of_the_line() {
    let rows = vec![
        message(10, "Вопрос целиком"),
        answer(11, 10, Some("целиком")),
        answer(12, 10, Some(LONG)),
        answer(13, 7, Some("чужие слова")),
    ];
    let mut x = Stand::new(rows);
    assert_eq!(x.texts("Вопрос целиком").len(), 1);
    assert!(x.text("целиком").is_some());
    let line = x.text("целиком").unwrap().height();
    let long = x.text(LONG).unwrap().height();
    assert!((long - 2. * line).abs() < 1.5, "{line} {long}");
    // The quote stays when there is nothing else to show any more.
    x.tell(vec![(7, None)]);
    let (gone, quote) = (x.text(GONE).unwrap(), x.text("чужие слова").unwrap());
    assert!(gone.bottom() <= quote.top() + 0.5);
}

/// An answer across the topics of a group brings the words of the message.
#[test]
fn spare_words_stand_only_for_a_message_which_is_gone() {
    let spare = |id, to| {
        let mut row = answer(id, to, Some("старые слова"));
        let above = Arc::make_mut(row.extra.above.as_mut().unwrap());
        above.reply.as_mut().unwrap().spare = true;
        row
    };
    let mut x = Stand::new(vec![
        message(10, "Новые слова"),
        spare(11, 10),
        spare(12, 7),
    ]);
    assert_eq!(x.texts("Новые слова").len(), 2);
    assert!(x.text("старые слова").is_none());
    x.tell(vec![(7, None)]);
    let (gone, words) = (x.text(GONE).unwrap(), x.text("старые слова").unwrap());
    assert!(gone.bottom() <= words.top() + 0.5);
    assert_eq!(x.texts("старые слова").len(), 1);
    // Whoever deletes a message does not want its words here either.
    let deleted = Network::Deleted {
        peer: Some(PEER),
        ids: vec![MessageId(10)],
    };
    x.m.ingest(x.m.scope, deleted);
    x.rest();
    assert_eq!(x.texts(GONE).len(), 2);
    assert_eq!(x.texts("старые слова").len(), 1);
}

#[test]
fn a_forwarded_message_names_its_origin() {
    let rows = vec![
        forwarded(10, "Новости гор (Мария)"),
        forwarded(11, ""),
        photo(forwarded(12, "Пётр")),
    ];
    let mut x = Stand::new(rows);
    let line = x.text("Переслано от Новости гор (Мария)").unwrap();
    assert!(line.bottom() < x.text("Копия 10").unwrap().top());
    assert!(x.text("Пересланное сообщение").is_some());
    assert!(x.text("Переслано от Пётр").is_some());
    assert!(x.bars.is_empty());
    let spoken = |x: &Stand, words: &str| x.nodes.iter().any(|(_, n, _)| n.contains(words));
    assert!(spoken(&x, "Переслано от Новости гор (Мария)\nКопия 10"));

    x.s.theme.streamer.set(MODE | EVERYWHERE | NAMES, true);
    x.rest();
    assert!(x.text("Переслано от •••").is_some());
    assert!(!spoken(&x, "Мария") && !spoken(&x, "Пётр"));
}

#[test]
fn a_name_which_nobody_has_told_is_that_of_the_chat_or_ones_own() {
    let mut own = message(9, "Своё");
    own.outgoing = true;
    own.byline.speaker = None;
    let mut theirs = message(10, "Чужое");
    theirs.byline.speaker = None;
    let x = Stand::new(vec![own, theirs, answer(11, 9, None), answer(12, 10, None)]);
    let title = x.m.dialog(PEER).unwrap().title.clone();
    let title = x.texts(&title);
    let theirs = x.texts("Чужое")[1];
    assert!(title.iter().any(|name| name.left() == theirs.left()));
    assert!(x.text(YOU).unwrap().bottom() <= x.texts("Своё")[1].top() + 0.5);
}

#[test]
fn a_click_on_the_header_shows_the_answered_message() {
    let mut x = Stand::long(vec![message(5, "Вопрос"), answer(60, 5, None)]);
    // The message itself is far above.
    assert_eq!(x.texts("Вопрос").len(), 1);
    x.click("Вопрос");
    x.rest();
    assert_eq!(x.found(), Some(5));
    assert!(x.text("Строка 6").is_some() && x.text("Ответ 60").is_none());
    assert!(x.m.timelines[&PEER].passive);
    assert!(x.m.commands.is_empty());
}

#[test]
fn two_clicks_on_a_header_are_one() {
    // The history does not move, so the second click is on the same header.
    let mut x = Stand::new(vec![message(10, "Вопрос"), answer(11, 10, None)]);
    for _ in 0..2 {
        x.click("Анна");
    }
    x.rest();
    assert_eq!(x.found(), Some(10));
    assert!(x.m.replies.is_empty());

    // It moves, and the header of another answer can come to the pointer.
    let mut covered = 0;
    for id in 5..15 {
        let mut rows: Vec<_> = (2..=60).map(|n| answer(n, n - 1, None)).collect();
        rows[58] = answer(60, id, None);
        let mut x = Stand::long(rows);
        x.size.y -= 9. * id as f32;
        x.rest();
        let at = x.text(&format!("Ответ {id}")).unwrap().center();
        x.draw(vec![Event::PointerMoved(at)]);
        x.at(at, PointerButton::Primary);
        x.draw(vec![]);
        assert_eq!(x.found(), Some(id));
        let bars = x.bars.iter().filter(|(bar, _)| bar.left() < at.x);
        covered += bars.filter(|(bar, _)| bar.y_range().contains(at.y)).count();
        x.at(at, PointerButton::Primary);
        x.rest();
        assert_eq!(x.found(), Some(id));
        assert!(x.m.replies.is_empty(), "{id}");
    }
    assert!(covered > 0);

    // A double click on the text still means what it did.
    let mut x = Stand::new(vec![message(10, "Вопрос"), answer(11, 10, None)]);
    for _ in 0..2 {
        x.click("Ответ 11");
    }
    assert_eq!(x.m.replies.get(&PEER), Some(&MessageId(11)));
}

#[test]
fn the_menu_of_the_message_opens_on_its_header() {
    let mut x = Stand::new(vec![message(10, "Вопрос"), answer(11, 10, None)]);
    let at = x.text("Анна").unwrap().center();
    x.draw(vec![Event::PointerMoved(at)]);
    x.at(at, PointerButton::Secondary);
    x.rest();
    x.click("Ответить");
    x.rest();
    assert_eq!(x.m.replies.get(&PEER), Some(&MessageId(11)));
    assert!(x.found().is_none());
}

#[test]
fn the_keyboard_reaches_the_header() {
    let label = "Ответ на сообщение. Анна: Вопрос";
    let mut x = Stand::new(vec![
        message(10, "Вопрос"),
        elsewhere(11),
        answer(12, 10, None),
    ]);
    let role = |x: &Stand, label: &str| {
        let mut nodes = x.nodes.iter().filter(|(_, name, _)| name == label);
        let role = nodes.next().map(|(role, ..)| *role);
        assert!(nodes.next().is_none());
        role
    };
    assert_eq!(role(&x, label), Some(Role::Button));
    let other = "Ответ на сообщение. Вера: Фотография";
    assert_eq!(role(&x, other), Some(Role::Label));

    let header = |x: &Stand, words: &str| x.texts(words).pop().unwrap().center();
    let (here, there) = (header(&x, "Анна"), header(&x, "Вера"));
    let mut seen = (0, 0);
    for _ in 0..60 {
        x.key(Key::Tab);
        let id = x.ctx.memory(|mem| mem.focused());
        let Some(rect) = id.and_then(|id| x.ctx.read_response(id)).map(|r| r.rect) else {
            continue;
        };
        seen.1 += usize::from(rect.contains(there) && rect.height() < 45.);
        if rect.contains(here) && rect.height() < 45. {
            seen.0 += 1;
            x.key(Key::Enter);
            x.rest();
            break;
        }
    }
    assert_eq!(seen, (1, 0));
    assert_eq!(x.found(), Some(10));
    assert!(x.m.replies.is_empty());
}

#[test]
fn an_answered_message_which_is_not_loaded_is_shown_with_its_neighbours() {
    let mut x = Stand::new(vec![answer(50, 7, None), message(51, "Строка")]);
    x.tell(vec![(7, Some(message(7, "Давний вопрос")))]);
    x.click("Давний вопрос");
    x.rest();
    let (request, around) = x.context().unwrap();
    assert_eq!(around, MessageId(7));
    let page = Network::Search {
        peer: PEER,
        request,
        next: None,
        messages: vec![message(8, "Рядом"), message(7, "Давний вопрос")],
    };
    x.m.ingest(x.m.scope, page);
    x.rest();
    assert!(x.text("Рядом").is_some());
    assert_eq!(x.texts("Давний вопрос").len(), 2);
    // Neither the field for a search nor its results are there.
    assert!(!crate::chat_keys::search_open(&x.ctx, x.m.scope, PEER));
    assert!(x.text("К результатам").is_none());
    x.key(Key::Escape);
    x.rest();
    assert!(x.text("Рядом").is_none());
    assert_eq!(x.m.primary, Some(PEER));

    // The same with the button, after a failure.
    x.click("Давний вопрос");
    x.rest();
    let (request, _) = x.context().unwrap();
    let failed = Network::SearchFailed {
        peer: PEER,
        request,
        error: oblique_telegram::Failure::Timeout,
    };
    x.m.ingest(x.m.scope, failed);
    x.rest();
    x.click("Повторить");
    x.rest();
    assert_eq!(x.context().unwrap().1, MessageId(7));
}

#[test]
fn a_deleted_message_is_not_looked_for() {
    let mut x = Stand::new(vec![answer(50, 7, None), message(51, "Строка")]);
    x.tell(vec![(7, None)]);
    x.click(GONE);
    x.rest();
    assert_eq!(x.m.notice.as_deref(), Some(answered::GONE));
    assert!(x.m.commands.is_empty());
}

#[test]
fn a_message_of_another_chat_shows_what_came_with_its_answer() {
    let mut x = Stand::new(vec![elsewhere(50), message(51, "Строка")]);
    let (name, line) = (x.text("Вера").unwrap(), x.text("Фотография").unwrap());
    assert!(name.bottom() <= line.top() + 0.5);
    assert!(x.asked().is_empty());
    x.click("Фотография");
    x.rest();
    assert!(x.found().is_none() && x.m.commands.is_empty());
    assert!(x.m.notice.is_none());
}

#[test]
fn only_the_rows_on_the_screen_ask_for_messages() {
    let far = |id: i32| answer(id, 1000 + id, None);
    let mut x = Stand::long(vec![far(2), far(3), far(58), far(59)]);
    let asked = x.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].1, [1058, 1059]);
    x.rest();
    assert!(x.asked().is_empty());
}

#[test]
fn the_strip_above_the_field_shows_the_answered_message() {
    let mut x = Stand::new(vec![message(10, "Вопрос"), message(11, "Строка")]);
    x.m.replies.insert(PEER, MessageId(10));
    x.rest();
    assert!(x.text("Ответ · Анна: Вопрос").is_some());
    assert!(x.asked().is_empty());
    x.click("Отменить");
    x.rest();
    assert!(x.m.replies.is_empty());

    // A draft can come from another device with a message which is not here.
    x.m.replies.insert(PEER, MessageId(7));
    x.rest();
    assert!(x.text("Ответ · Загрузка…").is_some());
    x.tell(vec![(7, Some(message(7, "Давний вопрос")))]);
    assert!(x.text("Ответ · Анна: Давний вопрос").is_some());

    x.s.theme
        .streamer
        .set(MODE | EVERYWHERE | NAMES | TEXTS, true);
    x.rest();
    assert!(x.text("Ответ · •••: •••").is_some());
}

#[test]
fn a_message_on_its_way_says_what_it_answers() {
    let mut x = Stand::new(vec![message(10, "Вопрос")]);
    let pending = Network::Pending {
        peer: PEER,
        request: None,
        random_id: 5,
        text: "Уже иду".into(),
        reply_to: Some(MessageId(10)),
        options: Default::default(),
    };
    x.m.ingest(x.m.scope, pending);
    x.rest();
    let line = "Ожидает подтверждения  Уже иду · ответ на «Анна: Вопрос»";
    assert!(x.text(line).is_some());
    let sent = Network::Sent {
        peer: PEER,
        random_id: 5,
        id: MessageId(11),
    };
    x.m.ingest(x.m.scope, sent);
    x.rest();
    assert_eq!(x.bars.len(), 1);
    assert_eq!(x.texts("Вопрос").len(), 2);
}

#[test]
fn the_mode_for_streamers_covers_names_and_lines() {
    let mut service = message(9, "");
    service.extra.kind = Kind::Service("Анна создаёт группу".into());
    let rows = vec![
        service,
        message(10, "Вопрос"),
        answer(11, 10, None),
        answer(12, 10, Some("Цитата")),
        answer(13, 9, None),
    ];
    let mut x = Stand::new(rows);
    assert_eq!(x.texts("Анна создаёт группу").len(), 2);
    let shown = |x: &Stand, text: &str| {
        let painted = x.texts.iter().any(|(t, ..)| t.contains(text));
        painted || x.nodes.iter().any(|(_, name, _)| name.contains(text))
    };
    let heights = x.heights();
    x.s.theme.streamer.set(TEXTS, false);
    x.s.theme.streamer.set(MODE | EVERYWHERE | NAMES, true);
    x.rest();
    assert!(!shown(&x, "Анна"));
    assert!(shown(&x, "•••: Вопрос") && shown(&x, "Цитата"));
    x.s.theme.streamer.set(TEXTS, true);
    x.rest();
    assert!(!shown(&x, "Анна") && !shown(&x, "Вопрос") && !shown(&x, "Цитата"));
    x.s.theme.streamer.set(NAMES, false);
    x.rest();
    assert!(shown(&x, "Анна: •••") && !shown(&x, "Вопрос"));
    x.s.theme.streamer.set(TEXTS, false);
    x.s.theme.streamer.set(MODE, false);
    x.rest();
    assert_eq!(x.heights(), heights);
}

mod clicks;
mod corner;
