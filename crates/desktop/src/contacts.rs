// SPDX-License-Identifier: GPL-3.0-or-later
//! Contact list, after MawGram 0.7.0 boxes/contacts_box.cpp. People are found
//! by an exact public name, added and removed only after a confirmation.
use crate::{
    chats::faces::Album,
    model::{
        Model,
        contacts::{Contacts, State},
        new_group::Step,
    },
    theme::Palette,
};
use eframe::egui::{self, Align2, FontId, Key, ScrollArea, Sense, Ui, pos2, vec2};
use oblique_telegram::{PeerId, Scope};

pub mod invite;
#[cfg(feature = "lab")]
pub mod lab;
mod new_channel;
pub mod new_group;
mod search;
#[cfg(test)]
mod tests;
pub mod window;

const ROW: f32 = 52.;
/// The right side of a row with the button which removes the contact.
const SIDE: f32 = 40.;
const UNNAMED: &str = "Контакт без имени";
const LOADING: &str = "Загрузка чата…";
const ADD: &str = "Добавить в контакты";
const REMOVE: &str = "Удалить из контактов";
const CHECK: &str = "Проверить этот контакт";
const ADDING: &str = "Добавляем в контакты…";
const REMOVING: &str = "Удаляем из контактов…";
const UNSURE: &str = "Последнее изменение контактов не подтверждено.";
const REFRESH: &str = "Обновить список контактов";

/// Undo in the next form must not bring back the texts of the last one.
pub(crate) fn tidy(ctx: &egui::Context, m: &mut Model) {
    let group = std::mem::take(&mut m.new_group.stale);
    let channel = std::mem::take(&mut m.new_channel.stale);
    for (stale, field) in [
        (group, new_group::TITLE_FIELD),
        (channel, new_channel::TITLE_FIELD),
        (channel, new_channel::ABOUT_FIELD),
    ] {
        if stale {
            let id = egui::Id::unique(field);
            ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(id));
        }
    }
}

pub enum Choice {
    Open(PeerId),
    Back,
}

pub fn show(ui: &mut Ui, m: &mut Model, p: Palette) -> Option<Choice> {
    m.open_contacts();
    if m.invite.step() != crate::model::invite::Step::Closed {
        return invite::show(ui, m, p);
    }
    if m.new_group.step() != Step::Closed {
        return new_group::show(ui, m, p);
    }
    if m.new_channel.step() != crate::model::new_channel::Step::Closed {
        return new_channel::show(ui, m, p);
    }
    // The requested chat has arrived and nothing else was chosen since.
    let ready = m.contacts.take_ready().or_else(|| m.new_group.take_ready());
    let ready = ready.or_else(|| m.new_channel.take_ready());
    let mut choice = ready.map(Choice::Open);
    ui.heading("Контакты");
    let top = ui.cursor().top();
    ui.columns(2, |ui| {
        new_group::button(&mut ui[0], m, p);
        new_channel::button(&mut ui[1], m, p);
    });
    if let Some((peer, error)) = m.contacts.refused() {
        let error = crate::errors::network(error);
        ui.colored_label(p.danger, format!("Не удалось открыть чат. {error}"));
        if p.action(ui, "Повторить", true).clicked() {
            choice = Some(Choice::Open(peer));
        }
    }
    let notice = ui.cursor().top() - top;
    match m.contacts.state() {
        State::Idle => {
            ui.label("Подключитесь к Telegram, чтобы увидеть контакты.");
        }
        State::Loading => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Загрузка…");
            });
        }
        State::Failed(error) => {
            ui.colored_label(p.danger, crate::errors::network(error));
            if p.action(ui, "Повторить", true).clicked() {
                m.request_contacts();
            }
        }
        State::Ready => choice = list(ui, m, p, notice).or(choice),
    }
    ui.add_space(6.);
    ui.horizontal(|ui| {
        if ui.button("Назад").clicked() {
            choice = Some(Choice::Back);
        }
        if m.contacts.state() == State::Ready && ui.button("Обновить").clicked() {
            m.request_contacts();
        }
    });
    choice
}

