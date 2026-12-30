// SPDX-License-Identifier: GPL-3.0-or-later
//! Choose an absolute time once. Editing, confirmation and retries never
//! reinterpret it relative to a later clock or a different system time zone.
mod picker;
#[cfg(test)]
mod tests;

use eframe::egui::Ui;
use jiff::Timestamp;
use oblique_telegram::SendOptions;

pub(crate) fn label(date: i32) -> String {
    Timestamp::from_second(i64::from(date))
        .expect("all i32 seconds fit a Timestamp")
        .strftime("%d.%m %H:%M:%S UTC")
        .to_string()
}

pub(super) fn menu(ui: &mut Ui, options: &mut SendOptions) -> bool {
    let before = options.schedule_date;
    let title = match before {
        Some(_) if options.check_schedule().is_err() => "Изменить время".to_owned(),
        Some(date) => label(date),
        None => "Отложить".to_owned(),
    };
    let mut exact = false;
    ui.menu_button(title, |ui| {
        ui.weak("Время отправки · UTC");
        if before.is_some() && ui.button("Снять отсрочку").clicked() {
            options.schedule_date = None;
            ui.close();
        }
        let now = Timestamp::now().as_second();
        for (text, delay) in [
            ("Через 10 минут", 600),
            ("Через час", 3_600),
            ("Через сутки", 86_400),
            ("Через неделю", 604_800),
        ] {
            let Ok(date) = i32::try_from(now + delay) else {
                continue;
            };
            if ui.button(text).on_hover_text(label(date)).clicked()
                && picker::valid(*options, i64::from(date)).is_some()
            {
                options.schedule_date = Some(date);
                ui.close();
            }
        }
        if ui.button("Дата и время…").clicked() {
            exact = true;
            ui.close();
        }
        ui.weak("Выберите время, затем нажмите отправку.");
    });
    picker::show(ui, options, exact);
    before != options.schedule_date
}
