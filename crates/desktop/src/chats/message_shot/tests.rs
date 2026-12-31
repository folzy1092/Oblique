// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

const SCOPE: ChatScope = ChatScope {
    account: 1,
    peer: 91,
    generation: 7,
};

fn row(id: i32, body: &str, outgoing: bool) -> SelectedMessage<'_> {
    SelectedMessage {
        scope: SCOPE,
        id,
        selected: true,
        access: RowAccess::ConfirmedOrdinaryText,
        outgoing,
        body,
        sender: Some("Собеседник"),
        timestamp: Some("12:34"),
        pencil: false,
        day: None,
    }
}

fn selected<'a>(messages: &'a [SelectedMessage<'a>]) -> Selection<'a> {
    Selection {
        scope: SCOPE,
        chat_access: ChatAccess::ConfirmedOrdinary,
        messages,
    }
}

#[derive(Default)]
struct FixtureFont {
    calls: Vec<(String, TextRole)>,
}

// Synthetic mask fixture only. Production uses a real shaped font adapter.
impl TextRasterizer for FixtureFont {
    fn rasterize(
        &mut self,
        text: &str,
        role: TextRole,
        max_width: u32,
        max_height: u32,
    ) -> Result<TextMask, ShotError> {
        self.calls.push((text.to_owned(), role));
        let height = role.font_px();
        let stride = 8;
        let width = ((text.chars().count() as u32) * stride)
            .max(1)
            .min(max_width);
        let lines = ((text.chars().count() as u32 * stride).div_ceil(width)).max(1);
        let height = height * lines;
        if height > max_height {
            return Err(ShotError::Limit);
        }
        let mut coverage = vec![0; (width * height) as usize];
        for (i, alpha) in coverage.iter_mut().enumerate() {
            if i % 7 == 0 || i % 13 == 0 {
                *alpha = 230;
            }
        }
        Ok(TextMask {
            width,
            height,
            coverage,
            own: vec![],
        })
    }
}

#[test]
fn rejects_every_disallowed_chat_before_rasterization() {
    let rows = [row(1, "ordinary", false)];
    let mut font = FixtureFont::default();
    for access in [
        ChatAccess::Unknown,
        ChatAccess::Protected,
        ChatAccess::Secret,
        ChatAccess::Unauthorized,
        ChatAccess::Unavailable,
    ] {
        let selection = Selection {
            chat_access: access,
            ..selected(&rows)
        };
        assert_eq!(
            render_preview(&selection, Options::default(), &mut font).err(),
            Some(ShotError::UnauthorizedChat)
        );
    }
    for scope in [
        ChatScope {
            account: 0,
            ..SCOPE
        },
        ChatScope { peer: 0, ..SCOPE },
        ChatScope {
            generation: 0,
            ..SCOPE
        },
    ] {
        let selection = Selection {
            scope,
            ..selected(&rows)
        };
        assert_eq!(
            render_png(&selection, Options::default(), &mut font).err(),
            Some(ShotError::UnauthorizedChat)
        );
    }
    assert!(font.calls.is_empty());
}

#[test]
fn rejects_every_disallowed_row_without_partial_render() {
    let mut font = FixtureFont::default();
    for access in [
        RowAccess::Unknown,
        RowAccess::Protected,
        RowAccess::Secret,
        RowAccess::Expired,
        RowAccess::Deleted,
        RowAccess::NotLoaded,
        RowAccess::Unsupported,
    ] {
        let mut rows = [row(1, "ordinary", false), row(2, "do not export", true)];
        rows[1].access = access;
        assert_eq!(
            render_png(&selected(&rows), Options::default(), &mut font).err(),
            Some(ShotError::ContentNotExportable)
        );
    }
    assert!(font.calls.is_empty());
}

#[test]
fn refuses_mixed_scope_stale_duplicate_and_unselected_rows() {
    let mut font = FixtureFont::default();
    for scope in [
        ChatScope {
            account: 2,
            ..SCOPE
        },
        ChatScope { peer: 92, ..SCOPE },
        ChatScope {
            generation: 8,
            ..SCOPE
        },
    ] {
        let mut rows = [row(1, "ordinary", false), row(2, "other scope", true)];
        rows[1].scope = scope;
        assert_eq!(
            render_preview(&selected(&rows), Options::default(), &mut font).err(),
            Some(ShotError::InvalidSelection)
        );
    }
    for id in [0, -1, 1] {
        let rows = [row(1, "ordinary", false), row(id, "invalid", true)];
        assert_eq!(
            render_preview(&selected(&rows), Options::default(), &mut font).err(),
            Some(ShotError::InvalidSelection)
        );
    }
    let mut rows = [row(1, "ordinary", false), row(2, "unselected", true)];
    rows[1].selected = false;
    assert_eq!(
        render_png(&selected(&rows), Options::default(), &mut font).err(),
        Some(ShotError::InvalidSelection)
    );
    assert!(font.calls.is_empty());
}

#[test]
fn validates_count_width_and_text_before_any_font_calls() {
    let mut font = FixtureFont::default();
    let rows = [row(1, "ordinary", false)];
    assert_eq!(
        render_preview(&selected(&[]), Options::default(), &mut font).err(),
        Some(ShotError::InvalidSelection)
    );
    let many: Vec<_> = (1..=MAX_MESSAGES as i32 + 1)
        .map(|id| row(id, "a", false))
        .collect();
    assert_eq!(
        render_preview(&selected(&many), Options::default(), &mut font).err(),
        Some(ShotError::Limit)
    );
    for width in [0, MIN_WIDTH - 1, MAX_WIDTH + 1, u32::MAX] {
        assert_eq!(
            render_preview(
                &selected(&rows),
                Options {
                    width,
                    ..Options::default()
                },
                &mut font
            )
            .err(),
            Some(ShotError::Limit)
        );
    }
    let oversized = "x".repeat(MAX_MESSAGE_BYTES + 1);
    let rows = [row(1, &oversized, false)];
    assert_eq!(
        render_preview(&selected(&rows), Options::default(), &mut font).err(),
        Some(ShotError::Limit)
    );
    let maximum = "x".repeat(MAX_MESSAGE_BYTES);
    let rows: Vec<_> = (1..=12).map(|id| row(id, &maximum, false)).collect();
    assert_eq!(
        render_preview(&selected(&rows), Options::default(), &mut font).err(),
        Some(ShotError::Limit)
    );
    for text in ["", "  ", "null\0byte", "escape\u{1b}"] {
        let rows = [row(1, text, false)];
        assert_eq!(
            render_preview(&selected(&rows), Options::default(), &mut font).err(),
            Some(ShotError::InvalidText)
        );
    }
    assert!(font.calls.is_empty());
}

#[test]
fn only_dates_that_are_drawn_count_towards_the_text_limit() {
    let body = "x".repeat(MAX_MESSAGE_BYTES - 6);
    let accepted = |days: &[Option<&str>], hide_timestamps| {
        let rows: Vec<_> = days
            .iter()
            .zip(1..)
            .map(|(day, id)| SelectedMessage {
                sender: None,
                day: *day,
                ..row(id, &body, false)
            })
            .collect();
        let options = Options {
            hide_timestamps,
            ..Default::default()
        };
        selected_rows(&selected(&rows), options).is_ok()
    };
    let (first, second) = (Some("30 сентября 2026"), Some("1 октября 2026"));
    assert!(accepted(&[first; 8], false));
    let mut days = [first; 8];
    days[4..].fill(second);
    assert!(!accepted(&days, false));
    assert!(accepted(&days, true));
    assert!(!accepted(&[Some("\n"); 1], false));
}

#[test]
fn hidden_metadata_never_reaches_font_and_body_is_unchanged() {
    let rows = [
        row(2, "Имя внутри текста\nстрока 2", true),
        row(1, "First 👋", false),
    ];
    let options = Options {
        hide_names: true,
        hide_timestamps: true,
        ..Options::default()
    };
    let mut font = FixtureFont::default();
    let preview = render_preview(&selected(&rows), options, &mut font).unwrap();
    assert_eq!(
        font.calls,
        [
            ("First 👋".to_string(), TextRole::Body),
            ("Имя внутри текста\nстрока 2".to_string(), TextRole::Body),
        ]
    );
    assert_eq!(preview.width(), 720);
    assert_eq!(
        preview.rgba().len(),
        (preview.width() * preview.height() * 4) as usize
    );
}

#[test]
fn metadata_flags_are_independent() {
    let rows = [row(1, "body", false)];
    for (hide_names, hide_timestamps) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let mut font = FixtureFont::default();
        render_preview(
            &selected(&rows),
            Options {
                hide_names,
                hide_timestamps,
                ..Options::default()
            },
            &mut font,
        )
        .unwrap();
        assert_eq!(
            font.calls.iter().any(|a| a.1 == TextRole::Sender),
            !hide_names
        );
        assert_eq!(
            font.calls.iter().any(|a| a.1 == TextRole::Timestamp),
            !hide_timestamps
        );
        assert!(
            font.calls
                .iter()
                .any(|a| a.1 == TextRole::Body && a.0 == "body")
        );
    }
}

