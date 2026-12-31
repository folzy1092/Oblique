// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use grammers_client::tl::types as t;

fn bold(offset: i32, length: i32) -> E {
    t::MessageEntityBold { offset, length }.into()
}

fn hidden(offset: i32, length: i32, url: &str) -> E {
    let url = url.into();
    t::MessageEntityTextUrl {
        offset,
        length,
        url,
    }
    .into()
}

fn spoiler(offset: i32, length: i32) -> E {
    t::MessageEntitySpoiler { offset, length }.into()
}

fn shown(text: &str, list: Vec<E>) -> Vec<(&str, Style)> {
    let marks = marks(text, Some(&list));
    let part = |mark: &Mark| (&text[mark.range()], mark.style.clone());
    marks.iter().map(part).collect()
}

#[test]
fn offsets_are_counted_like_telegram_does() {
    // 😀 has two units and four bytes, а letter with an accent two and three.
    let text = "😀 Привет, e\u{301}л 👨‍👩‍👧 конец";
    let units = |part: &str| part.encode_utf16().count() as i32;
    let at = |part: &str| units(&text[..text.find(part).unwrap()]);
    for part in ["😀", "Привет", "e\u{301}л", "👨‍👩‍👧", "конец"] {
        let found = shown(text, vec![bold(at(part), units(part))]);
        assert_eq!(found, [(part, Style::Bold)]);
    }
    assert_eq!(
        shown(text, vec![bold(0, units(text))]),
        [(text, Style::Bold)]
    );
}

#[test]
fn a_wrong_mark_is_dropped_and_the_others_stay() {
    let text = "😀 да";
    let good = bold(3, 2);
    for wrong in [
        bold(-1, 3),
        bold(0, 0),
        bold(0, -5),
        bold(1, 3),
        bold(0, 1),
        bold(5, 1),
        bold(900, 5),
        bold(i32::MIN, i32::MIN),
        bold(i32::MAX, i32::MAX),
        hidden(3, 2, &"a".repeat(ADDRESS + 1)),
        t::MessageEntityUnknown {
            offset: 3,
            length: 2,
        }
        .into(),
    ] {
        assert_eq!(
            shown(text, vec![wrong, good.clone()]),
            [("да", Style::Bold)]
        );
    }
    assert_eq!(shown(text, vec![bold(3, i32::MAX)]), [("да", Style::Bold)]);
    assert!(marks("", Some(&vec![bold(0, 1)])).is_empty());
    assert!(marks(text, None).is_empty());
}

#[test]
fn marks_lie_over_each_other_in_a_steady_order() {
    let list = vec![
        bold(2, 3),
        hidden(0, 6, "https://example.org/"),
        t::MessageEntityItalic {
            offset: 0,
            length: 3,
        }
        .into(),
    ];
    let link = Style::Hidden("https://example.org/".into());
    let wanted = [
        ("abcdef", link),
        ("abc", Style::Italic),
        ("cde", Style::Bold),
    ];
    assert_eq!(shown("abcdef", list), wanted);
}

#[test]
fn a_flood_of_marks_has_an_end() {
    let text = "аб".repeat(2000);
    let list: Vec<_> = (0..3000).map(|i| bold(i, 1)).collect();
    let marks = marks(&text, Some(&list));
    assert_eq!(marks.iter().count(), MARKS);
    assert_eq!(marks.heap_bytes(), MARKS * size_of::<Mark>());
}

#[test]
fn what_brings_no_mark_takes_no_place() {
    let text = "#a ".repeat(MARKS) + "тайна";
    let mut list: Vec<E> = (0..MARKS as i32)
        .map(|i| {
            let (offset, length) = (i * 3, 2);
            t::MessageEntityHashtag { offset, length }.into()
        })
        .collect();
    list.push(spoiler(3 * MARKS as i32, 5));
    assert_eq!(shown(&text, list), [("тайна", Style::Spoiler)]);
}

#[test]
fn a_spoiler_stays_covered() {
    let cover = |text: &str, list| marks(text, Some(&list)).covered(text);
    assert_eq!(
        cover("Убийца — садовник!", vec![spoiler(9, 8)]),
        "Убийца — •••!"
    );
    assert_eq!(cover("abcdef", vec![spoiler(0, 3), spoiler(2, 2)]), "•••ef");
    assert_eq!(cover("abcdef", vec![spoiler(0, 6), spoiler(1, 2)]), "•••");
    assert_eq!(
        cover("ab cd", vec![spoiler(0, 2), spoiler(3, 2)]),
        "••• •••"
    );
    assert_eq!(cover("abc", vec![bold(0, 3)]), "abc");
}

#[test]
fn only_a_look_from_the_author_would_be_lost() {
    let (offset, length) = (0, 3);
    let found: [E; 9] = [
        t::MessageEntityUrl { offset, length }.into(),
        t::MessageEntityEmail { offset, length }.into(),
        t::MessageEntityPhone { offset, length }.into(),
        t::MessageEntityMention { offset, length }.into(),
        t::MessageEntityHashtag { offset, length }.into(),
        t::MessageEntityCashtag { offset, length }.into(),
        t::MessageEntityBotCommand { offset, length }.into(),
        t::MessageEntityBankCard { offset, length }.into(),
        t::MessageEntityTonAddress { offset, length }.into(),
    ];
    assert!(!formatted(None) && !formatted(Some(&found.to_vec())));
    let named = t::MessageEntityMentionName {
        offset,
        length,
        user_id: 5,
    };
    let emoji = t::MessageEntityCustomEmoji {
        offset,
        length,
        document_id: 5,
    };
    for own in [bold(0, 3), hidden(0, 3, "a.b"), named.into(), emoji.into()] {
        let mut list = found.to_vec();
        list.push(own);
        assert!(formatted(Some(&list)));
    }
}

#[test]
fn marks_fit_only_a_text_which_can_have_them() {
    let marks = marks("один два", Some(&vec![bold(5, 3)]));
    assert!(!marks.is_empty() && marks.fit("один два") && marks.fit("один два три"));
    // Shorter, and with a letter which would be cut.
    assert!(!marks.fit("один") && !marks.fit("а b c d e f g"));
    assert!(Marks::default().fit(""));
}
