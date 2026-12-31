// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only contact list, after MawGram 0.7.0 boxes/contacts_box.cpp.
use crate::{
    model::{Model, contacts::State, new_group::Step},
    theme::Palette,
};
use eframe::egui::{self, Align2, FontId, ScrollArea, Sense, Ui, pos2, vec2};
use oblique_telegram::PeerId;

pub mod invite;
pub mod new_group;
#[cfg(test)]
mod tests;

const ROW: f32 = 52.;
const UNNAMED: &str = "Контакт без имени";
const LOADING: &str = "Загрузка чата…";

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
    // The requested chat has arrived and nothing else was chosen since.
    let ready = m.contacts.take_ready().or_else(|| m.new_group.take_ready());
    let mut choice = ready.map(Choice::Open);
    ui.heading("Контакты");
    let top = ui.cursor().top();
    new_group::button(ui, m, p);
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
        State::Ready if m.contacts.total() == 0 => {
            ui.label("В этом аккаунте нет контактов.");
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

fn list(ui: &mut Ui, m: &mut Model, p: Palette, notice: f32) -> Option<Choice> {
    const SEARCH: &str = "Поиск по имени";
    let search = ui.add(
        egui::TextEdit::singleline(&mut *m.contacts.query)
            .hint_text(SEARCH)
            .char_limit(80)
            .align(egui::Align2::LEFT_CENTER)
            .desired_width(f32::INFINITY),
    );
    ui.ctx()
        .accesskit_node_builder(search.id, |node| node.set_label(SEARCH));
    let count = m.contacts.matching();
    if count == 0 {
        ui.label("Контакты не найдены");
        return None;
    }
    let mut choice = None;
    // The page scrolls as a whole. Leave room for its title, buttons and notice.
    let height = (ui.ctx().content_rect().height() - 260. - notice).max(ROW * 3.);
    ScrollArea::vertical()
        .id_salt(("contacts", m.scope))
        .max_height(height)
        // Inside the page's own scrolling the default minimum is one row.
        .min_scrolled_height(height)
        .auto_shrink([false, true])
        .show_rows(ui, ROW, count, |ui, range| {
            for row in range.filter_map(|index| m.contacts.row(index)) {
                if entry(ui, m, row.peer, row.name(), p) {
                    choice = Some(Choice::Open(row.peer));
                }
            }
        });
    choice
}

fn entry(ui: &mut Ui, m: &Model, peer: PeerId, name: Option<&str>, p: Palette) -> bool {
    let name = name.unwrap_or(UNNAMED);
    let (_, r) = ui.allocate_space(vec2(ui.available_width(), ROW));
    let id = egui::Id::unique(("contact", m.scope, peer));
    let opening = m.contacts.opening() == Some(peer);
    let response = ui.interact(r, id, Sense::click());
    response.widget_info(|| {
        let label = if opening {
            format!("{name}. {LOADING}")
        } else {
            name.to_owned()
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
    crate::chats::avatar(ui, center, radius, peer, name, p);
    let x = center.x + radius + 11.;
    let painter = ui.painter_at(egui::Rect::from_min_max(
        pos2(x, r.top()),
        pos2(r.right() - 8., r.bottom()),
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
    if opening {
        line(center.y - 9., name, 16., p.chat_name);
        line(center.y + 11., LOADING, 13., p.muted);
    } else {
        line(center.y, name, 16., p.chat_name);
    }
    response.clicked()
}
