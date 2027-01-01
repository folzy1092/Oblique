// SPDX-License-Identifier: GPL-3.0-or-later
//! The real history, list and menus with rows that are more than a text.
use super::*;
use crate::{
    chat_keys, chats,
    model::{Model, fixture},
    profile::Settings,
    streamer::{EVERYWHERE, MODE, NAMES, Streamer, TEXTS},
    theme::DoubleClick,
};
use eframe::egui::{
    Color32, Context, Event as Input, OutputCommand, PointerButton, Pos2, RawInput, Shape,
    accesskit::Role, pos2,
};
use oblique_telegram::{
    AccountId, Command, Event, Extra, GroupDetails, GroupInfo, GroupKind, Head, MessageId, Once,
    PeerId, Scope,
};

const PEER: PeerId = PeerId(1);
const HIDDEN: &str = "Скрытое сообщение";

struct Shown {
    text: String,
    rect: Rect,
    inks: Vec<Color32>,
}

struct Chat {
    ctx: Context,
    m: Model,
    s: Settings,
    time: f64,
    texts: Vec<Shown>,
    /// The names for screen readers.
    names: Vec<(String, Rect, Role)>,
    copied: Vec<String>,
}

fn row(id: i32, kind: Kind, text: &str) -> Message {
    Message {
        peer: PEER,
        id: MessageId(id),
        text: text.into(),
        text_kind: TextKind::Other,
        outgoing: false,
        edited: false,
        date: 1_800_000_000 + id * 45,
        document: None,
        byline: Default::default(),
        extra: Extra {
            kind,
            ..Default::default()
        },
    }
}

/// The window decides by itself, even if the worker would call it plain.
fn plain(id: i32, text: &str, protected: bool) -> Message {
    let mut row = row(id, Kind::Text, text);
    row.text_kind = TextKind::Plain;
    row.outgoing = true;
    row.extra.protected = protected;
    row
}

impl Chat {
    fn new(rows: Vec<Message>) -> Self {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 3, 0);
        fixture::history(&mut m, PEER, None, rows);
        let t = m.timelines.get_mut(&PEER).unwrap();
        t.end = true;
        t.passive = true;
        m.commands.clear();
        let mut chat = Self {
            ctx: Context::default(),
            m,
            s: Settings::default(),
            time: 0.,
            texts: vec![],
            names: vec![],
            copied: vec![],
        };
        chat.settle();
        chat
    }

    fn draw(&mut self, events: Vec<Input>) {
        self.ctx.enable_accesskit();
        self.time += 0.1;
        let input = RawInput {
            focused: true,
            time: Some(self.time),
            events,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1100., 760.))),
            ..Default::default()
        };
        let p = self.s.theme.palette(false);
        let mut out = self.ctx.run_ui(input, |ui| {
            p.apply(ui);
            chats::render(ui, &mut self.m, &mut self.s, p, &mut Default::default());
        });
        out.textures_delta.clear();
        self.texts.clear();
        for shape in &out.shapes {
            if let Shape::Text(t) = &shape.shape {
                self.texts.push(Shown {
                    text: t.galley.text().to_owned(),
                    rect: crate::text_layout_bounds(t),
                    inks: t
                        .galley
                        .job
                        .sections
                        .iter()
                        .map(|s| s.format.color)
                        .collect(),
                });
            }
        }
        let out = out.platform_output;
        for command in out.commands {
            if let OutputCommand::CopyText(text) = command {
                self.copied.push(text);
            }
        }
        self.names.clear();
        for (_, node) in out.accesskit_update.unwrap().nodes {
            let name = node.label().or(node.value()).unwrap_or_default().to_owned();
            if let Some(b) = node.bounds() {
                let min = pos2(b.x0 as f32, b.y0 as f32);
                let max = pos2(b.x1 as f32, b.y1 as f32);
                self.names
                    .push((name, Rect::from_min_max(min, max), node.role()));
            }
        }
    }

    fn settle(&mut self) {
        for _ in 0..3 {
            self.draw(vec![]);
        }
    }

    fn text(&self, text: &str) -> &Shown {
        let shown = || self.texts.iter().map(|t| &t.text).collect::<Vec<_>>();
        let found = self.texts.iter().find(|t| t.text == text);
        found.unwrap_or_else(|| panic!("no {text} in {:?}", shown()))
    }

    fn has(&self, part: &str) -> bool {
        self.texts.iter().any(|t| t.text.contains(part))
            || self.names.iter().any(|(name, ..)| name.contains(part))
    }

    fn click(&mut self, pos: Pos2, button: PointerButton) {
        for pressed in [true, false] {
            self.draw(vec![
                Input::PointerMoved(pos),
                Input::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Default::default(),
                },
            ]);
        }
    }

    /// The positions which the window has asked to mark as read.
    fn read(&self) -> Vec<i32> {
        let through = |c: &Command| match c {
            Command::Read { through, .. } => Some(through.0),
            _ => None,
        };
        self.m.commands.iter().filter_map(through).collect()
    }

    /// The items of the menu of the message with this text.
    fn menu(&mut self, text: &str) -> Vec<String> {
        self.click(self.text(text).rect.center(), PointerButton::Secondary);
        self.settle();
        let items = [
            "Ответить",
            "Изменить…",
            "Переслать…",
            "Снимок сообщения…",
            "Копировать",
            "Удалить…",
        ];
        let found = |item: &&str| self.names.iter().any(|(name, ..)| name == item);
        let found = items.into_iter().filter(found).map(str::to_owned).collect();
        self.draw(vec![Input::Key {
            key: eframe::egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }]);
        self.settle();
        found
    }
}

