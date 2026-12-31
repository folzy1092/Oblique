// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::{
    chats,
    model::fixture,
    profile::Settings,
    streamer::{EVERYWHERE, MODE, Streamer, TEXTS},
    theme::DoubleClick,
};
use eframe::egui::{
    Event, Modifiers, OutputCommand, PointerButton, Pos2, RawInput, Rect, Shape, pos2, vec2,
};
use oblique_telegram::{AccountId, Auth, Event as Network, Extra, Marks, TextKind};

const PEER: PeerId = PeerId(1);

/// Pieces of a text with their looks.
fn message(id: i32, parts: &[(&str, Option<Style>)]) -> Message {
    let (mut text, mut marks) = (String::new(), Vec::new());
    for (part, style) in parts {
        let start = text.len();
        text.push_str(part);
        marks.extend(style.clone().map(|s| Mark::lab(start..text.len(), s)));
    }
    Message {
        peer: PEER,
        id: MessageId(id),
        text,
        text_kind: TextKind::Formatted,
        outgoing: false,
        edited: false,
        date: 1_800_000_000 + id * 7_000,
        document: None,
        byline: Default::default(),
        extra: Extra {
            marks: Marks::lab(marks),
            ..Default::default()
        },
    }
}

fn hidden(address: &str) -> Option<Style> {
    Some(Style::Hidden(address.into()))
}

struct Stand {
    ctx: Context,
    m: Model,
    s: Settings,
    time: f64,
    texts: Vec<(String, Rect)>,
    copied: Vec<String>,
    names: Vec<String>,
}

impl Stand {
    fn new(rows: Vec<Message>) -> Self {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 3, 0);
        fixture::history(&mut m, PEER, None, rows);
        let t = m.timelines.get_mut(&PEER).unwrap();
        (t.end, t.passive) = (true, true);
        let mut s = Settings {
            profile: false,
            ..Default::default()
        };
        s.theme.double_click_incoming = DoubleClick::Reply;
        let mut stand = Self {
            ctx: Context::default(),
            m,
            s,
            time: 0.,
            texts: vec![],
            copied: vec![],
            names: vec![],
        };
        stand.rest();
        stand
    }

    fn draw(&mut self, events: Vec<Event>) {
        self.ctx.enable_accesskit();
        // Two clicks in a row are a double one.
        self.time += 0.05;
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
            show(ui.ctx(), &mut self.m, p);
        });
        out.textures_delta.clear();
        self.texts.clear();
        for shape in &out.shapes {
            if let Shape::Text(t) = &shape.shape {
                let bounds = Rect::from_min_size(t.pos, t.galley.size());
                self.texts.push((t.galley.text().to_owned(), bounds));
            }
        }
        let commands = out.platform_output.commands.into_iter();
        self.copied.extend(commands.filter_map(|c| match c {
            OutputCommand::CopyText(text) => Some(text),
            _ => None,
        }));
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let names = nodes.iter().filter_map(|(_, n)| n.label().or(n.value()));
        self.names = names.map(str::to_owned).collect();
    }

    fn rest(&mut self) {
        for _ in 0..4 {
            self.draw(vec![]);
        }
    }

    /// In the history or above it, not in the list of chats.
    fn text(&self, text: &str) -> Option<Rect> {
        let mut found = self.texts.iter().rev();
        found
            .find(|(t, rect)| t == text && rect.left() > 300.)
            .map(|(_, rect)| *rect)
    }

    /// The middle of a part of a message in one line.
    fn part(&self, id: i32, part: &str) -> Pos2 {
        let t = &self.m.timelines[&PEER];
        let row = t.rows.iter().find(|row| row.id.0 == id).unwrap();
        let all = self.text(&row.text).expect("the message is not drawn");
        let start = row.text.find(part).unwrap();
        let middle = row.text[..start].chars().count() + part.chars().count() / 2;
        let share = middle as f32 / row.text.chars().count() as f32;
        // Good enough for words which are much longer than one letter.
        pos2(all.left() + all.width() * share, all.center().y)
    }

    fn press(&mut self, at: Pos2, button: PointerButton) {
        self.draw(vec![Event::PointerMoved(at)]);
        for pressed in [true, false] {
            self.draw(vec![Event::PointerButton {
                pos: at,
                button,
                pressed,
                modifiers: Default::default(),
            }]);
        }
        self.draw(vec![]);
    }

    fn click(&mut self, at: Pos2) {
        self.press(at, PointerButton::Primary);
    }

    fn button(&mut self, label: &str) {
        // Not the second press of a double click.
        self.time += 1.;
        let at = self.text(label).expect(label).center();
        self.click(at);
    }

    fn key(&mut self, key: egui::Key) {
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

    fn chosen(&mut self) -> Vec<String> {
        let chosen = std::mem::take(&mut self.m.links.chosen);
        chosen.iter().map(|a| a.as_str().to_owned()).collect()
    }

    /// Gives the keyboard to the row of a message.
    fn focus(&mut self, name: &str) {
        for _ in 0..60 {
            self.key(egui::Key::Tab);
            let focused = self.ctx.memory(|mem| mem.focused());
            let Some(id) = focused else { continue };
            let rect = self.ctx.read_response(id).map(|r| r.rect);
            let row = self.text(name).unwrap();
            if rect.is_some_and(|rect| rect.contains(row.center()) && rect.height() < 200.) {
                return;
            }
        }
        panic!("no focus");
    }
}

