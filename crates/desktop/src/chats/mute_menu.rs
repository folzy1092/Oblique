// SPDX-License-Identifier: GPL-3.0-or-later
//! Notifications of one chat in its menu (OB-MUTE-04). MawGram 005e8da8,
//! window/window_peer_menu.cpp and menu/menu_mute.cpp.
use eframe::egui::{Button, ScrollArea, Ui};
use oblique_telegram::{MuteChange, dialog_mute::MuteState};

const HOUR: u32 = 3600;
const DAY: u32 = 24 * HOUR;
const MONTH: u32 = 31 * DAY;

/// `DefaultTimePickerValues`.
const PERIODS: [(u32, &str); 16] = [
    (HOUR / 4, "На 15 минут"),
    (HOUR / 2, "На 30 минут"),
    (HOUR, "На 1 час"),
    (2 * HOUR, "На 2 часа"),
    (3 * HOUR, "На 3 часа"),
    (4 * HOUR, "На 4 часа"),
    (8 * HOUR, "На 8 часов"),
    (12 * HOUR, "На 12 часов"),
    (DAY, "На 1 день"),
    (2 * DAY, "На 2 дня"),
    (3 * DAY, "На 3 дня"),
    (7 * DAY, "На 1 неделю"),
    (14 * DAY, "На 2 недели"),
    (MONTH, "На 1 месяц"),
    (2 * MONTH, "На 2 месяца"),
    (3 * MONTH, "На 3 месяца"),
];

/// `FormatMuteForTiny`: the unit changes a little before a whole one is left.
fn left(seconds: i64) -> Option<String> {
    let (hour, day) = (i64::from(HOUR), i64::from(DAY));
    let (unit, name) = match seconds {
        ..=60 => return None,
        s if s <= 59 * 60 => (60, "мин"),
        s if s <= 23 * hour => (hour, "ч"),
        s if s <= 6 * day => (day, "дн."),
        s if s <= 21 * day => (7 * day, "нед."),
        s if s <= 341 * day => (31 * day, "мес."),
        s if s <= 366 * day => (365 * day, "г."),
        _ => return None,
    };
    Some(format!("{} {name}", (seconds + unit / 2) / unit))
}

/// An item keeps its meaning while the menu is open, even if the chat changes
/// on another device, so that a click never does the opposite.
pub(super) fn opened<T: Copy + Send + Sync + 'static>(ui: &Ui, name: &'static str, state: T) -> T {
    let id = ui.scope_id().with(name);
    let pass = ui.ctx().cumulative_pass_nr();
    ui.data_mut(|data| {
        let shown: &mut (u64, T) = data.get_temp_mut_or(id, (pass, state));
        if pass > shown.0 + 1 {
            shown.1 = state;
        }
        shown.0 = pass;
        shown.1
    })
}

const ON: &str = "Включить уведомления";
const OFF: &str = "Отключить уведомления";

/// `state` is `None` for a chat which has no such setting here. When it is not
/// known both actions are offered, because either of them settles it.
pub(super) fn show(
    ui: &mut Ui,
    state: Option<MuteState>,
    pending: bool,
    items: super::chat_menu::Items,
    now: Option<i64>,
) -> Option<MuteChange> {
    let allowed = items.free() && state.is_some();
    let state = opened(ui, "mute-state", state)?;
    if pending {
        ui.add_enabled(false, Button::new("Меняем уведомления…"));
        return None;
    }
    let (on, off) = (
        state != MuteState::Audible,
        matches!(state, MuteState::Audible | MuteState::Unknown),
    );
    if !allowed {
        // The chat has just lost this setting or is about to end. Keep the
        // items in their places, or another one would slide under the pointer.
        for (shown, title) in [(on, ON), (off, OFF)] {
            if shown {
                items.item(ui, false, title);
            }
        }
        return None;
    }
    let mut picked = None;
    if on {
        let mut button = Button::new(ON);
        if let (MuteState::MutedUntil(at), Some(now)) = (state, now)
            && let Some(left) = left(at.seconds().saturating_sub(now))
        {
            button = button.shortcut_text(left);
        }
        if ui.add(button).clicked() {
            picked = Some(MuteChange::Off);
        }
    }
    if off {
        ui.menu_button(OFF, |ui| {
            // Half of the window always fits above or below the item which
            // opens the list. A taller one could cover that item, and a click
            // meant for it would choose a period.
            let height = ((ui.ctx().content_rect().height() - 40.) / 2.).max(60.);
            let list = ScrollArea::vertical().max_height(height);
            list.min_scrolled_height(height).show(ui, |ui| {
                let mut item = |label, change| {
                    let button = ui.button(label);
                    if button.gained_focus() {
                        button.scroll_to_me(None);
                    }
                    if button.clicked() {
                        picked = Some(change);
                    }
                };
                item("Навсегда", MuteChange::Forever);
                for (seconds, label) in PERIODS {
                    item(label, MuteChange::For(seconds));
                }
            });
        });
    }
    if picked.is_some() {
        ui.close();
    }
    picked
}

#[cfg(test)]
mod tests;
