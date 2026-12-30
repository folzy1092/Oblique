// SPDX-License-Identifier: GPL-3.0-or-later
//! User-selected empty slots for a new vault. No existing identities enter this form.
use crate::{profile::Settings, roster::same_roster, theme::Palette};
use eframe::egui::{self, Button, DragValue, Ui};

pub struct Setup {
    order: Vec<u64>,
    // A slot number, never an index in the display order.
    first: u64,
    draft: Option<Draft>,
}

struct Draft {
    order: Vec<u64>,
    selected: Option<usize>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            order: vec![1],
            first: 1,
            draft: None,
        }
    }
}

impl Setup {
    pub fn editing(&self) -> bool {
        self.draft.is_some()
    }

    fn resize(&mut self, count: u64) {
        let old = self.order.len() as u64;
        if count == old || !(1..=100).contains(&count) || self.editing() {
            return;
        }
        // Keep the relative order of the remaining numbers. New numbers
        // follow them in ascending order, without renumbering any survivors.
        self.order.retain(|&slot| slot <= count);
        self.order.extend(old + 1..=count);
        self.first = self.first.clamp(1, count);
    }

    pub fn show(&mut self, ui: &mut Ui, p: Palette) {
        if self.editing() {
            self.edit_order(ui, p);
            return;
        }

        ui.strong("Пустые места для аккаунтов");
        ui.label("Сеансы не переносятся. Профиль создаётся без подключения к Telegram.");
        let mut count = self.order.len() as u64;
        ui.horizontal_wrapped(|ui| {
            let label = ui.label("Количество");
            for (n, name) in [(1, "Одно"), (2, "Два"), (7, "Семь")] {
                ui.selectable_value(&mut count, n, name);
            }
            // Typing 10 or 100 must not collapse a custom order to one slot
            // while the first digit is on screen.
            ui.add(
                DragValue::new(&mut count)
                    .range(1..=100)
                    .update_while_editing(false),
            )
            .labelled_by(label.id);
        });
        self.resize(count);
        if self.order.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("Открыть место №{}", self.first));
                if ui.button("Последний").clicked() {
                    self.first = self.order[self.order.len() - 1];
                }
                if ui.button("Изменить порядок").clicked() {
                    self.draft = Some(Draft {
                        order: self.order.clone(),
                        selected: None,
                    });
                }
            });
            if let Some(index) = slot_buttons(ui, &self.order, Some(self.first), false) {
                self.first = self.order[index];
            }
        }
        if ui.ctx().content_rect().height() < 640. && ui.link("К парольной фразе").clicked()
        {
            ui.scroll_to_cursor(Some(egui::Align::Min));
        }
        ui.separator();
    }

    fn edit_order(&mut self, ui: &mut Ui, p: Palette) {
        let Some(draft) = &mut self.draft else {
            return;
        };
        ui.strong("Порядок мест");
        ui.label("Нажмите два номера, чтобы поменять их местами.");
        ui.label(format!("Первым откроется место №{}.", self.first));
        let selected = draft.selected.map(|i| draft.order[i]);
        if let Some(index) = slot_buttons(ui, &draft.order, selected, true) {
            if let Some(previous) = draft.selected.take() {
                draft.order.swap(previous, index);
            } else {
                draft.selected = Some(index);
            }
        }
        if let Some(index) = draft.selected {
            ui.weak(format!(
                "Выберите пару для №{} или нажмите его ещё раз.",
                draft.order[index]
            ));
        }
        let valid = same_roster(&self.order, &draft.order);
        if !valid {
            ui.colored_label(
                p.danger,
                "Проверьте порядок. Каждый номер должен встречаться ровно один раз.",
            );
        }
        let (save, cancel) = ui
            .horizontal_wrapped(|ui| {
                let save = ui
                    .add_enabled(
                        valid && draft.selected.is_none(),
                        Button::new("Сохранить порядок"),
                    )
                    .clicked();
                (save, ui.button("Отменить").clicked())
            })
            .inner;
        if save {
            std::mem::swap(&mut self.order, &mut draft.order);
        }
        if save || cancel {
            self.draft = None;
        }
    }

    pub fn initialize(&self, settings: &mut Settings) -> bool {
        // Never resize an existing roster. The caller must use Store::create,
        // which rejects a local profile published by a second instance.
        if settings.slots != [1]
            || settings.active != 1
            || self.editing()
            || !self.order.contains(&self.first)
            || !same_roster(
                &(1..=self.order.len() as u64).collect::<Vec<_>>(),
                &self.order,
            )
        {
            return false;
        }
        settings.slots.clone_from(&self.order);
        settings.active = self.first;
        true
    }
}

