//! HSL roles adapted from mawwki/lib_ui 71a6895, ui/style/style_core.cpp.
//! Motion, Glass and message bubbles follow MawGram 005e8da8,
//! extera/maw_motion.h, extera/maw_glass.cpp and ui/chat/message_bubble.cpp.
//! Copyright (c) 2014-2026 The Telegram Desktop Authors. GPL-3.0-or-later.
mod cadence;
pub use cadence::Cadence;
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
            Self::Reaction => false,
            Self::Forward => true,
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
            Self::Forward => "Переслать…",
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
    pub animation_fps: u8,
    /// MawGram's md3_expressive. It matters only for smooth animations.
    #[serde(skip_serializing_if = "Clone::clone")]
    pub md3_spring: bool,
    /// Hover preference. Keep the serialized name from the first vault format.
    pub motion: bool,
    pub panel_opacity: u8,
    pub hide_avatars: bool,
    #[serde(skip_serializing_if = "crate::avatar::default_corners")]
    pub avatar_corners: u8,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub name_accent: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub disable_number_rounding: bool,
    /// The numbers on the folders leave muted chats out.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub loud_folders: bool,
    /// Only if there are folders.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hide_all_chats: bool,
    pub shape: u8,
    pub spin: bool,
    pub seconds: bool,
    pub chars_counter: bool,
    pub edited_icon: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub remove_message_tail: bool,
    pub double_click_incoming: DoubleClick,
    pub double_click_outgoing: DoubleClick,
    pub quick_names: bool,
    pub compact_rail: bool,
    pub navigation: crate::navigation::Navigation,
    pub rounded_selection: bool,
    #[serde(skip_serializing_if = "crate::chats::shot::Prefs::is_default")]
    pub shot: crate::chats::shot::Prefs,
    #[serde(skip_serializing_if = "crate::streamer::Streamer::is_default")]
    pub streamer: crate::streamer::Streamer,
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
            animation_fps: 144,
            md3_spring: true,
            motion: true,
            panel_opacity: 70,
            hide_avatars: false,
            avatar_corners: crate::avatar::MAX_CORNERS,
            name_accent: false,
            disable_number_rounding: false,
            loud_folders: false,
            hide_all_chats: false,
            shape: 1,
            spin: false,
            seconds: false,
            chars_counter: true,
            edited_icon: true,
            remove_message_tail: false,
            double_click_incoming: DoubleClick::Reply,
            double_click_outgoing: DoubleClick::Reply,
            quick_names: true,
            compact_rail: false,
            navigation: Default::default(),
            rounded_selection: true,
            shot: Default::default(),
            streamer: Default::default(),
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
    pub chat_name: Color,
    /// `primary` for words on every row of a list.
    pub list_accent: Color,
    pub muted: Color,
    pub danger: Color,
    pub round: u8,
    pub bubble_radius: u8,
    pub incoming: Bubble,
    pub outgoing: Bubble,
    /// Author names above incoming groups, by the server's color index.
    pub names: [Color; 7],
    /// The same in an own bubble, whose answers name other people.
    pub own_names: [Color; 7],
    author_accent: Option<Color>,
    pub streamer: crate::streamer::Streamer,
    pub expressive: bool,
    pub shape: u8,
    pub avatar_corners: u8,
    pub rotation: Option<Cadence>,
    pub seconds: bool,
    pub chars_counter: bool,
    pub edited_icon: bool,
    pub dark: bool,
    pub motion: bool,
    pub hover: Option<Hover>,
    panel_border: Stroke,
}

#[derive(Clone, Copy)]
pub struct Bubble {
    pub fill: Color,
    pub border: Stroke,
    pub text: Color,
    pub stamp: Color,
    pub link: Color,
}

