// SPDX-License-Identifier: GPL-3.0-or-later
//! Bind the image to a single active chat and the exact loaded revisions.
//! Copy requires a separate short-lived authorization and a fresh render.
mod raster;
use super::{active_window, content, markers, may_copy, message_clock};
use crate::{
    message_shot as core,
    model::Model,
    theme::{Bubble, Palette},
};
use eframe::egui::{self, Color32, ColorImage, Context, TextureHandle};
use oblique_telegram::{Failure, Message, MessageId, PeerId, Scope, TextKind};
use serde::{Deserialize, Serialize};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};

/// Choices kept between snapshots, as in MawGram's exd_message_shot.cpp.
#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Prefs {
    /// MawGram's list: current, classic, day, tinted, night. Apart from the
    /// current colors the renderer has one light and one dark palette. Keep
    /// the exact number for an export.
    #[serde(deserialize_with = "known_theme")]
    pub theme: u8,
    pub background: bool,
    pub hide_date: bool,
}

/// Read a number that no version writes as the default, so that it cannot
/// block every later export.
fn known_theme<'de, D: serde::Deserializer<'de>>(from: D) -> Result<u8, D::Error> {
    let theme = u8::deserialize(from)?;
    Ok(if theme <= 4 { theme } else { 0 })
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: 0,
            background: true,
            hide_date: false,
        }
    }
}

/// The choices in which two records differ: theme, background, hidden date.
#[derive(Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Changes([bool; 3]);

