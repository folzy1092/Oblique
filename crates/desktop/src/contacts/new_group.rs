// SPDX-License-Identifier: GPL-3.0-or-later
//! Steps for one new ordinary group: people, name, explicit creation. After
//! MawGram 0.7.0 boxes/add_contact_box.cpp and add_participants_box.cpp.
use super::{Choice, ROW, UNNAMED};
use crate::model::{
    Model,
    contacts::{Contacts, State},
    new_group::{Focus, NewGroup, Person, Step, explain},
};
use crate::theme::Palette;
use eframe::egui::{
    self, Align2, Event, FontId, Key, Rect, Response, RichText, ScrollArea, Sense, Stroke, Ui,
    pos2, vec2,
};
use oblique_telegram::{MAX_GROUP_PEOPLE, MAX_GROUP_TITLE, PeerId, Scope};

const HEADING: &str = "Новая группа";

/// The entrance on the contact page. Nobody can be chosen before the list is
/// there, but a running request can always be looked at.
pub(super) fn button(ui: &mut Ui, m: &mut Model, p: Palette) {
    let ready = m.contacts.state() == State::Ready && m.contacts.total() > 0;
    let response = ui
        .add_enabled_ui(ready || m.new_group.busy(), |ui| {
            p.action(ui, HEADING, false)
        })
        .inner;
    if m.new_group.take_focus(Focus::Open) {
        response.request_focus();
    }
    if response.clicked() {
        m.new_group();
    }
}

/// The open step in place of the contact list.
pub(super) fn show(ui: &mut Ui, m: &mut Model, p: Palette) -> Option<Choice> {
    let top = ui.cursor().top();
    ui.heading(HEADING);
    let choice = match m.new_group.step() {
        Step::Closed => None,
        Step::People => {
            match people(ui, m.scope, &mut m.contacts, &mut m.new_group, p, top) {
                Some(Press::Next) => m.new_group.ask_name(),
                Some(Press::Back) => {
                    m.group_back();
                }
                Some(Press::Cancel) => m.cancel_group(),
                Some(Press::Reload) => m.request_contacts(),
                None => (),
            }
            None
        }
        Step::Name => name(ui, m, p, top),
        Step::Unknown => unknown(ui, m, p),
    };
    m.new_group.seen();
    choice
}

/// Holding a key down must neither repeat a request nor dismiss its result.
pub(super) fn pressed(response: &Response) -> bool {
    let held = |event: &Event| {
        matches!(
            event,
            Event::Key {
                key: Key::Enter | Key::Space,
                pressed: true,
                repeat: true,
                ..
            }
        )
    };
    response.clicked() && !response.ctx.input(|i| i.events.iter().any(held))
}

pub(super) fn primary(ui: &mut Ui, p: Palette, enabled: bool, text: &str) -> Response {
    let text = RichText::new(text).color(p.on_primary).strong();
    ui.add_enabled(
        enabled,
        egui::Button::new(text)
            .fill(p.primary)
            .corner_radius(p.round),
    )
}

/// The height left for a list which starts here. The page scrolls as a whole,
/// so its margins and the bars above it have to fit in as well.
fn height(ui: &Ui, top: f32) -> f32 {
    let used = ui.cursor().top() - top;
    (ui.ctx().content_rect().height() - used - 150.).max(ROW * 2.)
}

pub(super) fn notices(ui: &mut Ui, group: &NewGroup, p: Palette) {
    if group.unsure() {
        ui.colored_label(
            p.danger,
            "Прошлая попытка не подтверждена. Группа могла быть создана. Сначала проверьте список чатов.",
        );
    }
    if group.gone() > 0 {
        ui.colored_label(
            p.danger,
            format!("Больше нет в контактах и в выборе: {}.", group.gone()),
        );
    }
    if let Some(trouble) = group.trouble() {
        ui.colored_label(p.danger, explain(trouble));
    }
}

pub(super) enum Press {
    Next,
    Back,
    Cancel,
    Reload,
}

