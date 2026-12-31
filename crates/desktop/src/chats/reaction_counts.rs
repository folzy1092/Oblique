// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only totals for ordinary messages in a direct conversation.
use crate::theme::Palette;
use eframe::egui::{Event, FontId, Galley, Pos2, Rect, Ui, pos2, vec2};
use oblique_telegram::Message;
use std::sync::Arc;

struct Chip {
    rect: Rect,
    text: Arc<Galley>,
    name: &'static str,
    count: i32,
}

pub(super) struct Strip {
    chips: Vec<Chip>,
    pub(super) height: f32,
}

fn name(key: &str) -> Option<&'static str> {
    Some(match key {
        "👍" => "Нравится",
        "👎" => "Не нравится",
        "❤️" => "Сердце",
        "🔥" => "Огонь",
        "🥰" => "Восторг",
        "👏" => "Браво",
        "😁" => "Улыбка",
        "🤔" => "Думаю",
        _ => return None,
    })
}

impl Strip {
    pub(super) fn layout(
        ui: &Ui,
        row: &Message,
        counts: &[(&str, i32)],
        width: f32,
        p: Palette,
    ) -> Option<Self> {
        if counts.is_empty()
            || row.id.0 <= 0
            || row.date <= 0
            || !row.text_kind.ordinary()
            || row.document.is_some()
            || row.text.trim().is_empty()
        {
            return None;
        }

        const GAP: f32 = 3.;
        let mut chips = Vec::with_capacity(counts.len());
        let mut x = 0.;
        let mut y = GAP;
        let mut height = 0_f32;
        let font = FontId::proportional(13.);
        ui.fonts_mut(|fonts| {
            for &(key, count) in counts {
                let Some(name) = name(key) else { continue };
                if !(1..=2).contains(&count) {
                    continue;
                }
                // A monochrome font may contain the heart but no variation selector.
                let symbol = key.trim_end_matches('\u{fe0f}');
                let label = if fonts.has_glyphs(&font, symbol) {
                    symbol
                } else {
                    name
                };
                let text = fonts.layout_no_wrap(format!("{label} {count}"), font.clone(), p.text);
                let size = text.size().ceil() + vec2(14., 6.);
                if x > 0. && x + size.x > width {
                    x = 0.;
                    y = height + GAP;
                }
                let rect = Rect::from_min_size(pos2(x, y), size);
                height = height.max(rect.bottom());
                x = rect.right() + GAP;
                chips.push(Chip {
                    rect,
                    text,
                    name,
                    count,
                });
            }
        });
        if super::portraits::own(row) {
            // Right-align each line without reversing the server's display order.
            for line in chips.chunk_by_mut(|a, b| a.rect.top() == b.rect.top()) {
                let right = line.last()?.rect.right();
                for chip in line {
                    chip.rect = chip.rect.translate(vec2(-right, 0.));
                }
            }
        }
        (!chips.is_empty()).then_some(Self { chips, height })
    }

    pub(super) fn paint(&self, ui: &Ui, origin: Pos2, visible: Rect, p: Palette) {
        let painter = ui.painter_at(visible);
        for chip in &self.chips {
            let rect = chip.rect.translate(origin.to_vec2());
            if rect.intersects(visible) {
                painter.rect_filled(rect, 10., p.high);
                painter.galley(rect.min + vec2(7., 3.), chip.text.clone(), p.text);
            }
        }
    }

    // A click on a passive counter should not unlock read receipts.
    // Scrolling still counts as deliberate navigation, even over a chip.
    pub(super) fn pressed(&self, ui: &Ui, origin: Pos2, visible: Rect) -> bool {
        ui.input(|i| {
            i.pointer.any_pressed()
                && !i
                    .events
                    .iter()
                    .any(|e| matches!(e, Event::MouseWheel { .. }))
                && i.pointer.interact_pos().is_some_and(|pos| {
                    visible.contains(pos)
                        && self
                            .chips
                            .iter()
                            .any(|chip| chip.rect.contains(pos - origin.to_vec2()))
                })
        })
    }