impl Changes {
    pub const ALL: Self = Self([true; 3]);

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl Prefs {
    pub fn changes(self, other: Self) -> Changes {
        Changes([
            self.theme != other.theme,
            self.background != other.background,
            self.hide_date != other.hide_date,
        ])
    }

    /// Takes only the listed choices from another record.
    pub fn with(self, Changes([theme, background, date]): Changes, other: Self) -> Self {
        let pick = |take, from: Self| if take { from } else { self };
        Self {
            theme: pick(theme, other).theme,
            background: pick(background, other).background,
            hide_date: pick(date, other).hide_date,
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    fn dark(self) -> Option<bool> {
        match self.theme {
            1 | 2 => Some(false),
            3 | 4 => Some(true),
            _ => None,
        }
    }

    pub fn theme_label(self) -> &'static str {
        match self.theme {
            1 => "светлая (классическая)",
            2 => "светлая (дневная)",
            3 => "тёмная (с оттенком)",
            4 => "тёмная (ночная)",
            _ => "как в приложении",
        }
    }

    fn options(self, current: core::Palette) -> core::Options {
        core::Options {
            palette: match self.dark() {
                None => current,
                Some(true) => core::Palette::of(core::Theme::Dark),
                Some(false) => core::Palette::of(core::Theme::Light),
            },
            transparent: !self.background,
            hide_names: true,
            hide_timestamps: self.hide_date,
            ..Default::default()
        }
    }

    /// Changes redraw the preview, so the copied image always matches it.
    fn controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Тема");
            for (label, choice, theme) in [
                ("Как в приложении", None, 0),
                ("Светлая", Some(false), 2),
                ("Тёмная", Some(true), 4),
            ] {
                let selected = self.dark() == choice;
                if ui.selectable_label(selected, label).clicked() && !selected {
                    self.theme = theme;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            let mut transparent = !self.background;
            ui.checkbox(&mut transparent, "Прозрачный фон");
            self.background = !transparent;
            ui.checkbox(&mut self.hide_date, "Без даты и времени");
        });
    }
}

/// How the chat looked when the preview opened. A preview and its copy must
/// match, even if the system switches between day and night in between.
#[derive(Clone, Copy)]
struct Look {
    palette: core::Palette,
    seconds: bool,
    pencil: bool,
}

impl Look {
    fn new(p: Palette) -> Self {
        // Glass bubbles let the surface show through. The snapshot may have no
        // background, so blend it in. The palette checked its text for this.
        let solid = |color: Color32| p.surface.blend(color).to_array();
        let bubble = |b: Bubble| core::BubbleColors {
            fill: solid(b.fill),
            text: b.text.to_array(),
            stamp: b.stamp.to_array(),
        };
        Self {
            palette: core::Palette {
                background: p.surface.to_array(),
                incoming: bubble(p.incoming),
                outgoing: bubble(p.outgoing),
                day: core::BubbleColors {
                    fill: solid(p.panel),
                    text: p.text.to_array(),
                    stamp: p.text.to_array(),
                },
            },
            seconds: p.seconds,
            pencil: p.edited_icon,
        }
    }
}

enum Stage {
    Checking {
        request: u64,
        copy: bool,
        _ticket: Arc<()>,
    },
    Approved {
        copy: bool,
    },
    Preview(TextureHandle),
}

pub(crate) struct Shot {
    scope: Scope,
    peer: PeerId,
    rows: Vec<Message>,
    look: Option<Look>,
    zone: jiff::tz::TimeZone,
    started: Instant,
    stage: Stage,
}

impl Drop for Shot {
    fn drop(&mut self) {
        for row in &mut self.rows {
            row.text.zeroize();
        }
    }
}

/// A picture shows no formatting yet, so it would not be the same message.
pub(super) fn candidate(row: &Message) -> bool {
    row.text_kind == TextKind::Plain && sendable(row)
}

/// An ordinary text which Telegram has confirmed.
pub(super) fn sendable(row: &Message) -> bool {
    row.peer.0 > 0
        && row.id.0 > 0
        && row.date > 0
        && row.text_kind.ordinary()
        && row.document.is_none()
        && content::free(row)
        && !row.text.trim().is_empty()
        && row.text.len() <= core::MAX_MESSAGE_BYTES
}

pub(super) fn loaded(m: &Model, peer: PeerId, id: MessageId) -> Option<(usize, &Message)> {
    // An old copy could have been changed or deleted during a break.
    let rows = &m
        .timelines
        .get(&peer)
        .filter(|_| m.confirmed(peer, id))?
        .rows;
    let index = rows.binary_search_by_key(&id.0, |row| row.id.0).ok()?;
    Some((index, &rows[index]))
}

pub(super) fn available(m: &Model, peer: PeerId) -> bool {
    ready(m, peer) && m.dialog(peer).is_some_and(|d| d.group.is_none())
}

/// The chat lets its messages go, and no other question is open.
pub(super) fn ready(m: &Model, peer: PeerId) -> bool {
    m.online()
        && may_copy(m, peer)
        && m.change.is_none()
        && m.guard.pending.is_none()
        && m.details.is_none()
        && m.save_document.is_none()
        && !m.split_pick
}

fn checking(m: &mut Model, rows: &[Message], copy: bool) -> Stage {
    let ticket = Arc::new(());
    let request = m.check_shot(rows.to_vec(), Arc::downgrade(&ticket));
    Stage::Checking {
        request,
        copy,
        _ticket: ticket,
    }
}

pub(crate) fn begin(m: &mut Model, peer: PeerId, id: MessageId) {
    if m.forward.is_some() || m.shot.is_some() || !available(m, peer) {
        return;
    }
    let Some((_, row)) = loaded(m, peer, id) else {
        return;
    };
    if row.peer != peer || !candidate(row) {
        return;
    }
    let rows = vec![row.clone()];
    let stage = checking(m, &rows, false);
    let zone = jiff::tz::TimeZone::system();
    #[cfg(feature = "lab")]
    let zone = if m.offline_fixture {
        jiff::tz::TimeZone::UTC
    } else {
        zone
    };
    m.shot = Some(Shot {
        scope: m.scope,
        peer,
        rows,
        started: Instant::now(),
        stage,
        zone,
        look: None,
    });
}

impl Shot {
    fn current(&self, m: &Model) -> bool {
        self.scope == m.scope
            && available(m, self.peer)
            && self.started.elapsed() < Duration::from_secs(30)
            && self.rows.iter().all(|expected| {
                loaded(m, self.peer, expected.id)
                    .is_some_and(|(_, row)| row == expected && candidate(row))
            })
    }

