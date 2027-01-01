// SPDX-License-Identifier: GPL-3.0-or-later
//! What a person sees is what a click opens.
use super::*;
use eframe::egui::{FontData, FontDefinitions, FontFamily, FullOutput};

const HEBREW: &str = "שלוםעולםטובמאודוברכהרבהכאן";

impl Stand {
    pub(super) fn frame(&mut self) -> FullOutput {
        let input = RawInput {
            focused: true,
            time: Some(self.time),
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
        out
    }

    /// The middle of a word of a row, by the letters which are really drawn.
    fn letters(&mut self, word: &str) -> Pos2 {
        let wanted: Vec<char> = word.chars().collect();
        for shape in self.frame().shapes.iter().rev() {
            let Shape::Text(t) = &shape.shape else {
                continue;
            };
            if t.pos.x < 300. {
                continue;
            }
            for row in &t.galley.rows {
                let line: Vec<char> = row.glyphs.iter().map(|g| g.chr).collect();
                if let Some(at) = line.windows(wanted.len()).position(|w| w == wanted) {
                    let glyph = &row.glyphs[at + wanted.len() / 2];
                    let place = glyph.logical_rect().center().to_vec2();
                    return t.pos + row.pos.to_vec2() + place;
                }
            }
        }
        panic!("{word} is not drawn");
    }

    /// The buttons which stand on the screen as a whole.
    fn whole(&mut self) -> usize {
        self.rest();
        let shapes = self.frame().shapes;
        let whole = shapes.iter().filter(|x| {
            matches!(&x.shape, Shape::Text(t)
                if ["Открыть", "Отмена", "Скопировать"].contains(&t.galley.text())
                    && x.clip_rect.contains_rect(Rect::from_min_size(t.pos, t.galley.size())))
        });
        whole.count()
    }
}

/// The fonts of egui have no letters from right to left.
fn with_hebrew(s: &mut Stand) -> bool {
    let Ok(bytes) = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf") else {
        return false;
    };
    let mut fonts = FontDefinitions::default();
    let font = FontData::from_owned(bytes).into();
    fonts.font_data.insert("wide".into(), font);
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.get_mut(&family).unwrap().push("wide".into());
    }
    s.ctx.set_fonts(fonts);
    s.rest();
    true
}

#[test]
fn words_from_right_to_left_do_not_move_the_links() {
    const BANK: &str = "https://bank.example";
    const EVIL: &str = "https://evil.example";
    for font in [false, true] {
        for (count, between) in [(5, "\n"), (12, "\n"), (22, "\n"), (12, " ")] {
            let word: String = HEBREW.chars().take(count).collect();
            let mut s = Stand::new(vec![message(
                1,
                &[
                    (&word, None),
                    ("\n", None),
                    (BANK, Some(Style::Address)),
                    (between, None),
                    (EVIL, Some(Style::Address)),
                ],
            )]);
            if font && !with_hebrew(&mut s) {
                continue;
            }
            for shown in [BANK, EVIL] {
                let at = s.letters(shown);
                s.time += 5.;
                s.click(at);
                assert_eq!(s.chosen(), [format!("{shown}/")], "{font} {count}");
            }
        }
    }
}

/// Two links of one look have no letter between them.
#[test]
fn neighbours_stay_apart_among_words_from_right_to_left() {
    let mut s = Stand::new(vec![message(
        1,
        &[
            (HEBREW, None),
            ("\n", None),
            ("https://a.example/first", Some(Style::Address)),
            ("https://b.example/other", Some(Style::Address)),
        ],
    )]);
    // The first one shows its whole site. The other one could also be a part of
    // it, so its address is shown first.
    let [first, other] = ["https://a.example/first", "https://b.example/other"];
    let at = s.letters(first);
    s.click(at);
    assert_eq!(s.chosen(), [first]);
    let at = s.letters(other);
    s.time += 5.;
    s.click(at);
    let question = s.m.links.question.take().unwrap();
    assert_eq!(question.links[0].address, other);
    assert!(s.chosen().is_empty());
}

#[test]
fn a_spoiler_after_words_from_right_to_left_covers_its_own_words() {
    for (word, opens) in [("тайна", true), ("слова", false)] {
        let mut s = Stand::new(vec![message(
            1,
            &[
                ("שלום עולם טוב מאוד ", None),
                ("видимые слова ", None),
                ("тайна", Some(Style::Spoiler)),
            ],
        )]);
        if !with_hebrew(&mut s) {
            return;
        }
        let at = s.letters(word);
        s.click(at);
        let row = s.m.timelines[&PEER].rows[0].clone();
        assert_eq!(s.m.links.uncovered(&row), opens, "{word}");
    }
}

#[test]
fn a_long_address_after_a_short_one_keeps_its_buttons() {
    for size in [55, 60, 150, 400] {
        let next = format!("https://example.org/{}", "a".repeat(size - 20));
        let mut s = Stand::new(vec![
            message(1, &[("короткая ссылка", hidden("https://example.org/a"))]),
            message(3, &[("другая ссылка", hidden(&next))]),
        ]);
        for word in ["короткая", "другая"] {
            let at = s.letters(word);
            s.time += 5.;
            s.click(at);
            assert_eq!(s.whole(), 3, "{size} {word}");
            s.button("Отмена");
            s.rest();
        }
    }
}

