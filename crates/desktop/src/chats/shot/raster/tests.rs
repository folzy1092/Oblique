// SPDX-License-Identifier: GPL-3.0-or-later
//! No system fonts here. A provider hands out small fonts made from Hack.
use super::*;
use eframe::egui::{
    FontData, FontDefinitions, FontTweak,
    epaint::text::{FallbackRequest, FontInsert},
};
use std::collections::BTreeMap;

// The picker's own list, compiled once more because it is private to it.
#[path = "../../emoji/catalog.rs"]
#[expect(dead_code, clippy::duplicate_mod)]
mod catalog;

/// The straight-alpha color of every glyph in a color font of these tests.
pub(in crate::chats::shot) const TINT: [u8; 4] = [200, 100, 40, 128];

/// A font with exactly these characters. The first ones look like letters of
/// Hack. In a color font (COLR and CPAL) all of them are translucent blocks.
fn font(chars: &str, color: bool) -> FontData {
    const FIRST: u16 = 10;
    const BLOCK: u16 = 1137;
    let hack = FontDefinitions::default().font_data["Hack"].clone();
    let hack = hack.bytes();
    let number = |at: usize| u32::from_be_bytes(hack[at..at + 4].try_into().unwrap()) as usize;
    let count = usize::from(hack[5]);
    let mut tables: BTreeMap<[u8; 4], Vec<u8>> = (0..count)
        .map(|i| 12 + 16 * i)
        .map(|at| {
            let start = number(at + 8);
            let table = hack[start..start + number(at + 12)].to_vec();
            (hack[at..at + 4].try_into().unwrap(), table)
        })
        .collect();
    tables.remove(b"GSUB");

    let chars: std::collections::BTreeSet<char> = chars.chars().collect();
    let glyphs = || chars.iter().zip(FIRST..);
    let (short, long) = (
        |out: &mut Vec<u8>, values: &[u16]| {
            out.extend(values.iter().flat_map(|v| v.to_be_bytes()));
        },
        |out: &mut Vec<u8>, values: &[u32]| {
            out.extend(values.iter().flat_map(|v| v.to_be_bytes()));
        },
    );
    let n = chars.len() as u32;
    // One format 12 table for the full Unicode range.
    let mut cmap = Vec::new();
    short(&mut cmap, &[0, 1, 3, 10]);
    long(&mut cmap, &[12]);
    short(&mut cmap, &[12, 0]);
    long(&mut cmap, &[16 + 12 * n, 0, n]);
    for (&c, glyph) in glyphs() {
        long(&mut cmap, &[c.into(), c.into(), glyph.into()]);
    }
    tables.insert(*b"cmap", cmap);
    if color {
        let mut colr = Vec::new();
        short(&mut colr, &[0, n as u16]);
        long(&mut colr, &[14, 14 + 6 * n]);
        short(&mut colr, &[1]);
        for (_, glyph) in glyphs() {
            short(&mut colr, &[glyph, 0, 1]);
        }
        short(&mut colr, &[BLOCK, 0]);
        tables.insert(*b"COLR", colr);
        let mut cpal = Vec::new();
        short(&mut cpal, &[0, 1, 1, 1]);
        long(&mut cpal, &[14]);
        short(&mut cpal, &[0]);
        let [r, g, b, a] = TINT;
        cpal.extend([b, g, r, a]);
        tables.insert(*b"CPAL", cpal);
    }

    let mut out = hack[..4].to_vec();
    short(&mut out, &[tables.len() as u16, 0, 0, 0]);
    let mut start = 12 + 16 * tables.len();
    for (tag, table) in &tables {
        out.extend(tag);
        long(&mut out, &[0, start as u32, table.len() as u32]);
        start += table.len().next_multiple_of(4);
    }
    for table in tables.values() {
        out.extend(table);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    FontData::from_owned(out)
}

/// Finds fonts like the system does. Each one is a name, its characters and
/// whether it has colors.
pub(in crate::chats::shot) fn provide(ctx: &Context, fonts: &[(&'static str, &'static str, bool)]) {
    let fonts: Vec<_> = fonts
        .iter()
        .map(|&(name, chars, color)| (name, chars, font(chars, color)))
        .collect();
    ctx.add_font_provider(Arc::new(move |request: &FallbackRequest<'_>| {
        let first = request.cluster.chars().next()?;
        let (name, _, data) = fonts.iter().find(|(_, chars, _)| chars.contains(first))?;
        Some(FontInsert::new(name, data.clone(), Vec::new()))
    }));
}

/// The mask of a text in the fonts of a chat that has shown it.
fn mask(ctx: &Context, text: &str) -> Result<TextMask, ShotError> {
    Raster::new(ctx, [text]).rasterize(text, TextRole::Body, 600, 600)
}

fn same(a: &TextMask, b: &TextMask) -> bool {
    (a.width, a.height, &a.coverage, &a.own) == (b.width, b.height, &b.coverage, &b.own)
}