#[test]
fn a_kind_stands_above_the_caption_in_the_ink_of_the_time() {
    let mut call = row(4, Kind::Call("Исходящий звонок 1:05".into()), "");
    call.outgoing = true;
    let chat = Chat::new(vec![
        row(1, Kind::Photo, "Закат"),
        row(2, Kind::Voice { seconds: 12 }, ""),
        row(3, Kind::Text, "Фотография"),
        call,
    ]);
    let p = chat.s.theme.palette(false);
    let photo = chat.text("Фотография\nЗакат");
    assert_eq!(photo.inks, [p.incoming.stamp, p.incoming.text]);
    let voice = chat.text("Голосовое сообщение 0:12");
    assert_eq!(voice.inks, [p.incoming.stamp]);
    // The same word from a person does not look like a kind.
    assert_eq!(chat.text("Фотография").inks, [p.incoming.text]);
    let call = chat.text("Исходящий звонок 1:05");
    assert_eq!(call.inks, [p.outgoing.stamp]);
    assert!(call.rect.left() > voice.rect.right());
    for name in ["Фотография\nЗакат", "Голосовое сообщение 0:12"] {
        let named = chat.names.iter().find(|(text, ..)| text == name).unwrap();
        assert!(named.2 == Role::Label);
    }
}

#[test]
fn a_service_line_stands_in_the_middle_without_a_time() {
    let line = "Анна меняет название группы: «Осень»";
    let chat = Chat::new(vec![
        row(1, Kind::Text, "Привет"),
        row(2, Kind::Service(line.into()), ""),
        row(3, Kind::Text, "Пока"),
    ]);
    let time = |t: &&Shown| t.text.contains(':') && t.text.len() < 20;
    assert_eq!(chat.texts.iter().filter(time).count(), 2, "two bubbles");
    let (middle, first) = (chat.text(line).rect, chat.text("Привет").rect);
    let date = &chat.texts.iter().find(|t| t.text.contains("2027")).unwrap();
    assert!((middle.center().x - date.rect.center().x).abs() < 1.);
    assert!(first.bottom() < middle.top() && middle.bottom() < chat.text("Пока").rect.top());
    let (_, target, role) = chat.names.iter().find(|(text, ..)| text == line).unwrap();
    assert!(target.contains_rect(middle) && *role == Role::Label);
}