#[test]
fn export_revalidates_current_selection_instead_of_cached_preview() {
    let mut rows = [row(1, "ordinary", false)];
    let mut font = FixtureFont::default();
    let preview = render_preview(&selected(&rows), Options::default(), &mut font).unwrap();
    assert!(!preview.rgba().is_empty());
    let calls = font.calls.len();
    rows[0].access = RowAccess::Deleted;
    assert_eq!(
        render_png(&selected(&rows), Options::default(), &mut font).err(),
        Some(ShotError::ContentNotExportable)
    );
    assert_eq!(font.calls.len(), calls);
}

struct InvalidFont(u8);

impl TextRasterizer for InvalidFont {
    fn rasterize(
        &mut self,
        _: &str,
        _: TextRole,
        max_width: u32,
        max_height: u32,
    ) -> Result<TextMask, ShotError> {
        match self.0 {
            0 => Ok(TextMask {
                width: 0,
                height: 1,
                coverage: vec![],
                own: vec![],
            }),
            1 => Ok(TextMask {
                width: max_width + 1,
                height: 1,
                coverage: vec![1],
                own: vec![],
            }),
            2 => Ok(TextMask {
                width: 1,
                height: max_height + 1,
                coverage: vec![1],
                own: vec![],
            }),
            3 => Ok(TextMask {
                width: 2,
                height: 2,
                coverage: vec![1],
                own: vec![],
            }),
            4 => Ok(TextMask {
                width: 1,
                height: 1,
                coverage: vec![0],
                own: vec![],
            }),
            5 => Ok(TextMask {
                width: 2,
                height: 1,
                coverage: vec![255; 2],
                own: vec![[9, 9, 9, 255]],
            }),
            6 => Ok(TextMask {
                width: 1,
                height: 1,
                coverage: vec![255],
                own: vec![[9, 9, 9, 0]],
            }),
            _ => Err(ShotError::Rasterization),
        }
    }
}