/// The choice of people, for a new group and for an existing one.
pub(super) fn people(
    ui: &mut Ui,
    scope: Scope,
    contacts: &mut Contacts,
    group: &mut NewGroup,
    p: Palette,
    top: f32,
) -> Option<Press> {
    let mut press = None;
    let count = group.chosen().len();
    ui.label(format!(
        "Кого добавить? Выбрано: {count} из {MAX_GROUP_PEOPLE}"
    ));
    notices(ui, group, p);
    let ready = contacts.state() == State::Ready;
    if ready {
        search(ui, contacts, group);
    }
    // Above the list: always in sight, and Tab reaches them before the people.
    ui.horizontal_wrapped(|ui| {
        if primary(ui, p, count > 0, "Далее").clicked() {
            press = Some(Press::Next);
        }
        if ui.button("Назад").clicked() {
            press = Some(Press::Back);
        }
        if ui.button("Отмена").clicked() {
            press = Some(Press::Cancel);
        }
    });
    match contacts.state() {
        State::Ready => choices(ui, scope, contacts, group, p, top),
        State::Failed(error) => {
            ui.colored_label(p.danger, crate::errors::network(error));
            if ui.button("Повторить").clicked() {
                press = Some(Press::Reload);
            }
        }
        State::Idle | State::Loading => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Загрузка…");
            });
        }
    }
    press
}

fn search(ui: &mut Ui, contacts: &mut Contacts, group: &mut NewGroup) {
    const SEARCH: &str = "Поиск по имени";
    let response = ui.add(
        egui::TextEdit::singleline(&mut *contacts.query)
            .id_salt("new-group-search")
            .hint_text(SEARCH)
            .char_limit(80)
            .align(Align2::LEFT_CENTER)
            .desired_width(f32::INFINITY),
    );
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label(SEARCH));
    let entered = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    // Type a part of the name, press Enter, type the next one.
    if entered && !contacts.query.trim().is_empty() && contacts.matching() > 0 {
        let first = contacts.row(0);
        if let Some(row) = first.filter(|row| !group.is_chosen(row.peer)) {
            group.toggle(row.peer, row.name().unwrap_or_default());
        }
        contacts.query = Default::default();
    }
    if entered || group.take_focus(Focus::Search) {
        response.request_focus();
    }
}

fn choices(
    ui: &mut Ui,
    scope: Scope,
    contacts: &mut Contacts,
    group: &mut NewGroup,
    p: Palette,
    top: f32,
) {
    let count = contacts.matching();
    if count == 0 {
        ui.label("Контакты не найдены");
        return;
    }
    let height = height(ui, top);
    let mut clicked = None;
    ScrollArea::vertical()
        .id_salt(("new-group-people", scope))
        .max_height(height)
        // Inside the page's own scrolling the default minimum is one row.
        .min_scrolled_height(height)
        .auto_shrink([false, true])
        .show_rows(ui, ROW, count, |ui, range| {
            for row in range.filter_map(|index| contacts.row(index)) {
                let name = row.name().unwrap_or(UNNAMED);
                let chosen = group.is_chosen(row.peer);
                let id = egui::Id::unique(("new-group-person", scope, row.peer));
                let (r, response) = line(ui, id, row.peer, name, Sense::click(), p, 34.);
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::CheckBox, true, chosen, name)
                });
                tick(ui, r, chosen, p);
                if response.clicked() {
                    clicked = Some((row.peer, row.name().unwrap_or_default().to_owned()));
                }
            }
        });
    if let Some((peer, name)) = clicked {
        group.toggle(peer, &name);
    }
}

fn tick(ui: &Ui, row: Rect, chosen: bool, p: Palette) {
    let mark = Rect::from_center_size(pos2(row.right() - 22., row.center().y), vec2(20., 20.));
    let painter = ui.painter();
    if chosen {
        painter.rect_filled(mark, 6, p.primary);
        let point = |x, y| mark.min + vec2(x, y);
        let stroke = Stroke::new(2., p.on_primary);
        painter.line(
            vec![point(5., 10.5), point(8.5, 14.), point(15., 6.5)],
            stroke,
        );
    } else {
        let stroke = Stroke::new(1.5, p.outline);
        painter.rect_stroke(mark, 6, stroke, egui::StrokeKind::Inside);
    }
}