const SHOWN: &str = "https://example.org/shown";

mod clicks;
mod kinds;

#[test]
fn a_visible_address_opens_at_once_and_nothing_else_happens() {
    let mail = ("name@example.org", Some(Style::Email));
    let mut s = Stand::new(vec![
        message(1, &[("Адрес: ", None), (SHOWN, Some(Style::Address))]),
        message(3, &[("Почта: ", None), mail]),
    ]);
    let (link, mail) = (s.part(1, SHOWN), s.part(3, "name@example.org"));
    s.click(link);
    assert_eq!(s.chosen(), [SHOWN]);
    // The second click comes before the end of the double one.
    s.click(link);
    assert_eq!(s.chosen(), [SHOWN]);
    assert!(s.m.replies.is_empty());
    s.click(mail);
    assert_eq!(s.chosen(), ["mailto:name@example.org"]);
    assert!(s.m.links.question.is_none());
    // The words next to it belong to the message.
    let word = s.part(1, "Адрес");
    s.time += 5.;
    s.click(word);
    assert!(s.chosen().is_empty() && s.m.replies.is_empty());
    s.click(word);
    assert_eq!(s.m.replies.get(&PEER), Some(&MessageId(1)));
}

#[test]
fn a_hidden_address_is_shown_before_it_opens() {
    const BEHIND: &str = "https://example.org/behind";
    let mut s = Stand::new(vec![message(
        1,
        &[
            ("Смотрите ", None),
            ("https://bank.example", hidden(BEHIND)),
            (" сегодня", None),
        ],
    )]);
    let link = s.part(1, "https://bank.example");
    for answer in ["Открыть", "Отмена", "Скопировать"] {
        s.click(link);
        assert!(s.chosen().is_empty());
        assert!(s.text(BEHIND).is_some());
        assert!(s.text("Сайт: example.org").is_some());
        s.button(answer);
        let wanted: &[&str] = if answer == "Открыть" {
            &[BEHIND]
        } else {
            &[]
        };
        assert_eq!(s.chosen(), wanted, "{answer}");
        assert!(s.m.links.question.is_none(), "{answer}");
        s.rest();
    }
    assert_eq!(s.copied, [BEHIND]);
    s.click(link);
    s.key(egui::Key::Escape);
    assert!(s.m.links.question.is_none() && s.m.primary == Some(PEER));
    assert!(s.chosen().is_empty());
}

