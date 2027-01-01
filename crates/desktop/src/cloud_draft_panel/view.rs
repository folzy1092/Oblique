// SPDX-License-Identifier: GPL-3.0-or-later
//! Passive rendering only. The model handles click actions and worker leases.
use super::{Body, Current, Panel, Status};
use eframe::egui;
use oblique_telegram::cloud_drafts::Difference;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Inspect,
    KeepLocal,
    UseCloud,
    Close,
}

pub(crate) fn draw(
    ui: &mut egui::Ui,
    panel: &Panel,
    current: Current,
    local: &Body,
) -> Option<Action> {
    let status = panel.status(current, local);
    if status == Status::Closed {
        return (current.ordinary
            && current.key.valid()
            && current.revision > 0
            && ui.button("Сверить облачный черновик").clicked())
        .then_some(Action::Inspect);
    }
    let mut action = None;
    ui.group(|ui| {
        ui.horizontal(|ui| {
            ui.strong("Облачный черновик");
            if ui.button("Закрыть").clicked() {
                action = Some(Action::Close);
            }
        });
        match status {
            Status::Compare(difference) => {
                if let Some((local_text, cloud_text)) = panel.texts(current, local) {
                    ui.label(match difference {
                        Difference::LocalOnly => "Текст есть только на этом устройстве.",
                        Difference::CloudOnly => "Текст есть только в облаке.",
                        Difference::Conflict => "Черновики различаются. Выбери, какой оставить.",
                        Difference::Same => "Черновики совпадают.",
                    });
                    ui.strong("На этом устройстве");
                    egui::ScrollArea::vertical()
                        .id_salt((
                            "local-draft",
                            current.key.scope,
                            current.key.owner,
                            current.key.peer,
                        ))
                        .max_height(90.0)
                        .show(ui, |ui| {
                            ui.label(if local_text.is_empty() {
                                "(пусто)"
                            } else {
                                local_text
                            });
                        });
                    ui.strong("В облаке");
                    egui::ScrollArea::vertical()
                        .id_salt((
                            "cloud-draft",
                            current.key.scope,
                            current.key.owner,
                            current.key.peer,
                        ))
                        .max_height(90.0)
                        .show(ui, |ui| {
                            ui.label(if cloud_text.is_empty() {
                                "(пусто)"
                            } else {
                                cloud_text
                            });
                        });
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .button(if local_text.is_empty() {
                                "Очистить облачный"
                            } else {
                                "Сохранить локальный в облаке"
                            })
                            .clicked()
                        {
                            action = Some(Action::KeepLocal);
                        }
                        if ui
                            .button(if cloud_text.is_empty() {
                                "Очистить локальный"
                            } else {
                                "Заменить локальный облачным"
                            })
                            .clicked()
                        {
                            action = Some(Action::UseCloud);
                        }
                    });
                    ui.small("Перед заменой проверим, не изменился ли второй черновик.");
                }
            }
            Status::Reading | Status::Rechecking => {
                ui.label("Проверяем актуальный черновик…");
            }
            Status::Saving => {
                ui.label("Сохраняем облачный черновик…");
            }
            Status::Same => {
                ui.label("Черновики совпадают.");
            }
            Status::LocalSaved => {
                ui.label("Облачный вариант сохранен на этом устройстве.");
            }
            Status::AcceptedNeedsReadback => {
                ui.label("Сервис подтвердил запись. Для проверки снова сверь черновик.");
            }
            Status::Unconfirmed => {
                ui.label("Результат не подтвержден. Повторять запись автоматически нельзя.");
            }
            Status::Changed => {
                ui.label("Черновик изменился. Сверь заново.");
            }
            Status::Unavailable => {
                ui.label("Сверка недоступна. Локальный текст не изменен.");
            }
            Status::Closed => {}
        }
        if matches!(
            status,
            Status::Same
                | Status::LocalSaved
                | Status::AcceptedNeedsReadback
                | Status::Unconfirmed
                | Status::Changed
                | Status::Unavailable
        ) && current.ordinary
            && ui.button("Сверить еще раз").clicked()
        {
            action = Some(Action::Inspect);
        }
    });
    action
}