#[test]
fn a_long_service_line_wraps_inside_the_chat_and_has_its_own_menu() {
    let line = "Анна добавляет в группу: ".to_owned() + &"Константин, ".repeat(30);
    let mut chat = Chat::new(vec![row(1, Kind::Service(line.as_str().into()), "")]);
    let rect = chat.text(&line).rect;
    assert!(rect.height() > 30. && rect.right() < 1100.);
    assert_eq!(chat.menu(&line), ["Ответить"]);
    assert!(chat.m.replies.is_empty() && chat.copied.is_empty());
}

#[test]
fn the_last_visible_row_of_any_kind_clears_the_number() {
    let kinds = [
        Kind::Photo,
        Kind::Service("История очищена".into()),
        Kind::Call("Пропущенный звонок".into()),
        Kind::Empty,
        Kind::Unavailable,
    ];
    for kind in kinds {
        let mut chat = Chat::new(vec![row(1, Kind::Text, "Привет"), row(2, kind, "")]);
        let d = &mut chat.m.dialogs[0];
        d.unread = 2;
        d.top_message = MessageId(2);
        chat.settle();
        assert!(chat.read().is_empty(), "a passive chat reads nothing");
        chat.m.timelines.get_mut(&PEER).unwrap().passive = false;
        chat.settle();
        assert_eq!(chat.read(), [2]);
        // The heading stands above the first unread row.
        assert!(chat.has("Непрочитанные"));
    }
}

#[test]
fn an_own_scheduled_message_is_marked_and_read_as_unread() {
    let mut own = plain(2, "По расписанию", false);
    own.extra.scheduled = true;
    let mut chat = Chat::new(vec![plain(1, "Раньше", false), own]);
    let d = &mut chat.m.dialogs[0];
    d.unread = 1;
    d.read_inbox_max_id = MessageId(1);
    d.top_message = MessageId(2);
    chat.m.timelines.get_mut(&PEER).unwrap().passive = false;
    chat.settle();
    chat.text("Непрочитанные");
    assert_eq!(chat.read(), [2]);
}

#[test]
fn the_menu_of_a_protected_row_offers_no_way_out() {
    let mut chat = Chat::new(vec![
        plain(1, "Свободно", false),
        plain(2, "Закрыто", true),
        {
            let mut photo = row(3, Kind::Photo, "Подпись");
            photo.extra.protected = true;
            photo
        },
        row(4, Kind::Gif, "Можно взять"),
        row(5, Kind::Gif, ""),
    ]);
    // The first line of a chat cannot be deleted.
    assert_eq!(chat.menu("Свободно").len(), 5);
    let (reply, delete) = ("Ответить", "Удалить…");
    assert_eq!(chat.menu("Закрыто"), [reply, delete]);
    assert_eq!(chat.menu("Фотография\nПодпись"), [reply, delete]);
    let forward = "Переслать…";
    let copy = [reply, forward, "Копировать", delete];
    assert_eq!(chat.menu("GIF\nМожно взять"), copy);
    assert_eq!(chat.menu("GIF"), [reply, forward, delete]);
}

#[test]
fn a_double_click_takes_nothing_from_a_protected_row() {
    for action in [
        DoubleClick::Copy,
        DoubleClick::Edit,
        DoubleClick::Forward,
        DoubleClick::Reply,
    ] {
        let mut chat = Chat::new(vec![plain(1, "Свободно", false), plain(2, "Закрыто", true)]);
        chat.s.theme.double_click_outgoing = action;
        let mut done = |text: &str| {
            let pos = chat.text(text).rect.center();
            chat.click(pos, PointerButton::Primary);
            chat.click(pos, PointerButton::Primary);
            let m = &mut chat.m;
            let done = m.change.is_some() || m.forward.is_some() || !m.replies.is_empty();
            (m.change, m.forward) = (None, None);
            m.replies.clear();
            chat.settle();
            done || !std::mem::take(&mut chat.copied).is_empty()
        };
        assert!(!done("Закрыто"));
        assert!(done("Свободно"));
    }
}

