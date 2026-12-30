//! HSL roles adapted from mawwki/lib_ui 71a6895, ui/style/style_core.cpp.
//! Motion timing and Glass strokes follow MawGram 005e8da8,
//! extera/maw_motion.h and extera/maw_glass.cpp.
//! Copyright (c) 2014-2026 The Telegram Desktop Authors. GPL-3.0-or-later.
use eframe::egui::{self, Color32 as Color, RichText, Stroke};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Serialize, Deserialize, Default, Eq, PartialEq, Debug)]
pub enum Mode {
    Glass,
    #[default]
    Expressive,
    Base,
    Classic,
}

impl Mode {
    pub const ALL: [Self; 4] = [Self::Glass, Self::Expressive, Self::Base, Self::Classic];
    pub fn name(self) -> &'static str {
        match self {
            Self::Glass => "Glass + MD3E",
            Self::Expressive => "MD3E",
            Self::Base => "baseMD3",
            Self::Classic => "Telegram",
        }
    }
}

/// MawGram 005e8da8, HistoryInner::exteraDoubleAction. Preserve inactive
/// choices across a native save, including Edit on incoming messages.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum DoubleClick {
    #[default]
    Reply,
    Reaction,
    Edit,
    Copy,
    Forward,
    Disabled,
}

impl DoubleClick {
    pub fn from_legacy(value: i32) -> Self {
        match value {
            0 => Self::Reply,
            1 => Self::Reaction,
            2 => Self::Edit,
            3 => Self::Copy,
            4 => Self::Forward,
            _ => Self::Disabled,
        }
    }

    pub fn available(self, outgoing: bool) -> bool {
        match self {
            Self::Reply | Self::Copy | Self::Disabled => true,
            Self::Edit => outgoing,
            Self::Reaction | Self::Forward => false,
        }
    }

    pub fn label(self, outgoing: bool) -> &'static str {
        match self {
            Self::Reply => "Ответить",
            Self::Edit if outgoing => "Изменить",
            Self::Copy => "Копировать",
            Self::Disabled => "Отключено",
            Self::Edit => "Правка входящих недоступна",
            Self::Reaction => "Реакция недоступна",
            Self::Forward => "Пересылка недоступна",
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub mode: Mode,
    // A preset can change any one of three independent flags. Glass masks
    // MD3 and Base, and the Telegram mode masks Base. The visible mode alone
    // cannot reconstruct the other choices when a subsequent patch unmasks them.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub masked_md3_off: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub masked_base: bool,
    pub accent: [u8; 3],
    pub night: Option<bool>,
    pub opacity: u8,
    pub radius: u8,
    pub glass_border: bool,
    pub unified_background: bool,
    pub animations: bool,
    pub intensity: u8,
    pub speed: u8,
    /// Hover preference. Keep the serialized name from the first vault format.
    pub motion: bool,
    pub panel_opacity: u8,
    pub hide_avatars: bool,
    pub shape: u8,
    pub spin: bool,
    pub seconds: bool,
    pub chars_counter: bool,
    pub edited_icon: bool,
    pub double_click_incoming: DoubleClick,
    pub double_click_outgoing: DoubleClick,
    pub quick_names: bool,
    pub compact_rail: bool,
    pub navigation: crate::navigation::Navigation,
    pub rounded_selection: bool,
}
impl Default for Theme {
    fn default() -> Self {
        Self {
            mode: Mode::Expressive,
            masked_md3_off: false,
            masked_base: false,
            accent: [166, 151, 156],
            night: None,
            opacity: 78,
            radius: 18,
            glass_border: false,
            unified_background: true,
            animations: true,
            intensity: 2,
            speed: 100,
            motion: true,
            panel_opacity: 70,
            hide_avatars: false,
            shape: 1,
            spin: false,
            seconds: false,
            chars_counter: true,
            edited_icon: true,
            double_click_incoming: DoubleClick::Reply,
            double_click_outgoing: DoubleClick::Reply,
            quick_names: true,
            compact_rail: false,
            navigation: Default::default(),
            rounded_selection: true,
        }
    }
}
#[derive(Clone, Copy)]
pub struct Palette {
    pub surface: Color,
    pub low: Color,
    pub panel: Color,
    pub high: Color,
    pub highest: Color,
    pub primary: Color,
    pub on_primary: Color,
    pub selected: Color,
    pub secondary: Color,
    pub tertiary: Color,
    pub outline: Color,
    pub text: Color,
    pub muted: Color,
    pub danger: Color,
    pub round: u8,
    pub bubble: u8,
    pub expressive: bool,
    pub shape: u8,
    pub spin: bool,
    pub seconds: bool,
    pub chars_counter: bool,
    pub edited_icon: bool,
    pub dark: bool,
    pub motion: bool,
    pub hover: Option<Hover>,
    panel_border: Stroke,
    pub incoming_border: Stroke,
    pub outgoing_border: Stroke,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Hover {
    pub expressive: bool,
    pub speed: u8,
}

impl Hover {
    pub fn seconds(self, base_ms: f32) -> f32 {
        let scale = if self.expressive { 1.12 } else { 1. };
        (base_ms * scale * 100. / f32::from(self.speed.clamp(50, 180))).round() / 1000.
    }
}

fn hue_sat([r, g, b]: [u8; 3]) -> (f32, f32) {
    let [r, g, b] = [r, g, b].map(|c| c as f32 / 255.);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    if d == 0. {
        return (0.76, 0.);
    }
    let hue = if max == r {
        (g - b) / d
    } else if max == g {
        (b - r) / d + 2.
    } else {
        (r - g) / d + 4.
    };
    ((hue / 6.).rem_euclid(1.), d / (1. - (max + min - 1.).abs()))
}

fn hsl(h: f32, s: f32, l: f32) -> Color {
    let c = |n: f32| {
        let k = (n + h * 12.).rem_euclid(12.);
        ((l - s.clamp(0., 1.) * l.min(1. - l) * (k - 3.).min(9. - k).clamp(-1., 1.)) * 255.).round()
            as u8
    };
    Color::from_rgb(c(0.), c(8.), c(4.))
}
impl Theme {
    pub fn style_flags(self) -> (bool, bool, bool) {
        let glass = self.mode == Mode::Glass;
        let md3 = match self.mode {
            Mode::Glass => !self.masked_md3_off,
            Mode::Classic => false,
            _ => true,
        };
        let base = match self.mode {
            Mode::Glass | Mode::Classic => self.masked_base,
            Mode::Base => true,
            Mode::Expressive => false,
        };
        (glass, md3, base)
    }

