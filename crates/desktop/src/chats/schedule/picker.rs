// SPDX-License-Identifier: GPL-3.0-or-later
//! The picker holds only UTC seconds and UI state. It cannot submit a draft.
use super::{SendOptions, Timestamp, Ui};
use eframe::egui::{self, Button, RichText, vec2};
use std::time::Duration;

const DAY: i64 = 86_400;
const HOUR: i64 = 3_600;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Part {
    Date,
    Hour,
    Minute,
}

#[derive(Clone, Copy)]
struct Picker {
    at: i64,
    original: Option<i32>,
    part: Part,
    pass: u64,
}

pub(super) fn valid(options: SendOptions, at: i64) -> Option<i32> {
    let date = i32::try_from(at).ok()?;
    SendOptions {
        schedule_date: Some(date),
        ..options
    }
    .check_schedule()
    .ok()?;
    Some(date)
}

fn midnight(seconds: i64) -> i64 {
    seconds.div_euclid(DAY) * DAY
}

fn format(at: i64, pattern: &str) -> String {
    Timestamp::from_second(at)
        .map(|t| t.strftime(pattern).to_string())
        .unwrap_or_default()
}

impl Picker {
    fn new(options: SendOptions, now: i64, pass: u64) -> Self {
        let original = options.schedule_date;
        let at = original
            .filter(|_| options.check_schedule().is_ok())
            .map_or(now + 600, i64::from);
        Self {
            at: at.div_euclid(60) * 60,
            original,
            part: Part::Date,
            pass,
        }
    }

    fn grid(&mut self, ui: &mut Ui, today: i64) {
        let time = self.at.rem_euclid(DAY);
        let (columns, count, selected) = match self.part {
            Part::Date => (5, 31, (midnight(self.at) - today) / DAY),
            Part::Hour => (6, 24, time / HOUR),
            Part::Minute => (8, 60, time % HOUR / 60),
        };
        let width = (ui.available_width() + 4.) / columns as f32 - 4.;
        let mut pick = None;
        for start in (0..count).step_by(columns) {
            ui.horizontal(|ui| {
                for n in start..(start + columns as i64).min(count) {
                    let text = if self.part == Part::Date {
                        format(today + n * DAY, "%d.%m")
                    } else {
                        format!("{n:02}")
                    };
                    if ui
                        .add_sized([width, 25.], Button::new(text).selected(n == selected))
                        .clicked()
                    {
                        pick = Some(n);
                    }
                }
            });
        }
        if let Some(n) = pick {
            let (at, next) = match self.part {
                Part::Date => (today + n * DAY + time, Part::Hour),
                Part::Hour => (midnight(self.at) + n * HOUR + time % HOUR, Part::Minute),
                Part::Minute => (self.at.div_euclid(HOUR) * HOUR + n * 60, Part::Minute),
            };
            self.at = at;
            self.part = next;
            ui.ctx().request_repaint();
        }
    }

    fn controls(&mut self, ui: &mut Ui, options: SendOptions, now: i64) -> (bool, bool) {
        let width = (ui.ctx().content_rect().width() - 48.).clamp(280., 332.);
        ui.set_width(width);
        ui.spacing_mut().item_spacing = vec2(4., 4.);
        ui.spacing_mut().interact_size.y = 25.;
        ui.heading("Дата и время отправки");
        ui.label(
            RichText::new(format(self.at, "%d.%m.%Y   %H:%M UTC"))
                .strong()
                .size(17.),
        );
        ui.horizontal(|ui| {
            for (part, title) in [
                (Part::Date, "Дата"),
                (Part::Hour, "Часы"),
                (Part::Minute, "Минуты"),
            ] {
                if ui
                    .add_sized(
                        [(width - 8.) / 3., 28.],
                        Button::new(title).selected(self.part == part),
                    )
                    .clicked()
                {
                    self.part = part;
                }
            }
        });
        // A press on a date before midnight must not select the next day on
        // release. Keep Apply at the same position while the grid changes.
        let today = midnight(now);
        ui.push_id((self.part, today), |ui| {
            ui.set_min_height(8. * 29. - 4.);
            self.grid(ui, today);
        });
        let allowed = valid(options, self.at).is_some();
        let hint = "От 1 минуты до 30 суток · UTC";
        if allowed {
            ui.weak(hint);
        } else {
            ui.colored_label(ui.visuals().error_fg_color, format!("Недоступно. {hint}"));
        }
        ui.horizontal(|ui| {
            let cancel = ui
                .add_sized([(width - 4.) / 2., 32.], Button::new("Отмена"))
                .clicked();
            let apply = ui
                .add_enabled(
                    allowed,
                    Button::new("Применить").min_size(vec2((width - 4.) / 2., 32.)),
                )
                .clicked();
            (cancel, apply)
        })
        .inner
    }
}

pub(super) fn show(ui: &mut Ui, options: &mut SendOptions, open: bool) {
    // send_options scopes this UI by account, generation and peer. Never
    // restore an unfinished selection after its pane stopped rendering.
    let id = ui.scope_id().with("schedule-utc");
    let pass = ui.ctx().cumulative_pass_nr();
    let saved = ui
        .data_mut(|d| d.remove_temp::<Option<Picker>>(id))
        .flatten();
    if (!open && saved.is_none()) || !ui.is_enabled() || !ui.input(crate::chats::active_window) {
        return;
    }
    let now = Timestamp::now().as_second();
    let mut picker = if open {
        ui.data_mut(|d| d.remove_by_type::<Option<Picker>>());
        Picker::new(*options, now, pass)
    } else if let Some(old) =
        saved.filter(|p| p.pass.checked_add(1) == Some(pass) && p.original == options.schedule_date)
    {
        old
    } else {
        return;
    };
    let dialog = egui::Modal::new(id).show(ui.ctx(), |ui| picker.controls(ui, *options, now));
    let (cancel, apply) = dialog.inner;
    if cancel || dialog.should_close() {
        return;
    }
    if apply && let Some(date) = valid(*options, picker.at) {
        options.schedule_date = Some(date);
        return;
    }
    picker.pass = pass;
    ui.data_mut(|d| d.insert_temp(id, Some(picker)));
    ui.ctx().request_repaint_after(Duration::from_secs(1));
}

#[cfg(test)]
#[test]
fn crossing_new_year_keeps_the_absolute_minute() {
    let start = "2026-12-31T23:55:31Z"
        .parse::<Timestamp>()
        .unwrap()
        .as_second();
    let picker = Picker::new(SendOptions::default(), start, 0);
    assert_eq!(
        format(picker.at, "%Y-%m-%d %H:%M:%S"),
        "2027-01-01 00:05:00"
    );
    assert_eq!(midnight(picker.at) - midnight(start), DAY);
}
