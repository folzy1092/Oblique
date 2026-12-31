// SPDX-License-Identifier: GPL-3.0-or-later
//! Passive inline button labels with bounded, non-executable tooltip text.
//! The caller owns authorization, visible row identity, and row hit folding.
//! Nothing here sends a command, opens a URL, copies text or remembers a hover.
use crate::theme::Palette;
use eframe::egui::{self, FontId, Galley, Id, Pos2, Rect, Sense, Ui, pos2, vec2};
use oblique_telegram::inline_buttons::{Effect, Keyboard};
use std::sync::Arc;

const GAP: f32 = 3.;
const HEIGHT: f32 = 28.;
const MIN_WIDTH: f32 = 42.;

fn description(effect: &Effect) -> String {
    match effect {
        Effect::WebLink { target, redacted } => {
            if *redacted {
                format!("Ссылка: {target}\nЧасть адреса скрыта")
            } else {
                format!("Ссылка: {target}")
            }
        }
        Effect::HiddenLink => "Ссылка скрыта: нестандартный или чувствительный адрес".into(),
        Effect::CallbackCommand(command) => format!("Запрос боту: {command}"),
        Effect::HiddenCallback => "Запрос боту: значение скрыто".into(),
        Effect::Authorization => "Авторизация: данные скрыты".into(),
        Effect::MiniApp => "Мини-приложение: адрес скрыт".into(),
        Effect::InlineQuery => "Встроенный поиск бота".into(),
        Effect::Copy => "Копирование текста: значение скрыто".into(),
        Effect::Game => "Запуск игры".into(),
        Effect::Payment => "Оплата".into(),
        Effect::UserProfile => "Открытие профиля".into(),
        Effect::Disabled => "Недоступная кнопка".into(),
    }
}

struct Chip {
    rect: Rect,
    text: Arc<Galley>,
    row: usize,
    column: usize,
}

pub(super) struct Strip {
    chips: Vec<Chip>,
    pub(super) height: f32,
    partial: bool,
}

impl Strip {
    /// Measure from the same existing message bubble width; wrap only if a
    /// server row cannot fit the compact width. Layout holds glyphs and local
    /// indices only, never URL/callback payloads. Parent must use the current
    /// row keyboard at paint time, not one captured in a prior layout pass.
    pub(super) fn layout(ui: &Ui, keyboard: &Keyboard, width: f32, p: Palette) -> Option<Self> {
        if !width.is_finite() || width < MIN_WIDTH {
            return None;
        }
        let max_columns = ((width + GAP) / (MIN_WIDTH + GAP)).floor().max(1.) as usize;
        let mut chips = Vec::new();
        let mut y = GAP;
        for (row, buttons) in keyboard.rows().iter().enumerate() {
            for (chunk, values) in buttons.chunks(max_columns).enumerate() {
                let w =
                    (width - GAP * (values.len().saturating_sub(1) as f32)) / values.len() as f32;
                for (i, button) in values.iter().enumerate() {
                    let rect = Rect::from_min_size(pos2(i as f32 * (w + GAP), y), vec2(w, HEIGHT));
                    let text = ui.painter().layout_no_wrap(
                        button.label().to_owned(),
                        FontId::proportional(13.),
                        p.text,
                    );
                    chips.push(Chip {
                        rect,
                        text,
                        row,
                        column: chunk * max_columns + i,
                    });
                }
                y += HEIGHT + GAP;
            }
        }
        let partial = keyboard.partial();
        (!chips.is_empty()).then_some(Self {
            chips,
            height: y + if partial { 18. } else { 0. },
            partial,
        })
    }

