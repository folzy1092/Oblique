// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::theme::{Mode, Theme};
use eframe::egui::{Context, RawInput};

const WIDTH: f32 = 300.;

fn mark(text: &str, part: &str, style: Style) -> Mark {
    let start = text.find(part).unwrap();
    Mark::lab(start..start + part.len(), style)
}

fn drawn<R>(add: impl FnOnce(&Ui) -> R) -> R {
    let ctx = Context::default();
    let (mut add, mut result) = (Some(add), None);
    ctx.run_ui(RawInput::default(), |ui| {
        if let Some(add) = add.take() {
            result = Some(add(ui));
        }
    })
    .textures_delta
    .clear();
    result.unwrap()
}

fn colors() -> Bubble {
    Theme::default().palette(true).incoming
}

fn lay(line: &str, text: &str, marks: Vec<Mark>, open: bool) -> Text {
    let marks = Marks::lab(marks);
    let ink = Color32::GRAY;
    drawn(|ui| Text::lay(ui, (line, ink), (text, &marks, open), colors(), WIDTH))
}

/// What the galley shows in the places of a mark.
fn below(shown: &Text, index: usize) -> String {
    let places = shown.places(index);
    let mut found = String::new();
    for row in &shown.galley.rows {
        for glyph in &row.glyphs {
            let center = glyph.logical_rect().center() + row.pos.to_vec2();
            if places.iter().any(|place| place.contains(center)) {
                found.push(glyph.chr);
            }
        }
    }
    found
}

#[test]
fn a_text_is_cut_where_its_look_changes() {
    let text = "один два три";
    let marks = Marks::lab(vec![
        mark(text, "один два", Style::Bold),
        mark(text, "два три", Style::Italic),
        // A second mark of one kind does not end the first one.
        mark(text, "два", Style::Bold),
    ]);
    let found: Vec<_> = pieces(text, &marks)
        .into_iter()
        .map(|(range, look)| (&text[range], look.bold, look.italic))
        .collect();
    assert_eq!(found, [("один ", 1, 0), ("два", 2, 1), (" три", 0, 1)]);
    assert!(pieces("", &Marks::default()).is_empty());
}

#[test]
fn a_mark_finds_its_letters_in_every_line() {
    let long = "очень длинная ссылка, которая не помещается в одну строку пузыря 😀 совсем";
    let text = format!("Вот\n😀 {long}\nи конец");
    for line in ["", "Файл отчёт.txt"] {
        let marks = vec![
            mark(&text, long, Style::Address),
            mark(&text, "конец", Style::Underline),
        ];
        let shown = lay(line, &text, marks, false);
        assert!(shown.places(0).len() > 1);
        // The space where a line breaks has no width of its own.
        let bare = |s: &str| s.replace([' ', '\n'], "");
        assert_eq!(bare(&below(&shown, 0)), bare(long), "{line}");
        assert_eq!(below(&shown, 1), "конец", "{line}");
        let at = |index: usize| shown.places(index)[0].center().to_vec2();
        assert_eq!(shown.spot(at(0)), Some(Spot::Link(0)));
        assert_eq!(shown.spot(at(1)), None);
        assert_eq!(shown.spot(vec2(1., 1.)), None);
        // Next to the end of a line there is no link.
        assert_eq!(shown.spot(at(0) + vec2(WIDTH, 0.)), None);
    }
}

#[test]
fn bold_letters_stand_in_the_same_places() {
    let text = "Tomorrow: обычный и жирный AVAV с длинным хвостом до следующей строки пузыря";
    let marks = vec![
        mark(text, "жирный AV", Style::Bold),
        mark(text, "Tomorrow", Style::Code),
        mark(text, "хвостом", Style::Italic),
    ];
    let shown = lay("Подпись", text, marks, false);
    let bold = shown.bold.as_ref().unwrap();
    assert!(shown.galley.rows.len() > 2);
    let places = |galley: &Galley| {
        let rows = galley.rows.iter();
        rows.flat_map(|row| row.glyphs.iter().map(|g| (row.pos, g.pos, g.chr)))
            .collect::<Vec<_>>()
    };
    assert_eq!(places(&shown.galley), places(bold));
    let inked: String = bold
        .job
        .sections
        .iter()
        .filter(|section| section.format.color != Color32::TRANSPARENT)
        .map(|s| &bold.job.text[s.byte_range.start.0..s.byte_range.end.0])
        .collect();
    assert_eq!(inked, "жирный AV");
    assert!(lay("", text, vec![], false).bold.is_none());
}

#[test]
fn a_closed_spoiler_has_no_ink_and_hides_its_link() {
    let text = "Вот тайна https://example.org тут";
    let marks = || {
        vec![
            mark(text, "тайна https://example.org", Style::Spoiler),
            mark(text, "тайна", Style::Bold),
            mark(text, "тайна", Style::Strike),
            mark(text, "https://example.org", Style::Address),
        ]
    };
    let ink = |shown: &Text, part: &str| {
        let galleys = [Some(&shown.galley), shown.bold.as_ref()];
        let at = ByteIndex(text.find(part).unwrap());
        let formats = galleys
            .into_iter()
            .flatten()
            .map(|g| g.job.format_at_byte(at));
        formats
            .flat_map(|f| {
                [
                    f.color,
                    f.underline.color,
                    f.strikethrough.color,
                    f.background,
                ]
            })
            .any(|color| color != Color32::TRANSPARENT)
    };
    let link = 3;
    for open in [false, true] {
        let shown = lay("", text, marks(), open);
        assert_eq!(ink(&shown, "тайна"), open);
        assert_eq!(ink(&shown, "https"), open);
        assert!(ink(&shown, "тут"));
        let at = shown.places(link)[0].center().to_vec2();
        let wanted = if open {
            Spot::Link(link)
        } else {
            Spot::Spoiler
        };
        assert_eq!(shown.spot(at), Some(wanted));
        // An open one is a text like any other.
        let word = shown.places(1)[0].center().to_vec2();
        assert_eq!(shown.spot(word), (!open).then_some(Spot::Spoiler));
    }
}

#[test]
fn a_link_can_be_told_from_the_text_in_every_bubble() {
    for mode in Mode::ALL {
        for dark in [false, true] {
            for accent in [
                [166, 151, 156],
                [0; 3],
                [255; 3],
                [255, 255, 0],
                [0, 0, 255],
            ] {
                let theme = Theme {
                    mode,
                    accent,
                    ..Default::default()
                };
                for p in [false, true].map(|studio| theme.palette(dark).over_wallpaper(studio)) {
                    for colors in [p.incoming, p.outgoing] {
                        assert_eq!(cover(colors).a(), 255);
                        let marks = Marks::lab(vec![Mark::lab(0..4, Style::Address)]);
                        let shown = drawn(|ui| {
                            Text::lay(
                                ui,
                                ("", colors.text),
                                ("link", &marks, false),
                                colors,
                                WIDTH,
                            )
                        });
                        let format = &shown.galley.job.sections[0].format;
                        let line = format.underline != Stroke::NONE;
                        assert_eq!(line, colors.lines_links(), "{mode:?} {dark}");
                        assert!(line || format.color != colors.text);
                    }
                }
            }
        }
    }
}
