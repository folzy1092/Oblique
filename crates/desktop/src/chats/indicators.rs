// SPDX-License-Identifier: GPL-3.0-or-later
//! Non-interactive decorations for the active composer and visible history.
use super::ticks;
use crate::{message_shot, theme::Palette};
use eframe::egui::{
    self, Align2, Color32, FontId, Galley, Margin, Painter, Pos2, Rect, Stroke, Ui, pos2, vec2,
};
use std::sync::Arc;

pub(crate) const TEXT_LIMIT: usize = 4096;
pub(super) const EDITED: &str = "изм. ";
const INSET: i8 = 12;

pub(super) fn composer_padding(p: Palette) -> Margin {
    // Reserve a fixed gutter outside the scrolling editor. Growing from
    // one to four digits must not rewrap the draft or move the send button.
    let mut padding = Margin::same(INSET);
    if p.chars_counter {
        padding.right += 48;
    }
    padding
}

pub(crate) fn excess(draft: &str) -> usize {
    // MawGram's ComputeRealUnicodeCharactersCount counts Unicode scalars.
    // The transport checks UTF-16 units, which can overflow the limit even
    // when egui's scalar-based char_limit accepted the whole draft.
    if draft.len() > TEXT_LIMIT {
        draft.encode_utf16().count().saturating_sub(TEXT_LIMIT)
    } else {
        0
    }
}

pub(crate) fn count_label(
    ui: &Ui,
    editor: egui::Id,
    draft: &str,
    excess: usize,
    p: Palette,
) -> Option<(String, egui::Color32)> {
    if excess > 0 {
        ui.ctx().accesskit_node_builder(editor, |node| {
            node.set_description(format!("Превышение лимита в единицах UTF-16 — {excess}"));
        });
        Some((format!("−{excess}"), p.danger))
    } else if p.chars_counter && !draft.is_empty() {
        let count = draft.chars().count();
        ui.ctx().accesskit_node_builder(editor, |node| {
            node.set_description(format!("Количество символов — {count}"));
        });
        Some((count.to_string(), p.muted))
    } else {
        None
    }
}

pub(super) fn paint_count(ui: &Ui, frame: Rect, editor: egui::Id, draft: &str, p: Palette) {
    if !p.chars_counter {
        return;
    }
    let Some((label, color)) = count_label(ui, editor, draft, excess(draft), p) else {
        return;
    };
    ui.painter().text(
        frame.right_center() - vec2(f32::from(INSET), 0.),
        Align2::RIGHT_CENTER,
        label,
        FontId::proportional(12.),
        color,
    );
}

pub(super) fn paint_stamp(ui: &Ui, bubble: Rect, stamp: Stamp, p: Palette) {
    // Always measure the original text stamp for wrapping and row heights.
    // Switching to a pencil only affects the final paint of an edited row.
    let right = pos2(bubble.right() - 11., bubble.bottom() - 23.);
    self::stamp(&ui.painter_at(bubble), right, stamp, p.edited_icon, p.muted);
}

/// The time of a message, and whether others have read it.
pub(super) type Stamp = (Arc<Galley>, Option<bool>);

/// The pencil and the gap after it.
const PENCIL: f32 = 14.;

/// How much less room the pencil takes than the word for an edited message.
pub(super) fn narrower(painter: &Painter, stamp: &Galley, icon: bool) -> f32 {
    let Some(clock) = stamp.text().strip_prefix(EDITED).filter(|_| icon) else {
        return 0.;
    };
    let font = FontId::proportional(11.5);
    let clock = painter.layout_no_wrap(clock.to_owned(), font, Color32::WHITE);
    (stamp.size().x - clock.size().x - PENCIL).max(0.)
}

