// SPDX-License-Identifier: GPL-3.0-or-later
//! Streamer mode. MawGram 005e8da8, extera/extera_streamer.cpp. The chat list
//! follows the mode alone, every other place also needs "everywhere" or "full".
//! This changes only what is drawn. Nothing here reaches a request or storage
//! of messages, and actions such as copying keep working on the real text.
use crate::theme::Palette;
use eframe::egui::{
    Color32, Context, Galley, Id, LayerId, Order, Painter, Pos2, Rect, Ui, ViewportCommand, pos2,
    vec2,
};
use oblique_migration::Preferences;
use oblique_telegram::{GroupInfo, GroupKind, PeerId};
use serde::{Deserialize, Serialize};

/// Shown instead of a hidden name or text, as in Streamer::PlaceholderName.
pub const HIDDEN: &str = "•••";

pub(crate) const MODE: u32 = 1;
const FULL: u32 = 1 << 1;
pub(crate) const EVERYWHERE: u32 = 1 << 2;
const PRIVATE: u32 = 0b111 << 3;
const BOTS: u32 = 0b111 << 6;
const GROUPS: u32 = 0b111 << 9;
const CHANNELS: u32 = 0b111 << 12;
pub(crate) const AVATARS: u32 = 0b001_001_001_001 << 3;
pub(crate) const NAMES: u32 = AVATARS << 1;
pub(crate) const TEXTS: u32 = AVATARS << 2;
const CAPTURE: u32 = 0b11 << 15;
const ALL: u32 = CAPTURE | 0x7fff;
const DEFAULT: u32 = PRIVATE | BOTS | GROUPS | TEXTS;

/// Every switch with its MawGram key and the label for a comparison.
pub const SWITCHES: [(&str, u32, &str); 15] = [
    ("streamer_mode", MODE, "Режим стримера"),
    ("streamer_full", FULL, "Режим стримера · скрывать всё"),
    (
        "streamer_everywhere",
        EVERYWHERE,
        "Режим стримера · не только в списке чатов",
    ),
    (
        "streamer_private_avatar",
        PRIVATE & AVATARS,
        "Скрывать аватары личных чатов",
    ),
    (
        "streamer_private_name",
        PRIVATE & NAMES,
        "Скрывать имена личных чатов",
    ),
    (
        "streamer_private_text",
        PRIVATE & TEXTS,
        "Скрывать сообщения личных чатов",
    ),
    (
        "streamer_bots_avatar",
        BOTS & AVATARS,
        "Скрывать аватары ботов",
    ),
    ("streamer_bots_name", BOTS & NAMES, "Скрывать имена ботов"),
    (
        "streamer_bots_text",
        BOTS & TEXTS,
        "Скрывать сообщения ботов",
    ),
    (
        "streamer_groups_avatar",
        GROUPS & AVATARS,
        "Скрывать аватары групп",
    ),
    (
        "streamer_groups_name",
        GROUPS & NAMES,
        "Скрывать имена групп",
    ),
    (
        "streamer_groups_text",
        GROUPS & TEXTS,
        "Скрывать сообщения групп",
    ),
    (
        "streamer_channels_avatar",
        CHANNELS & AVATARS,
        "Скрывать аватары каналов",
    ),
    (
        "streamer_channels_name",
        CHANNELS & NAMES,
        "Скрывать имена каналов",
    ),
    (
        "streamer_channels_text",
        CHANNELS & TEXTS,
        "Скрывать сообщения каналов",
    ),
];

/// All choices of the mode in one word, so that an import can record exactly
/// which of them it changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "u32", into = "u32")]
pub struct Streamer(u32);

impl From<u32> for Streamer {
    fn from(bits: u32) -> Self {
        let mut result = Self(bits & ALL);
        if result.capture_mode() > 2 {
            result.set_capture_mode(2);
        }
        result
    }
}

impl From<Streamer> for u32 {
    fn from(value: Streamer) -> u32 {
        value.0
    }
}

impl Default for Streamer {
    fn default() -> Self {
        Self(DEFAULT)
    }
}

/// The switches that one import changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Changes(u32);

impl Changes {
    pub const ALL: Self = Self(ALL);

    pub fn is_empty(&self) -> bool {
        self.0 == 0
    }
}

/// What to hide of one chat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hide {
    pub avatar: bool,
    pub name: bool,
    pub text: bool,
}

impl Hide {
    pub fn all(self) -> bool {
        self.avatar && self.name && self.text
    }

    pub fn name(self, name: &str) -> &str {
        if self.name { HIDDEN } else { name }
    }

    pub fn text(self, text: &str) -> &str {
        if self.text { HIDDEN } else { text }
    }
}

