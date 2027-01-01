// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::model::DialogFilter;
use egui::{Atom, Popup, RectAlign};

#[cfg(test)]
mod tests;

impl DialogFilter {
    fn title(self) -> &'static str {
        match self {
            Self::All => "Все",
            Self::Unread => "Непрочитанные",
            Self::Pinned => "Закреплённые",
            Self::Groups => "Группы",
            Self::Channels => "Каналы",
        }
    }

    // Leave room for the query in the resizable 240-point side panel.
    fn caption(self, available: f32) -> (&'static str, f32) {
        match self {
            Self::All => (self.title(), 58.),
            Self::Groups | Self::Channels => (self.title(), 88.),
            Self::Unread if available < 240. => ("Непроч.", 88.),
            Self::Pinned if available < 240. => ("Закреп.", 88.),
            _ => (self.title(), 142.),
        }
    }
}

pub(super) fn empty(m: &Model) -> Option<&'static str> {
    if !m.filter.trim().is_empty() {
        return Some("Среди загруженных чатов ничего не найдено");
    }
    match m.dialog_filter() {
        DialogFilter::All => None,
        DialogFilter::Unread => Some("Среди загруженных чатов нет непрочитанных"),
        DialogFilter::Pinned => Some("Среди загруженных чатов нет закреплённых"),
        DialogFilter::Groups => Some("Среди загруженных чатов нет групп"),
        DialogFilter::Channels => Some("Среди загруженных чатов нет каналов"),
    }
}

pub(super) fn search(ui: &mut Ui, m: &mut Model, p: Palette, search_id: egui::Id) {
    let current = m.dialog_filter();
    let (caption, width) = current.caption(ui.available_width());
    let r = ui.add_sized(
        [
            ui.available_width() - width - ui.spacing().item_spacing.x,
            34.,
        ],
        TextEdit::singleline(&mut m.filter)
            .id(search_id)
            .event_filter(chat_keys::EDIT_KEYS)
            .frame(Frame::NONE)
            .align(Align2::LEFT_CENTER)
            .hint_text("Поиск")
            .char_limit(128),
    );
    if r.changed() {
        m.edit_filter();
    }

    let caret = Atom::paint(vec2(10., 6.), move |ui, args| {
        let rect = args.rect.shrink(1.);
        ui.painter().add(egui::Shape::line(
            vec![rect.left_top(), rect.center_bottom(), rect.right_top()],
            Stroke::new(1.5, p.text),
        ));
    });
    let button = ui
        .push_id(("dialog-filter", m.scope), |ui| {
            ui.add_sized(
                [width, 30.],
                Button::new((RichText::new(caption).size(13.).color(p.text), caret))
                    .gap(5.)
                    .corner_radius(15)
                    .fill(if current == DialogFilter::All {
                        p.panel
                    } else {
                        p.selected
                    }),
            )
        })
        .inner
        .on_hover_text("Фильтр загруженных чатов");
    // The button can appear where "Закрыть" of the search has been pressed.
    let toggle = super::question::pressed(&button).then_some(egui::SetOpenCommand::Toggle);
    let menu = Popup::menu(&button)
        .open_memory(toggle)
        .align(RectAlign::BOTTOM_END)
        .width(174.)
        .accessible_name("Фильтр загруженных чатов")
        .show(|ui| {
            // Swallow outside clicks below the choices, like egui::Modal.
            let screen = ui.ctx().content_rect();
            let mut backdrop = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(screen)
                    .sense(Sense::CLICK | Sense::DRAG),
            );
            backdrop.set_min_size(screen.size());
            for filter in [
                DialogFilter::All,
                DialogFilter::Unread,
                DialogFilter::Pinned,
                DialogFilter::Groups,
                DialogFilter::Channels,
            ] {
                let row = ui.selectable_label(current == filter, filter.title());
                if button.clicked() && current == filter {
                    row.request_focus();
                }
                if row.clicked() {
                    m.set_dialog_filter(filter);
                    ui.close();
                }
            }
        });
    let expanded = match menu {
        Some(menu) if menu.response.should_close() => {
            button.request_focus();
            false
        }
        Some(menu) => {
            // Dismissing the menu must not open a chat or activate a
            // restored history underneath. Keep Tab inside the menu too.
            ui.memory_mut(|memory| memory.set_modal_layer(menu.response.layer_id));
            true
        }
        None => false,
    };
    ui.ctx().accesskit_node_builder(button.id, |node| {
        node.set_label(format!(
            "Фильтр загруженных чатов — {}",
            m.dialog_filter().title()
        ));
        node.set_has_popup(egui::accesskit::HasPopup::Menu);
        node.set_expanded(expanded);
    });
}