#[test]
fn no_panel_accepts_a_protected_row() {
    use crate::actions::{Change, Operation};
    let mut chat = Chat::new(vec![plain(1, "Свободно", false), plain(2, "Закрыто", true)]);
    for (id, allowed) in [(1, true), (2, false)] {
        let id = MessageId(id);
        let m = &mut chat.m;
        chats::forward::begin(m, PEER, id);
        assert_eq!(m.forward.take().is_some(), allowed);
        chats::shot::begin(m, PEER, id);
        assert_eq!(m.shot.take().is_some(), allowed);
        let row = &m.timelines[&PEER].rows[id.0 as usize - 1];
        for operation in [Operation::Edit, Operation::Replace] {
            assert_eq!(Change::new(m.scope, row, operation).is_some(), allowed);
        }
    }
    // A row which becomes protected closes the panels that hold its text.
    type Panel = (fn(&mut Model), fn(&Model) -> bool);
    let panels: [Panel; 3] = [
        (
            |m| chats::forward::begin(m, PEER, MessageId(1)),
            |m| m.forward.is_some(),
        ),
        (
            |m| chats::shot::begin(m, PEER, MessageId(1)),
            |m| m.shot.is_some(),
        ),
        (
            |m| {
                let row = &m.timelines[&PEER].rows[0];
                m.change = Change::new(m.scope, row, Operation::Edit);
            },
            |m| m.change.is_some(),
        ),
    ];
    for (open, is_open) in panels {
        for protected in [false, true] {
            let (scope, row) = (chat.m.scope, plain(1, "Свободно", protected));
            chat.m.ingest(scope, Event::Message(row));
            if !protected {
                open(&mut chat.m);
            }
            let p = chat.s.theme.palette(false);
            let input = RawInput::default();
            let out = chat.ctx.run_ui(input, |ui| {
                crate::actions::confirm(ui.ctx(), &mut chat.m, p);
            });
            out.drop_without_applying_deltas();
            assert_eq!(is_open(&chat.m), !protected);
        }
    }
}

#[test]
fn a_protected_result_of_a_search_cannot_be_selected() {
    for protected in [false, true] {
        let mut found = row(1, Kind::Photo, "Закат над морем");
        found.extra.protected = protected;
        let mut chat = Chat::new(vec![found.clone()]);
        chat_keys::show_search(&chat.ctx, chat.m.scope, PEER, true);
        let t = chat.m.timelines.get_mut(&PEER).unwrap();
        t.results = vec![found];
        t.search.shown = true;
        chat.settle();
        let shown = "Фотография\nЗакат над морем";
        let mut places: Vec<_> = chat.texts.iter().filter(|t| t.text == shown).collect();
        places.sort_by(|a, b| a.rect.top().total_cmp(&b.rect.top()));
        assert_eq!(places.len(), 2, "the result and the row itself");
        let rect = places[0].rect;
        let press = |pos, pressed| Input::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Default::default(),
        };
        let (from, to) = (rect.left_top() + vec2(1., 3.), rect.right_bottom());
        chat.draw(vec![Input::PointerMoved(from), press(from, true)]);
        chat.draw(vec![Input::PointerMoved(rect.center())]);
        chat.draw(vec![Input::PointerMoved(to)]);
        chat.draw(vec![press(to, false)]);
        chat.draw(vec![Input::Copy]);
        assert_eq!(chat.copied.is_empty(), protected, "{:?}", chat.copied);
    }
}

fn mode(names: bool, texts: bool) -> Streamer {
    let mut mode = Streamer::default();
    mode.set(MODE | EVERYWHERE, true);
    mode.set(NAMES, names);
    mode.set(TEXTS, texts);
    mode
}