#[test]
fn invalid_masks_and_missing_glyphs_never_produce_a_png() {
    let rows = [row(1, "body", false)];
    for kind in 0..=7 {
        let result = render_png(&selected(&rows), Options::default(), &mut InvalidFont(kind));
        assert_eq!(
            result.err(),
            Some(if kind < 7 {
                ShotError::InvalidMask
            } else {
                ShotError::Rasterization
            })
        );
    }
}

struct TallFont;

impl TextRasterizer for TallFont {
    fn rasterize(
        &mut self,
        _: &str,
        _: TextRole,
        max_width: u32,
        max_height: u32,
    ) -> Result<TextMask, ShotError> {
        Ok(TextMask {
            width: max_width,
            height: max_height,
            coverage: vec![128; (max_width * max_height) as usize],
            own: vec![],
        })
    }
}

#[test]
fn combined_height_and_pixel_budget_fail_without_image() {
    let options = Options {
        width: MAX_WIDTH,
        hide_names: true,
        hide_timestamps: true,
        ..Options::default()
    };
    let rows = [row(1, "body", false), row(2, "two", true)];
    assert_eq!(
        render_png(&selected(&rows), options, &mut TallFont).err(),
        Some(ShotError::Limit)
    );
}

fn pixel(image: &Preview, x: u32, y: u32) -> [u8; 4] {
    let offset = ((y * image.width() + x) * 4) as usize;
    image.rgba()[offset..offset + 4].try_into().unwrap()
}