/// One person, like a row of the contact list, with room for a mark.
fn line(
    ui: &mut Ui,
    id: egui::Id,
    peer: PeerId,
    name: &str,
    sense: Sense,
    p: Palette,
    room: f32,
) -> (Rect, Response) {
    let (_, r) = ui.allocate_space(vec2(ui.available_width(), ROW));
    let response = ui.interact(r, id, sense);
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
    ui.painter_at(Rect::from_min_max(
        pos2(x, r.top()),
        pos2(r.right() - 8. - room, r.bottom()),
    ))
    .text(
        pos2(x, center.y),
        Align2::LEFT_CENTER,
        name,
        FontId::proportional(16.),
        p.chat_name,
    );
    (r, response)
}

fn name(ui: &mut Ui, m: &mut Model, p: Palette, top: f32) -> Option<Choice> {
    const TITLE: &str = "Название группы";
    let mut choice = None;
    let busy = m.new_group.busy();
    ui.label(TITLE);
    let field = ui
        .add_enabled_ui(!busy, |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut *m.new_group.title)
                    .id_salt("new-group-title")
                    .char_limit(MAX_GROUP_TITLE)
                    .align(Align2::LEFT_CENTER)
                    .desired_width(f32::INFINITY),
            )
        })
        .inner;
    ui.ctx()
        .accesskit_node_builder(field.id, |node| node.set_label(TITLE));
    // Enter must not create anything. Only the button below does.
    if (field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)))
        || m.new_group.take_focus(Focus::Title)
    {
        field.request_focus();
    }
    notices(ui, &m.new_group, p);
    ui.horizontal_wrapped(|ui| {
        if busy {
            ui.spinner();
            primary(ui, p, false, "Создаём группу…");
            if ui.button("К списку чатов").clicked() {
                choice = Some(Choice::Back);
            }
            return;
        }
        let ready = !m.new_group.chosen().is_empty();
        let create = primary(ui, p, ready, "Создать");
        if m.new_group.take_focus(Focus::Create) {
            create.request_focus();
        }
        if pressed(&create) {
            m.create_group();
        }
        if ui.button("Назад").clicked() {
            m.group_back();
        }
        if ui.button("Отмена").clicked() {
            m.cancel_group();
        }
    });
    if busy {
        ui.weak("Уход со страницы не отменит уже отправленный запрос.");
    }
    members(ui, m.scope, &m.new_group, p, top);
    choice
}

pub(super) fn members(ui: &mut Ui, scope: Scope, group: &NewGroup, p: Palette, top: f32) {
    let people = group.chosen();
    if people.is_empty() {
        ui.label("Никто не выбран. Вернитесь назад, чтобы выбрать людей.");
        return;
    }
    ui.label(format!("Выбранные люди: {}", people.len()));
    let height = height(ui, top);
    ScrollArea::vertical()
        .id_salt(("new-group-chosen", scope))
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, true])
        .show_rows(ui, ROW, people.len(), |ui, range| {
            for person in &people[range] {
                let name = shown(person);
                let id = egui::Id::unique(("new-group-chosen", scope, person.peer));
                let sense = Sense::focusable_noninteractive();
                let room = if person.unreachable { 34. } else { 0. };
                let (r, response) = line(ui, id, person.peer, name, sense, p, room);
                response.widget_info(|| {
                    let label = if person.unreachable {
                        format!("{name}. Сейчас недоступен")
                    } else {
                        name.to_owned()
                    };
                    egui::WidgetInfo::labeled(egui::Role::Label, true, label)
                });
                if person.unreachable {
                    let center = pos2(r.right() - 22., r.center().y);
                    let painter = ui.painter();
                    painter.circle_filled(center, 10., p.danger);
                    let font = FontId::proportional(15.);
                    painter.text(center, Align2::CENTER_CENTER, "!", font, p.surface);
                }
            }
        });
}

fn shown(person: &Person) -> &str {
    if person.name.is_empty() {
        UNNAMED
    } else {
        &person.name
    }
}