#[test]
fn the_mode_for_streamers_hides_names_in_service_lines_and_all_new_rows() {
    let line = "Анна теперь в группе";
    let rows = || {
        let mut photo = row(1, Kind::Photo, "Подпись");
        photo.extra.protected = true;
        vec![
            photo,
            row(
                2,
                Kind::File {
                    name: "план.pdf".into(),
                },
                "",
            ),
            row(3, Kind::Service(line.into()), ""),
        ]
    };
    // Which parts are hidden, and what can still be seen of each row.
    for (names, texts) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut chat = Chat::new(rows());
        let d = &mut chat.m.dialogs[0];
        d.preview = line.into();
        d.head = Head {
            people: true,
            ..Default::default()
        };
        let other = &mut chat.m.dialogs[1];
        other.preview = "Файл отчёт.pdf".into();
        chat.s.theme.streamer = mode(names, texts);
        chat.settle();
        assert_eq!(chat.has("Фотография"), !texts);
        assert_eq!(chat.has("Подпись"), !texts);
        assert_eq!(chat.has("план.pdf"), !texts);
        assert_eq!(chat.has("отчёт.pdf"), !texts);
        // In the chat, in its accessible name and in the list.
        assert_eq!(chat.has(line), !names && !texts, "{names} {texts}");
        let hidden = chat.names.iter().filter(|(name, ..)| name == HIDDEN);
        let expected = match (names, texts) {
            (_, true) => 3,
            (true, false) => 1,
            _ => 0,
        };
        assert_eq!(hidden.count(), expected);

        // The results of a search follow the same rule.
        chat_keys::show_search(&chat.ctx, chat.m.scope, PEER, true);
        let t = chat.m.timelines.get_mut(&PEER).unwrap();
        t.results = t.rows.iter().cloned().collect();
        t.search.shown = true;
        chat.settle();
        assert_eq!(chat.has(line), !names && !texts);
        assert_eq!(chat.has("план.pdf"), !texts);
    }
}

#[test]
fn every_line_can_be_drawn_with_the_fonts_of_the_window() {
    let name = || "Имя".into();
    // The emoji of a sticker belongs to its sender, like one in a text.
    let emoji = || "".into();
    let kinds = [
        Kind::Photo,
        Kind::Video { seconds: 3723 },
        Kind::Gif,
        Kind::Voice { seconds: 12 },
        Kind::Round { seconds: 7 },
        Kind::Audio {
            name: "Хор – Лето".into(),
        },
        Kind::Sticker { emoji: emoji() },
        Kind::File { name: name() },
        Kind::Once {
            of: Once::Voice,
            gone: true,
        },
        Kind::Location,
        Kind::LiveLocation,
        Kind::Venue { title: name() },
        Kind::Contact { name: name() },
        Kind::Poll { question: name() },
        Kind::Checklist { title: name() },
        Kind::Dice {
            emoji: emoji(),
            value: 4,
        },
        Kind::Game { title: name() },
        Kind::Invoice { title: name() },
        Kind::Giveaway,
        Kind::GiveawayResults,
        Kind::Stream,
        Kind::Paid,
        Kind::Story,
        Kind::Unavailable,
        Kind::Empty,
        Kind::Unsupported,
        Kind::Call("Отклонённый видеозвонок".into()),
        Kind::Service("Группа «Лето» создана".into()),
    ];
    let chat = Chat::new(vec![]);
    for kind in kinds {
        let line = kind.line();
        assert!(!line.is_empty());
        for size in [12., 14., 15.] {
            let font = FontId::proportional(size);
            let drawn = chat.ctx.fonts_mut(|f| f.has_glyphs(&font, &line));
            assert!(drawn, "{line}");
        }
    }
}

