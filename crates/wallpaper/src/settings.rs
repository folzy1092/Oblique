// SPDX-License-Identifier: GPL-3.0-or-later
use super::{Effect, Wallpaper};
use egui::{
    Color32, CornerRadius, Image, Rect, Role, Sense, Stroke, StrokeKind, TextStyle, Ui, WidgetInfo,
    pos2, vec2,
};
use serde::{Deserialize, Serialize};

/// A validated preference. Serialized values use the legacy numeric style ids.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(from = "Stored")]
pub struct Settings {
    style: i8,
    fps: u32,
    resolution: u32,
    still: bool,
    /// Stop while another application is in front.
    #[serde(skip_serializing_if = "Clone::clone")]
    pause: bool,
    /// Limit the work without forgetting the chosen size and rate.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    lite: bool,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Stored {
    style: i64,
    fps: i64,
    resolution: i64,
    still: bool,
    pause: bool,
    lite: bool,
}

impl Default for Stored {
    fn default() -> Self {
        Self {
            style: 0,
            fps: 30,
            resolution: 1024,
            still: false,
            pause: true,
            lite: false,
        }
    }
}

impl From<Stored> for Settings {
    fn from(value: Stored) -> Self {
        Self {
            // Unrecognised imported styles must not activate another effect.
            style: if (-1..=6).contains(&value.style) {
                value.style as i8
            } else {
                0
            },
            fps: value.fps.clamp(10, 120) as u32,
            resolution: value.resolution.clamp(480, 1920) as u32,
            still: value.still,
            pause: value.pause,
            lite: value.lite,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Stored::default().into()
    }
}

impl Settings {
    pub const PAUSE: &str = "Останавливать фон, когда окно неактивно";
    pub const LITE: &str = "Облегчённый фон";

    /// Map maw_studio_bg_style, maw_studio_bg_fps and maw_studio_bg_res.
    pub fn from_legacy(style: i64, fps: i64, resolution: i64) -> Self {
        Stored {
            style,
            fps,
            resolution,
            ..Default::default()
        }
        .into()
    }

    pub fn is_active(self) -> bool {
        self.style != 0
    }

    /// -1 chooses a random effect once per session. 0 disables Studio.
    pub fn style(self) -> i8 {
        self.style
    }

    pub fn fps(self) -> u32 {
        self.fps
    }

    /// Maximum long edge in physical pixels.
    pub fn resolution(self) -> u32 {
        self.resolution
    }

    pub fn still(self) -> bool {
        self.still
    }

    pub fn set_still(&mut self, still: bool) {
        self.still = still;
    }

    pub fn pause(self) -> bool {
        self.pause
    }

    pub fn set_pause(&mut self, pause: bool) {
        self.pause = pause;
    }

    pub fn lite(self) -> bool {
        self.lite
    }

    pub fn set_lite(&mut self, lite: bool) {
        self.lite = lite;
    }

    /// The long edge and frame rate to use, as limited in maw_studio_bg.cpp.
    pub(super) fn limits(self) -> (u32, u32) {
        if self.lite {
            (self.resolution.min(720), self.fps.min(20))
        } else {
            (self.resolution, self.fps)
        }
    }

    /// The long edge of the still image drawn without a GPU. The light mode
    /// does not apply to it in maw_studio_bg.cpp.
    pub(super) fn still_edge(self) -> u32 {
        self.resolution.max(960)
    }

    pub(super) fn effect(self, random: Effect) -> Option<Effect> {
        match self.style {
            -1 => Some(random),
            1..=6 => Some(Effect::ALL[(self.style - 1) as usize]),
            _ => None,
        }
    }
}

impl Effect {
    fn title(self) -> &'static str {
        match self {
            Self::Ribbons => "Веерные ленты",
            Self::Silk => "Шёлковые нити",
            Self::Titanium => "Жидкий титан",
            Self::Caustics => "Стекло и каустики",
            Self::Velvet => "Бархатный рельеф",
            Self::Chromatic => "Хроматический шёлк",
        }
    }
}