#[test]
fn only_an_address_equal_to_its_words_needs_no_question() {
    let clear = |words: &str, address: &str| {
        let row = message(1, &[(words, hidden(address))]);
        !Link::number(&row, 0).unwrap().unclear
    };
    assert!(clear("example.org/a", "https://example.org/a"));
    assert!(!clear("example.org/a", "http://example.org/a"));
    assert!(!clear("здесь", "https://example.org/a"));
    assert!(!clear("example.org", "https://example.org@evil.example"));
    let row = message(1, &[("https://gооgle.com", Some(Style::Address))]);
    let link = Link::number(&row, 0).unwrap();
    assert!(link.unclear && link.page.is_some());
    let bold = message(1, &[("текст", Some(Style::Bold))]);
    assert!(Link::number(&bold, 0).is_none() && Link::number(&bold, 1).is_none());
}

#[test]
fn another_program_is_never_started() {
    for address in [
        "tg://resolve?domain=a",
        "file:///C:/run.exe",
        "javascript:x()",
    ] {
        let row = message(1, &[("Нажмите ", None), ("на эту ссылку", hidden(address))]);
        let mut s = Stand::new(vec![row]);
        let link = s.part(1, "на эту ссылку");
        s.click(link);
        assert!(s.text(address).is_some(), "{address}");
        assert!(s.text("Открыть").is_none());
        s.button("Скопировать");
        assert_eq!(s.copied, [address]);
        assert!(s.chosen().is_empty());
        s.press(link, PointerButton::Secondary);
        assert!(s.text("Открыть ссылку").is_none());
        assert!(s.text("Скопировать ссылку").is_some());
    }
}

#[test]
fn the_menu_knows_the_link_below_the_pointer() {
    let mut s = Stand::new(vec![message(
        1,
        &[("Вот адрес ", None), (SHOWN, Some(Style::Address))],
    )]);
    let (link, word) = (s.part(1, SHOWN), s.part(1, "адрес"));
    s.press(link, PointerButton::Secondary);
    s.button("Скопировать ссылку");
    assert_eq!(s.copied, [SHOWN]);
    s.press(link, PointerButton::Secondary);
    s.button("Открыть ссылку");
    assert_eq!(s.chosen(), [SHOWN]);
    s.press(word, PointerButton::Secondary);
    assert!(s.text("Ответить").is_some() && s.text("Открыть ссылку").is_none());
}

#[test]
fn a_protected_message_gives_its_address_only_to_the_browser() {
    let mut row = message(1, &[("Вот ", None), ("здесь адрес", hidden(SHOWN))]);
    row.extra.protected = true;
    let mut s = Stand::new(vec![row]);
    let link = s.part(1, "здесь адрес");
    s.press(link, PointerButton::Secondary);
    assert!(s.text("Скопировать ссылку").is_none());
    s.button("Открыть ссылку");
    assert!(s.text("Скопировать").is_none());
    s.button("Открыть");
    assert_eq!(s.chosen(), [SHOWN]);
    assert!(s.copied.is_empty());
}

fn secret(id: i32, word: &str) -> Message {
    let mut row = message(id, &[("Ответ: ", None), (word, Some(Style::Spoiler))]);
    row.outgoing = id % 2 == 0;
    row
}

#[test]
fn a_click_opens_the_spoilers_of_one_message_until_it_changes() {
    let mut s = Stand::new(vec![secret(1, "сорок два"), secret(3, "тридцать")]);
    let named = |s: &Stand, name: &str| s.names.iter().any(|n| n.contains(name));
    assert!(!named(&s, "сорок два") && !named(&s, "тридцать"));
    let at = s.part(1, "сорок два");
    s.click(at);
    s.rest();
    assert!(named(&s, "сорок два") && !named(&s, "тридцать"));
    // Once more it is a text.
    s.time += 5.;
    s.click(at);
    s.rest();
    assert!(named(&s, "сорок два"));
    let mut edited = secret(1, "сорок три");
    edited.edited = true;
    s.m.ingest(s.m.scope, Network::Message(edited));
    s.rest();
    assert!(!named(&s, "сорок три"));
}