    pub fn set_style_flags(&mut self, glass: bool, md3: bool, base: bool) {
        self.mode = if glass {
            Mode::Glass
        } else if !md3 {
            Mode::Classic
        } else if base {
            Mode::Base
        } else {
            Mode::Expressive
        };
        self.masked_md3_off = glass && !md3;
        self.masked_base = (glass || !md3) && base;
    }

    // Explicit native selections set all three flags, as in MawGram's
    // style picker. An unrelated sparse preset must leave them alone.
    pub fn select_mode(&mut self, mode: Mode) {
        self.set_style_flags(
            mode == Mode::Glass,
            mode != Mode::Classic,
            mode == Mode::Base,
        );
    }

    /// MawGram 0.7.0 MawGlass::ShouldUseAtmosphericWallpaper.
    pub fn atmospheric_background(self) -> bool {
        self.mode == Mode::Expressive || (self.mode == Mode::Glass && self.unified_background)
    }

    pub fn double_click(self, outgoing: bool) -> DoubleClick {
        if outgoing {
            self.double_click_outgoing
        } else {
            self.double_click_incoming
        }
    }

    pub fn double_click_controls(&mut self, ui: &mut egui::Ui) -> bool {
        let before = *self;
        for (title, outgoing, choice) in [
            ("Входящие сообщения", false, &mut self.double_click_incoming),
            ("Исходящие сообщения", true, &mut self.double_click_outgoing),
        ] {
            ui.strong(title);
            ui.horizontal_wrapped(|ui| {
                for action in [
                    DoubleClick::Reply,
                    DoubleClick::Edit,
                    DoubleClick::Copy,
                    DoubleClick::Disabled,
                ] {
                    if action.available(outgoing) {
                        let label = action.label(outgoing);
                        ui.selectable_value(choice, action, label)
                            .accessible_name(format!("{title} · {label}"));
                    }
                }
            });
            if !choice.available(outgoing) {
                ui.weak(format!(
                    "{}. Двойной щелчок ничего не сделает.",
                    choice.label(outgoing)
                ));
            }
        }
        ui.weak("Двойной щелчок действует только на обычные текстовые сообщения в чатах, где разрешено копирование. Команда «Копировать» помещает текст в системный буфер обмена.");
        before != *self
    }