#[test]
fn background_and_bubble_direction_are_observable_in_both_themes() {
    let rows = [row(1, "body", false), row(2, "two", true)];
    for theme in [Theme::Light, Theme::Dark] {
        let options = Options {
            palette: Palette::of(theme),
            hide_names: true,
            hide_timestamps: true,
            ..Options::default()
        };
        let mut font = FixtureFont::default();
        let solid = render_preview(&selected(&rows), options, &mut font).unwrap();
        let transparent = render_preview(
            &selected(&rows),
            Options {
                transparent: true,
                ..options
            },
            &mut font,
        )
        .unwrap();
        assert_eq!(solid.height(), transparent.height());
        let palette = Palette::of(theme);
        assert_eq!(pixel(&solid, 0, 0), palette.background);
        assert_eq!(pixel(&transparent, 0, 0), [0; 4]);
        let first = OUTER + INSET;
        let second = OUTER + 2 * INSET + TextRole::Body.font_px() + ROW_GAP + INSET;
        assert_eq!(pixel(&solid, OUTER + 1, first), palette.incoming.fill);
        assert_eq!(
            pixel(&solid, options.width - OUTER - 2, second),
            palette.outgoing.fill
        );
        assert_eq!(pixel(&transparent, OUTER + 1, first), palette.incoming.fill);
        assert_eq!(
            pixel(&transparent, options.width - OUTER - 2, second),
            palette.outgoing.fill
        );
    }
}

/// One text pixel between an opaque and a translucent pixel of a color glyph.
/// Without the text only the glyph is left.
struct ColorFont {
    text: bool,
}

impl TextRasterizer for ColorFont {
    fn rasterize(&mut self, _: &str, _: TextRole, _: u32, _: u32) -> Result<TextMask, ShotError> {
        Ok(TextMask {
            width: 3,
            height: 1,
            coverage: vec![0, if self.text { 255 } else { 0 }, 0],
            own: vec![[250, 200, 10, 255], [0; 4], [255, 0, 0, 51]],
        })
    }
}

#[test]
fn color_glyphs_keep_their_colors_next_to_text_of_the_bubble() {
    let rows = [row(1, "body", false)];
    let options = Options {
        hide_names: true,
        hide_timestamps: true,
        ..Options::default()
    };
    let bubble = Palette::of(Theme::Dark).incoming;
    let blend = |c: usize| {
        let over = [255, 0, 0][c];
        ((over + 4 * u32::from(bubble.fill[c]) + 2) / 5) as u8
    };
    for (text, middle) in [(true, bubble.text), (false, bubble.fill)] {
        let image = render_preview(&selected(&rows), options, &mut ColorFont { text }).unwrap();
        let at = |x| pixel(&image, OUTER + INSET + x, OUTER + INSET);
        assert_eq!(at(0), [250, 200, 10, 255]);
        assert_eq!(at(1), middle);
        assert_eq!(at(2), [blend(0), blend(1), blend(2), 255]);
    }
}

