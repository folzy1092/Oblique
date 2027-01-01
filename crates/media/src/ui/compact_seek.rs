// SPDX-License-Identifier: GPL-3.0-or-later
//! The music-island timeline. A drag previews locally and only its explicit
//! release may seek the same still-current queue item and playback revision.
use std::sync::{Arc, Weak};

use egui::{Event, PointerButton, Pos2, Rect, RichText, Slider, TextStyle, Ui, ViewportId};

use crate::{Action, Control, Player, State, Status, queue};

use super::clock;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Target {
    item: queue::Id,
    revision: u64,
    duration: u64,
    status: Status,
}

impl Target {
    pub(super) fn from_state(state: &State) -> Option<Self> {
        let duration = state.duration.filter(|&value| value > 0)?;
        if matches!(state.status, Status::Failed(_)) {
            return None;
        }
        Some(Self {
            item: state.queue.current?,
            revision: state.revision,
            duration,
            status: state.status,
        })
    }

    fn current(self, state: &State) -> bool {
        Self::from_state(state) == Some(self)
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Viewport {
    id: ViewportId,
    rect: Rect,
    scale: f32,
}

impl Viewport {
    fn new(ui: &Ui) -> Self {
        let (rect, scale) = ui.input(|input| (input.viewport_rect(), input.pixels_per_point()));
        Self {
            id: ui.ctx().viewport_id(),
            rect,
            scale,
        }
    }
}

#[derive(Clone)]
struct Drag {
    owner: Weak<Control>,
    target: Target,
    viewport: Viewport,
    last_pass: u64,
    rect: Rect,
    position: u64,
}

impl Drag {
    fn current(&self, player: &Player, target: Target, viewport: Viewport, pass: u64) -> bool {
        self.owner.ptr_eq(&Arc::downgrade(&player.control))
            && self.target == target
            && self.viewport == viewport
            && self.last_pass.checked_add(1) == Some(pass)
    }
}

/// Check the raw input, not a lingering immediate-mode response from an old
/// frame. A lost window, removed pointer, extra press or cancelled drag must
/// not turn into a fresh seek when a header reappears.
#[derive(Default)]
struct Pointer {
    press: Option<Pos2>,
    release: Option<Pos2>,
    down: bool,
    any: bool,
    cancelled: bool,
}

impl Pointer {
    fn read(ui: &Ui) -> Self {
        ui.input(|input| {
            let mut p = Self {
                down: input.pointer.button_down(PointerButton::Primary),
                cancelled: !input.focused
                    || !input.raw.focused
                    || input.viewport().focused == Some(false)
                    || input.viewport().visible() == Some(false)
                    || input.viewport().close_requested(),
                ..Self::default()
            };
            for event in &input.raw.events {
                match event {
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        ..
                    } => {
                        p.any = true;
                        if *pressed {
                            p.cancelled |= p.press.replace(*pos).is_some() || p.release.is_some();
                        } else {
                            p.cancelled |= p.release.replace(*pos).is_some();
                        }
                    }
                    Event::PointerButton { .. } => {
                        p.any = true;
                        p.cancelled = true;
                    }
                    Event::PointerGone
                    | Event::WindowFocused(false)
                    | Event::Key {
                        key: egui::Key::Escape,
                        pressed: true,
                        ..
                    } => p.cancelled = true,
                    _ => {}
                }
            }
            p
        })
    }
}

impl Player {
    /// This is just the header's admission fence. The normal playback action
    /// keeps sole ownership of revisions, cancellation, pause and worker startup.
    pub(super) fn seek_compact_target(&mut self, target: Target, position: u64) -> bool {
        self.apply_when(
            Action::Seek(target.item, position.min(target.duration)),
            |state| target.current(state),
        )
    }

    pub(super) fn compact_seek(&mut self, ui: &mut Ui, state: &State, opening_full: bool) {
        let id = ui.make_persistent_id("oblique-compact-seek-consent");
        let ctx = ui.ctx().clone();
        let previous = ctx.data(|data| data.get_temp::<Drag>(id));
        let target = Target::from_state(state);
        let viewport = Viewport::new(ui);
        let pass = ctx.cumulative_pass_nr();
        let pointer = Pointer::read(ui);
        let allowed = !opening_full
            && target.is_some()
            && viewport.id == ViewportId::ROOT
            && !pointer.cancelled
            && ui.is_visible()
            && !ui.is_sizing_pass()
            && self.accepts_shortcuts(ui);
        let mut drag = previous
            .as_ref()
            .filter(|drag| {
                allowed && target.is_some_and(|target| drag.current(self, target, viewport, pass))
            })
            .cloned();
        let duration = state.duration.unwrap_or_default();
        let actual = state.position.min(duration);
        let mut position = drag.as_ref().map_or(actual, |drag| drag.position);

        // A stable time-label width prevents a change such as 0:59 -> 1:00
        // from moving the rail or revoking a valid drag. Narrow headers keep
        // the rail on its own row instead of squeezing its hit area.
        let total = if duration == 0 {
            "--:--".into()
        } else {
            clock(duration)
        };
        let font = TextStyle::Small.resolve(ui.style());
        let color = ui.visuals().weak_text_color();
        let time_width = ui
            .fonts_mut(|fonts| {
                fonts
                    .layout_no_wrap("8".repeat(total.chars().count()), font, color)
                    .size()
                    .x
            })
            .max(25.);
        let side_by_side = ui.available_width() >= 2. * time_width + 72.;
        let label_size = [time_width, 18.];
        let response = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.;
                if side_by_side {
                    ui.add_sized(
                        label_size,
                        egui::Label::new(RichText::new(clock(position)).small()).truncate(),
                    );
                }
                let right = if side_by_side { time_width + 5. } else { 0. };
                ui.spacing_mut().slider_width = (ui.available_width() - right).max(0.);
                let mut seconds = position as f64 / 1000.;
                let range = duration.max(1) as f64 / 1000.;
                let response = ui.add_enabled(
                    allowed && ui.spacing().slider_width >= 24.,
                    Slider::new(&mut seconds, 0.0..=range)
                        .trailing_fill(true)
                        .smart_aim(false)
                        .show_value(false),
                );
                position = (seconds * 1000.).round() as u64;
                position = position.min(duration);
                response.widget_info(|| {
                    egui::WidgetInfo::slider(
                        response.enabled(),
                        position as f64 / 1000.,
                        "Позиция в секундах",
                    )
                });
                if side_by_side {
                    ui.add_sized(
                        label_size,
                        egui::Label::new(RichText::new(&total).small()).truncate(),
                    );
                }
                response
            })
            .inner;
        if !side_by_side {
            ui.small(format!("{} / {}", clock(position), total));
        }