    pub fn motion_enabled(self) -> bool {
        self.animations && self.intensity > 0
    }

    pub fn motion_controls(&mut self, ui: &mut egui::Ui) -> bool {
        let before = *self;
        let mut enabled = self.motion_enabled();
        if ui.checkbox(&mut enabled, "Анимации").changed() {
            self.animations = enabled;
            if enabled && self.intensity == 0 {
                self.intensity = 2;
            }
        }
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.intensity, 1, "Плавные");
                ui.selectable_value(&mut self.intensity, 2, "Выразительные");
            });
            ui.checkbox(&mut self.motion, "Анимация при наведении");
            ui.add_enabled(
                self.motion,
                egui::Slider::new(&mut self.speed, 50..=180)
                    .suffix(" %")
                    .text("Скорость наведения"),
            );
        });
        before != *self
    }

    pub fn palette(self, system_dark: bool) -> Palette {
        let dark = self.night.unwrap_or(system_dark);
        let motion = self.motion_enabled();
        let (h, s) = hue_sat(self.accent);
        let p = (s * 1.05 + 0.06).clamp(0.14, 0.72);
        let a = (s * 0.34 + 0.04).clamp(0.06, 0.24);
        let tones = if dark {
            [
                (a, 0.095),
                (a * 1.05, 0.125),
                (a * 1.10, 0.155),
                (a * 1.15, 0.195),
                (a * 1.2, 0.24),
            ]
        } else {
            [
                (a * 1.10, 0.965),
                (a * 1.18, 0.94),
                (a * 1.24, 0.912),
                (a * 1.30, 0.88),
                (a * 1.36, 0.845),
            ]
        };
        let [surface, low, panel, high, highest] = std::array::from_fn(|i| {
            let (sat, l) = tones[i];
            hsl(
                h,
                if dark {
                    sat
                } else {
                    sat.clamp(0.08 + 0.02 * i as f32, 0.32 + 0.04 * i as f32)
                },
                l,
            )
        });
        let mut pal = Palette {
            surface,
            low,
            panel,
            high,
            highest,
            primary: if dark {
                hsl(h, (p * 1.15).clamp(0.20, 0.78), 0.76)
            } else {
                hsl(h, (p * 1.12).clamp(0.22, 0.76), 0.44)
            },
            on_primary: if dark {
                hsl(h, p * 0.55, 0.14)
            } else {
                Color::WHITE
            },
            selected: if dark {
                hsl(h, (s * 0.8 + 0.08).clamp(0.14, 0.52), 0.27)
            } else {
                hsl(h, (s * 0.85 + 0.1).clamp(0.16, 0.58), 0.87)
            },
            secondary: if dark {
                hsl(h + 0.05, (s * 0.55 + 0.05).clamp(0.1, 0.36), 0.22)
            } else {
                hsl(h + 0.05, (s * 0.60 + 0.08).clamp(0.12, 0.44), 0.89)
            },
            tertiary: if dark {
                hsl(h + 0.1, (s * 0.65 + 0.06).clamp(0.12, 0.42), 0.24)
            } else {
                hsl(h + 0.1, (s * 0.68 + 0.08).clamp(0.14, 0.48), 0.88)
            },
            outline: hsl(h, a * 1.15, if dark { 0.46 } else { 0.52 }),
            text: hsl(h, a * 0.55, if dark { 0.97 } else { 0.10 }),
            muted: hsl(h, a * 0.75, if dark { 0.73 } else { 0.34 }),
            danger: if dark {
                Color::from_rgb(255, 183, 167)
            } else {
                Color::from_rgb(158, 53, 45)
            },
            round: match self.mode {
                Mode::Classic => 3,
                Mode::Base => 11,
                _ => 20,
            },
            bubble: self.radius.min(32),
            shape: self.shape.min(8),
            spin: self.spin && motion,
            seconds: self.seconds,
            chars_counter: self.chars_counter,
            edited_icon: self.edited_icon,
            expressive: matches!(self.mode, Mode::Glass | Mode::Expressive),
            dark,
            motion,
            hover: (motion && self.motion).then_some(Hover {
                expressive: self.intensity >= 2,
                speed: self.speed,
            }),
            panel_border: Stroke::NONE,
            incoming_border: Stroke::NONE,
            outgoing_border: Stroke::NONE,
        };
        if self.mode == Mode::Classic {
            pal.surface = if dark {
                Color::from_rgb(14, 22, 33)
            } else {
                Color::from_rgb(207, 226, 222)
            };
            pal.low = if dark {
                Color::from_rgb(23, 33, 43)
            } else {
                Color::WHITE
            };
            pal.panel = pal.low;
            pal.high = if dark {
                Color::from_rgb(36, 47, 61)
            } else {
                Color::from_gray(240)
            };
            pal.primary = if dark {
                Color::from_rgb(100, 181, 239)
            } else {
                Color::from_rgb(26, 114, 172)
            };
            pal.selected = if dark {
                Color::from_rgb(43, 82, 120)
            } else {
                Color::from_rgb(210, 234, 250)
            };
            pal.bubble = 9;
        }
        if self.mode == Mode::Glass {
            let alpha = (self.opacity.clamp(20, 100) as f32) / 100.;
            pal.panel = pal
                .panel
                .gamma_multiply(self.panel_opacity.clamp(15, 95) as f32 / 100.);
            pal.selected = pal.selected.gamma_multiply(alpha);
            pal.high = pal.high.gamma_multiply(alpha);
            if self.glass_border {
                let [r, g, b] = self
                    .accent
                    .map(|v| (u16::from(v) * 45 + 255 * 55) / 100)
                    .map(|v| v as u8);
                pal.panel_border =
                    Stroke::new(1., Color::from_white_alpha(if dark { 28 } else { 110 }));
                pal.incoming_border =
                    Stroke::new(1., Color::from_white_alpha(if dark { 36 } else { 125 }));
                pal.outgoing_border = Stroke::new(
                    1.,
                    Color::from_rgba_unmultiplied(r, g, b, if dark { 70 } else { 120 }),
                );
            }
        }
        pal
    }
}
impl Palette {
    pub fn panel_frame(self, padding: impl Into<egui::Margin>) -> egui::Frame {
        // The Glass edge occupies one point of the existing inset. It must
        // never change the editor width, header height or chat scroll anchor.
        egui::Frame::new()
            .fill(self.panel)
            .stroke(self.panel_border)
            .inner_margin(padding.into() - self.panel_border.width as i8)
    }

