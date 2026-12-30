// SPDX-License-Identifier: GPL-3.0-or-later
//! Bind the image to a single active chat and the exact loaded revisions.
//! Copy requires a separate short-lived authorization and a fresh render.
mod raster;
use super::{active_window, may_copy, message_clock};
use crate::{message_shot as core, model::Model};
use eframe::egui::{self, ColorImage, Context, TextureHandle};
use oblique_telegram::{Failure, Message, MessageId, PeerId, Scope, TextKind};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};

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
    options: core::Options,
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

pub(super) fn candidate(row: &Message) -> bool {
    row.peer.0 > 0
        && row.id.0 > 0
        && row.date > 0
        && row.text_kind == TextKind::Plain
        && row.document.is_none()
        && !row.text.trim().is_empty()
        && row.text.len() <= core::MAX_MESSAGE_BYTES
}

pub(super) fn loaded(m: &Model, peer: PeerId, id: MessageId) -> Option<(usize, &Message)> {
    let rows = &m.timelines.get(&peer)?.rows;
    let index = rows.binary_search_by_key(&id.0, |row| row.id.0).ok()?;
    Some((index, &rows[index]))
}

pub(super) fn available(m: &Model, peer: PeerId) -> bool {
    may_copy(m, peer)
        && m.dialog(peer).is_some_and(|d| d.group.is_none())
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

pub(crate) fn begin(m: &mut Model, peer: PeerId, id: MessageId, dark: bool) {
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
        options: core::Options {
            theme: if dark {
                core::Theme::Dark
            } else {
                core::Theme::Light
            },
            hide_names: true,
            ..Default::default()
        },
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

    fn image(&self, ctx: &Context, m: &Model) -> Result<ColorImage, core::ShotError> {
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
            .map(|r| message_clock(r.date, r.edited, false, &self.zone))
            .collect();
        let rows: Vec<_> = self
            .rows
            .iter()
            .zip(&clocks)
            .map(|(r, time)| core::SelectedMessage {
                scope,
                id: r.id.0,
                selected: true,
                access: core::RowAccess::ConfirmedOrdinaryText,
                outgoing: r.outgoing,
                body: &r.text,
                sender: None,
                timestamp: Some(time),
            })
            .collect();
        let selection = core::Selection {
            scope,
            messages: &rows,
            chat_access: core::ChatAccess::ConfirmedOrdinary,
        };
        let pixels = core::render_preview(&selection, self.options, &mut raster::Raster::new(ctx))?;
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

pub(crate) fn revoke(m: &mut Model) {
    if m.shot.as_ref().is_some_and(|s| !s.current(m)) {
        m.shot = None;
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
        m.notice = Some("Права или текст не удалось подтвердить. Снимок отменён.".into());
        m.error = true;
    } else {
        shot.stage = Stage::Approved { copy };
    }
}

pub(super) fn show(ctx: &Context, m: &mut Model, split: bool) {
    let Some(mut shot) = m.shot.take() else {
        return;
    };
    if !ctx.input(active_window)
        || !shot.current(m)
        || (!split && m.secondary == Some(shot.peer))
        || ctx.input(|i| i.key_pressed(egui::Key::Escape))
    {
        return;
    }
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
                ui.horizontal_wrapped(|ui| {
                    let mut dark = shot.options.theme == core::Theme::Dark;
                    if ui.checkbox(&mut dark, "Тёмная тема").changed() {
                        shot.options.theme = if dark {
                            core::Theme::Dark
                        } else {
                            core::Theme::Light
                        };
                        changed = true;
                    }
                    changed |= ui
                        .checkbox(&mut shot.options.transparent, "Прозрачный фон")
                        .changed();
                    changed |= ui
                        .checkbox(&mut shot.options.hide_timestamps, "Без времени")
                        .changed();
                });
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
    if close || dialog.should_close() {
        return;
    }
    if copy || changed {
        shot.started = Instant::now();
        shot.stage = checking(m, &shot.rows, copy);
        ctx.request_repaint();
    } else if let Stage::Approved { copy } = shot.stage {
        let Ok(image) = shot.image(ctx, m) else {
            m.error = true;
            m.notice = Some(
                "Не удалось отрисовать снимок. Проверьте длину текста и доступность символов."
                    .into(),
            );
            return;
        };
        if !shot.current(m) || shot.started.elapsed() >= Duration::from_secs(15) {
            return;
        }
        let limit = ctx.input(|i| i.max_texture_side);
        if image.resolution().iter().any(|side| *side > limit) {
            m.error = true;
            m.notice =
                Some("Снимок слишком большой для устройства. Выберите меньше текста.".into());
            return;
        }
        if copy {
            ctx.copy_image(image);
            return;
        }
        shot.stage =
            Stage::Preview(ctx.load_texture("message-shot", image, egui::TextureOptions::LINEAR));
        ctx.request_repaint();
    }
    ctx.request_repaint_after(Duration::from_secs(30).saturating_sub(shot.started.elapsed()));
    m.shot = Some(shot);
}
#[cfg(test)]
mod tests;
