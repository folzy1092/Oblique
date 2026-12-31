// SPDX-License-Identifier: GPL-3.0-or-later
//! Clicks which are meant for something else, and what stands beside a link.
use super::*;

#[test]
fn a_link_on_a_part_of_a_visible_address_asks_first() {
    let part = |before: &str, words: &str, after: &str, address: &str| {
        let row = message(
            1,
            &[(before, None), (words, hidden(address)), (after, None)],
        );
        Link::number(&row, 0).unwrap().unclear
    };
    let end = "https://example.org/login";
    assert!(part("https://bank.", "example.org/login", "", end));
    assert!(part("", "https://bank.ex", "ample", "https://bank.ex/"));
    assert!(part("www.bank.", "example.com", "", "https://example.com"));
    // It stands alone, so the person sees all of it.
    assert!(!part("Вход: ", "example.org/login", "\nЗавтра", end));
    assert!(!part("Вход (", "example.org/login", "), завтра", end));
    assert!(!part("Вход:", "example.org/login", ".", end));
    // A date and a time are also numbers of computers.
    assert!(part("", "31.12.2026", "", "https://31.12.7.234/"));
    assert!(part("в ", "10.15", "", "https://10.0.0.15/"));
}

/// The row reads example.com, and the link leads to example.co.
#[test]
fn a_space_which_nobody_sees_does_not_end_an_address() {
    let page = "https://example.co";
    for space in "\u{200a}\u{2006}\u{2009}\u{202f}\u{200b}\u{1680}".chars() {
        let rest = format!("{space}m/login");
        for style in [Some(Style::Address), hidden("https://example.co/")] {
            let mut s = Stand::new(vec![message(1, &[(page, style), (&rest, None)])]);
            let at = s.part(1, page);
            s.click(at);
            assert!(s.chosen().is_empty(), "{space:?}");
            assert!(s.m.links.question.is_some(), "{space:?}");
        }
    }
    // The same before the link.
    let row = message(
        1,
        &[
            ("https://sb\u{200a}", None),
            ("erbank.example", Some(Style::Address)),
        ],
    );
    assert!(Link::number(&row, 0).unwrap().unclear);
    let row = message(1, &[("sb", None), ("erbank.example", Some(Style::Address))]);
    assert!(Link::number(&row, 0).unwrap().unclear);
}

/// Nobody has seen the whole address yet, only its harmless beginning.
#[test]
fn a_link_whose_end_is_covered_shows_it_first() {
    let words = "https://user@bank.example.evil.example/";
    let mut row = message(1, &[(words, Some(Style::Address))]);
    let cover = words.find(".evil").unwrap()..words.len();
    row.extra.marks = Marks::lab(vec![
        Mark::lab(0..words.len(), Style::Address),
        Mark::lab(cover, Style::Spoiler),
    ]);
    let mut s = Stand::new(vec![row.clone()]);
    let mut at = s.part(1, words);
    at.x = s.text(words).unwrap().left() + 10.;
    s.draw(vec![Event::PointerMoved(at)]);
    s.time += 2.;
    s.rest();
    // The row itself without ink, and no hint which reads it out.
    let shown = s.texts.iter().filter(|(text, _)| text.contains("evil"));
    assert_eq!(shown.count(), 1);
    assert!(s.text("Показать скрытый текст").is_some());
    s.click(at);
    assert!(s.chosen().is_empty() && s.m.links.question.is_none());
    assert!(s.m.links.uncovered(&row));
    s.time += 1.;
    s.click(at);
    assert!(s.m.links.question.is_some());
}

#[test]
fn a_held_key_opens_one_page() {
    let mut s = Stand::new(vec![message(1, &[(SHOWN, Some(Style::Address))])]);
    s.focus(SHOWN);
    let mut opened = 0;
    for _ in 0..20 {
        s.time += 1.;
        s.enter(true);
        opened += s.chosen().len();
    }
    assert_eq!(opened, 1);
}

#[test]
fn a_double_click_on_a_cover_opens_no_unseen_link() {
    let words = "https://example.org/shown";
    let mut row = message(1, &[(words, Some(Style::Address))]);
    let marks = [Style::Address, Style::Spoiler];
    let end = row.text.len();
    row.extra.marks = Marks::lab(marks.map(|style| Mark::lab(0..end, style)).into());
    let mut s = Stand::new(vec![row]);
    let at = s.part(1, words);
    s.click(at);
    s.click(at);
    assert!(s.chosen().is_empty() && s.m.links.question.is_none());
    s.time += 1.;
    s.click(at);
    assert_eq!(s.chosen(), [SHOWN]);
}