    pub(super) fn description(&self, edited: bool) -> String {
        use std::fmt::Write as _;
        let mut description = if edited {
            "Сообщение изменено. Реакции"
        } else {
            "Реакции"
        }
        .to_owned();
        for chip in &self.chips {
            let _ = write!(description, ". {} — {}", chip.name, chip.count);
        }
        description
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chats::history,
        model::{Model, fixture},
        theme::Theme,
    };
    use eframe::egui::{Context, FontDefinitions, FontFamily, PointerButton, RawInput, Shape};
    use oblique_telegram::{AccountId, GroupInfo, MessageId, PeerId, Scope, TextKind};

    const PEER: PeerId = PeerId(1);
    const ALL: &[(&str, i32)] = &[
        ("👍", 1),
        ("👎", 2),
        ("❤️", 1),
        ("🔥", 1),
        ("🥰", 2),
        ("👏", 1),
        ("😁", 2),
        ("🤔", 2),
    ];

    fn chat() -> (Context, Model) {
        let ctx = Context::default();
        // Keep only the primary UI font to exercise missing emoji.
        let mut fonts = FontDefinitions::default();
        fonts
            .families
            .get_mut(&FontFamily::Proportional)
            .unwrap()
            .truncate(1);
        ctx.set_fonts(fonts);
        let mut model = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut model, 2, 2);
        model.timelines.get_mut(&PEER).unwrap().passive = true;
        (ctx, model)
    }

    fn draw(
        ctx: &Context,
        model: &mut Model,
        width: f32,
        events: Vec<Event>,
    ) -> Vec<(String, Rect)> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 480.))),
            focused: true,
            events,
            ..Default::default()
        };
        let frame = ctx.run_ui(input, |ui| {
            let theme = Theme::default();
            let p = theme.palette(false);
            p.apply(ui);
            history(ui, model, PEER, p, theme);
        });
        let labels = frame
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some((t.galley.text().to_owned(), crate::text_layout_bounds(t))),
                _ => None,
            })
            .collect();
        frame.drop_without_applying_deltas();
        assert!(model.commands.is_empty());
        labels
    }

    fn bounds(labels: &[(String, Rect)], text: &str) -> Rect {
        labels.iter().find(|(label, _)| label == text).unwrap().1
    }

    #[test]
    fn narrow_history_wraps_without_moving_the_body_and_remeasures_on_clear() {
        let (ctx, mut model) = chat();
        let width = 240.;
        let before = draw(&ctx, &mut model, width, vec![]);
        let t = model.timelines.get_mut(&PEER).unwrap();
        let body = t.rows[0].text.clone();
        let next = t.rows[1].text.clone();
        let top = t.heights.top(1);
        assert!(t.set_reaction_counts(MessageId(1), ALL.to_vec()));
        let painted = draw(&ctx, &mut model, width, vec![]);
        let first = bounds(&painted, "Нравится 1");
        let last = bounds(&painted, "Думаю 2");
        assert_eq!(bounds(&before, &body), bounds(&painted, &body));
        assert!(bounds(&painted, &body).bottom() < first.top());
        assert!(first.bottom() < last.top());
        assert!(last.bottom() < bounds(&painted, &next).top());
        let delta = model.timelines[&PEER].heights.top(1) - top;
        assert_eq!(
            delta,
            bounds(&painted, &next).top() - bounds(&before, &next).top()
        );
        let chips: Vec<_> = painted
            .iter()
            .filter(|(s, _)| s.ends_with(" 1") || s.ends_with(" 2"))
            .collect();
        assert_eq!(chips.len(), ALL.len());
        for (i, (_, rect)) in chips.iter().enumerate() {
            assert!(rect.left() > 0. && rect.right() < width);
            assert!(chips[..i].iter().all(|(_, other)| !other.intersects(*rect)));
        }
        let t = model.timelines.get_mut(&PEER).unwrap();
        assert!(t.set_reaction_counts(MessageId(1), vec![]));
        assert_eq!(draw(&ctx, &mut model, width, vec![]), before);
        assert_eq!(model.timelines[&PEER].heights.top(1), top);
    }

    #[test]
    fn restored_tail_paints_counters_without_acknowledging_the_hidden_body() {
        let (ctx, mut model) = chat();
        let t = model.timelines.get_mut(&PEER).unwrap();
        let body = t.rows[0].text.clone();
        t.rows[1].text = "Ещё одна строка.\n".repeat(50);
        assert!(t.set_reaction_counts(MessageId(1), ALL.to_vec()));
        draw(&ctx, &mut model, 240., vec![]);
        let t = model.timelines.get_mut(&PEER).unwrap();
        let offset = t.heights.top(1) - 22.;
        t.anchor = Some((MessageId(1), offset));
        t.at_bottom = false;
        t.restore = true;
        t.passive = false;
        let tail = draw(&ctx, &mut model, 240., vec![]);
        assert!(!tail.iter().any(|(s, _)| *s == body));
        assert!(tail.iter().any(|(s, _)| s == "Думаю 2"));

        let t = model.timelines.get_mut(&PEER).unwrap();
        t.passive = true;
        assert!(t.set_reaction_counts(MessageId(1), vec![]));
        draw(&ctx, &mut model, 240., vec![]);
        draw(&ctx, &mut model, 240., vec![]);
        let t = &model.timelines[&PEER];
        let (id, restored) = t.anchor.unwrap();
        assert_eq!(id, MessageId(1));
        assert!(restored < t.heights.top(1) && restored < offset);
        assert!(!t.restore);
    }

    #[test]
    fn passive_chips_do_not_dispatch_or_claim_bubble_clicks() {
        let (ctx, mut model) = chat();
        let t = model.timelines.get_mut(&PEER).unwrap();
        for id in [1, 2] {
            assert!(t.set_reaction_counts(MessageId(id), vec![("🥰", id)]));
        }
        draw(&ctx, &mut model, 420., vec![]);
        let labels = draw(&ctx, &mut model, 420., vec![]);
        let incoming = bounds(&labels, "Восторг 1");
        let outgoing = bounds(&labels, "Восторг 2");
        assert!(incoming.right() < outgoing.left());
        for rect in [incoming, outgoing] {
            let pos = rect.center();
            for button in [
                PointerButton::Primary,
                PointerButton::Primary,
                PointerButton::Secondary,
            ] {
                let click = |pressed| Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Default::default(),
                };
                draw(
                    &ctx,
                    &mut model,
                    420.,
                    vec![Event::PointerMoved(pos), click(true)],
                );
                let after = draw(&ctx, &mut model, 420., vec![click(false)]);
                assert_eq!(after, labels);
                assert!(model.timelines[&PEER].passive);
                assert!(model.replies.is_empty() && model.change.is_none());
            }
        }
    }

    #[test]
    fn stale_reactions_are_hidden_for_non_plain_rows_and_unavailable_dialogs() {
        let (ctx, mut model) = chat();
        let t = model.timelines.get_mut(&PEER).unwrap();
        assert!(t.set_reaction_counts(MessageId(1), vec![("🥰", 2)]));
        let visible = |m: &mut Model| {
            draw(&ctx, m, 420., vec![])
                .iter()
                .any(|(s, _)| s == "Восторг 2")
        };
        assert!(visible(&mut model));
        for kind in [TextKind::Acknowledged, TextKind::Other] {
            model.timelines.get_mut(&PEER).unwrap().rows[0].text_kind = kind;
            assert!(!visible(&mut model));
        }
        model.timelines.get_mut(&PEER).unwrap().rows[0].text_kind = TextKind::Plain;
        model.primary = None;
        assert!(!visible(&mut model));
        model.primary = Some(PEER);
        model.dialogs[model.indices[&PEER]].group = Some(Arc::new(GroupInfo::Partial));
        assert!(!visible(&mut model));
    }
}