impl Wallpaper {
    /// Returns true if any persisted field changed. The preview shares the
    /// renderer with the chat surface and is skipped when scrolled out of view.
    pub fn settings_ui(
        &mut self,
        ui: &mut Ui,
        settings: &mut Settings,
        accent: [u8; 3],
        dark: bool,
        motion: bool,
    ) -> bool {
        let before = *settings;
        let picker = ui.collapsing("Анимированные обои", |ui| {
            self.grid(ui, settings, accent, dark);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .selectable_value(&mut settings.style, -1, "Случайно")
                    .on_hover_text("Новые обои при каждом запуске")
                    .changed()
                {
                    self.random = Effect::random();
                }
                ui.selectable_value(&mut settings.style, 0, "Выкл.");
            });
            if !settings.is_active() {
                self.renderer.unload(ui.painter());
                self.fallback.clear();
                return;
            }
            let width = ui.available_width().max(1.);
            let preview = ui
                .allocate_exact_size(vec2(width, (width * 0.5).min(190.)), Sense::hover())
                .0;
            self.paint_region(
                &ui.painter().with_clip_rect(preview),
                preview,
                *settings,
                accent,
                dark,
                motion,
            );
            if settings.style == -1 {
                ui.weak(format!("Сейчас выбраны «{}»", self.random.title()));
            }
            ui.checkbox(&mut settings.lite, Settings::LITE)
                .on_hover_text(
                    "Не более 720 пикс. и 20 кадров/с. Выбранные ниже значения сохранятся.",
                );
            ui.label(format!(
                "Разрешение по длинной стороне до {} пикс.",
                settings.resolution
            ));
            ui.horizontal_wrapped(|ui| {
                for size in [640, 720, 1024, 1280, 1600] {
                    ui.selectable_value(&mut settings.resolution, size, size.to_string());
                }
            });
            let failed = self.software();
            if failed {
                ui.weak("Ускорение недоступно. Показан неподвижный фон.");
                if ui.button("Повторить с ускорением").clicked() {
                    self.retry();
                    ui.ctx().request_repaint();
                }
            } else if !motion {
                ui.weak("Анимация отключена в настройках оформления.");
            }
            ui.add_enabled_ui(motion && !failed, |ui| {
                ui.checkbox(&mut settings.still, "Неподвижный фон");
                ui.add_enabled_ui(!settings.still, |ui| {
                    ui.label(format!("Частота до {} кадров/с", settings.fps));
                    ui.horizontal_wrapped(|ui| {
                        for fps in [15, 24, 30, 45, 60] {
                            ui.selectable_value(&mut settings.fps, fps, fps.to_string());
                        }
                    });
                    ui.checkbox(&mut settings.pause, Settings::PAUSE);
                });
            });
        });
        if picker.fully_closed() {
            self.fallback.clear_picker();
        }
        before != *settings
    }

    fn grid(&mut self, ui: &mut Ui, settings: &mut Settings, accent: [u8; 3], dark: bool) {
        const GAP: f32 = 10.;
        let width = ui.available_width().max(1.);
        let cols = if width >= 350. {
            3
        } else if width >= 210. {
            2
        } else {
            1
        };
        let cell = vec2(((width + GAP) / cols as f32 - GAP).max(1.), 84.);
        let grid = Rect::from_min_size(
            ui.next_widget_position(),
            vec2(width, (cell.y + GAP) * (6 / cols) as f32),
        );
        let physical = cell * ui.ctx().pixels_per_point();
        let pixels = [
            (physical.x.round() as usize).clamp(64, 384),
            (physical.y.round() as usize).clamp(48, 256),
        ];
        let atlas =
            if ui.is_rect_visible(grid) && ui.input(|i| i.viewport().visible() != Some(false)) {
                self.fallback.picker(ui.ctx(), pixels, accent, dark)
            } else {
                None
            };
        let highlight = ui.visuals().selection.bg_fill;
        for (row, effects) in Effect::ALL.chunks(cols).enumerate() {
            if row != 0 {
                ui.add_space((GAP - ui.spacing().item_spacing.y).max(0.));
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                for (col, effect) in effects.iter().enumerate() {
                    let index = row * cols + col;
                    let style = index as i8 + 1;
                    let (rect, response) = ui.allocate_exact_size(cell, Sense::click());
                    let title = effect.title();
                    let selected = settings.style == style;
                    response.widget_info(|| {
                        WidgetInfo::selected(Role::Button, ui.is_enabled(), selected, title)
                    });
                    if response.clicked() {
                        settings.style = style;
                    }
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    if let Some(texture) = atlas {
                        // Half-texel inset prevents a neighbour bleeding into a tile.
                        let [w, h] = pixels.map(|v| v as f32);
                        let min = pos2((index % 3) as f32 / 3., (index / 3) as f32 / 2.);
                        let inset = vec2(0.5 / (3. * w), 0.5 / (2. * h));
                        let uv = Rect::from_min_max(min + inset, min + vec2(1. / 3., 0.5) - inset);
                        Image::new((texture, cell))
                            .uv(uv)
                            .corner_radius(12)
                            .paint_at(ui, rect);
                    } else {
                        ui.painter()
                            .rect_filled(rect, 12, ui.visuals().faint_bg_color);
                    }
                    let painter = ui.painter().with_clip_rect(rect);
                    let label = painter.layout(
                        title.into(),
                        TextStyle::Small.resolve(ui.style()),
                        Color32::WHITE,
                        (cell.x - 16.).max(1.),
                    );
                    let y = rect.bottom() - label.size().y - 6.;
                    painter.rect_filled(
                        rect.with_min_y(y - 4.),
                        CornerRadius {
                            nw: 0,
                            ne: 0,
                            sw: 12,
                            se: 12,
                        },
                        Color32::from_black_alpha(190),
                    );
                    painter.galley(pos2(rect.left() + 8., y), label, Color32::WHITE);
                    let random = settings.style == -1 && self.random == *effect;
                    let ring = if response.has_focus() {
                        Some(Stroke::new(3., ui.visuals().strong_text_color()))
                    } else if selected || random {
                        Some(Stroke::new(if selected { 2.5 } else { 1.5 }, highlight))
                    } else if response.hovered() {
                        Some(Stroke::new(1.5, Color32::from_white_alpha(140)))
                    } else {
                        None
                    };
                    if let Some(stroke) = ring {
                        painter.rect_stroke(rect, 12, stroke, StrokeKind::Inside);
                    }
                }
            });
        }
    }
}