pub(super) fn stamp(painter: &Painter, right: Pos2, stamp: Stamp, icon: bool, ink: Color32) {
    let (stamp, ticks) = stamp;
    let mut right = right;
    if let Some(read) = ticks {
        ticks::paint(painter, right + vec2(0., stamp.size().y / 2.), read, ink);
        right.x -= ticks::ROOM;
    }
    if icon && let Some(clock) = stamp.text().strip_prefix(EDITED) {
        let bounds = painter.text(
            right,
            Align2::RIGHT_TOP,
            clock,
            FontId::proportional(11.5),
            ink,
        );
        // A small vector pencil avoids emoji substitution and missing glyphs.
        let center = bounds.left_center() - vec2(8.5, 0.);
        let point = |[x, y]: [f32; 2]| center + vec2(x, y);
        painter.add(egui::Shape::convex_polygon(
            message_shot::PENCIL.map(point).to_vec(),
            ink,
            Stroke::NONE,
        ));
        let (ends, width) = message_shot::ERASER;
        painter.line_segment(ends.map(point), Stroke::new(width, ink));
    } else {
        let origin = right - vec2(stamp.size().x, 0.);
        painter.galley_with_override_text_color(origin, stamp, ink);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chat_keys, chats,
        model::{Model, fixture},
        profile::Settings,
        theme::Theme,
    };
    use egui::{Context, Pos2, Shape, epaint::ClippedShape};
    use oblique_telegram::{AccountId, PeerId, Scope};

    const PEER: PeerId = PeerId(1);

    fn model() -> Model {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 2, 2);
        m.timelines.get_mut(&PEER).unwrap().passive = true;
        m
    }

    fn render(ctx: &Context, m: &mut Model, theme: Theme, width: f32) -> egui::FullOutput {
        let input = egui::RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 700.))),
            ..Default::default()
        };
        let mut settings = Settings {
            theme,
            ..Default::default()
        };
        let mut wallpaper = Default::default();
        ctx.run_ui(input, |ui| {
            let palette = theme.palette(false);
            palette.apply(ui);
            chats::render(ui, m, &mut settings, palette, &mut wallpaper);
        })
    }

    fn draw(ctx: &Context, m: &mut Model, theme: Theme, width: f32) -> Vec<ClippedShape> {
        let mut output = render(ctx, m, theme, width);
        let shapes = std::mem::take(&mut output.shapes);
        output.drop_without_applying_deltas();
        shapes
    }

    #[test]
    fn existing_accessibility_nodes_describe_count_and_edit_without_extra_focus_targets() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut m = model();
        m.timelines.get_mut(&PEER).unwrap().rows[0].edited = true;
        m.drafts.insert(PEER.0, "a👋".into());
        let id = chat_keys::composer_id(m.scope, PEER).accesskit_id();
        for enabled in [true, false] {
            let theme = Theme {
                chars_counter: enabled,
                edited_icon: enabled,
                ..Default::default()
            };
            let frame = render(&ctx, &mut m, theme, 330.);
            let nodes = &frame
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes;
            let editor = &nodes.iter().find(|(key, _)| *key == id).unwrap().1;
            assert_eq!(
                editor.description(),
                enabled.then_some("Количество символов — 2")
            );
            assert_eq!(
                nodes
                    .iter()
                    .filter(|(_, node)| node.description() == Some("Сообщение изменено"))
                    .count(),
                1
            );
            frame.drop_without_applying_deltas();
        }
        assert!(m.timelines[&PEER].passive && m.commands.is_empty());
    }

    fn label(shapes: &[ClippedShape], value: &str) -> Option<Rect> {
        shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == value => Some(t.visual_bounding_rect()),
            _ => None,
        })
    }

    #[test]
    fn counter_matches_unicode_and_transport_limits_inside_a_narrow_composer() {
        let ctx = Context::default();
        let mut m = model();
        let mut theme = Theme::default();
        let id = chat_keys::composer_id(m.scope, PEER);
        let empty = draw(&ctx, &mut m, theme, 320.);
        assert!(label(&empty, "0").is_none());
        for (text, expected) in [
            ("я\n👋e\u{301}".into(), "5"),
            ("а".repeat(TEXT_LIMIT), "4096"),
            ("🙃".repeat(2048), "2048"),
            ("🙃".repeat(2049), "−2"),
            ("🙃".repeat(TEXT_LIMIT), "−4096"),
        ] {
            m.drafts.insert(PEER.0, text);
            let frame = draw(&ctx, &mut m, theme, 320.);
            let count = label(&frame, expected).unwrap();
            let editor = ctx.read_response(id).unwrap().rect;
            assert!(
                count.left() > editor.right(),
                "{expected}: {count:?} {editor:?}"
            );
            assert!(count.right() < 320. - 43. - 9.);
            assert!((0.0..700.).contains(&count.center().y));
        }
        theme.chars_counter = false;
        assert!(label(&draw(&ctx, &mut m, theme, 320.), "−4096").is_none());
        assert!(m.timelines[&PEER].passive && m.commands.is_empty());
    }

    #[test]
    fn split_composers_count_their_live_buffers_independently() {
        let ctx = Context::default();
        let mut m = model();
        let other = PeerId(2);
        m.split_pick = true;
        m.open(other);
        fixture::populate(&mut m, other, 2);
        m.timelines.get_mut(&other).unwrap().passive = true;
        m.commands.clear();
        m.drafts.insert(PEER.0, "Привет".into());
        m.drafts.insert(other.0, "saved".into());
        m.update_composer(&ctx, other, "pin=0000".into());
        assert!(m.guard.transient(other));
        let frame = draw(&ctx, &mut m, Theme::default(), 1440.);
        let left = label(&frame, "6").unwrap();
        let right = label(&frame, "8").unwrap();
        assert!(left.right() < right.left());
        assert!(label(&frame, "5").is_none());
        assert_eq!(m.drafts[&other.0], "saved");
        assert!(m.timelines.values().all(|t| t.passive) && m.commands.is_empty());
    }

    #[test]
    fn pencil_replaces_only_the_edited_prefix_without_reflow_or_reads() {
        let ctx = Context::default();
        let mut m = model();
        let t = m.timelines.get_mut(&PEER).unwrap();
        t.rows[0].edited = true;
        t.rows[0].text = "Ширина строки ".repeat(4);
        let text = t.rows[0].text.clone();
        let mut theme = Theme {
            seconds: true,
            edited_icon: false,
            ..Default::default()
        };
        let frame = draw(&ctx, &mut m, theme, 330.);
        let edited = frame
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) => t.galley.text().strip_prefix(EDITED),
                _ => None,
            })
            .unwrap();
        assert_eq!(edited.len(), 8);
        let before = m.timelines[&PEER].heights.top(2);
        theme.edited_icon = true;
        let icons = draw(&ctx, &mut m, theme, 330.);
        assert_eq!(before, m.timelines[&PEER].heights.top(2));
        let clock = label(&icons, edited).unwrap();
        let body = label(&icons, &text).unwrap();
        let pencil = icons
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Path(path) if path.closed && path.points.len() == 5 => {
                    Some(Rect::from_points(&path.points))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(pencil.len(), 1);
        assert!(body.right() < pencil[0].left() && pencil[0].right() < clock.left());
        assert!(clock.y_range().contains(pencil[0].center().y));
        assert!(label(&icons, &format!("{EDITED}{edited}")).is_none());
        assert!(m.timelines[&PEER].passive && m.commands.is_empty());
    }
}
