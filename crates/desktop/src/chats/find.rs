// SPDX-License-Identifier: GPL-3.0-or-later
use super::{Align, Button, Palette, PeerId, ScrollArea, Ui, content, egui};
use crate::model::{Find, Timeline};
use oblique_telegram::{MessageId, Scope};

pub(super) enum Pick {
    Jump(MessageId),
    Request(Find),
}

pub(super) fn panel(
    ui: &mut Ui,
    t: &mut Timeline,
    scope: Scope,
    peer: PeerId,
    p: Palette,
    can_copy: bool,
    hide: bool,
) -> Option<Pick> {
    let answered = t.search.answered();
    if !t.search.shown && !t.finding && t.search.retry.is_none() && !answered {
        return None;
    }
    let mut pick = None;
    let mut close = false;
    let mut back = false;
    let context = t.search.context;
    p.panel_frame(9).corner_radius(12).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            if t.finding {
                ui.spinner();
                close = ui.small_button("Отмена").clicked();
            } else if context.is_some() && t.search.shown {
                back = ui.small_button("К результатам").clicked();
            } else if context.is_some() {
                close = ui.small_button("Закрыть").clicked();
            } else {
                if let Some(intent) = t.search.retry {
                    let again = if answered {
                        "Повторить"
                    } else {
                        "Повторить поиск"
                    };
                    if ui.small_button(again).clicked() {
                        pick = Some(Pick::Request(intent));
                    }
                } else if t.search.unavailable {
                    ui.label("Сообщение изменено или удалено");
                } else if t.results.is_empty() {
                    ui.label(if t.search.next.is_some() || !t.search.offsets.is_empty() {
                        "На этой странице нет доступных сообщений"
                    } else {
                        "Ничего не найдено"
                    });
                } else {
                    ui.label(format!("Найдено {}", t.results.len()));
                }
                let mac = ui.ctx().os().is_mac();
                if !t.search.offsets.is_empty()
                    && ui
                        .small_button("Новее")
                        .on_hover_text(if mac {
                            "В поле поиска — Cmd + Shift + G"
                        } else {
                            "В поле поиска — Ctrl + Shift + G"
                        })
                        .clicked()
                {
                    pick = Some(Pick::Request(Find::Newer))
                }
                if t.search.next.is_some()
                    && ui
                        .small_button("Старше")
                        .on_hover_text(if mac {
                            "В поле поиска — Cmd + G"
                        } else {
                            "В поле поиска — Ctrl + G"
                        })
                        .clicked()
                {
                    pick = Some(Pick::Request(Find::Older))
                }
                close = ui.small_button("Закрыть").clicked();
            }
        });
        let rows = if context.is_some() {
            &t.search.neighbors
        } else {
            &t.results
        };
        if rows.is_empty() {
            return;
        }
        let height =
            (ui.available_height() * 0.55).clamp(64., if context.is_some() { 320. } else { 170. });
        // Another page begins at its top, but not the message in front of it.
        let revision = context.is_none().then_some(t.search.revision);
        ScrollArea::vertical()
            .id_salt(("results", scope, peer, revision, context))
            .max_height(height)
            .show(ui, |ui| {
                for row in rows {
                    let target = context == Some(row.id);
                    let mut frame = egui::Frame::NONE;
                    if target {
                        frame = frame.fill(p.selected).inner_margin(4).corner_radius(6)
                    }
                    let response = frame.show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            if context.is_none() {
                                if ui
                                    .add_enabled(
                                        !t.finding && !t.loading,
                                        Button::new("Перейти").small(),
                                    )
                                    .clicked()
                                {
                                    let local = t
                                        .rows
                                        .binary_search_by_key(&row.id.0, |msg| msg.id.0)
                                        .is_ok_and(|idx| {
                                            t.rows[idx].peer == peer && t.rows[idx].text == row.text
                                        });
                                    pick = Some(if local {
                                        Pick::Jump(row.id)
                                    } else {
                                        Pick::Request(Find::Around(row.id))
                                    });
                                }
                            } else if let Ok(date) = jiff::Timestamp::from_second(row.date.into()) {
                                let stamp = date
                                    .to_zoned(jiff::tz::TimeZone::system())
                                    .strftime("%d.%m %H:%M")
                                    .to_string();
                                ui.weak(stamp);
                            }
                            if content::veiled(row, hide, &p) {
                                ui.weak(crate::streamer::HIDDEN);
                            } else {
                                let selectable = can_copy && content::free(row);
                                let label = egui::Label::new(content::found(row));
                                ui.add(label.wrap().selectable(selectable));
                            }
                        });
                    });
                    if target && t.search.center {
                        response.response.scroll_to_me(Some(Align::Center));
                        t.search.center = false;
                    }
                }
            });
    });
    if super::header_echo(ui).is_some() {
        return None;
    }
    // An answered message can stand in front of the results of a search.
    if back || close && answered && t.search.searched() {
        t.leave_context();
        return None;
    }
    if close {
        t.reset_search();
        return None;
    }
    pick
}
