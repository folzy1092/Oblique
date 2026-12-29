//! HSL roles adapted from mawwki/lib_ui 71a6895, ui/style/style_core.cpp.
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

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub mode: Mode,
    pub accent: [u8; 3],
    pub night: Option<bool>,
    pub opacity: u8,
    pub radius: u8,
    pub motion: bool,
    pub panel_opacity: u8,
    pub hide_avatars: bool,
    pub shape: u8,
    pub spin: bool,
    pub seconds: bool,
    pub chars_counter: bool,
    pub edited_icon: bool,
    pub quick_names: bool,
    pub compact_rail: bool,
    pub navigation: crate::navigation::Navigation,
    pub rounded_selection: bool,
}
impl Default for Theme {
    fn default() -> Self {
        Self {
            mode: Mode::Expressive,
            accent: [166, 151, 156],
            night: None,
            opacity: 78,
            radius: 18,
            motion: true,
            panel_opacity: 70,
            hide_avatars: false,
            shape: 1,
            spin: false,
            seconds: false,
            chars_counter: true,
            edited_icon: true,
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
    pub fn palette(self, system_dark: bool) -> Palette {
        let dark = self.night.unwrap_or(system_dark);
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
            spin: self.spin && self.motion,
            seconds: self.seconds,
            chars_counter: self.chars_counter,
            edited_icon: self.edited_icon,
            expressive: matches!(self.mode, Mode::Glass | Mode::Expressive),
            dark,
            motion: self.motion,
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
        }
        pal
    }
}
impl Palette {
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