#[test]
fn a_date_appears_only_between_different_days_and_hides_with_the_time() {
    let dated = |id, day| SelectedMessage {
        day: Some(day),
        ..row(id, "body", id % 2 == 0)
    };
    // The caller's order must not matter.
    let rows = [
        dated(4, "3 мая 2026"),
        dated(1, "1 мая 2026"),
        dated(3, "3 мая 2026"),
        dated(2, "1 мая 2026"),
    ];
    let render = |hide_timestamps| {
        let mut font = FixtureFont::default();
        let options = Options {
            hide_names: true,
            hide_timestamps,
            ..Options::default()
        };
        let image = render_preview(&selected(&rows), options, &mut font).unwrap();
        let days: Vec<_> = font
            .calls
            .iter()
            .enumerate()
            .filter(|(_, call)| call.1 == TextRole::Day)
            .map(|(index, call)| (index, call.0.clone()))
            .collect();
        (image, days)
    };
    let (hidden, days) = render(true);
    assert!(days.is_empty());
    let (image, days) = render(false);
    // Two rows with a body and a time each come before the only date.
    assert_eq!(days, [(4, "3 мая 2026".to_owned())]);
    let [_, inset] = DAY_INSET;
    let chip = TextRole::Day.font_px() + 2 * inset;
    let bubble = 2 * INSET + TextRole::Body.font_px() + TEXT_GAP + TextRole::Timestamp.font_px();
    assert_eq!(image.height(), 2 * OUTER + 4 * bubble + 4 * ROW_GAP + chip);
    assert_eq!(
        hidden.height(),
        2 * OUTER + 4 * (2 * INSET + TextRole::Body.font_px()) + 3 * ROW_GAP
    );
    let top = OUTER + 2 * (bubble + ROW_GAP);
    let fill = Palette::of(Theme::Dark).day.fill;
    assert_eq!(pixel(&image, image.width() / 2, top + 1), fill);
    let rows = [
        dated(1, "1 мая 2026"),
        SelectedMessage {
            day: Some("a\nb"),
            ..row(2, "body", true)
        },
    ];
    let mut font = FixtureFont::default();
    let result = render_preview(&selected(&rows), Options::default(), &mut font);
    assert_eq!(result.err(), Some(ShotError::InvalidText));
    assert!(font.calls.is_empty());
}

#[test]
fn an_edit_mark_is_a_drawn_pencil_next_to_the_time_and_hides_with_it() {
    let mark = pencil();
    // The body, the eraser stroke and the gap between them are all present.
    let at = |x: u32, y: u32| mark.coverage[(y * PENCIL_SIZE + x) as usize];
    assert_eq!((at(6, 7), at(0, 0), at(13, 13)), (255, 0, 0));
    assert!(at(11, 2) > 150 && at(2, 11) > 0);
    let render = |pencil, hide_timestamps| {
        let rows = [SelectedMessage {
            pencil,
            ..row(1, "a long enough body", false)
        }];
        let options = Options {
            hide_names: true,
            hide_timestamps,
            ..Options::default()
        };
        let mut font = FixtureFont::default();
        render_preview(&selected(&rows), options, &mut font).unwrap()
    };
    let (plain, edited) = (render(false, false), render(true, false));
    assert_eq!(plain.height(), edited.height());
    let bubble = OUTER + 18 * 8 + 2 * INSET;
    let stamp = bubble - INSET - 5 * 8;
    for y in 0..plain.height() {
        for x in 0..plain.width() {
            let changed = pixel(&plain, x, y) != pixel(&edited, x, y);
            assert!(!changed || (stamp - PENCIL_SPACE..stamp).contains(&x));
        }
    }
    assert!(plain.rgba() != edited.rgba());
    assert!(render(false, true).rgba() == render(true, true).rgba());
}

#[test]
fn a_narrow_edited_row_keeps_the_pencil_inside_the_bubble() {
    let rows = [SelectedMessage {
        pencil: true,
        timestamp: Some("Длинная отметка времени"),
        ..row(1, "a", true)
    }];
    let options = Options {
        width: MIN_WIDTH,
        hide_names: true,
        ..Options::default()
    };
    let mut font = FixtureFont::default();
    let image = render_preview(&selected(&rows), options, &mut font).unwrap();
    let outside = Palette::of(Theme::Dark).background;
    for y in 0..image.height() {
        for x in (0..OUTER).chain(MIN_WIDTH - OUTER..MIN_WIDTH) {
            assert_eq!(pixel(&image, x, y), outside);
        }
    }
}