#[test]
fn rubles_hearts_and_every_emoji_of_the_picker_are_drawn_but_an_unknown_character_is_not() {
    let emoji: String = catalog::GROUPS
        .iter()
        .flat_map(|(_, entries)| *entries)
        .flat_map(|(emoji, ..)| bases(emoji))
        .collect();
    let ctx = Context::default();
    provide(
        &ctx,
        &[("ruble", "₽50", false), ("emoji", emoji.leak(), true)],
    );
    let ruble = mask(&ctx, "Перевёл 500 ₽").unwrap();
    // The new font must not replace the digits of the usual one.
    let plain = mask(&ctx, "Перевёл 500 ").unwrap();
    assert!(same(
        &plain,
        &mask(&Context::default(), "Перевёл 500 ").unwrap()
    ));
    assert!(ruble.width > plain.width && ruble.own.is_empty());
    let heart = mask(&ctx, "Спасибо ❤️").unwrap();
    assert!(heart.coverage.iter().any(|a| *a > 100) && !heart.own.is_empty());
    for (emoji, ..) in catalog::GROUPS.iter().flat_map(|(_, entries)| *entries) {
        let mask = mask(&ctx, emoji).unwrap_or_else(|e| panic!("{emoji}: {e:?}"));
        assert!(mask.coverage.iter().all(|a| *a == 0), "{emoji}");
        assert_eq!(mask.own.len(), mask.coverage.len(), "{emoji}");
        // Rounding of the premultiplied atlas can change a channel by one.
        let center = mask.own[(mask.height / 2 * mask.width + mask.width / 2) as usize];
        let near = center.iter().zip(TINT).all(|(a, b)| a.abs_diff(b) <= 1);
        assert!(near, "{emoji}: {center:?}");
    }
    for text in ["\u{10ffff}", "500 ₽\u{10ffff}", "א"] {
        assert_eq!(mask(&ctx, text).err(), Some(ShotError::Rasterization));
    }
}

#[test]
fn a_font_found_for_another_family_only_does_not_draw_the_text() {
    let ctx = Context::default();
    let data = font("₽", false);
    ctx.add_font_provider(Arc::new(move |request: &FallbackRequest<'_>| {
        (request.family == &FontFamily::Monospace)
            .then(|| FontInsert::new("mono", data.clone(), Vec::new()))
    }));
    assert!(ctx.fonts_mut(|f| f.has_glyph(&FontId::monospace(12.), '₽')));
    assert_eq!(mask(&ctx, "₽").err(), Some(ShotError::Rasterization));
}

#[test]
fn selectors_joiners_and_marks_look_like_in_the_chat() {
    let ctx = Context::default();
    provide(&ctx, &[("emoji", "❤👍👩💻🇷🇺", true), ("tones", "🏽", true)]);
    let equal = |a, b| same(&mask(&ctx, a).unwrap(), &mask(&ctx, b).unwrap());
    // Selectors add nothing, not even at the start of a line.
    assert!(equal("❤\u{fe0f}", "❤") && equal("❤\u{fe0e}", "❤"));
    assert!(equal("\u{fe0f}да\n\u{fe0f}нет", "да\nнет"));
    // The font of the first character has neither the keycap, nor the accent,
    // nor the skin tone. The chat leaves them out as well.
    assert!(equal("1\u{fe0f}\u{20e3}", "1") && equal("за\u{301}мок", "замок"));
    assert!(equal("👍🏽", "👍") && !equal("👍", "👍👍"));
    // Shaping joins a letter and its mark if the font has the pair.
    assert!(equal("и\u{306}", "й") && !equal("и", "й"));
    // Parts without a common glyph follow each other.
    assert!(equal("👩\u{200d}💻", "👩💻") && !equal("🇷🇺", "🇷"));
    // Neighbours share a column of pixels. Neither may erase the other.
    let pair = mask(&ctx, "👩💻").unwrap();
    assert!(pair.own.iter().any(|color| color[3] > TINT[3]));

    let drawn = |fonts: &mut eframe::egui::epaint::text::FontsView<'_>, text: &str| {
        let font = FontId::proportional(20.);
        let galley = fonts.layout_no_wrap(text.to_owned(), font, Color32::WHITE);
        let glyphs = galley.rows[0].glyphs.iter().map(|g| {
            let shown = !g.uv_rect.is_nothing();
            (g.chr, g.pos, shown.then_some((g.uv_rect.size, g.is_color)))
        });
        glyphs.collect::<Vec<_>>()
    };
    for text in ["❤️", "1️⃣", "за\u{301}мок", "👍🏽", "👩\u{200d}💻", "🇷🇺"]
    {
        let chat = ctx.fonts_mut(|fonts| drawn(fonts, text));
        let mut raster = Raster::new(&ctx, []);
        assert_eq!(drawn(&mut raster.0.with_pixels_per_point(1.), text), chat);
    }
}

#[test]
fn a_full_atlas_fails_instead_of_mixing_up_characters() {
    let mut definitions = FontDefinitions::default();
    let tweak = FontTweak {
        scale: 5.,
        ..Default::default()
    };
    let hack = (*definitions.font_data["Hack"]).clone().tweak(tweak);
    definitions.font_data.insert("large".into(), hack.into());
    let family = definitions.families.get_mut(&FontFamily::Proportional);
    family.unwrap().insert(0, "large".into());
    let ctx = Context::default();
    ctx.set_fonts(definitions);
    let mut raster = Raster::new(&ctx, []);
    let chars: Vec<char> = ('!'..'\u{2500}')
        .filter(|c| raster.0.has_glyph(&FontId::proportional(20.), *c))
        .collect();
    let mut results = chars.chunks(40).map(|chars| {
        let text: String = chars.iter().collect();
        raster.rasterize(&text, TextRole::Body, 1000, 1000).err()
    });
    assert_eq!(results.next(), Some(None));
    assert!(results.any(|e| e == Some(ShotError::Limit)));
}