fn contrast(a: Color, b: Color) -> f32 {
    let luminance = |c| {
        let [r, g, b, _] = egui::Rgba::from(c).to_array();
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let (a, b) = (luminance(a), luminance(b));
    a.max(b) / a.min(b)
}

impl Bubble {
    /// The ink alone would not tell a link from the words around it.
    pub fn lines_links(&self) -> bool {
        contrast(self.link, self.text) < 3.
    }

    // A bright Studio frame can make a dark-theme Glass bubble disappear.
    // Bound the worst possible backdrop in egui's premultiplied sRGB space.
    // A neutral underlay contributes exactly k to alpha, and in day mode
    // also k to each channel. Fold it into the existing draw, once per pane.
    fn over_wallpaper(mut self, dark: bool) -> Self {
        if self.fill.a() == 255 {
            return self;
        }
        let [r, g, b, a] = self.fill.to_array();
        let remaining = 255 - a;
        // Daylight needs a floor on black. Night needs a ceiling on white.
        // Leave headroom for rounding when the framebuffer blends the fill.
        let (k, backdrop) = if dark {
            let brightest = r.max(g).max(b).saturating_add(remaining);
            (brightest.saturating_sub(114), Color::WHITE)
        } else {
            (121u8.saturating_sub(r.min(g).min(b)), Color::BLACK)
        };
        let k = k.min(remaining);
        if k > 0 {
            self.fill = self.fill
                + if dark {
                    Color::from_black_alpha(k)
                } else {
                    Color::from_white_alpha(k)
                };
        }
        let limit = backdrop.blend(self.fill);
        if contrast(self.text, limit) < 4.6 {
            self.text = backdrop;
        }
        if contrast(self.stamp, limit) < 4.6 {
            self.stamp = self.text;
        }
        self.link = readable(self.link, self.text, limit);
        self
    }

    fn new(fill: Color, surface: Color, text: Color, muted: Color, accent: Color) -> Self {
        // Evaluate the composited solid surface once per palette. Studio
        // wallpaper pixels vary independently and are not sampled here.
        let background = surface.blend(fill);
        let text = if contrast(text, background) >= 4.5 {
            text
        } else if contrast(Color::WHITE, background) >= 4.5 {
            Color::WHITE
        } else {
            Color::BLACK
        };
        let stamp = if contrast(muted, background) >= 4.5 {
            muted
        } else {
            text
        };
        Self {
            fill,
            border: Stroke::NONE,
            text,
            stamp,
            link: readable(accent, text, background),
        }
    }
}

/// The accent, or a tone nearer to the text if the bubble would hide it. Where
/// none is left it equals the text.
fn readable(accent: Color, text: Color, background: Color) -> Color {
    (0..5)
        .map(|step| accent.lerp_to_gamma(text, step as f32 / 8.))
        .find(|&ink| contrast(ink, background) >= 4.6)
        .unwrap_or(text)
}

// historyPeer1NameFg to 8 from lib_ui, in the order of Data::DecideColorIndex.
// Here they move towards the text color where the bubble would hide them.
fn names(background: Color, text: Color, accent: Option<Color>) -> [Color; 7] {
    let tones = [
        [0xc0, 0x3d, 0x33],
        [0xce, 0x67, 0x1b],
        [0x85, 0x44, 0xd6],
        [0x4f, 0xad, 0x2d],
        [0x29, 0x96, 0xad],
        [0x16, 0x8a, 0xcd],
        [0xcd, 0x40, 0x73],
    ];
    tones.map(|[r, g, b]| {
        // FromNameFg returns one color for everybody when this is chosen.
        let tone = accent.unwrap_or(Color::from_rgb(r, g, b));
        (0..10)
            .map(|step| tone.lerp_to_gamma(text, step as f32 / 10.))
            .find(|&ink| contrast(ink, background) >= 4.5)
            .unwrap_or(text)
    })
}

// Maw::Glass::BlendColors truncates each sRGB channel before setting alpha.
fn blend(a: [u8; 3], b: [u8; 3], t: f64) -> Color {
    let [r, g, b] = std::array::from_fn(|i| {
        let x = f64::from(a[i]);
        (x + (f64::from(b[i]) - x) * t) as u8
    });
    Color::from_rgb(r, g, b)
}

#[derive(Clone, Copy, PartialEq)]
pub struct Hover {
    pub cadence: Cadence,
    /// Follow a spring instead of an even deceleration.
    pub expressive: bool,
    /// Only the expressive level also takes longer.
    pub longer: bool,
    pub speed: u8,
}

impl Hover {
    pub fn seconds(self, base_ms: f32) -> f32 {
        let scale = if self.longer { 1.12 } else { 1. };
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

    // Explicit native selections set these flags, as in MawGram's style
    // picker. An unrelated sparse preset must leave them alone.
    pub fn select_mode(&mut self, mode: Mode) {
        self.set_style_flags(
            mode == Mode::Glass,
            mode != Mode::Classic,
            mode == Mode::Base,
        );
        self.rounded_selection = mode != Mode::Classic;
        self.md3_spring = mode != Mode::Classic;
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

    pub const MD3_SPRING: &str = "Пружинное движение в стилях MD3";
    pub const REMOVE_TAIL: &str = "Убрать хвост сообщения";
    pub const NAME_ACCENT: &str = "Выделять имена и названия чатов цветом";
    pub const EXACT_UNREAD: &str = "Точное число непрочитанных";
    pub const LOUD_FOLDERS: &str = "На папках считать только чаты с уведомлениями";
    pub const HIDE_ALL_CHATS: &str = "Скрыть вкладку «Все чаты»";

    pub fn list_controls(&mut self, ui: &mut egui::Ui) -> bool {
        let changed = ui
            .checkbox(&mut self.name_accent, Self::NAME_ACCENT)
            .changed();
        let changed = ui
            .checkbox(&mut self.disable_number_rounding, Self::EXACT_UNREAD)
            .on_hover_text("Показывать число целиком вместо «999+» в списке чатов.")
            .changed()
            || changed;
        let changed = ui
            .checkbox(&mut self.loud_folders, Self::LOUD_FOLDERS)
            .changed()
            || changed;
        ui.checkbox(&mut self.hide_all_chats, Self::HIDE_ALL_CHATS)
            .on_hover_text("Если в Telegram есть папки, вместо неё откроется первая из них.")
            .changed()
            || changed
    }

    pub fn tail_control(&mut self, ui: &mut egui::Ui) -> bool {
        ui.checkbox(&mut self.remove_message_tail, Self::REMOVE_TAIL)
            .on_hover_text("В стиле Telegram исчезает хвост сообщения. В остальных стилях нижний угол становится округлым.")
            .changed()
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
                    DoubleClick::Forward,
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

    /// maw_motion.h, IsExpressive below the expressive level.
    fn springs_when_smooth(self) -> bool {
        self.md3_spring && self.style_flags().1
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
            if self.intensity == 1 && self.style_flags().1 {
                ui.checkbox(&mut self.md3_spring, Self::MD3_SPRING);
            }
            ui.add(
                egui::Slider::new(&mut self.animation_fps, 30..=240)
                    .suffix(" кадр/с")
                    .text("Частота эффектов"),
            ).on_hover_text("Вращение аватаров и эффекты наведения с учётом частоты экрана. Частота обоев задаётся отдельно.");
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

    // PaintGlassBubble, normal messages. The history has no Telegram
    // selection ranges or per-chat color files. Use the built-in msgInBg
    // from ui/colors.palette and Resources/night.tdesktop-theme.
    fn bubble_fills(self, dark: bool, high: Color, selected: Color) -> (Color, Color) {
        match self.mode {
            Mode::Glass => {
                let alpha = f32::from(self.opacity.clamp(20, 95)) / 100.;
                let incoming = if dark {
                    blend([34, 32, 40], [24, 37, 51], 0.25)
                } else {
                    Color::WHITE
                };
                let outgoing = blend([255; 3], self.accent, if dark { 0.22 } else { 0.35 });
                let out_alpha = alpha * if dark { 0.42 } else { 0.72 };
                // Quantize alpha first. Rounding RGB independently of alpha
                // could make the composited Studio opacity drop on a step up.
                let alpha_byte = |v: f32| (v * 255.).round() as u8;
                (
                    incoming.gamma_multiply_u8(alpha_byte((alpha - 0.08).max(0.28))),
                    outgoing.gamma_multiply_u8(alpha_byte(out_alpha.clamp(0.16, 0.72))),
                )
            }
            Mode::Base if dark => (
                blend([28, 27, 34], self.accent, 0.08),
                blend([38, 34, 46], self.accent, 0.38),
            ),
            Mode::Base => (
                blend([248, 247, 252], self.accent, 0.08),
                blend([234, 228, 242], self.accent, 0.30),
            ),
            Mode::Expressive | Mode::Classic => (high, selected),
        }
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
        let [mut surface, mut low, mut panel, mut high, highest] = std::array::from_fn(|i| {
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
        let mut primary = if dark {
            hsl(h, (p * 1.15).clamp(0.20, 0.78), 0.76)
        } else {
            hsl(h, (p * 1.12).clamp(0.22, 0.76), 0.44)
        };
        let mut selected = if dark {
            hsl(h, (s * 0.8 + 0.08).clamp(0.14, 0.52), 0.27)
        } else {
            hsl(h, (s * 0.85 + 0.1).clamp(0.16, 0.58), 0.87)
        };
        if self.mode == Mode::Classic {
            surface = if dark {
                Color::from_rgb(14, 22, 33)
            } else {
                Color::from_rgb(207, 226, 222)
            };
            low = if dark {
                Color::from_rgb(23, 33, 43)
            } else {
                Color::WHITE
            };
            panel = low;
            high = if dark {
                Color::from_rgb(36, 47, 61)
            } else {
                Color::from_gray(240)
            };
            primary = if dark {
                Color::from_rgb(100, 181, 239)
            } else {
                Color::from_rgb(26, 114, 172)
            };
            selected = if dark {
                Color::from_rgb(43, 82, 120)
            } else {
                Color::from_rgb(210, 234, 250)
            };
        }
        let text = hsl(h, a * 0.55, if dark { 0.97 } else { 0.10 });
        let muted = hsl(h, a * 0.75, if dark { 0.73 } else { 0.34 });
        let (incoming, outgoing) = self.bubble_fills(dark, high, selected);
        let author_accent = self.name_accent.then_some(primary);
        let mut pal = Palette {
            surface,
            low,
            panel,
            high,
            highest,
            primary,
            on_primary: if dark {
                hsl(h, p * 0.55, 0.14)
            } else {
                Color::WHITE
            },
            selected,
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
            text,
            chat_name: text,
            list_accent: text,
            muted,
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
            // chat.style and chat_style_radius.cpp set the
            // normal radius to 16, and only MD3E raises that floor to 22.
            bubble_radius: match self.mode {
                Mode::Expressive => self.radius.clamp(22, 28),
                Mode::Glass | Mode::Base => self.radius.clamp(16, 28),
                Mode::Classic => 16,
            },
            incoming: Bubble::new(incoming, surface, text, muted, primary),
            outgoing: Bubble::new(outgoing, surface, text, muted, primary),
            names: names(surface.blend(incoming), text, author_accent),
            own_names: names(surface.blend(outgoing), text, author_accent),
            author_accent,
            streamer: self.streamer,
            shape: self.shape.min(8),
            avatar_corners: self.avatar_corners.min(crate::avatar::MAX_CORNERS),
            // maw_glass.cpp never turns the plain shape, whatever its corners.
            rotation: (self.spin && self.shape > 0 && motion)
                .then_some(Cadence(self.animation_fps)),
            seconds: self.seconds,
            chars_counter: self.chars_counter,
            edited_icon: self.edited_icon,
            expressive: matches!(self.mode, Mode::Glass | Mode::Expressive),
            dark,
            motion,
            hover: (motion && self.motion).then_some(Hover {
                cadence: Cadence(self.animation_fps),
                expressive: self.intensity >= 2 || self.springs_when_smooth(),
                longer: self.intensity >= 2,
                speed: self.speed,
            }),
            panel_border: Stroke::NONE,
        };
        if self.mode == Mode::Glass {
            pal.panel = pal
                .panel
                .gamma_multiply(self.panel_opacity.clamp(15, 95) as f32 / 100.);
            if self.glass_border {
                let [r, g, b] = self
                    .accent
                    .map(|v| (u16::from(v) * 45 + 255 * 55) / 100)
                    .map(|v| v as u8);
                pal.panel_border =
                    Stroke::new(1., Color::from_white_alpha(if dark { 28 } else { 110 }));
                pal.incoming.border =
                    Stroke::new(1., Color::from_white_alpha(if dark { 36 } else { 125 }));
                pal.outgoing.border = Stroke::new(
                    1.,
                    Color::from_rgba_unmultiplied(r, g, b, if dark { 70 } else { 120 }),
                );
            }
        }
        // Choose one legible tone for both headings and virtualized rows.
        // The same name can move between an idle, hovered and selected row.
        let backgrounds = [
            low,
            selected,
            low.blend(pal.panel),
            surface.blend(pal.panel),
        ];
        pal.list_accent = (0..5)
            .map(|step| primary.lerp_to_gamma(text, step as f32 / 5.))
            .find(|&ink| backgrounds.iter().all(|&bg| contrast(ink, bg) >= 4.5))
            .unwrap_or(text);
        if self.name_accent {
            pal.chat_name = pal.list_accent;
        }
        pal
    }
}
impl Palette {
    pub fn over_wallpaper(mut self, active: bool) -> Self {
        if active {
            self.incoming = self.incoming.over_wallpaper(self.dark);
            self.outgoing = self.outgoing.over_wallpaper(self.dark);
            let backdrop = if self.dark {
                Color::WHITE
            } else {
                Color::BLACK
            };
            for (tones, bubble) in [
                (&mut self.names, self.incoming),
                (&mut self.own_names, self.outgoing),
            ] {
                if bubble.fill.a() < 255 {
                    let limit = backdrop.blend(bubble.fill);
                    *tones = names(limit, bubble.text, self.author_accent);
                }
            }
        }
        self
    }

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
        v.error_fg_color = self.danger;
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
    fn field_errors_use_the_active_theme_and_remain_legible_on_form_surfaces() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            for mode in Mode::ALL {
                for dark in [false, true] {
                    for accent in [
                        [166, 151, 156],
                        [0; 3],
                        [255; 3],
                        [255, 0, 0],
                        [0, 255, 0],
                        [0, 0, 255],
                        [255, 255, 0],
                        [255, 0, 255],
                        [0, 255, 255],
                    ] {
                        let palette = Theme {
                            mode,
                            accent,
                            night: Some(dark),
                            ..Default::default()
                        }
                        .palette(!dark);
                        palette.apply(ui);
                        let error = ui.visuals().error_fg_color;
                        assert_eq!(error, palette.danger);
                        for surface in [palette.surface, palette.low, palette.high] {
                            assert!(contrast(error, surface) >= 4.5, "{error:?} on {surface:?}");
                        }
                    }
                }
            }
        });
        out.textures_delta.clear();
    }

    #[test]
    fn studio_glass_remains_legible_from_black_to_white_without_changing_solid_fills() {
        let titanium = Color::from_rgb(155, 148, 151);
        for dark in [true, false] {
            for accent in [
                [166, 151, 156],
                [0; 3],
                [255; 3],
                [255, 0, 0],
                [0, 255, 255],
            ] {
                let mut prior = [0; 2];
                for opacity in 20..=95 {
                    let p = Theme {
                        mode: Mode::Glass,
                        opacity,
                        accent,
                        glass_border: true,
                        ..Default::default()
                    }
                    .palette(dark);
                    let studio = p.over_wallpaper(true);
                    let next = [studio.incoming.fill.a(), studio.outgoing.fill.a()];
                    assert!(prior[0] <= next[0] && prior[1] <= next[1]);
                    prior = next;
                    assert_eq!(studio.panel, p.panel);
                    assert_eq!(studio.selected, p.selected);
                    assert_eq!(p.over_wallpaper(false).outgoing.fill, p.outgoing.fill);
                    for (old, bubble) in
                        [(p.incoming, studio.incoming), (p.outgoing, studio.outgoing)]
                    {
                        assert_eq!(old.border, bubble.border);
                        assert!((old.fill.a()..255).contains(&bubble.fill.a()));
                        for backdrop in [
                            Color::BLACK,
                            Color::WHITE,
                            Color::GREEN,
                            Color::RED,
                            Color::BLUE,
                            titanium,
                        ] {
                            let bg = backdrop.blend(bubble.fill);
                            assert!(contrast(bubble.text, bg) >= 4.5);
                            assert!(contrast(bubble.stamp, bg) >= 4.5);
                            assert!(contrast(bubble.link, bg) >= 4.5);
                        }
                    }
                }
            }
        }
        for mode in [Mode::Expressive, Mode::Base, Mode::Classic] {
            let p = Theme {
                mode,
                ..Default::default()
            }
            .palette(true);
            assert_eq!(p.over_wallpaper(true).incoming.fill, p.incoming.fill);
            assert_eq!(p.over_wallpaper(true).outgoing.fill, p.outgoing.fill);
        }
    }

    #[test]
    fn glass_opacity_changes_only_message_colors() {
        let glass = Theme {
            mode: Mode::Glass,
            glass_border: true,
            panel_opacity: 42,
            opacity: 54,
            ..Default::default()
        };
        // Color32 stores premultiplied bytes. At the MawGram default the
        // incoming alpha is 46%, outgoing is 22.68% at night or 38.88% by day.
        for (dark, incoming, outgoing) in [
            (true, [14, 15, 19, 117], [53, 53, 53, 58]),
            (false, [117; 4], [87, 85, 85, 99]),
        ] {
            let p = glass.palette(dark);
            assert_eq!(p.incoming.fill.to_array(), incoming);
            assert_eq!(p.outgoing.fill.to_array(), outgoing);
            assert_eq!((p.high.a(), p.selected.a(), p.panel.a()), (255, 255, 107));
            for (opacity, in_a, out_a) in [
                (0, 71, 41),
                (20, 71, 41),
                (95, 222, if dark { 102 } else { 174 }),
                (255, 222, if dark { 102 } else { 174 }),
            ] {
                let changed = Theme { opacity, ..glass }.palette(dark);
                assert_eq!(changed.incoming.fill.a(), in_a);
                assert_eq!(changed.outgoing.fill.a(), out_a);
                assert_eq!(changed.panel, p.panel);
                assert_eq!(changed.high, p.high);
                assert_eq!(changed.selected, p.selected);
                assert_eq!(changed.incoming.border, p.incoming.border);
                assert_eq!(changed.outgoing.border, p.outgoing.border);
            }
        }
    }

    #[test]
    fn ordinary_bubbles_have_distinct_mode_fills_and_large_corner_limits() {
        for (radius, expected) in [
            (3, [16, 22, 16, 16]),
            (18, [18, 22, 18, 16]),
            (25, [25, 25, 25, 16]),
            (255, [28, 28, 28, 16]),
        ] {
            for (mode, expected) in Mode::ALL.into_iter().zip(expected) {
                for dark in [false, true] {
                    let p = Theme {
                        mode,
                        radius,
                        ..Default::default()
                    }
                    .palette(dark);
                    assert_eq!(p.bubble_radius, expected);
                    let fills = (p.incoming.fill, p.outgoing.fill);
                    match mode {
                        Mode::Glass => (),
                        Mode::Base if dark => assert_eq!(
                            fills,
                            (Color::from_rgb(39, 36, 43), Color::from_rgb(86, 78, 87))
                        ),
                        Mode::Base => assert_eq!(
                            fills,
                            (
                                Color::from_rgb(241, 239, 244),
                                Color::from_rgb(213, 204, 216)
                            )
                        ),
                        Mode::Expressive | Mode::Classic => assert_eq!(fills, (p.high, p.selected)),
                    }
                }
            }
        }
    }

    #[test]
    fn bubble_text_and_clocks_keep_contrast_on_the_composited_surface() {
        assert!((contrast(Color::WHITE, Color::BLACK) - 21.).abs() < 0.00001);
        for mode in Mode::ALL {
            for dark in [false, true] {
                for accent in [
                    [166, 151, 156],
                    [0; 3],
                    [255; 3],
                    [255, 255, 0],
                    [0, 0, 255],
                ] {
                    for opacity in [20, 54, 95] {
                        let p = Theme {
                            mode,
                            accent,
                            opacity,
                            ..Default::default()
                        }
                        .palette(dark);
                        for b in [p.incoming, p.outgoing] {
                            let bg = p.surface.blend(b.fill);
                            assert!(contrast(b.text, bg) >= 4.5);
                            assert!(contrast(b.stamp, bg) >= 4.5);
                            assert!(contrast(b.link, bg) >= 4.5);
                        }
                    }
                }
            }
        }
    }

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
    fn list_controls_keep_chat_names_readable_on_all_row_surfaces() {
        let click = click_control(Theme::list_controls);
        let mut theme = Theme::default();
        assert!(click(&mut theme, Theme::NAME_ACCENT));
        assert!(theme.name_accent && !theme.disable_number_rounding);
        assert!(click(&mut theme, Theme::EXACT_UNREAD));
        assert!(theme.name_accent && theme.disable_number_rounding && !theme.loud_folders);
        assert!(click(&mut theme, Theme::LOUD_FOLDERS) && theme.loud_folders);
        assert!(click(&mut theme, Theme::HIDE_ALL_CHATS) && theme.hide_all_chats);
        for mode in Mode::ALL {
            for dark in [false, true] {
                for accent in [[166, 151, 156], [0, 0, 255], [255, 255, 0], [0, 255, 0]] {
                    let p = Theme {
                        mode,
                        accent,
                        ..theme
                    }
                    .palette(dark);
                    assert_ne!(p.chat_name, p.text);
                    for bg in [
                        p.low,
                        p.selected,
                        p.low.blend(p.panel),
                        p.surface.blend(p.panel),
                    ] {
                        assert!(
                            contrast(p.chat_name, bg) >= 4.5,
                            "{mode:?} {dark} {accent:?}"
                        );
                        // Names and drafts have it without the switch as well.
                        assert_eq!(p.chat_name, p.list_accent);
                    }
                }
            }
        }
        assert!(click(&mut theme, Theme::NAME_ACCENT));
        assert!(click(&mut theme, Theme::EXACT_UNREAD));
        assert!(click(&mut theme, Theme::LOUD_FOLDERS));
        assert!(click(&mut theme, Theme::HIDE_ALL_CHATS));
        assert!(theme == Theme::default());
    }

    #[test]
    fn author_names_stay_readable_and_distinct_in_every_bubble() {
        for mode in Mode::ALL {
            for dark in [false, true] {
                for opacity in [0, 40, 100] {
                    let p = Theme {
                        mode,
                        opacity,
                        ..Default::default()
                    }
                    .palette(dark);
                    let studio = p.over_wallpaper(true);
                    let backdrop = if dark { Color::WHITE } else { Color::BLACK };
                    for (p, under) in [(p, p.surface), (studio, backdrop)] {
                        for (bubble, names) in [(p.incoming, p.names), (p.outgoing, p.own_names)] {
                            let bubble = under.blend(bubble.fill);
                            for (i, ink) in names.iter().enumerate() {
                                assert!(
                                    contrast(*ink, bubble) >= 4.5,
                                    "{mode:?} {dark} {opacity} {i}"
                                );
                            }
                        }
                    }
                    // Over a wallpaper this holds only for the denser bubbles.
                    // Thin ones leave fewer readable tones, down to one.
                    let distinct =
                        |names: [Color; 7]| (1..7).all(|i| !names[..i].contains(&names[i]));
                    assert!(distinct(p.names));
                    // The thickest dark glass is a middle gray in an own bubble.
                    let gray = (mode, dark, opacity) == (Mode::Glass, true, 100);
                    assert_eq!(distinct(p.own_names), !gray);
                }
            }
        }
    }

    #[test]
    fn the_name_accent_gives_all_authors_one_readable_color() {
        for mode in Mode::ALL {
            for dark in [false, true] {
                let theme = |name_accent| Theme {
                    mode,
                    name_accent,
                    ..Default::default()
                };
                let p = theme(true).palette(dark);
                let studio = p.over_wallpaper(true);
                let backdrop = if dark { Color::WHITE } else { Color::BLACK };
                for (p, under) in [(p, p.surface), (studio, backdrop)] {
                    for (bubble, names) in [(p.incoming, p.names), (p.outgoing, p.own_names)] {
                        let bubble = under.blend(bubble.fill);
                        assert!(names.iter().all(|&ink| ink == names[0]));
                        assert!(contrast(names[0], bubble) >= 4.5, "{mode:?} {dark}");
                    }
                }
                assert_ne!(p.names[0], p.incoming.text, "{mode:?} {dark}");
                assert_ne!(p.names, theme(false).palette(dark).names);
            }
        }
    }

    #[test]
    fn tail_control_toggles_the_legacy_default_from_older_settings() {
        let click = click_control(Theme::tail_control);
        let mut theme: Theme = serde_json::from_str("{}").unwrap();
        assert!(!theme.remove_message_tail);
        assert!(click(&mut theme, Theme::REMOVE_TAIL));
        assert!(theme.remove_message_tail);
        assert!(click(&mut theme, Theme::REMOVE_TAIL));
        assert!(theme == Theme::default());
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
        assert_eq!(
            (stored.intensity, stored.speed, stored.animation_fps),
            (2, 100, 144)
        );
        assert_eq!(
            Hover {
                cadence: Cadence(144),
                expressive: true,
                longer: true,
                speed: 100
            }
            .seconds(260.),
            0.291
        );
        assert!(stored.md3_spring);
        assert!(!serde_json::to_string(&stored).unwrap().contains("spring"));
    }

    // maw_motion.h, IsExpressive and Duration. exd_md3.cpp, SetExpressive.
    #[test]
    fn smooth_motion_uses_a_spring_only_with_md3_and_keeps_its_duration() {
        for (md3, spring, intensity, expected) in [
            (true, true, 1, (true, false)),
            (true, false, 1, (false, false)),
            (false, true, 1, (false, false)),
            (true, false, 2, (true, true)),
            (false, false, 2, (true, true)),
        ] {
            for glass in [false, true] {
                let mut theme = Theme {
                    md3_spring: spring,
                    intensity,
                    ..Default::default()
                };
                theme.set_style_flags(glass, md3, false);
                let hover = theme.palette(false).hover.unwrap();
                assert_eq!((hover.expressive, hover.longer), expected);
                assert_eq!(hover.seconds(100.), if expected.1 { 0.112 } else { 0.1 });
            }
        }
        let click = click_control(Theme::motion_controls);
        let mut theme = Theme {
            intensity: 1,
            ..Default::default()
        };
        assert!(click(&mut theme, Theme::MD3_SPRING));
        assert!(!theme.md3_spring);
    }

    #[test]
    fn a_plain_avatar_never_turns_whatever_its_corners() {
        for (shape, corners, turns) in [(0, 0, false), (0, 28, false), (1, 28, true), (8, 0, true)]
        {
            let theme = Theme {
                spin: true,
                shape,
                avatar_corners: corners,
                ..Default::default()
            };
            assert_eq!(theme.palette(true).rotation.is_some(), turns, "{shape}");
        }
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
