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
    // A date and a time are also numbers of computers.
    assert!(part("", "31.12.2026", "", "https://31.12.7.234/"));
    assert!(part("в ", "10.15", "", "https://10.0.0.15/"));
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