#[test]
fn an_empty_chat_says_so_without_speaking_of_texts() {
    let mut chat = Chat::new(vec![]);
    assert!(chat.has("Здесь пока нет сообщений"));
    chat.m.timelines.get_mut(&PEER).unwrap().end = false;
    chat.settle();
    assert!(chat.has("В загруженной части истории нет сообщений"));
}

#[cfg(feature = "lab")]
#[test]
fn an_opened_file_closes_when_its_row_becomes_protected() {
    let mut chat = Chat::new(vec![row(1, Kind::Photo, "")]);
    crate::attachment::fixture::install(&mut chat.m, PEER);
    let file = chat.m.timelines[&PEER].rows[0].document.clone().unwrap();
    let label = format!(
        "{} · {} Б · Посмотреть изображение",
        file.name(),
        file.size()
    );
    chat.settle();
    // The row of a file that Oblique can open looks as before.
    let p = chat.s.theme.palette(false);
    assert_eq!(chat.text(&label).inks, [p.incoming.text]);
    let opens = |chat: &mut Chat| {
        let pos = chat.text(&label).rect.center();
        chat.click(pos, PointerButton::Primary);
        chat.settle();
        chat.m.save_document.take().is_some()
    };
    assert!(opens(&mut chat));
    let rows = &mut chat.m.timelines.get_mut(&PEER).unwrap().rows;
    rows[0].extra.protected = true;
    chat.settle();
    assert!(!opens(&mut chat));
}

#[test]
fn a_protected_group_shows_its_rows_but_copies_none() {
    let mut chat = Chat::new(vec![plain(1, "Свободно", false)]);
    let details = GroupDetails {
        kind: GroupKind::Supergroup,
        members: None,
        role: None,
        protected: true,
        admin: Box::new([]),
        personal: None,
        defaults: None,
        community: false,
    };
    chat.m.dialogs[0].group = Some(GroupInfo::Active(details).into());
    chat.settle();
    let menu = chat.menu("Свободно");
    assert!(!menu.iter().any(|item| {
        ["Копировать", "Переслать…", "Снимок сообщения…"].contains(&item.as_str())
    }));
}

#[test]
fn a_private_chat_which_forbids_sharing_offers_no_way_out() {
    let exits = |items: Vec<String>| {
        let exit = |item: &String| {
            ["Копировать", "Переслать…", "Снимок сообщения…"].contains(&item.as_str())
        };
        items.iter().filter(|item| exit(item)).count()
    };
    let mut chat = Chat::new(vec![plain(1, "Свободно", false)]);
    assert_eq!(exits(chat.menu("Свободно")), 3);
    for (closed, left) in [(true, 0), (false, 3)] {
        // The row was there before.
        let mut chat = Chat::new(vec![plain(1, "Свободно", false)]);
        chat.m.closed_sharing.insert(PEER);
        let scope = chat.m.scope;
        let news = vec![(PEER, closed)];
        chat.m.ingest(scope, oblique_telegram::Event::Sharing(news));
        chat.settle();
        assert_eq!(exits(chat.menu("Свободно")), left);
    }
}

#[test]
fn an_open_chat_loses_a_number_that_stands_for_nothing() {
    for rows in [0, 4] {
        let rows = (1..=rows).map(|id| row(id, Kind::Text, "Раньше"));
        let mut chat = Chat::new(rows.collect());
        let d = &mut chat.m.dialogs[0];
        d.unread = 4;
        d.top_message = MessageId(9);
        d.read_inbox_max_id = MessageId(4);
        chat.m.timelines.get_mut(&PEER).unwrap().passive = false;
        chat.settle();
        assert_eq!(chat.read(), [9]);
    }
}