// Seven numbers fit side by side at the minimum native window size. For
// larger lists limit the grid so the local passphrase remains in reach.
fn slot_buttons(ui: &mut Ui, order: &[u64], selected: Option<u64>, editing: bool) -> Option<usize> {
    let buttons = |ui: &mut Ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 5.;
            let mut clicked = None;
            for (i, &slot) in order.iter().enumerate() {
                let button = Button::new(format!("№{slot}"))
                    .selected(Some(slot) == selected)
                    .corner_radius(12)
                    .min_size(egui::vec2(40., 32.));
                if ui.add(button).clicked() {
                    clicked = Some(i);
                }
            }
            clicked
        })
        .inner
    };
    if order.len() <= 7 {
        return buttons(ui);
    }
    egui::ScrollArea::vertical()
        .id_salt(("setup-slots", editing, order.len()))
        .auto_shrink([false, true])
        .max_height(if editing { 220. } else { 110. })
        .show(ui, buttons)
        .inner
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
            let setup = Setup {
                order: (1..=count).rev().collect(),
                first,
                draft: None,
            };
            if (1..=100).contains(&count) && (1..=count).contains(&first) {
                assert!(setup.initialize(&mut initial));
                assert_eq!(initial.slots, setup.order);
                assert_eq!(initial.active, first);
            } else {
                assert!(!setup.initialize(&mut initial));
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

    #[test]
    fn setup_rejects_repeated_missing_and_unconfirmed_numbers_without_writing() {
        for order in [
            vec![1, 1],
            vec![1, 3],
            vec![0, 1],
            vec![1, 4, 2, 7, 6, 5, 5],
        ] {
            let mut initial = Settings::default();
            assert!(
                !Setup {
                    order,
                    ..Default::default()
                }
                .initialize(&mut initial)
            );
            assert_eq!(initial.slots, [1]);
            assert_eq!(initial.active, 1);
        }
        let mut initial = Settings::default();
        let mut setup = Setup {
            order: vec![2, 1],
            first: 2,
            draft: Some(Draft {
                order: vec![1, 2],
                selected: None,
            }),
        };
        setup.resize(7);
        assert_eq!(setup.order, [2, 1]);
        assert!(!setup.initialize(&mut initial));
        assert_eq!(initial.slots, [1]);
        assert_eq!(initial.active, 1);
    }

    #[test]
    fn setup_resize_preserves_remaining_order_and_keeps_a_valid_start() {
        let mut setup = Setup {
            order: vec![2, 7, 6, 1, 5, 4, 3],
            first: 6,
            draft: None,
        };
        setup.resize(100);
        assert_eq!(&setup.order[..8], [2, 7, 6, 1, 5, 4, 3, 8]);
        assert_eq!(setup.first, 6);
        setup.resize(6);
        assert_eq!(setup.order, [2, 6, 1, 5, 4, 3]);
        assert_eq!(setup.first, 6);
        setup.resize(2);
        assert_eq!(setup.order, [2, 1]);
        assert_eq!(setup.first, 2);
        setup.resize(7);
        assert_eq!(setup.order, [2, 1, 3, 4, 5, 6, 7]);
        assert_eq!(setup.first, 2);
        setup.resize(1);
        assert_eq!(setup.order, [1]);
        assert_eq!(setup.first, 1);
    }
}