fn unknown(ui: &mut Ui, m: &mut Model, p: Palette) -> Option<Choice> {
    ui.colored_label(
        p.danger,
        "Понятного ответа от Telegram нет. Группа могла быть создана.",
    );
    ui.label("Не создавайте её снова, пока не проверите список чатов. Новая группа может появиться в нём только после повторного подключения: нажмите «Отключиться от сети» в настройках и подключитесь ещё раз. Можно проверить и в другом приложении Telegram.");
    let chats = p.action(ui, "К списку чатов", true);
    if m.new_group.take_focus(Focus::Chats) {
        chats.request_focus();
    }
    pressed(&chats).then_some(Choice::Back)
}

/// Over the opened group: who is missing there, and that nobody was invited.
pub fn report(ctx: &egui::Context, m: &mut Model, p: Palette) {
    let Some(report) = m.new_group.report() else {
        // While the window closes, egui still refuses to focus what is behind.
        if let Some(group) = m
            .new_group
            .take_returning()
            .filter(|g| m.primary == Some(*g))
        {
            let composer = crate::chat_keys::composer_id(m.scope, group);
            ctx.memory_mut(|memory| memory.request_focus(composer));
            ctx.request_repaint();
        }
        return;
    };
    let id = egui::Id::unique(("new-group-report", m.scope, report.group));
    let people = report.people.iter().map(|(name, person)| {
        let premium = "Можно добавить с подпиской Telegram Premium.";
        (name.as_str(), if person.premium { premium } else { "" })
    });
    let window = Window {
        heading: "Добавлены не все",
        intro: "Группа создана, но этих людей Telegram в неё не добавил:",
        people: people.collect(),
        end: "Чаще всего это запрещают настройки приватности. Приглашения этим людям не отправлены.",
    };
    if window.show(ctx, id, p, true) {
        m.new_group.close_report();
        ctx.request_repaint();
    }
}

/// People who may be missing in a group, each with what is known about it.
pub(super) struct Window<'a> {
    pub(super) heading: &'a str,
    pub(super) intro: &'a str,
    pub(super) people: Vec<(&'a str, &'a str)>,
    pub(super) end: &'a str,
}

impl Window<'_> {
    /// Over the chats, until it is closed on purpose. Presses made before it
    /// was `ready` do not count.
    pub(super) fn show(self, ctx: &egui::Context, id: egui::Id, p: Palette, ready: bool) -> bool {
        let frame = egui::Frame::new()
            .fill(p.surface)
            .corner_radius(p.round)
            .inner_margin(14);
        let dialog = egui::Modal::new(id).frame(frame).show(ctx, |ui| {
            p.apply(ui);
            let size = ctx.content_rect().size();
            ui.set_width((size.x - 70.).clamp(240., 460.));
            ui.heading(self.heading);
            ui.label(self.intro);
            ScrollArea::vertical()
                .max_height((size.y - 330.).clamp(65., 350.))
                .show(ui, |ui| {
                    for (name, note) in self.people {
                        ui.strong(if name.is_empty() { UNNAMED } else { name });
                        if !note.is_empty() {
                            ui.weak(note);
                        }
                    }
                });
            ui.label(self.end);
            p.action(ui, "Понятно", true)
        });
        // A stray click outside must not hide the only list of these people.
        let escape = |i: &mut egui::InputState| i.consume_key(egui::Modifiers::NONE, Key::Escape);
        let escaped = dialog.is_top_modal && ctx.input_mut(escape);
        let closed = ready && (pressed(&dialog.inner) || escaped);
        // Another window may have been open when this one appeared. The
        // keyboard comes here as soon as this one is on top, and again after
        // a stray click or an early Escape: egui drops the focus on both.
        let greeted = id.with("greeted");
        let first = !ctx.data(|d| d.get_temp(greeted).unwrap_or(false));
        if closed {
            ctx.data_mut(|d| d.remove::<bool>(greeted));
        } else if dialog.is_top_modal && (first || ctx.memory(|m| m.focused().is_none())) {
            dialog.inner.request_focus();
            ctx.data_mut(|d| d.insert_temp(greeted, true));
        }
        closed
    }
}