#[test]
fn the_second_press_of_a_double_click_does_nothing_to_the_question() {
    // The link lies also where the question draws its button.
    let words = "Нажмите здесь, чтобы получить подарок прямо сейчас ".repeat(24);
    let mut s = Stand::new(vec![message(1, &[(&words, hidden(SHOWN))])]);
    let row = s.text(&words).unwrap();
    s.click(row.center());
    let open = s.text("Открыть").unwrap();
    s.button("Отмена");
    let button = pos2(row.left() + 8., open.center().y);
    assert!(row.contains(button) && open.contains(button));
    for at in [button, row.left_top() + vec2(20., 8.)] {
        s.rest();
        s.time += 5.;
        s.click(at);
        assert!(s.m.links.question.is_some());
        s.click(at);
        assert!(s.m.links.question.is_some() && s.chosen().is_empty());
        s.button("Открыть");
        assert_eq!(s.chosen(), [SHOWN]);
    }
}

#[test]
fn the_keyboard_goes_on_where_it_was() {
    let parts = [("Вот ", None), ("здесь адрес", hidden(SHOWN))];
    let mut s = Stand::new(vec![message(1, &parts)]);
    let name = s.m.timelines[&PEER].rows[0].text.clone();
    s.focus(&name);
    let before = s.ctx.memory(|mem| mem.focused());
    s.key(egui::Key::Enter);
    s.rest();
    assert!(s.m.links.question.is_some());
    s.key(egui::Key::Escape);
    s.rest();
    assert!(s.m.links.question.is_none() && before.is_some());
    assert_eq!(s.ctx.memory(|mem| mem.focused()), before);
}

/// The menu stays open while the author changes the text.
#[test]
fn a_menu_opens_only_the_link_for_which_it_was_opened() {
    let mut s = Stand::new(vec![message(1, &[(SHOWN, Some(Style::Address))])]);
    let at = s.part(1, SHOWN);
    s.press(at, PointerButton::Secondary);
    assert!(s.text("Открыть ссылку").is_some());
    let other = message(1, &[("https://other.example/x", Some(Style::Address))]);
    s.m.ingest(s.m.scope, Network::Message(other));
    s.rest();
    assert!(s.text("Ответить").is_some() && s.text("Открыть ссылку").is_none());
}

#[test]
fn a_question_before_a_deletion_does_not_uncover_a_spoiler() {
    let mut s = Stand::new(vec![secret(2, "сорок два")]);
    chats::deletion::ask(&mut s.m, PEER, MessageId(2));
    assert!(s.m.deletion.is_some());
    let mut last: Vec<String> = vec![];
    let p = s.s.theme.palette(false);
    for _ in 0..3 {
        let input = RawInput {
            focused: true,
            ..Default::default()
        };
        let mut out = s.ctx.run_ui(input, |ui| {
            chats::deletion::show(ui.ctx(), &mut s.m, p);
        });
        out.textures_delta.clear();
        let texts = out.shapes.iter().filter_map(|x| match &x.shape {
            Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        });
        last = texts.map(str::to_owned).collect();
        assert!(last.iter().all(|text| !text.contains("сорок")));
    }
    assert!(last.iter().any(|text| text.starts_with("Ответ: ")));
}

#[test]
fn a_lost_connection_covers_nothing_again_and_a_sign_out_does() {
    let mut s = Stand::new(vec![secret(1, "сорок два")]);
    let at = s.part(1, "сорок два");
    s.click(at);
    let row = secret(1, "сорок два");
    assert!(s.m.links.uncovered(&row));
    s.m.ingest(s.m.scope, Network::Auth(Auth::Offline));
    assert!(s.m.links.uncovered(&row));
    s.m.ingest(s.m.scope, Network::Auth(Auth::Login));
    assert!(!s.m.links.uncovered(&row));
}

/// The chat or the message can be closed while the question is open.
#[test]
fn an_open_question_stops_offering_the_copy() {
    let row = message(1, &[("Вот ", None), ("здесь адрес", hidden(SHOWN))]);
    let mut closed = row.clone();
    closed.extra.protected = true;
    for news in [
        Network::Sharing(vec![(PEER, true)]),
        Network::Message(closed),
    ] {
        let mut s = Stand::new(vec![row.clone()]);
        let at = s.part(1, "здесь адрес");
        s.click(at);
        s.rest();
        assert!(s.text("Скопировать").is_some());
        s.m.ingest(s.m.scope, news);
        s.rest();
        assert!(s.text("Открыть").is_some() && s.text("Скопировать").is_none());
    }
}

#[test]
fn the_question_says_why_an_address_does_not_open() {
    const OTHER: &str = "Открываются только сайты и почта.";
    const CANNOT: &str = "Oblique не может открыть этот адрес.";
    for (address, wanted) in [
        ("tg://resolve?domain=a", OTHER),
        ("https://example.org/a b", CANNOT),
        ("https://example.org:99999/", CANNOT),
        ("https://www.пример.рф/", "Сайт: www.пример.рф"),
        ("https://gооgle.com/", "Сайт: xn--ggle-55da.com"),
    ] {
        let mut s = Stand::new(vec![message(1, &[("здесь этот адрес", hidden(address))])]);
        let at = s.letters("здесь");
        s.click(at);
        assert!(s.text(wanted).is_some(), "{address}: {:?}", s.texts);
    }
}

#[test]
fn a_message_with_very_many_links_lists_the_first_ones() {
    let mut parts: Vec<(&str, Option<Style>)> = vec![];
    for _ in 0..300 {
        parts.extend([("ab", hidden(SHOWN)), (" ", None)]);
    }
    let mut s = Stand::new(vec![message(1, &parts)]);
    press(&mut s.m, PEER, MessageId(1), None);
    s.rest();
    assert_eq!(s.m.links.question.as_ref().unwrap().links.len(), 300);
    assert!(s.names.iter().any(|n| n == "Показаны первые 100 ссылок."));
    let opens = s.names.iter().filter(|n| *n == "Открыть").count();
    assert_eq!(opens, 100);
}