    fn image(
        &self,
        ctx: &Context,
        m: &Model,
        prefs: Prefs,
        look: Look,
    ) -> Result<ColorImage, core::ShotError> {
        if !self.current(m) {
            return Err(core::ShotError::UnauthorizedChat);
        }
        let scope = core::ChatScope {
            account: self.scope.account.0,
            generation: self.scope.generation,
            peer: self.peer.0,
        };
        let clocks: Vec<_> = self
            .rows
            .iter()
            .map(|r| {
                let label = r.edited && !look.pencil;
                (
                    message_clock(r.date, label, look.seconds, &self.zone),
                    markers::day(r.date, &self.zone).map(markers::day_label),
                )
            })
            .collect();
        let rows: Vec<_> = self
            .rows
            .iter()
            .zip(&clocks)
            .map(|(r, (time, day))| core::SelectedMessage {
                scope,
                id: r.id.0,
                selected: true,
                access: core::RowAccess::ConfirmedOrdinaryText,
                outgoing: super::portraits::own(r),
                body: &r.text,
                sender: None,
                timestamp: Some(time),
                pencil: r.edited && look.pencil,
                day: day.as_deref(),
            })
            .collect();
        let selection = core::Selection {
            scope,
            messages: &rows,
            chat_access: core::ChatAccess::ConfirmedOrdinary,
        };
        let options = prefs.options(look.palette);
        let texts = rows
            .iter()
            .flat_map(|r| [Some(r.body), r.timestamp, r.day])
            .flatten();
        let mut font = raster::Raster::new(ctx, texts);
        let pixels = core::render_preview(&selection, options, &mut font)?;
        let size = [pixels.width() as usize, pixels.height() as usize];
        let rgba = Zeroizing::new(pixels.into_rgba());
        Ok(ColorImage::from_rgba_unmultiplied(size, &rgba))
    }

    fn previous<'a>(&self, m: &'a Model) -> Option<&'a Message> {
        if self.rows.len() >= 8 {
            return None;
        }
        let (index, _) = loaded(m, self.peer, self.rows.first()?.id)?;
        let row = m
            .timelines
            .get(&self.peer)?
            .rows
            .get(index.checked_sub(1)?)?;
        (row.peer == self.peer && candidate(row)).then_some(row)
    }
}

pub(crate) const NOT_COPIED: &str = "Изображение не скопировано.";

/// The clipboard keeps its old content until a copy passes its own check. Say
/// so if there will be no copy, or the user may paste something else.
fn dropped(m: &mut Model, shot: Shot) {
    if let Stage::Checking { copy: true, .. } | Stage::Approved { copy: true } = shot.stage {
        m.warn(NOT_COPIED);
    }
}

/// Discard the snapshot for any reason except the user closing it.
pub(crate) fn cancel(m: &mut Model) {
    if let Some(shot) = m.shot.take() {
        dropped(m, shot);
    }
}

pub(crate) fn revoke(m: &mut Model) {
    if m.shot.as_ref().is_some_and(|s| !s.current(m)) {
        cancel(m);
    }
}

pub(crate) fn checked(m: &mut Model, request: u64, result: Result<(), Failure>) {
    revoke(m);
    let Some(shot) = m.shot.as_mut() else { return };
    let Stage::Checking {
        request: active,
        copy,
        ..
    } = shot.stage
    else {
        return;
    };
    if active != request {
        return;
    }
    if result.is_err() || shot.started.elapsed() >= Duration::from_secs(15) {
        m.shot = None;
        m.warn(if result == Err(Failure::Slow) {
            "Telegram отвечает слишком медленно. Снимок отменён."
        } else {
            "Права или текст не удалось подтвердить. Снимок отменён."
        });
    } else {
        shot.stage = Stage::Approved { copy };
    }
}