    /// The caller must pass the currently admitted keyboard of the exact
    /// visible peer/message/scope, verified after raw focus/lock/streamer/
    /// access restrictions. IDs must include account generation, pane and row.
    /// No tooltip or label paint is permitted when the witness is absent.
    pub(super) fn paint(
        &self,
        ui: &Ui,
        keyboard: Option<&Keyboard>,
        origin: Pos2,
        visible: Rect,
        id: Id,
        p: Palette,
    ) {
        let Some(keyboard) = keyboard else {
            return;
        };
        let painter = ui.painter_at(visible);
        for chip in &self.chips {
            let Some(button) = keyboard
                .rows()
                .get(chip.row)
                .and_then(|row| row.get(chip.column))
            else {
                continue;
            };
            let rect = chip.rect.translate(origin.to_vec2());
            let hit = rect.intersect(visible);
            if !hit.is_positive() || chip.text.text() != button.label() {
                continue;
            }
            painter.rect_filled(rect, p.round.min(9), p.high);
            let text_area = rect.shrink2(vec2(5., 2.)).intersect(visible);
            if text_area.is_positive() {
                let text = chip.text.clone();
                let x = rect.center().x - text.size().x / 2.;
                let y = rect.center().y - text.size().y / 2.;
                ui.painter_at(text_area)
                    .galley(pos2(x.max(text_area.left()), y), text, p.text);
            }
            // Focusable without clicks: keyboard users can inspect, but Space,
            // Enter, a mouse click and a hover never execute the button.
            let response = ui.interact(
                hit,
                id.with((chip.row, chip.column)),
                Sense::focusable_noninteractive(),
            );
            response
                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, button.label()));
            let focused = response.has_focus();
            let hovered = response.hovered()
                && ui.input(|i| i.pointer.hover_pos().is_some_and(|pos| hit.contains(pos)));
            if hovered || focused {
                let tip = description(button.effect());
                let tip = format!("{tip}\nДействие пока недоступно");
                // Render only from this frame's witness; no persistent app
                // tooltip string or target is retained.
                if focused {
                    response.show_tooltip_text(tip);
                } else {
                    response.on_hover_text(tip);
                }
            }
        }
        if self.partial && keyboard.partial() {
            let top = origin.y + self.height - 18.;
            painter.text(
                pos2(origin.x, top),
                egui::Align2::LEFT_TOP,
                "Часть кнопок не показана",
                FontId::proportional(11.),
                p.muted,
            );
        }
    }

    /// The history uses this to consume passive pointer presses without
    /// selection/read receipts underneath the inspection surface.
    pub(super) fn pressed(&self, ui: &Ui, origin: Pos2, visible: Rect) -> bool {
        ui.input(|i| {
            i.pointer.any_pressed()
                && !i
                    .events
                    .iter()
                    .any(|e| matches!(e, egui::Event::MouseWheel { .. }))
                && i.pointer.interact_pos().is_some_and(|pos| {
                    visible.contains(pos)
                        && self
                            .chips
                            .iter()
                            .any(|c| c.rect.translate(origin.to_vec2()).contains(pos))
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn descriptions_do_not_invent_underlying_requests() {
        assert_eq!(
            description(&Effect::CallbackCommand("menu:next".into())),
            "Запрос боту: menu:next"
        );
        assert_eq!(
            description(&Effect::Authorization),
            "Авторизация: данные скрыты"
        );
        assert_eq!(
            description(&Effect::MiniApp),
            "Мини-приложение: адрес скрыт"
        );
        assert_eq!(
            description(&Effect::WebLink {
                target: "https://example.test".into(),
                redacted: true
            }),
            "Ссылка: https://example.test\nЧасть адреса скрыта"
        );
    }

    #[cfg(feature = "lab")]
    #[test]
    fn layout_is_bounded_and_absent_witness_paints_nothing() {
        let ctx = egui::Context::default();
        let k = Keyboard::lab();
        let p = crate::theme::Theme::default().palette(false);
        for width in [60., 200.] {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(360., 480.))),
                    ..Default::default()
                },
                |ui| {
                    let strip = Strip::layout(ui, &k, width, p).unwrap();
                    assert_eq!(strip.chips.len(), 2);
                    assert!(
                        strip
                            .chips
                            .iter()
                            .all(|c| c.rect.right() <= width + 0.001 && c.rect.left() >= 0.)
                    );
                    assert!(strip.height <= 2. * (HEIGHT + GAP) + GAP);
                    strip.paint(
                        ui,
                        None,
                        Pos2::ZERO,
                        Rect::from_min_size(Pos2::ZERO, vec2(width, 100.)),
                        Id::unique("fixture"),
                        p,
                    );
                },
            );
            assert!(!out.shapes.iter().any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().contains("Открыть") || t.galley.text().contains("Далее"))));
            out.textures_delta.clear();
        }
    }
}