    pub fn apply(&self, ui: &mut egui::Ui) {
        let mut v = if self.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        v.override_text_color = Some(self.text);
        v.selection.bg_fill = self.selected;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1., self.outline);
        v.selection.stroke = Stroke::new(1., self.text);
        v.panel_fill = self.surface;
        v.window_fill = self.low;
        v.faint_bg_color = self.panel;
        v.extreme_bg_color = self.high;
        v.hyperlink_color = self.primary;
        v.widgets.inactive.bg_fill = self.high;
        v.widgets.inactive.weak_bg_fill = self.high;
        v.widgets.inactive.bg_stroke = Stroke::NONE;
        v.widgets.hovered.weak_bg_fill = self.highest;
        v.widgets.hovered.bg_stroke = Stroke::new(1., self.primary);
        v.widgets.active.weak_bg_fill = self.selected;
        ui.style_mut().visuals = v;
        ui.spacing_mut().interact_size.y = 30.;
        ui.spacing_mut().item_spacing = egui::vec2(8., 7.);
    }
    pub fn action(&self, ui: &mut egui::Ui, text: &str, primary: bool) -> egui::Response {
        let (color, fill) = if primary {
            (self.on_primary, self.primary)
        } else {
            (self.text, self.high)
        };
        ui.add_sized(
            [ui.available_width(), 44.],
            egui::Button::new(RichText::new(text).color(color).size(15.).strong())
                .fill(fill)
                .corner_radius(self.round)
                .stroke(Stroke::NONE),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click_control(
        controls: fn(&mut Theme, &mut egui::Ui) -> bool,
    ) -> impl Fn(&mut Theme, &str) -> bool {
        let ctx = egui::Context::default();
        move |theme: &mut Theme, label: &str| {
            let mut draw = |events| {
                let mut changed = false;
                let input = egui::RawInput {
                    events,
                    ..Default::default()
                };
                let frame = ctx.run_ui(input, |ui| changed |= controls(theme, ui));
                let center = frame
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == label => {
                            Some(t.visual_bounding_rect().center())
                        }
                        _ => None,
                    })
                    .unwrap();
                frame.drop_without_applying_deltas();
                (center, changed)
            };
            let pos = draw(vec![]).0;
            let button = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            };
            draw(vec![egui::Event::PointerMoved(pos), button(true)]);
            draw(vec![button(false)]).1
        }
    }

    #[test]
    fn double_click_accessible_names_identify_the_message_direction() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let frame = ctx.run_ui(Default::default(), |ui| {
            assert!(!Theme::default().double_click_controls(ui));
        });
        let nodes = &frame
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes;
        let named = |name: &str| nodes.iter().any(|(_, node)| node.label() == Some(name));
        for title in ["Входящие сообщения", "Исходящие сообщения"]
        {
            for label in ["Ответить", "Копировать", "Отключено"] {
                assert!(named(&format!("{title} · {label}")));
            }
        }
        assert!(named("Исходящие сообщения · Изменить"));
        assert!(!named("Входящие сообщения · Изменить"));
        frame.drop_without_applying_deltas();
    }

    #[test]
    fn double_click_controls_keep_each_direction_independent() {
        let click = click_control(Theme::double_click_controls);
        let mut theme: Theme = serde_json::from_str("{}").unwrap();
        assert_eq!(theme.double_click(false), DoubleClick::Reply);
        assert_eq!(theme.double_click(true), DoubleClick::Reply);
        theme.double_click_incoming = DoubleClick::Reaction;
        theme.double_click_outgoing = DoubleClick::Forward;
        assert!(click(&mut theme, "Копировать"));
        assert_eq!(theme.double_click(false), DoubleClick::Copy);
        assert_eq!(theme.double_click(true), DoubleClick::Forward);
        assert!(click(&mut theme, "Изменить"));
        assert_eq!(theme.double_click(true), DoubleClick::Edit);
        assert!(!click(&mut theme, "Изменить"));
        assert!(click(&mut theme, "Отключено"));
        assert_eq!(theme.double_click(false), DoubleClick::Disabled);
        assert_eq!(theme.double_click(true), DoubleClick::Edit);
    }

    #[test]
    fn motion_controls_reenable_zero_intensity_and_keep_hover_choices() {
        let click = click_control(Theme::motion_controls);
        let mut theme = Theme {
            intensity: 0,
            speed: 145,
            motion: false,
            ..Default::default()
        };
        assert!(click(&mut theme, "Анимации"));
        assert!(theme.motion_enabled() && theme.intensity == 2 && !theme.motion);
        assert!(click(&mut theme, "Плавные"));
        assert!(click(&mut theme, "Анимация при наведении"));
        assert!(click(&mut theme, "Анимации"));
        assert!(!theme.motion_enabled());
        assert!(!click(&mut theme, "Выразительные"));
        assert!(click(&mut theme, "Анимации"));
        assert_eq!((theme.intensity, theme.speed, theme.motion), (1, 145, true));
    }

    #[test]
    fn older_theme_keeps_its_hover_choice_and_defaults_new_fields() {
        let stored: Theme = serde_json::from_str(r#"{"motion":false}"#).unwrap();
        let p = stored.palette(false);
        assert!(p.motion && p.hover.is_none());
        assert!(!stored.glass_border);
        assert_eq!((stored.intensity, stored.speed), (2, 100));
        assert_eq!(
            Hover {
                expressive: true,
                speed: 100
            }
            .seconds(260.),
            0.291
        );
    }
    #[test]
    fn neutral_and_muted_seeds_stay_muted() {
        for rgb in [[166, 151, 156], [255, 255, 255], [0, 0, 0], [120, 120, 120]] {
            for dark in [true, false] {
                let pal = Theme {
                    accent: rgb,
                    ..Default::default()
                }
                .palette(dark);
                let color = pal.primary.to_array();
                assert!(color[0].abs_diff(color[1]) < 55);
                assert_ne!(pal.primary, pal.on_primary);
                assert_ne!(pal.panel, pal.low);
            }
        }
    }
}
