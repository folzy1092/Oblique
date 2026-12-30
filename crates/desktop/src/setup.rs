// SPDX-License-Identifier: GPL-3.0-or-later
//! User-selected empty slots for a new vault. No existing identities enter this form.
use crate::profile::Settings;
use eframe::egui::{DragValue, Ui};

#[derive(Clone, Copy)]
pub struct Setup {
    count: u64,
    first: u64,
}

impl Default for Setup {
    fn default() -> Self {
        Self { count: 1, first: 1 }
    }
}

impl Setup {
    pub fn show(&mut self, ui: &mut Ui) {
        ui.strong("Новые места для аккаунтов");
        ui.label("Количество и порядок аккаунтов в прежнем клиенте неизвестны. Выберите, сколько аккаунтов подключить вручную и с какого начать. Каждому нужен отдельный вход в Telegram.");
        ui.horizontal_wrapped(|ui| {
            ui.label("Количество");
            if ui.selectable_label(self.count == 1, "Один").clicked() {
                self.count = 1;
            }
            if ui.selectable_label(self.count == 7, "Семь").clicked() {
                self.count = 7;
            }
            ui.add(DragValue::new(&mut self.count).range(1..=100));
        });
        self.first = self.first.clamp(1, self.count);
        if self.count > 1 {
            ui.horizontal_wrapped(|ui| {
                ui.label("Начать с аккаунта");
                ui.add(
                    DragValue::new(&mut self.first)
                        .prefix("№ ")
                        .range(1..=self.count),
                );
                if ui.button("Последний").clicked() {
                    self.first = self.count;
                }
            });
        }
        ui.weak("Создание профиля не подключает Oblique к сети.");
        ui.separator();
    }

    pub fn initialize(self, settings: &mut Settings) -> bool {
        // Never resize an existing roster. The caller must use Store::create,
        // which rejects a local profile published by a second instance.
        if settings.slots != [1]
            || settings.active != 1
            || !(1..=100).contains(&self.count)
            || !(1..=self.count).contains(&self.first)
        {
            return false;
        }
        settings.slots = (1..=self.count).collect();
        settings.active = self.first;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn setup_is_bounded_and_cannot_replace_an_existing_roster() {
        for (count, first) in [
            (1, 1),
            (2, 1),
            (7, 7),
            (100, 87),
            (0, 1),
            (101, 1),
            (7, 0),
            (7, 8),
        ] {
            let mut initial = Settings::default();
            let ok = Setup { count, first }.initialize(&mut initial);
            if (1..=100).contains(&count) && (1..=count).contains(&first) {
                assert!(ok);
                assert_eq!(initial.slots, (1..=count).collect::<Vec<_>>());
                assert_eq!(initial.active, first);
            } else {
                assert!(!ok);
                assert_eq!(initial.slots, [1]);
                assert_eq!(initial.active, 1);
            }
        }
        let mut existing = Settings {
            slots: vec![4, 1, 5],
            active: 4,
            ..Default::default()
        };
        assert!(!Setup::default().initialize(&mut existing));
        assert_eq!(existing.slots, [4, 1, 5]);
        assert_eq!(existing.active, 4);
    }
}
