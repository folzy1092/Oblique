// SPDX-License-Identifier: GPL-3.0-or-later
//! The part of the page which looks for the typed public name on the server.
//! Drawing it asks nothing. Only its buttons do.
use super::*;
use crate::model::contacts::people::Progress;
use eframe::egui::{Label, RichText};
use oblique_telegram::people_search::{Found, FoundKind, Username};

const RULES: &str = "Имя пользователя состоит из латинских букв, цифр и знака «_». В нём от 4 до 32 знаков, первой стоит буква.";

/// Returns whether anything has been drawn below the search field.
pub(super) fn show(
    ui: &mut Ui,
    m: &mut Model,
    p: Palette,
    field: egui::Id,
    choice: &mut Option<Choice>,
) -> bool {
    let Some(name) = Username::parse(&m.contacts.query) else {
        let intended = Username::intended(&m.contacts.query);
        if intended {
            ui.colored_label(p.muted, RULES);
        }
        return intended;
    };
    let name = name.as_str();
    // Leave the model free for the buttons.
    let found = match m.person_search() {
        None => {
            if p.action(ui, &format!("Найти @{name} в Telegram"), false)
                .clicked()
            {
                m.search_person();
            }
            return true;
        }
        Some(Progress::Asking(_)) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("Ищем @{name}…"));
            });
            return true;
        }
        Some(Progress::Nobody) => {
            ui.label(format!("Имя пользователя @{name} не найдено."));
            return true;
        }
        Some(Progress::Failed(error)) => {
            let error = crate::errors::network(*error);
            ui.colored_label(p.danger, format!("Не удалось найти @{name}. {error}"));
            if p.action(ui, "Повторить поиск", false).clicked() {
                m.search_person();
            }
            return true;
        }
        Some(Progress::Found(found)) => found.clone(),
    };
    egui::Frame::new()
        .fill(p.panel)
        .corner_radius(p.round)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            result(ui, m, &found, p, field, choice);
        });
    true
}

fn result(
    ui: &mut Ui,
    m: &mut Model,
    found: &Found,
    p: Palette,
    field: egui::Id,
    choice: &mut Option<Choice>,
) {
    let hide = p.streamer.elsewhere(found.peer, None);
    let name = hide.name(&found.name);
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(42., 42.), Sense::hover());
        if hide.avatar {
            crate::streamer::avatar(ui, r.center(), 19., p);
        } else {
            // The letter would tell the first one of a hidden name.
            let title = if hide.name { "" } else { name };
            crate::chats::avatar(ui, r.center(), 19., found.peer, title, p);
        }
        ui.vertical(|ui| {
            ui.add(Label::new(RichText::new(name).size(16.).color(p.chat_name)).truncate());
            let kind = match found.kind {
                FoundKind::Person => "человек",
                FoundKind::Bot => "бот",
                FoundKind::Group => "группа",
                FoundKind::Channel => "канал",
                FoundKind::Own => "это вы",
            };
            let text = match hide.name {
                true => kind.to_owned(),
                false => format!("@{} · {kind}", found.username),
            };
            ui.add(Label::new(RichText::new(text).size(13.).color(p.muted)).truncate());
        });
    });
    match found.kind {
        FoundKind::Person | FoundKind::Bot => (),
        FoundKind::Group | FoundKind::Channel => {
            ui.label("Группы и каналы пока нельзя открыть из этого поиска.");
            return;
        }
        FoundKind::Own => return,
    }
    if m.contacts.opening() == Some(found.peer) {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(LOADING);
        });
    } else if p.action(ui, "Открыть чат", true).clicked() {
        *choice = Some(Choice::Open(found.peer));
    }
    if found.kind == FoundKind::Bot {
        return;
    }
    if let Some(adding) = m.contacts.people.changing(found.peer) {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(if adding { ADDING } else { REMOVING });
        });
    } else if m.contacts.listed(found.peer).is_some() {
        ui.colored_label(p.muted, "Уже в ваших контактах.");
    } else {
        let free = !m.contacts.people.blocked();
        let add = ui.add_enabled_ui(free, |ui| p.action(ui, ADD, false)).inner;
        if add.clicked() {
            m.begin_adding(found.peer, &found.name, add.id, field);
        }
    }
}