#[test]
fn a_click_which_only_closes_the_menu_opens_no_link() {
    let rows = (1..4).map(|id| message(id, &[(SHOWN, Some(Style::Address))]));
    let mut s = Stand::new(rows.collect());
    let all: Vec<_> = s.texts.iter().filter(|(t, _)| t == SHOWN).collect();
    let (first, last) = (all[0].1.center(), all[2].1.center());
    s.press(first, PointerButton::Secondary);
    let menu = s.text("Открыть ссылку").unwrap();
    assert!(!menu.expand(40.).contains(last));
    s.click(last);
    assert!(s.text("Открыть ссылку").is_none() && s.chosen().is_empty());
    s.time += 1.;
    s.click(last);
    assert_eq!(s.chosen(), [SHOWN]);
}

/// The system can be dark while Oblique is light.
#[test]
fn the_question_has_the_colours_of_oblique() {
    for (night, system) in [(true, egui::Theme::Light), (false, egui::Theme::Dark)] {
        let words = "https://gооgle.com/";
        let mut s = Stand::new(vec![message(1, &[(words, hidden(words))])]);
        s.s.theme.night = Some(night);
        s.ctx.set_theme(system);
        let at = s.part(1, words);
        s.click(at);
        s.time += 1.;
        s.rest();
        let p = s.s.theme.palette(false);
        let out = s.frame();
        let mut inks = vec![];
        let mut fills = vec![];
        for shape in &out.shapes {
            match &shape.shape {
                Shape::Text(t) if t.galley.text().starts_with("Адрес может") => {
                    inks.push(t.galley.job.sections[0].format.color);
                }
                Shape::Rect(r) if r.fill.a() == 255 && r.rect.contains(pos2(550., 380.)) => {
                    fills.push(r.fill)
                }
                _ => (),
            }
        }
        assert_eq!((inks, fills.last()), (vec![p.danger], Some(&p.surface)));
    }
}

/// Far below a long message nobody would see it.
#[test]
fn the_hidden_address_appears_beside_the_pointer() {
    let long = "\nстрока".repeat(20);
    let mut s = Stand::new(vec![message(1, &[("здесь", hidden(SHOWN)), (&long, None)])]);
    let all = s.text(&format!("здесь{long}")).unwrap();
    let at = all.left_top() + vec2(15., 8.);
    s.draw(vec![Event::PointerMoved(at)]);
    s.time += 2.;
    s.rest();
    let hint = s.text(SHOWN).expect("no hint");
    assert!((hint.top() - at.y).abs() < 60., "{hint:?} for {at:?}");
}