        #[cfg(test)]
        ctx.data_mut(|data| data.insert_temp(compact_rect_id(), response.rect));
        #[cfg(test)]
        ctx.data_mut(|data| data.insert_temp(compact_slider_id(), response.id));

        // Always retire the old record before deciding how this pass ends.
        // Invisibility for one pass, or a resize, owner switch or stale row,
        // makes even a later release of egui's old interaction a no-op.
        ctx.data_mut(|data| data.remove::<Drag>(id));
        if !allowed
            || !response.enabled()
            || !ui.clip_rect().contains_rect(response.rect)
            || response.lost_focus()
            || ctx.will_discard()
        {
            return;
        }
        let Some(target) = target else { return };
        if drag.as_ref().is_some_and(|drag| drag.rect != response.rect) {
            drag = None;
        }
        if pointer.press.is_some() && drag.is_some() {
            // A second press is not a continuation of an already stored gesture.
            return;
        }
        let local = |pos| {
            ctx.layer_transform_from_global(response.layer_id)
                .map_or(pos, |transform| transform * pos)
        };
        // A very fast primary click may begin and end in one pass. The native
        // slider has no drag in that case, so use its actual uncovered hit
        // rectangle and its visible handle travel, never a stale response or
        // a press/release on different widgets.
        if let (Some(press), Some(release)) = (pointer.press, pointer.release)
            && !pointer.down
            && response.contains_pointer()
            && response.hovered()
            && ctx.dragged_id().is_none()
            && response.rect.contains(local(press))
            && response.rect.contains(local(release))
        {
            let radius = response.rect.height() / 2.5;
            let inset = match ui.visuals().handle_shape {
                egui::style::HandleShape::Circle => radius,
                egui::style::HandleShape::Rect { aspect_ratio } => radius * aspect_ratio,
            };
            let travel = response.rect.x_range().shrink(inset);
            if travel.span() > 0. {
                let fraction = egui::remap_clamp(local(release).x, travel, 0.0..=1.0);
                let position = (f64::from(fraction) * target.duration as f64).round() as u64;
                response.request_focus();
                if position != actual && self.seek_compact_target(target, position) {
                    ctx.request_repaint();
                }
            }
            return;
        }
        if let Some(press) = pointer.press
            && response.rect.contains(local(press))
            && (response.is_pointer_button_down_on()
                || response.drag_started()
                || response.drag_stopped_by(PointerButton::Primary))
        {
            drag = Some(Drag {
                owner: Arc::downgrade(&self.control),
                target,
                viewport,
                last_pass: pass,
                rect: response.rect,
                position,
            });
        }
        if let Some(mut drag) = drag {
            if pointer.release.is_some() && response.drag_stopped_by(PointerButton::Primary) {
                if position != actual && self.seek_compact_target(drag.target, position) {
                    ctx.request_repaint();
                }
            } else if pointer.down && response.is_pointer_button_down_on() {
                if response.changed() || drag.position != position {
                    ctx.request_repaint();
                }
                drag.last_pass = pass;
                drag.position = position;
                ctx.data_mut(|data| data.insert_temp(id, drag));
            }
            return;
        }
        // Only native keyboard/accessible-slider changes without a previous
        // or current pointer gesture may dispatch immediately.
        if previous.is_none()
            && !pointer.any
            && !pointer.down
            && !response.dragged()
            && !response.drag_stopped()
            && !response.is_pointer_button_down_on()
            && response.changed()
            && position != actual
            && self.seek_compact_target(target, position)
        {
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
pub(crate) fn compact_rect_id() -> egui::Id {
    egui::Id::unique("oblique-compact-seek-test-rect")
}

#[cfg(test)]
pub(crate) fn compact_slider_id() -> egui::Id {
    egui::Id::unique("oblique-compact-seek-test-slider")
}

#[cfg(test)]
mod tests;