fn capture() -> Id {
    Id::unique("streamer-capture")
}

impl Streamer {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn on(self) -> bool {
        self.0 & MODE != 0
    }

    pub fn switch(self, bit: u32) -> bool {
        self.0 & bit != 0
    }

    pub fn set(&mut self, bit: u32, value: bool) {
        self.0 = if value { self.0 | bit } else { self.0 & !bit };
    }

    pub fn turn_off(&mut self) {
        self.set(MODE, false);
    }

    /// Whether switching to `next` would show anything that is hidden now.
    pub fn reveals(self, next: Self) -> bool {
        // Compare what each state really hides, not the switches themselves.
        let hidden = |state: Self| {
            let parts = if !state.on() {
                0
            } else if state.switch(FULL) {
                PRIVATE | BOTS | GROUPS | CHANNELS
            } else {
                state.0 & (PRIVATE | BOTS | GROUPS | CHANNELS)
            };
            let elsewhere = if state.switch(EVERYWHERE | FULL) {
                parts
            } else {
                0
            };
            (parts, elsewhere, state.captured())
        };
        let (now, then) = (hidden(self), hidden(next));
        now.0 & !then.0 != 0 || now.1 & !then.1 != 0 || (now.2 && !then.2)
    }

    /// Whether the window is left out of recordings now.
    pub fn captured(self) -> bool {
        self.on() && self.capture_mode() != 0
    }

    /// 1 leaves a black rectangle in a recording, 2 leaves nothing at all.
    pub fn capture_mode(self) -> u8 {
        ((self.0 & CAPTURE) >> 15) as u8
    }

    fn set_capture_mode(&mut self, mode: u8) {
        self.0 = self.0 & !CAPTURE | u32::from(mode.min(2)) << 15;
    }

    /// Take only the changed switches from `other`.
    pub fn with(self, changed: Changes, other: Self) -> Self {
        Self(self.0 & !changed.0 | other.0 & changed.0)
    }

    pub fn changes(self, other: Self) -> Changes {
        // The two capture bits are one choice.
        let changed = self.0 ^ other.0;
        Changes(changed | if changed & CAPTURE != 0 { CAPTURE } else { 0 })
    }

    /// `current` supplies switches that a sparse preset does not mention.
    pub fn read(set: &Preferences, current: Option<Self>) -> Self {
        let mut result = current.unwrap_or_default();
        let has = |key| current.is_none() || set.contains_explicit(key);
        for (key, bit, _) in SWITCHES {
            if has(key)
                && let Some(value) = set.bool(key)
            {
                result.set(bit, value);
            }
        }
        if has("streamer_capture")
            && let Some(mode) = set.integer("streamer_capture")
        {
            result.set_capture_mode(mode as u8);
        }
        result
    }

    /// For a row of the chat list.
    pub fn list(self, peer: PeerId, group: Option<&GroupInfo>) -> Hide {
        if !self.on() {
            return Hide::default();
        }
        if self.switch(FULL) {
            return Hide {
                avatar: true,
                name: true,
                text: true,
            };
        }
        // Dialogs do not tell a bot from a person, or say the kind of a group
        // that is not loaded yet. Hide if either possible type is hidden.
        let kinds = match group {
            _ if peer.0 > 0 => PRIVATE | BOTS,
            Some(GroupInfo::Active(info)) if info.kind == GroupKind::Broadcast => CHANNELS,
            Some(GroupInfo::Active(_)) => GROUPS,
            _ => GROUPS | CHANNELS,
        };
        let hidden = |part| self.switch(kinds & part);
        Hide {
            avatar: hidden(AVATARS),
            name: hidden(NAMES),
            text: hidden(TEXTS),
        }
    }

    /// For an open chat, its details, dialogs and notices.
    pub fn elsewhere(self, peer: PeerId, group: Option<&GroupInfo>) -> Hide {
        if self.switch(EVERYWHERE | FULL) {
            self.list(peer, group)
        } else {
            Hide::default()
        }
    }

    /// For a line of the chat list which can name anyone. A person's type is
    /// not known there, so one hidden type hides them all.
    pub fn names(self) -> bool {
        self.on() && self.switch(FULL | NAMES)
    }

    /// For the names of authors inside a group. Their type is not known there,
    /// and an anonymous administrator writes as the group itself, so one hidden
    /// type hides them all.
    pub fn authors(self) -> bool {
        self.inside(NAMES)
    }

    /// The same for their photographs.
    pub fn portraits(self) -> bool {
        self.inside(AVATARS)
    }

    fn inside(self, part: u32) -> bool {
        self.on() && (self.switch(FULL) || self.switch(EVERYWHERE) && self.switch(part))
    }