/// True when the user changed a choice that should be saved.
pub(super) fn show(
    ctx: &Context,
    m: &mut Model,
    split: bool,
    prefs: &mut Prefs,
    p: Palette,
) -> bool {
    let Some(mut shot) = m.shot.take() else {
        return false;
    };
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        return false;
    }
    let group = m.dialog(shot.peer).and_then(|d| d.group.as_deref());
    if !ctx.input(active_window)
        || !shot.current(m)
        || p.streamer.elsewhere(shot.peer, group).text
        || (!split && m.secondary == Some(shot.peer))
    {
        dropped(m, shot);
        return false;
    }
    let look = *shot.look.get_or_insert_with(|| Look::new(p));
    let before = *prefs;
    let dialog =
        egui::Modal::new(egui::Id::unique(("shot", shot.scope, shot.peer))).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 70.).clamp(240., 520.));
            ui.heading("Снимок сообщений");
            let mut close = false;
            let mut copy = false;
            let mut changed = false;
            if let Stage::Preview(texture) = &shot.stage {
                let height = (ctx.content_rect().height() - 260.).clamp(80., 440.);
                egui::ScrollArea::vertical()
                    .max_height(height)
                    .show(ui, |ui| {
                        ui.add(egui::Image::new(texture).fit_to_exact_size(
                            texture.resolution_vec2()
                                * (ui.available_width() / texture.resolution_vec2().x).min(1.),
                        ));
                    });
                ui.horizontal_wrapped(|ui| {
                    let previous = shot.previous(m);
                    if ui
                        .add_enabled(previous.is_some(), egui::Button::new("Добавить предыдущее"))
                        .clicked()
                        && let Some(row) = previous
                    {
                        shot.rows.insert(0, row.clone());
                        changed = true;
                    }
                    if ui
                        .add_enabled(shot.rows.len() > 1, egui::Button::new("Убрать первое"))
                        .clicked()
                    {
                        let mut removed = shot.rows.remove(0);
                        removed.text.zeroize();
                        changed = true;
                    }
                });
                prefs.controls(ui);
                changed |= *prefs != before;
                ui.weak("Без имён. Личные данные могут остаться в тексте.");
            } else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Проверяем доступ…");
                });
            }
            ui.horizontal_wrapped(|ui| {
                close = ui.button("Отмена").clicked();
                if matches!(shot.stage, Stage::Preview(_)) && !changed {
                    copy = ui.button("Копировать изображение").clicked();
                }
            });
            (close, copy, changed)
        });
    let (close, copy, changed) = dialog.inner;
    let save = *prefs != before;
    if close {
        return save;
    }
    // Escape was handled above, so this is a click beside the dialog. It may
    // be the second click of a double click, since the dialog just shrank.
    if dialog.should_close() {
        dropped(m, shot);
        return save;
    }
    if copy || changed {
        shot.started = Instant::now();
        shot.stage = checking(m, &shot.rows, copy);
        ctx.request_repaint();
    } else if let Stage::Approved { copy } = shot.stage {
        let Ok(image) = shot.image(ctx, m, *prefs, look) else {
            let text =
                "Не удалось отрисовать снимок. Проверьте длину текста и доступность символов.";
            m.warn(text);
            return save;
        };
        if !shot.current(m) || shot.started.elapsed() >= Duration::from_secs(15) {
            dropped(m, shot);
            return save;
        }
        let limit = ctx.input(|i| i.max_texture_side);
        if image.resolution().iter().any(|side| *side > limit) {
            let text = "Снимок слишком большой для устройства. Выберите меньше текста.";
            m.warn(text);
            return save;
        }
        if copy {
            ctx.copy_image(image);
            m.say("Изображение скопировано.");
            return save;
        }
        shot.stage =
            Stage::Preview(ctx.load_texture("message-shot", image, egui::TextureOptions::LINEAR));
        ctx.request_repaint();
    }
    ctx.request_repaint_after(Duration::from_secs(30).saturating_sub(shot.started.elapsed()));
    m.shot = Some(shot);
    save
}
#[cfg(test)]
pub(crate) mod tests;