/// An honest link stands in square brackets here.
#[test]
fn only_a_neighbour_which_can_mislead_leads_to_a_question() {
    let asks = |text: &str| {
        let mut parts = vec![];
        let mut rest = text;
        while let Some((before, more)) = rest.split_once('[') {
            let (link, after) = more.split_once(']').unwrap();
            let mail = link.contains('@');
            let style = if mail { Style::Email } else { Style::Address };
            parts.push((before, None));
            parts.push((link, Some(style)));
            rest = after;
        }
        parts.push((rest, None));
        parts.retain(|(text, _)| !text.is_empty());
        let row = message(1, &parts);
        let mut links = row.extra.marks.iter().map(|m| Link::of(&row, m).unwrap());
        links.any(|link| link.unclear)
    };
    for text in [
        "Ссылка:[https://example.org/a]",
        "(см. [https://example.org/a]).",
        "👉[https://example.org/a]",
        "➡\u{fe0f}[example.org]",
        "1\u{fe0f}\u{20e3}[https://example.org/a]",
        "1.[https://example.org/a]",
        "•[https://example.org/a]",
        "- [example.org]",
        "Сайт —[example.org]",
        "Сайт.[https://example.org/a]",
        "[https://example.org/a]🔥",
        "[example.org]👍",
        "[https://example.org/a]—смотрите",
        "[https://example.org/a], [https://example.org/b]",
        "«[example.org]», '[example.org]'",
        "e-mail:[name@example.org]",
        "Обʼєкт:[example.org]",
        "ב-[https://example.org/a]",
        "الرابط:[example.org]،",
        "यहाँ देखें [https://example.org/a]।",
        "ดูที่[https://example.org/a]ครับ",
        "请看[https://example.org/a]，谢谢",
        "网址：[example.org]，谢谢",
        "詳細は[https://example.org/a]をご覧ください",
        "링크:[https://example.org/a]입니다",
        "Voilà:[example.org], größer:[https://example.org/a]",
        "1)[example.org] 2.[t.me/example]",
        "->[example.org] =>[t.me/example] >>[example.org]",
        "▶\u{fe0f}[t.me/example] ⏰[example.org] ●[example.org]",
        "цена 100₽:[https://example.org/a]",
        "官网\u{3000}[example.org]。",
        "See [example.org]'s page and [https://example.org]’s",
        "ℹ\u{fe0f}[https://example.org/a] 🆕[t.me/example]",
        "Сайт|[https://example.org/a]| ·[https://example.org/a]",
        "\u{200e}[https://example.org/a] Voir «\u{202f}[https://example.org/a]\u{202f}».",
        "+20°C:[https://example.org/a] Liên kết:[https://example.org/a]",
        "🇷🇺[https://example.org/a] ⏸[https://example.org/a] 谢谢。[https://example.org/a]",
        "1)[name@example.org] -[name@example.org]",
    ] {
        assert!(!asks(text), "{text}");
    }
    for text in [
        "https://bank.ru/?u=[https://example.org/a]",
        "https://bank.ru[https://example.org/a]",
        "bank.ru?u=[https://example.org/a]",
        "bank⧸[https://example.org/a]",
        "[https://example.org]⧸a.bank.ru",
        "[https://example.org]\u{200b}.bank.ru",
        "[https://example.org]\u{2800}bank.ru",
        "mercedes–[benz.example]",
        "t—[online.example]",
        "a=[b.example]",
        "o'[neil.example]",
        "bank.[example.org]",
        "bank\u{fe0f}[example.org]",
        "bank\u{2800}[example.org]",
        "[example.org]—bank.ru",
        "boss.[name@example.org]",
        // The later part of an address has a scheme of its own.
        "sber[bank.ru/?u=https://x/]",
        "face[book.com/login#://]",
        "mercedes-[benz.com/a?b=://]",
        "www.sber.[bank.ru/?u=https://x/]",
        // Signs like a dot, a slash, a question mark and an equals sign.
        "bank\u{2024}ru?u=[https://example.org/a]",
        "https:\u{1735}\u{1735}bank.ru\u{1735}[https://example.org/a]",
        "bank.ruノ[https://example.org/a]",
        "bank.ru\u{2cc6}[https://example.org/a]",
        "bank.ru\u{338}[https://example.org/a]",
        "bank.ru？u＝[https://example.org/a]",
        "bank\u{242}:[example.org]",
        "|[edger.example]",
        "\u{212e}[xample.org]",
        "bank•[com.example.org]",
        "[https://example.co]•uk/login",
        "[https://example.co]\u{1f784}uk/login",
        "[https://example.co]\u{1f67c}uk/login",
        "[https://example.co]。uk/login",
        "[https://example.co]'show",
        "[https://example.co]⚫uk/login",
        "google⚫[com.example.org]",
        "bank·ru#[https://example.org/a]",
        "bank。ru#[https://example.org/a]",
        "mercedes➖[benz.example]",
        // Signs like a letter.
        "w\u{2139}[kipedia.org]",
        "\u{2139}[nstagram.com]",
        "\u{2139}\u{fe0f}[nstagram.com]",
        "\u{2758}[nstagram.com]",
        "🅱[ank.example]",
        "🇬[oogle.com]",
        "bank\u{200b}[example.org]",
        // They belong to the name of a mailbox.
        "_[ivan@example.org]",
        "007.[bond@example.org]",
    ] {
        assert!(asks(text), "{text}");
    }
}

#[test]
fn a_name_which_loses_or_changes_letters_is_shown_first() {
    for (words, address) in [
        (
            "https://bank.ru\u{ffa0}\u{ffa0}.example.org/",
            "https://bank.ru.example.org/",
        ),
        ("https://ſacebook.com/login", "https://sacebook.com/login"),
        ("https://www.paypaI.com/", "https://www.paypai.com/"),
    ] {
        for style in [Some(Style::Address), hidden(address)] {
            let mut s = Stand::new(vec![message(1, &[(words, style)])]);
            let at = s.part(1, words);
            s.click(at);
            assert!(s.chosen().is_empty(), "{words}");
            assert!(s.m.links.question.is_some(), "{words}");
        }
    }
}

impl Stand {
    fn enter(&mut self, pressed: bool) {
        self.draw(vec![Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
    }
}

/// A key which is held goes on pressing, also after the focus has come back.
#[test]
fn a_held_key_opens_no_spoiler() {
    let mut s = Stand::new(vec![message(
        1,
        &[("Кто победил: ", None), ("Анна", Some(Style::Spoiler))],
    )]);
    let row = s.m.timelines[&PEER].rows[0].clone();
    s.enter(true);
    s.focus("Кто победил: Анна");
    s.enter(true);
    assert!(!s.m.links.uncovered(&row));
    s.enter(false);
    s.enter(true);
    assert!(s.m.links.uncovered(&row));
}
