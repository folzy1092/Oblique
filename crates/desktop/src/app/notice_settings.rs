// SPDX-License-Identifier: GPL-3.0-or-later
//! The choices for notifications, the tray and the taskbar button.
use super::App;
use crate::desktop_shell::{Autostart, Obstacle};
use crate::notification_policy::Level;
use eframe::egui::{self, Ui};

impl App {
    /// True if a choice has changed. Without a desktop to call from there is
    /// nothing to choose.
    pub(super) fn notice_settings(&mut self, ui: &mut Ui) -> bool {
        let Some(shell) = &mut self.desk.shell else {
            return false;
        };
        let choices = &mut self.settings.notices;
        let before = *choices;
        ui.strong("Уведомления");
        ui.checkbox(&mut choices.enabled, "Уведомлять о новых сообщениях");
        match shell.obstacle().filter(|_| choices.enabled) {
            Some(Obstacle::Off) => {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "Уведомления Oblique выключены в параметрах Windows, раздел «Система», «Уведомления».",
                );
            }
            Some(Obstacle::NoShortcut) => {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "Windows не показывает уведомления программы, у которой нет ярлыка в меню «Пуск». Его создаёт установщик.",
                );
            }
            None => (),
        }
        ui.add_enabled_ui(choices.enabled, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("В уведомлении");
                for (level, title) in [
                    (Level::Full, "Имя и текст"),
                    (Level::Name, "Только имя"),
                    (Level::Nothing, "Ни имени, ни текста"),
                ] {
                    ui.selectable_value(&mut choices.level, level, title);
                }
            });
            ui.checkbox(&mut choices.sound, "Со звуком");
        });
        ui.checkbox(
            &mut choices.count_muted,
            "Учитывать чаты без уведомлений в числе на панели задач",
        );
        ui.checkbox(&mut choices.to_tray, "При закрытии окна оставаться в трее");
        if let Some(state) = shell.autostart() {
            let mut on = state == Autostart::On;
            let blocked = state == Autostart::Blocked;
            let label = "Запускать вместе с Windows";
            let check = ui.add_enabled(!blocked, egui::Checkbox::new(&mut on, label));
            if check.changed() && !shell.set_autostart(on) {
                self.model
                    .fail("Windows не разрешила изменить автозапуск Oblique.");
            }
            if blocked {
                ui.weak(
                    "Автозапуск Oblique выключен в Диспетчере задач. Включить его можно там же.",
                );
            }
        }
        *choices != before
    }
}
