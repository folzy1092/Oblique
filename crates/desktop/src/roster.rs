// SPDX-License-Identifier: GPL-3.0-or-later
//! Unlocked, local-only account management. Slot numbers never change when
//! the display order changes. Nothing here can create or resume a connection.
use crate::{profile::Local, theme::Palette};
use eframe::egui::{self, Ui};
use oblique_store::{Error, LocalStatus};
use std::sync::mpsc::{Receiver, TryRecvError};

pub(crate) mod current;

pub type Snapshot = Vec<(u64, LocalStatus)>;

#[derive(Default)]
enum Check {
    #[default]
    New,
    Waiting(Receiver<Result<Snapshot, Error>>),
    Ready(Snapshot),
    Failed,
}

#[derive(Default)]
pub struct Overview {
    check: Check,
    order: Option<Vec<u64>>,
}

pub enum OfflineStatus {
    Known(LocalStatus),
    Waiting,
    Failed,
}

pub enum Choice {
    Switch(u64),
    SaveOrder(Vec<u64>),
    Add,
    Back,
}

/// Local slot inventory and this frame's sole active connection observation.
/// The latter must never be inferred from the presence of a session record.
pub(crate) struct View<'a> {
    pub slots: &'a [u64],
    pub active: u64,
    pub can_add: bool,
    pub current: current::Current,
}

fn show_current_status(ui: &mut Ui, current: current::Current, active: u64, multiple: bool) {
    ui.horizontal_wrapped(|ui| {
        ui.strong(format!("Текущий аккаунт №{active}"));
        ui.label(current.current_label(active));
    });
    ui.weak(current.unread_label(active));
    if multiple {
        ui.weak(current.other_label(active));
    }
}

pub(crate) fn same_roster(before: &[u64], after: &[u64]) -> bool {
    !before.is_empty()
        && before.len() <= 100
        && before.len() == after.len()
        && before
            .iter()
            .all(|s| (1..=100).contains(s) && after.contains(s))
        && after
            .iter()
            .enumerate()
            .all(|(i, s)| !after[..i].contains(s) && before.contains(s))
}

// Only propose slots which have never belonged to another identity. A signed
// out or damaged slot must never look like an invitation to replace its owner.
fn next_free(snapshot: &[(u64, LocalStatus)], active: u64) -> Option<u64> {
    let start = snapshot.iter().position(|(s, _)| *s == active)?;
    snapshot
        .iter()
        .cycle()
        .skip(start + 1)
        .take(snapshot.len() - 1)
        .find(|(_, state)| *state == LocalStatus::Unbound)
        .map(|&(s, _)| s)
}

impl Overview {
    /// A failed answer or a pending receiver belongs to the old writer.
    /// Keep any unconfirmed ordering until the user saves or cancels it.
    pub fn refresh(&mut self) {
        self.check = Check::New;
    }

    /// Unlocked Oblique vault only. Presence never proves validity or grants
    /// access. The worker independently checks the owner at connection time.
    pub fn offline_status(&mut self, local: &Local, slot: u64) -> OfflineStatus {
        self.check(local, &[slot]);
        match &self.check {
            Check::Ready(snapshot) => OfflineStatus::Known(snapshot[0].1),
            Check::Failed => OfflineStatus::Failed,
            Check::New | Check::Waiting(_) => OfflineStatus::Waiting,
        }
    }