#[test]
fn the_unread_mark_stands_after_an_own_row() {
    for own in [Kind::Text, Kind::Service("Вы здесь".into())] {
        let mut own = row(2, own, "");
        own.outgoing = true;
        let mut chat = Chat::new(vec![
            row(1, Kind::Text, "Вопрос"),
            own,
            row(3, Kind::Text, "Ответ"),
        ]);
        let d = &mut chat.m.dialogs[0];
        d.unread = 1;
        d.read_inbox_max_id = MessageId(1);
        d.top_message = MessageId(3);
        chat.settle();
        // The details have a line with the same word.
        let mut marks = chat.texts.iter().filter(|t| t.rect.left() < 800.);
        let mark = marks.find(|t| t.text.contains("Непрочитанные"));
        let mark = mark.expect("no mark").rect;
        assert!(mark.bottom() <= chat.text("Ответ").rect.top());
    }
}

#[cfg(feature = "lab")]
#[test]
fn a_found_file_does_not_promise_a_button() {
    let mut chat = Chat::new(vec![row(1, Kind::Photo, "")]);
    crate::attachment::fixture::install(&mut chat.m, PEER);
    chat_keys::show_search(&chat.ctx, chat.m.scope, PEER, true);
    let t = chat.m.timelines.get_mut(&PEER).unwrap();
    t.results = t.rows.iter().take(1).cloned().collect();
    t.search.shown = true;
    let name = t.rows[0].document.as_ref().unwrap().name().to_owned();
    chat.settle();
    let count = |part: &str| chat.texts.iter().filter(|t| t.text.contains(part)).count();
    // The button is in the chat only, the name is in both places.
    assert_eq!(count("Посмотреть изображение"), 1);
    assert!(count(&name) >= 2);
}

#[test]
fn the_name_of_a_contact_is_hidden_with_the_other_names() {
    let name = "Анна Синтетическая";
    let contact = row(1, Kind::Contact { name: name.into() }, "");
    let (preview, head) = (contact.preview(), contact.head());
    for hidden in [false, true] {
        let mut chat = Chat::new(vec![contact.clone()]);
        let d = &mut chat.m.dialogs[0];
        (d.preview, d.head) = (preview.clone(), head.clone());
        chat.s.theme.streamer = mode(hidden, false);
        chat.settle();
        let places = chat.texts.iter().filter(|t| t.text.contains(name)).count();
        assert_eq!(places == 0, hidden);
        assert_eq!(places >= 2, !hidden);
    }
}

#[test]
fn an_open_panel_closes_with_the_private_chat() {
    use crate::actions::{Change, Operation};
    let told = |chat: &mut Chat, closed| {
        let scope = chat.m.scope;
        chat.m.ingest(scope, Event::Sharing(vec![(PEER, closed)]));
        chat.draw(vec![]);
        let p = chat.s.theme.palette(false);
        let out = chat.ctx.run_ui(RawInput::default(), |ui| {
            crate::actions::confirm(ui.ctx(), &mut chat.m, p);
        });
        out.drop_without_applying_deltas();
    };
    let edit = |m: &mut Model| {
        let row = &m.timelines[&PEER].rows[0];
        m.change = Change::new(m.scope, row, Operation::Edit);
    };
    let open = |m: &Model| (m.forward.is_some(), m.shot.is_some(), m.change.is_some());
    let mut chat = Chat::new(vec![plain(1, "Свободно", false)]);
    chats::forward::begin(&mut chat.m, PEER, MessageId(1));
    assert_eq!(open(&chat.m), (true, false, false));
    told(&mut chat, true);
    assert_eq!(open(&chat.m), (false, false, false));
    chats::forward::begin(&mut chat.m, PEER, MessageId(1));
    chats::shot::begin(&mut chat.m, PEER, MessageId(1));
    assert_eq!(open(&chat.m), (false, false, false));
    told(&mut chat, false);
    chats::shot::begin(&mut chat.m, PEER, MessageId(1));
    assert_eq!(open(&chat.m), (false, true, false));
    told(&mut chat, true);
    assert_eq!(open(&chat.m), (false, false, false));
    told(&mut chat, false);
    edit(&mut chat.m);
    assert_eq!(open(&chat.m), (false, false, true));
    told(&mut chat, true);
    assert_eq!(open(&chat.m), (false, false, false));
}
