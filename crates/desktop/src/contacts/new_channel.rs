// SPDX-License-Identifier: GPL-3.0-or-later
//! The form for one new private channel: title, description, explicit creation.
//! After MawGram 0.7.0 boxes/add_contact_box.cpp.
use super::Choice;
use super::new_group::{Press, pressed, primary, settled, ways_back};
use crate::model::{
    Model,
    new_channel::{Focus, Step, UNCERTAIN, explain},
};
use crate::theme::Palette;
use eframe::egui::{Align2, Event, Id, Key, Response, ScrollArea, TextEdit, Ui};
use oblique_telegram::{Auth, MAX_CHANNEL_ABOUT, MAX_GROUP_TITLE};

const HEADING: &str = "Новый канал";
const TITLE: &str = "Название канала";
const ABOUT: &str = "Описание (необязательно)";
/// About five lines.
const ABOUT_HEIGHT: f32 = 96.;
pub(super) const TITLE_FIELD: &str = "new-channel-title";
pub(super) const ABOUT_FIELD: &str = "new-channel-about";

/// The entrance on the contact page. A channel needs nobody from the list.
pub(super) fn button(ui: &mut Ui, m: &mut Model, p: Palette) {
    let ready = m.auth == Auth::Authorized;
    let response = ui
        .add_enabled_ui(ready, |ui| p.action(ui, HEADING, false))
        .inner;
    if m.new_channel.take_focus(Focus::Open) {
        response.request_focus();
    }
    if pressed(&response) {
        m.new_channel();
    }
}

/// The open step in place of the contact list.
pub(super) fn show(ui: &mut Ui, m: &mut Model, p: Palette) -> Option<Choice> {
    let shown = (m.scope, m.new_channel.turn());
    let settled = settled(ui.ctx(), "new-channel-step", shown);
    ui.heading(HEADING);
    let choice = match m.new_channel.step() {
        Step::Closed => None,
        Step::Form => form(ui, m, p, settled),
        Step::Unknown => unknown(ui, m, p, settled),
    };
    m.new_channel.seen();
    choice
}

fn held_enter(event: &Event) -> bool {
    matches!(
        event,
        Event::Key {
            key: Key::Enter,
            pressed: true,
            repeat: true,
            ..
        }
    )
}

fn field(ui: &mut Ui, enabled: bool, label: &str, edit: TextEdit<'_>) -> Response {
    let edit = edit.desired_width(f32::INFINITY);
    let response = ui.add_enabled(enabled, edit);
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label(label));
    response
}

fn form(ui: &mut Ui, m: &mut Model, p: Palette, settled: bool) -> Option<Choice> {
    let mut choice = None;
    let busy = m.new_channel.busy();
    ui.label(TITLE);
    let edit = TextEdit::singleline(&mut *m.new_channel.title)
        .id(Id::unique(TITLE_FIELD))
        .char_limit(MAX_GROUP_TITLE)
        .align(Align2::LEFT_CENTER);
    let title = field(ui, !busy, TITLE, edit);
    // Enter must not create anything. It leads to the description, as in MawGram.
    if title.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
        m.titled_channel();
    }
    let id = Id::unique(ABOUT_FIELD);
    if ui.memory(|memory| memory.has_focus(id)) {
        // The Enter which has led here may still be held down.
        ui.input_mut(|i| i.events.retain(|event| !held_enter(event)));
    }
    ui.label(ABOUT);
    let edit = TextEdit::multiline(&mut *m.new_channel.about)
        .id(id)
        .char_limit(MAX_CHANNEL_ABOUT)
        .desired_rows(3);
    // A long description must not push the buttons out of the window.
    let about = ScrollArea::vertical()
        .id_salt(ABOUT_FIELD)
        .max_height(ABOUT_HEIGHT)
        .show(ui, |ui| field(ui, !busy, ABOUT, edit))
        .inner;
    for (focus, field) in [(Focus::Title, title), (Focus::About, about)] {
        if m.new_channel.take_focus(focus) {
            field.request_focus();
        }
    }
    ui.label(
        "Канал будет частным. Ссылку-приглашение Oblique не создаёт и людей в канал не добавляет.",
    );
    if m.new_channel.unsure() {
        ui.colored_label(p.danger, UNCERTAIN);
    }
    if let Some(trouble) = m.new_channel.trouble() {
        ui.colored_label(p.danger, explain(trouble));
    }
    ui.horizontal_wrapped(|ui| {
        if busy {
            ui.spinner();
            primary(ui, p, false, "Создаём канал…");
            if pressed(&ui.button("К списку чатов")) && settled {
                choice = Some(Choice::Back);
            }
            return;
        }
        let create = primary(ui, p, true, "Создать");
        if m.new_channel.take_focus(Focus::Create) {
            create.request_focus();
            // Long reasons can push it out of a small window.
            create.scroll_to_me(None);
        } else if create.gained_focus() {
            create.scroll_to_me(None);
        }
        if pressed(&create) && settled {
            m.create_channel();
        }
        match ways_back(ui, settled) {
            Some(Press::Cancel) => m.cancel_channel(),
            Some(_) => drop(m.channel_back()),
            None => (),
        }
    });
    if busy {
        ui.weak("Уход со страницы не отменит уже отправленный запрос.");
    }
    choice
}

fn unknown(ui: &mut Ui, m: &mut Model, p: Palette, settled: bool) -> Option<Choice> {
    ui.colored_label(
        p.danger,
        "Понятного ответа от Telegram нет. Канал мог быть создан.",
    );
    ui.label("Не создавайте его снова, пока не проверите список чатов. Новый канал может появиться в нём только после повторного подключения: нажмите «Отключиться от сети» в настройках и подключитесь ещё раз. Можно проверить и в другом приложении Telegram.");
    let chats = p.action(ui, "К списку чатов", true);
    if m.new_channel.take_focus(Focus::Chats) {
        chats.request_focus();
    }
    (pressed(&chats) && settled).then_some(Choice::Back)
}