    /// Ask the system to leave the window out of screenshots and recordings.
    /// Windows and macOS support this. Send only changes.
    pub fn protect(self, ctx: &Context) {
        let wanted = self.captured();
        let frame = ctx.cumulative_frame_nr();
        let asked = ctx.data(|d| d.get_temp(capture()));
        if asked.map_or(wanted, |(applied, _): (bool, u64)| applied != wanted) {
            ctx.data_mut(|d| d.insert_temp(capture(), (wanted, frame)));
            ctx.send_viewport_cmd(ViewportCommand::ContentProtected(wanted));
        }
    }

    /// The system hears of the protection only after the frame which asks for
    /// it has been shown, so nothing may be seen in that frame. Everything is
    /// still laid out below the cover, which keeps the focus and the scrolling.
    pub fn cover(ctx: &Context) {
        let asked: Option<(bool, u64)> = ctx.data(|d| d.get_temp(capture()));
        if asked == Some((true, ctx.cumulative_frame_nr())) {
            let layer = LayerId::new(Order::Debug, capture());
            let fill = ctx.global_style().visuals.panel_fill.to_opaque();
            let screen = ctx.viewport_rect();
            ctx.layer_painter(layer).rect_filled(screen, 0, fill);
            ctx.request_repaint();
        }
    }

    pub fn controls(&mut self, ui: &mut Ui) -> bool {
        let before = *self;
        let switch = |ui: &mut Ui, state: &mut Self, bit, label: &str| {
            let mut value = state.switch(bit);
            if ui.checkbox(&mut value, label).changed() {
                state.set(bit, value);
            }
        };
        switch(ui, self, MODE, "Режим стримера");
        ui.weak("Скрывает имена, аватары и сообщения на экране. На сами чаты не влияет.");
        ui.collapsing("Что скрывать", |ui| {
            switch(ui, self, FULL, "Всё и во всех чатах");
            let rest = !self.switch(FULL);
            ui.add_enabled_ui(rest, |ui| {
                switch(ui, self, EVERYWHERE, "Не только в списке чатов");
                for (title, kind) in [
                    ("Личные чаты", PRIVATE),
                    ("Боты", BOTS),
                    ("Группы", GROUPS),
                    ("Каналы", CHANNELS),
                ] {
                    ui.label(title);
                    ui.push_id(kind, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            switch(ui, self, kind & AVATARS, "Аватары");
                            switch(ui, self, kind & NAMES, "Имена");
                            switch(ui, self, kind & TEXTS, "Сообщения");
                        });
                    });
                }
            });
            if !self.switch(EVERYWHERE | FULL) {
                ui.weak("Сейчас скрывается только список чатов. Открытый чат остаётся видимым.");
            }
            ui.weak("Oblique пока не отличает ботов от людей. Личный чат скрывается, если выбран хотя бы один из этих двух видов.");
        });
        let mut capture = self.capture_mode() != 0;
        if ui
            .checkbox(&mut capture, "Не показывать окно на записи экрана")
            .on_hover_text("Работает вместе с режимом стримера в Windows и macOS.")
            .changed()
        {
            self.set_capture_mode(if capture { 2 } else { 0 });
        }
        *self != before
    }
}

fn bar(painter: &Painter, left_center: Pos2, width: f32, color: Color32) {
    const HEIGHT: f32 = 10.;
    let rect = Rect::from_min_size(
        left_center - vec2(0., HEIGHT / 2.),
        vec2(width.max(HEIGHT), HEIGHT),
    );
    painter.rect_filled(rect, HEIGHT / 2., color.gamma_multiply(0.3));
}

/// One bar of the row's title or preview, `share` of the width that is left.
pub fn line(painter: &Painter, left_center: Pos2, share: f32, color: Color32) {
    let width = painter.clip_rect().right() - left_center.x;
    bar(painter, left_center, width.max(0.) * share, color);
}

/// Bars in place of every line of a laid out text.
pub fn lines(painter: &Painter, origin: Pos2, text: &Galley, color: Color32) {
    for row in &text.rows {
        let rect = row.rect().translate(origin.to_vec2());
        let width = rect.width().clamp(30., text.rect.width().max(30.));
        bar(painter, pos2(rect.left(), rect.center().y), width, color);
    }
}

pub fn avatar(ui: &Ui, center: Pos2, radius: f32, p: Palette) {
    crate::avatar::draw(
        ui,
        center,
        radius,
        p.shape,
        p.avatar_corners,
        p.rotation,
        p.muted.gamma_multiply(0.35),
    );
}

#[cfg(test)]
mod tests;