fn list(ui: &mut Ui, m: &mut Model, p: Palette, above: f32) -> Option<Choice> {
    const SEARCH: &str = "Поиск по имени или @имени_пользователя";
    let field = egui::Id::unique(("contact-search", m.scope));
    let search = ui.add(
        egui::TextEdit::singleline(&mut *m.contacts.query)
            .id(field)
            .hint_text(SEARCH)
            .char_limit(80)
            .align(egui::Align2::LEFT_CENTER)
            .desired_width(f32::INFINITY),
    );
    ui.ctx()
        .accesskit_node_builder(search.id, |node| node.set_label(SEARCH));
    let mut choice = None;
    let top = ui.cursor().top();
    if m.contacts.people.unsure() {
        ui.colored_label(p.danger, UNSURE);
        if p.action(ui, REFRESH, true).clicked() {
            m.request_contacts();
            return choice;
        }
    }
    let least = if search::show(ui, m, p, field, &mut choice) {
        ROW
    } else {
        ROW * 3.
    };
    let notice = ui.cursor().top() - top;
    let count = m.contacts.matching();
    if count == 0 {
        ui.label(if m.contacts.total() == 0 {
            "В этом аккаунте нет контактов."
        } else {
            "Контакты не найдены"
        });
        return choice;
    }
    // The page scrolls as a whole. Leave room for its title, buttons and notices.
    let height = (ui.ctx().content_rect().height() - 260. - above - notice).max(least);
    let mut remove = None;
    let (scope, contacts) = (m.scope, &m.contacts);
    let mut album = Album::new(&m.faces, &mut m.loads, &mut m.previews, p);
    ScrollArea::vertical()
        .id_salt(("contacts", scope))
        .max_height(height)
        // Inside the page's own scrolling the default minimum is one row.
        .min_scrolled_height(height)
        .auto_shrink([false, true])
        .show_rows(ui, ROW, count, |ui, range| {
            for row in range.filter_map(|index| contacts.row(index)) {
                match entry(ui, scope, contacts, (row.peer, row.name()), &mut album) {
                    Some(Pick::Open) => choice = Some(Choice::Open(row.peer)),
                    Some(Pick::Remove(id)) => remove = Some((row.peer, id)),
                    None => (),
                }
            }
        });
    if let Some((peer, id)) = remove {
        m.begin_removing(peer, id, field);
    }
    choice
}

enum Pick {
    Open,
    /// The row which gets the keyboard focus back if nothing is removed.
    Remove(egui::Id),
}

fn entry(
    ui: &mut Ui,
    scope: Scope,
    contacts: &Contacts,
    (peer, name): (PeerId, Option<&str>),
    album: &mut Album,
) -> Option<Pick> {
    let p = album.p;
    let hide = p.streamer.elsewhere(peer, None);
    let name = hide.name(name.unwrap_or(UNNAMED));
    let (_, r) = ui.allocate_space(vec2(ui.available_width(), ROW));
    let id = egui::Id::unique(("contact", scope, peer));
    let response = ui.interact(r, id, Sense::click());
    let removable = !contacts.people.blocked();
    let state = if contacts.people.changing(peer).is_some() {
        Some(REMOVING)
    } else if contacts.opening() == Some(peer) {
        Some(LOADING)
    } else if response.has_focus() && removable {
        Some("Enter откроет чат, Delete удалит из контактов")
    } else {
        None
    };
    response.widget_info(|| {
        let label = match state {
            Some(state) => format!("{name}. {state}"),
            None => name.to_owned(),
        };
        egui::WidgetInfo::labeled(egui::Role::Button, true, label)
    });
    if response.gained_focus() {
        // Rows outside the view are not drawn, so Tab must pull them in.
        response.scroll_to_me(None);
    }
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(r, p.round, p.panel);
    }
    let radius = 19.;
    let center = pos2(r.left() + radius + 7., r.center().y);
    album.avatar(ui, (center, radius), (peer, name), hide);
    let x = center.x + radius + 11.;
    let painter = ui.painter_at(egui::Rect::from_min_max(
        pos2(x, r.top()),
        pos2(r.right() - if removable { SIDE } else { 8. }, r.bottom()),
    ));
    let line = |y, text: &str, size, color| {
        painter.text(
            pos2(x, y),
            Align2::LEFT_CENTER,
            text,
            FontId::proportional(size),
            color,
        );
    };
    if let Some(state) = state {
        line(center.y - 9., name, 16., p.chat_name);
        line(center.y + 11., state, 13., p.muted);
    } else {
        line(center.y, name, 16., p.chat_name);
    }
    if removable && (cross(ui, r, id, name, p) || pressed_delete(ui, &response)) {
        return Some(Pick::Remove(id));
    }
    response.clicked().then_some(Pick::Open)
}

/// The key which a Mac calls delete arrives as Backspace.
fn pressed_delete(ui: &Ui, row: &egui::Response) -> bool {
    let keys = [Key::Delete, Key::Backspace];
    row.has_focus()
        && ui
            .input_mut(|i| keys.map(|key| i.consume_key(egui::Modifiers::NONE, key)))
            .contains(&true)
}

/// The mouse has its own target. Tab still stops once in each row, where the
/// Delete key does the same.
fn cross(ui: &Ui, row: egui::Rect, id: egui::Id, name: &str, p: Palette) -> bool {
    let area = egui::Rect::from_center_size(
        pos2(row.right() - SIDE / 2., row.center().y),
        egui::Vec2::splat(32.),
    );
    let response = ui.interact(area, id.with("remove"), Sense::CLICK);
    response.widget_info(|| {
        let label = format!("{REMOVE}: {name}");
        egui::WidgetInfo::labeled(egui::Role::Button, true, label)
    });
    let color = if response.hovered() {
        p.danger
    } else {
        p.muted
    };
    let stroke = egui::Stroke::new(1.6, color);
    for x in [-5., 5.] {
        let end = vec2(x, 5.);
        let line = [area.center() - end, area.center() + end];
        ui.painter().line_segment(line, stroke);
    }
    response.on_hover_text(REMOVE).clicked()
}