#[test]
fn covered_words_stay_out_of_every_other_place() {
    let mut s = Stand::new(vec![secret(1, "сорок два")]);
    let last = &s.m.timelines[&PEER].rows[0];
    assert!(!chats::content::label(last, false).contains("сорок"));
    assert!(!chats::content::found(last).contains("сорок"));
    chats::forward::begin(&mut s.m, PEER, MessageId(1));
    assert!(s.m.forward.is_some());
    s.rest();
    let shown = s.texts.iter().filter(|(t, _)| t.contains("сорок")).count();
    // Only the row itself, without ink.
    assert_eq!(shown, 1);
}

#[test]
fn the_keyboard_opens_spoilers_first_and_links_then() {
    let mut s = Stand::new(vec![message(
        1,
        &[
            ("тайна", Some(Style::Spoiler)),
            (" и ", None),
            (SHOWN, Some(Style::Address)),
            (" и ", None),
            ("здесь", hidden("https://example.org/two")),
        ],
    )]);
    let name = s.m.timelines[&PEER].rows[0].text.clone();
    s.focus(&name);
    s.key(egui::Key::Enter);
    assert!(s.m.links.question.is_none() && s.chosen().is_empty());
    assert!(s.m.links.uncovered(&s.m.timelines[&PEER].rows[0]));
    // Too soon: nobody can have read the address.
    s.key(egui::Key::Enter);
    assert!(s.m.links.question.is_none());
    s.time += 1.;
    s.key(egui::Key::Enter);
    s.rest();
    assert_eq!(s.m.links.question.as_ref().unwrap().links.len(), 2);
    assert!(s.text(SHOWN).is_some() && s.text("https://example.org/two").is_some());
    s.button("Закрыть");
    assert!(s.m.links.question.is_none() && s.chosen().is_empty());
}

#[test]
fn the_mode_for_streamers_has_no_links() {
    let rows = || {
        vec![message(
            1,
            &[("Вот ", None), ("здесь адрес", hidden(SHOWN))],
        )]
    };
    let veil = Streamer::from(MODE | EVERYWHERE | TEXTS);
    let mut s = Stand::new(rows());
    let link = s.part(1, "здесь адрес");
    s.click(link);
    assert!(s.m.links.question.is_some());
    s.s.theme.streamer = veil;
    s.rest();
    assert!(s.m.links.question.is_none());
    s.click(link);
    assert!(s.m.links.question.is_none() && s.chosen().is_empty());
    s.press(link, PointerButton::Secondary);
    assert!(s.text("Ответить").is_some() && s.text("Открыть ссылку").is_none());
    assert!(!s.names.iter().any(|n| n.contains("здесь адрес")));
}

#[test]
fn a_question_does_not_outlive_its_message_or_account() {
    let rows = || {
        vec![message(
            1,
            &[("Вот ", None), ("здесь адрес", hidden(SHOWN))],
        )]
    };
    for end in ["deleted", "closed", "offline", "signed out"] {
        let mut s = Stand::new(rows());
        let link = s.part(1, "здесь адрес");
        s.click(link);
        assert!(s.m.links.question.is_some());
        let row = s.m.timelines[&PEER].rows[0].clone();
        s.m.links.uncover(&row, 0.);
        match end {
            "deleted" => {
                let ids = vec![MessageId(1)];
                let peer = Some(PEER);
                s.m.ingest(s.m.scope, Network::Deleted { peer, ids });
            }
            "closed" => s.m.primary = None,
            "offline" => s.m.ingest(s.m.scope, Network::Auth(Auth::Offline)),
            _ => {
                s.m.ingest(s.m.scope, Network::Auth(Auth::Login));
                assert!(s.m.links.covers.open.is_empty());
            }
        }
        s.rest();
        assert!(s.m.links.question.is_none(), "{end}");
        assert!(s.chosen().is_empty());
    }
}

#[test]
fn the_stand_starts_no_browser() {
    let mut s = Stand::new(vec![message(1, &[(SHOWN, Some(Style::Address))])]);
    let link = s.part(1, SHOWN);
    s.click(link);
    let ctx = s.ctx.clone();
    open_chosen(&ctx, &mut s.m, true);
    assert!(s.m.links.opening.is_empty() && s.m.links.chosen.is_empty());
    assert!(s.m.notice.as_deref().unwrap().contains("Стенд"));
}

mod shown;
