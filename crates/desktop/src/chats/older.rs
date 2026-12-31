// SPDX-License-Identifier: GPL-3.0-or-later
//! Older messages come while the person scrolls up. Nothing else asks for
//! them: neither a page which has just arrived nor an idle pane near the top.
use super::Palette;
use crate::model::{Timeline, held::Waits};
use eframe::egui::{self, Align, Layout, Rect, Sense, Ui, UiBuilder, scroll_area, vec2};
use std::time::Instant;

/// The reference asks for the next page three screens before the first row.
const SCREENS: f32 = 3.;
/// One height for the button, the spinner and the end. Changing one for
/// another must not move the text below.
const ROW: f32 = 24.;

#[derive(Default)]
pub struct Older {
    /// The last request has failed. Only the button asks again.
    pub(crate) failed: bool,
    row: bool,
    /// The history was drawn without that row.
    pub(crate) bare: bool,
    offset: f32,
    dragged: bool,
    bar: bool,
}

impl Older {
    /// The scroll bar was held in the last frame.
    pub(super) fn bar(&self) -> bool {
        self.bar
    }
}

/// The way for the keyboard and after a failure. True asks for a page.
pub(super) fn row(ui: &mut Ui, t: &mut Timeline, p: Palette, waits: Option<Waits>) -> bool {
    let renew = t.halted() || t.older.failed && waits == Some(Waits::Chat);
    let hole = t.hole_above(Instant::now());
    // Rows of the last connection show no other row while they are renewed.
    let loading = t.loading || waits == Some(Waits::Chat) && t.rows.is_empty() && !t.older.failed;
    if t.end && !loading && !renew && hole.is_none() && !t.older.row {
        t.older.bare = !t.rows.is_empty();
        return false;
    }
    if std::mem::take(&mut t.older.bare) {
        t.give_way(ROW + ui.spacing().item_spacing.y);
    }
    // Before the first text there is nothing to keep in its place.
    t.older.row = !t.rows.is_empty();
    let size = vec2(ui.available_width(), ROW);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let layout = Layout::left_to_right(Align::Center);
    let mut ui = ui.new_child(UiBuilder::new().max_rect(rect).layout(layout));
    if loading {
        ui.add(egui::Spinner::new().size(ROW - 6.));
        ui.weak("Загружаем сообщения…");
        return false;
    }
    if t.end && !renew && hole.is_none() {
        ui.colored_label(p.muted, "Начало истории");
        return false;
    }
    let label = if hole.is_some() {
        "К пропущенным сообщениям"
    } else if renew {
        "Обновить сообщения"
    } else {
        "Предыдущие сообщения"
    };
    let button = egui::Button::new(label).small();
    // Until the chat is described only the button after a failure does something.
    let ready = waits.is_none() || renew && waits == Some(Waits::Chat);
    // The way back is only a move of the view.
    let pressed = Waits::over(waits, ui.add_enabled(ready || hole.is_some(), button)).clicked();
    if let Some(above) = hole.filter(|_| pressed) {
        t.show_hole(above);
        ui.ctx().request_repaint();
    }
    pressed
}

/// The history takes the wheel for itself, so ask before it is shown. The
/// system may turn the wheel over a window which has no keyboard focus.
pub(super) fn wheel_up(ui: &Ui, area: Rect) -> bool {
    ui.rect_contains_pointer(area)
        && ui.input(|i| i.viewport().visible() != Some(false) && i.smooth_scroll_delta().y > 0.)
}

/// Whether the person has just scrolled up close to the first loaded row.
pub(super) fn wanted<R>(
    ui: &Ui,
    t: &mut Timeline,
    scroll: &scroll_area::ScrollAreaOutput<R>,
    wheel: bool,
) -> bool {
    let y = scroll.state.clamped_offset().y;
    let up = y < std::mem::replace(&mut t.older.offset, y);
    // Nothing moves under a finger at the first row, and a short history has
    // no area to drag either.
    let finger = ui.input(|i| {
        let start = i.pointer.press_origin().filter(|_| i.any_touches())?;
        let down = i.pointer.is_decidedly_dragging() && i.pointer.delta().y > 0.;
        scroll.inner_rect.contains(start).then_some((start, down))
    });
    // A window above the history has fingers of its own.
    let finger = finger
        .filter(|&(start, _)| ui.ctx().layer_id_at(start) == Some(ui.layer_id()))
        .map(|(_, down)| down);
    let held = [scroll.id.with(1_usize), scroll.id.with("area")];
    // It takes the pointer before the first points count as a drag.
    let bar = ui.ctx().read_response(held[0]);
    t.older.bar = bar.is_some_and(|bar| bar.is_pointer_button_down_on());
    let scrolled = if finger.is_some() || held.iter().any(|&id| ui.ctx().is_being_dragged(id)) {
        // A page under a held scroll bar would pull the text away from it.
        t.older.dragged |= up || (y <= 0. && finger == Some(true));
        false
    } else {
        // What a finger has set in motion goes on after its release.
        std::mem::take(&mut t.older.dragged) || (up && scroll.state.velocity().y != 0.)
    };
    let reach = SCREENS * scroll.inner_rect.height();
    if t.renewal.is_some() {
        // Older messages come after these. The first pages need nobody.
        return !t.older.bar && t.asks_on(reach);
    }
    (wheel || scrolled) && !t.older.failed && y <= reach
}

#[cfg(test)]
#[path = "older/tests.rs"]
mod tests;