    fn check(&mut self, local: &Local, slots: &[u64]) {
        if matches!(&self.check, Check::Ready(data) if !data.iter().map(|&(s,_)|s).eq(slots.iter().copied()))
        {
            self.check = Check::New;
        }
        if matches!(self.check, Check::New) {
            self.check = match local.overview(slots) {
                Ok(rx) => Check::Waiting(rx),
                Err(_) => Check::Failed,
            };
        }
        if let Check::Waiting(rx) = &self.check {
            self.check = match rx.try_recv() {
                Ok(Ok(status)) if status.iter().map(|&(s, _)| s).eq(slots.iter().copied()) => {
                    Check::Ready(status)
                }
                Err(TryRecvError::Empty) => return,
                _ => Check::Failed,
            };
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        p: Palette,
        local: &Local,
        view: View<'_>,
    ) -> Option<Choice> {
        let View {
            slots,
            active,
            can_add,
            current,
        } = view;
        if let Some(order) = &mut self.order {
            ui.label("Изменится только порядок в списке. Данные и выбранное место сохранятся.");
            let mut cancel = false;
            let save = ui
                .horizontal_wrapped(|ui| {
                    let save = ui.button("Сохранить порядок").clicked();
                    cancel = ui.button("Отменить").clicked();
                    save
                })
                .inner;
            if save && same_roster(slots, order) {
                return Some(Choice::SaveOrder(order.clone()));
            }
            if cancel {
                self.order = None;
                return None;
            }
            let mut change = None;
            for (i, &slot) in order.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui.add_enabled(i > 0, egui::Button::new("Выше")).clicked() {
                        change = Some((i, i - 1));
                    }
                    if ui
                        .add_enabled(i + 1 < order.len(), egui::Button::new("Ниже"))
                        .clicked()
                    {
                        change = Some((i, i + 1));
                    }
                    ui.label(format!("Место №{slot}"));
                    if slot == active {
                        ui.strong("Выбрано");
                    }
                });
            }
            if let Some((a, b)) = change {
                order.swap(a, b);
            }
            return None;
        }

        self.check(local, slots);
        if ui
            .horizontal_wrapped(|ui| {
                if ui.button("Назад").clicked() {
                    return true;
                }
                if slots.len() > 1 && ui.button("Изменить порядок").clicked() {
                    self.order = Some(slots.to_vec());
                }
                false
            })
            .inner
        {
            return Some(Choice::Back);
        }

        show_current_status(ui, current, active, slots.len() > 1);

        let summary = match &self.check {
            Check::Ready(snapshot) => {
                let saved = snapshot
                    .iter()
                    .filter(|(_, s)| *s == LocalStatus::SessionRecord)
                    .count();
                ui.strong(format!(
                    "Записи сеансов Oblique  {saved} из {}",
                    slots.len()
                ));
                ui.weak("Действительность сеанса проверит Telegram при подключении. Сеансы прежнего клиента сюда не входят.");
                if let Some(slot) = next_free(snapshot, active)
                    && ui
                        .button(format!("Перейти к свободному месту №{slot}"))
                        .clicked()
                {
                    return Some(Choice::Switch(slot));
                }
                Some(snapshot)
            }
            Check::Failed => {
                ui.colored_label(
                    p.danger,
                    "Не удалось проверить локальные записи. Данные не изменены.",
                );
                if ui.button("Повторить проверку").clicked() {
                    self.check = Check::New;
                }
                None
            }
            _ => {
                ui.weak("Проверяем локальные записи…");
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(250));
                return None;
            }
        };
        for (index, &slot) in slots.iter().enumerate() {
            let status = summary.map(|list| list[index].1);
            let label = match status {
                Some(LocalStatus::SessionRecord) => "Запись сеанса",
                Some(LocalStatus::Bound) => "Тот же владелец",
                Some(LocalStatus::Unbound) => "Вход не выполнен",
                Some(LocalStatus::MissingOwner) => "Нет привязки",
                None => "Не проверено",
            };
            let clicked = ui
                .horizontal(|ui| {
                    let width = (ui.available_width() * 0.48).clamp(118., 200.);
                    let pick = ui
                        .allocate_ui_with_layout(
                            egui::vec2(width, 44.),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                p.action(ui, &format!("Место №{slot}"), slot == active)
                                    .clicked()
                            },
                        )
                        .inner;
                    ui.vertical(|ui| {
                        if slot == active {
                            ui.strong("Выбрано");
                        } else {
                            ui.add_space(
                                (44. - ui.text_style_height(&egui::TextStyle::Body)) * 0.5,
                            );
                        }
                        if status == Some(LocalStatus::MissingOwner) {
                            ui.colored_label(p.danger, label);
                        } else {
                            ui.colored_label(p.muted, label);
                        }
                    });
                    pick
                })
                .inner;
            if clicked {
                return Some(Choice::Switch(slot));
            }
        }
        if let Some(snapshot) = summary {
            if snapshot
                .iter()
                .any(|(_, s)| *s == LocalStatus::MissingOwner)
            {
                ui.colored_label(p.danger, "Без привязки владельца Oblique не разрешит вход. Сохраните профиль и выберите исправный аккаунт.");
            }
            if snapshot.iter().any(|(_, s)| *s == LocalStatus::Bound) {
                ui.weak("После выхода это место доступно только прежнему владельцу.");
            }
        }
        if can_add && p.action(ui, "Добавить аккаунт", false).clicked() {
            return Some(Choice::Add);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reordering_never_reassigns_or_drops_an_identity() {
        let slots = [1, 4, 2, 7, 6, 5, 3];
        assert!(same_roster(&slots, &[7, 6, 4, 2, 5, 1, 3]));
        for bad in [
            &[7, 6, 4, 2, 5, 3, 3][..],
            &[1, 2],
            &[1, 4, 2, 7, 6, 5, 8],
            &[],
        ] {
            assert!(!same_roster(&slots, bad));
        }
        assert!(!same_roster(&[1, 1], &[1, 2]));
    }
    #[test]
    fn next_empty_wraps_and_never_reuses_a_bound_or_inconsistent_slot() {
        use LocalStatus::*;
        let mut slots = [
            (1, SessionRecord),
            (4, Unbound),
            (2, SessionRecord),
            (7, SessionRecord),
            (6, Bound),
            (5, MissingOwner),
            (3, Unbound),
        ];
        assert_eq!(next_free(&slots, 7), Some(3));
        assert_eq!(next_free(&slots, 3), Some(4));
        slots[1].1 = Bound;
        assert_eq!(next_free(&slots, 3), None);
        assert_eq!(next_free(&[], 3), None);
    }
}