fn crc_reference(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 != 0 { 0xedb8_8320 } else { 0 };
        }
    }
    !crc
}

// Decode the specific stored-DEFLATE PNG format independently enough to check
// chunk CRC, zlib header, block complement, Adler checksum and scanline bytes.
fn decode(png: &[u8]) -> (u32, u32, Vec<u8>) {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let mut at = 8;
    let mut dimensions = (0, 0);
    let mut zlib = Vec::new();
    let mut end = false;
    while at < png.len() {
        let length = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
        let kind = &png[at + 4..at + 8];
        let payload = &png[at + 8..at + 8 + length];
        let crc = u32::from_be_bytes(png[at + 8 + length..at + 12 + length].try_into().unwrap());
        assert_eq!(crc, crc_reference(&png[at + 4..at + 8 + length]));
        match kind {
            b"IHDR" => {
                dimensions = (
                    u32::from_be_bytes(payload[..4].try_into().unwrap()),
                    u32::from_be_bytes(payload[4..8].try_into().unwrap()),
                );
                assert_eq!(&payload[8..], &[8, 6, 0, 0, 0]);
            }
            b"IDAT" => zlib.extend_from_slice(payload),
            b"IEND" => {
                assert!(payload.is_empty());
                end = true;
            }
            _ => panic!("unexpected metadata chunk"),
        }
        at += 12 + length;
        if end {
            break;
        }
    }
    assert!(end && at == png.len());
    assert_eq!(&zlib[..2], &[0x78, 0x01]);
    let mut at = 2;
    let mut raw = Vec::new();
    loop {
        let final_block = zlib[at];
        assert!(matches!(final_block, 0 | 1));
        let len = u16::from_le_bytes(zlib[at + 1..at + 3].try_into().unwrap());
        let inverse = u16::from_le_bytes(zlib[at + 3..at + 5].try_into().unwrap());
        assert_eq!(len, !inverse);
        at += 5;
        raw.extend_from_slice(&zlib[at..at + usize::from(len)]);
        at += usize::from(len);
        if final_block == 1 {
            break;
        }
    }
    let (a, b) = raw.iter().fold((1u32, 0u32), |(a, b), byte| {
        let a = (a + u32::from(*byte)) % 65_521;
        (a, (b + a) % 65_521)
    });
    assert_eq!(
        u32::from_be_bytes(zlib[at..].try_into().unwrap()),
        (b << 16) | a
    );
    let mut rgba = Vec::new();
    for scanline in raw.chunks_exact(dimensions.0 as usize * 4 + 1) {
        assert_eq!(scanline[0], 0);
        rgba.extend_from_slice(&scanline[1..]);
    }
    assert_eq!(rgba.len(), (dimensions.0 * dimensions.1 * 4) as usize);
    (dimensions.0, dimensions.1, rgba)
}

#[test]
fn png_is_exactly_the_preview_across_many_blocks_without_identity_chunks() {
    let rows = [
        row(3, "Обычное сообщение", false),
        row(2, "A different message\nwith wrapping", true),
        row(5, "Unicode 👋", false),
    ];
    let options = Options {
        transparent: true,
        ..Options::default()
    };
    let mut font = FixtureFont::default();
    let preview = render_preview(&selected(&rows), options, &mut font).unwrap();
    let png = render_png(&selected(&rows), options, &mut FixtureFont::default()).unwrap();
    assert!(png.len() > 2 * 65_535);
    let (w, h, rgba) = decode(&png);
    assert_eq!((w, h), (preview.width(), preview.height()));
    assert_eq!(rgba, preview.rgba());
    assert_eq!(rgba, preview.into_rgba());
}
