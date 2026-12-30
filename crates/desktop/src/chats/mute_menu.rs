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

/// `None` for a chat which has no such setting here. When the state is not
/// known both actions are offered, because either of them settles it.
pub(super) fn show(ui: &mut Ui, state: Option<MuteState>, now: Option<i64>) -> Option<MuteChange> {
    let state = state?;
    let mut picked = None;
    if state != MuteState::Audible {
        let mut button = Button::new("Включить уведомления");
        if let (MuteState::MutedUntil(at), Some(now)) = (state, now)
            && let Some(left) = left(at.seconds().saturating_sub(now))
        {
            button = button.shortcut_text(left);
        }
        if ui.add(button).clicked() {
            picked = Some(MuteChange::Off);
        }
    }
    if matches!(state, MuteState::Audible | MuteState::Unknown) {
        ui.menu_button("Отключить уведомления", |ui| {
            let height = (ui.ctx().content_rect().height() - 40.).max(60.);
            // A menu near the bottom moves up, so it may need all of this height
            // and not only the space below the pointer.
            let list = ScrollArea::vertical().max_height(height);
            list.min_scrolled_height(height).show(ui, |ui| {
                if ui.button("Навсегда").clicked() {
                    picked = Some(MuteChange::Forever);
                }
                for (seconds, label) in PERIODS {
                    if ui.button(label).clicked() {
                        picked = Some(MuteChange::For(seconds));
                    }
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
