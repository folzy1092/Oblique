// SPDX-License-Identifier: GPL-3.0-or-later
//! Steps for one new ordinary group: people, name, explicit creation. After
//! MawGram 0.7.0 boxes/add_contact_box.cpp and add_participants_box.cpp.
use super::{Choice, ROW, UNNAMED};
use crate::model::{
    Model,
    contacts::State,
    new_group::{Focus, Person, Step, UNCERTAIN, explain},
};
use crate::theme::Palette;
use eframe::egui::{
    self, Align2, Event, FontId, Key, Rect, Response, RichText, ScrollArea, Sense, Stroke, Ui,
    pos2, vec2,
};
use oblique_telegram::{MAX_GROUP_PEOPLE, MAX_GROUP_TITLE, PeerId};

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
    if pressed(&response) {
        m.new_group();
    }
}

/// The open step in place of the contact list.
pub(super) fn show(ui: &mut Ui, m: &mut Model, p: Palette) -> Option<Choice> {
    let top = ui.cursor().top();
    let settled = settled(ui.ctx(), "new-group-step", (m.scope, m.new_group.turn()));
    ui.heading(HEADING);
    let choice = match m.new_group.step() {
        Step::Closed => None,
        Step::People => {
            people(ui, m, p, top, settled);
            None
        }
        Step::Name => name(ui, m, p, top, settled),
        Step::Unknown => unknown(ui, m, p, settled),
    };
    m.new_group.seen();
    choice
}

/// How long buttons that have just appeared ignore presses, in seconds.
const SETTLE: f64 = 0.5;

/// Whether a press can already be meant for what is `shown` at this `place`.
/// Otherwise it is the rest of the press that has opened it. The place of the
/// buttons does not matter, and neither does how long a press is held.
pub(super) fn settled(ctx: &egui::Context, place: &str, shown: impl std::hash::Hash) -> bool {
    #[derive(Clone, Copy)]
    struct Shown {
        what: u64,
        since: f64,
        /// The current press of the pointer began too early.
        early: bool,
    }
    let what = egui::util::hash(shown);
    let (now, begins, held) = ctx.input(|i| {
        let pointer = &i.pointer;
        let held = pointer.any_down() || pointer.any_released();
        (i.time, pointer.any_pressed(), held)
    });
    ctx.data_mut(|data| {
        let new = Shown {
            what,
            since: now,
            early: held,
        };
        let state = data.get_temp_mut_or(egui::Id::unique(("settled", place)), new);
        if state.what != what {
            *state = new;
        }
        let early = now - state.since < SETTLE;
        if begins {
            state.early = early;
        } else if !held {
            state.early = false;
        }
        !early && !state.early
    })
}

/// Holding a key down must neither repeat a request nor dismiss its result.
/// The second click of a double one belongs to whatever was there before.
fn pressed(response: &Response) -> bool {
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
    response.clicked()
        && !response.double_clicked()
        && !response.triple_clicked()
        && !response.ctx.input(|i| i.events.iter().any(held))
}

fn primary(ui: &mut Ui, p: Palette, enabled: bool, text: &str) -> Response {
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

fn notices(ui: &mut Ui, m: &Model, p: Palette) {
    let group = &m.new_group;
    if group.unsure() {
        ui.colored_label(p.danger, UNCERTAIN);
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

fn people(ui: &mut Ui, m: &mut Model, p: Palette, top: f32, settled: bool) {
    let count = m.new_group.chosen().len();
    ui.label(format!(
        "Кого добавить? Выбрано: {count} из {MAX_GROUP_PEOPLE}"
    ));
    notices(ui, m, p);
    let ready = m.contacts.state() == State::Ready;
    if ready {
        search(ui, m);
    }
    // Above the list: always in sight, and Tab reaches them before the people.
    ui.horizontal_wrapped(|ui| {
        if pressed(&primary(ui, p, count > 0, "Далее")) && settled {
            m.new_group.ask_name();
        }
        ways_back(ui, m, settled);
    });
    match m.contacts.state() {
        State::Ready => choices(ui, m, p, top, settled),
        State::Failed(error) => {
            ui.colored_label(p.danger, crate::errors::network(error));
            if ui.button("Повторить").clicked() {
                m.request_contacts();
            }
        }
        State::Idle | State::Loading => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Загрузка…");
            });
        }
    }
}

fn ways_back(ui: &mut Ui, m: &mut Model, settled: bool) {
    if pressed(&ui.button("Назад")) && settled {
        m.group_back();
    }
    if pressed(&ui.button("Отмена")) && settled {
        m.cancel_group();
    }
}

fn search(ui: &mut Ui, m: &mut Model) {
    const SEARCH: &str = "Поиск по имени";
    let response = ui.add(
        egui::TextEdit::singleline(&mut *m.contacts.query)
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
    if entered && !m.contacts.query.trim().is_empty() && m.contacts.matching() > 0 {
        let first = m.contacts.row(0);
        if let Some(row) = first.filter(|row| !m.new_group.is_chosen(row.peer)) {
            m.new_group.toggle(row.peer, row.name().unwrap_or_default());
        }
        m.contacts.query = Default::default();
    }
    if entered || m.new_group.take_focus(Focus::Search) {
        response.request_focus();
    }
}

fn choices(ui: &mut Ui, m: &mut Model, p: Palette, top: f32, settled: bool) {
    let count = m.contacts.matching();
    if count == 0 {
        ui.label("Контакты не найдены");
        return;
    }
    let height = height(ui, top);
    let scope = m.scope;
    let mut clicked = None;
    ScrollArea::vertical()
        .id_salt(("new-group-people", scope))
        .max_height(height)
        // Inside the page's own scrolling the default minimum is one row.
        .min_scrolled_height(height)
        .auto_shrink([false, true])
        .show_rows(ui, ROW, count, |ui, range| {
            for row in range.filter_map(|index| m.contacts.row(index)) {
                let hide = p.streamer.elsewhere(row.peer, None);
                let name = hide.name(row.name().unwrap_or(UNNAMED));
                let chosen = m.new_group.is_chosen(row.peer);
                let id = egui::Id::unique(("new-group-person", scope, row.peer));
                let (r, response) = line(ui, id, row.peer, name, Sense::click(), p, 34.);
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::CheckBox, true, chosen, name)
                });
                tick(ui, r, chosen, p);
                if response.clicked() && settled {
                    clicked = Some((row.peer, row.name().unwrap_or_default().to_owned()));
                }
            }
        });
    if let Some((peer, name)) = clicked {
        m.new_group.toggle(peer, &name);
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

/// One person, like a row of the contact list, with room for a mark. The name
/// comes already hidden in the streamer mode.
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
    let hide = p.streamer.elsewhere(peer, None);
    if hide.avatar {
        crate::streamer::avatar(ui, center, radius, p);
    } else {
        // The letter would tell the first one of a hidden name.
        let title = if hide.name { "" } else { name };
        crate::chats::avatar(ui, center, radius, peer, title, p);
    }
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

fn name(ui: &mut Ui, m: &mut Model, p: Palette, top: f32, settled: bool) -> Option<Choice> {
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
    notices(ui, m, p);
    ui.horizontal_wrapped(|ui| {
        if busy {
            ui.spinner();
            primary(ui, p, false, "Создаём группу…");
            if pressed(&ui.button("К списку чатов")) && settled {
                choice = Some(Choice::Back);
            }
            return;
        }
        let ready = !m.new_group.chosen().is_empty();
        let create = primary(ui, p, ready, "Создать");
        if m.new_group.take_focus(Focus::Create) {
            create.request_focus();
            // Long reasons can push it out of a small window.
            create.scroll_to_me(None);
        }
        if pressed(&create) && settled {
            m.create_group();
        }
        ways_back(ui, m, settled);
    });
    ui.weak(if busy {
        "Уход со страницы не отменит уже отправленный запрос."
    } else {
        "Таймер автоудаления из настроек Telegram группе не передаётся."
    });
    members(ui, m, p, top);
    choice
}

fn members(ui: &mut Ui, m: &Model, p: Palette, top: f32) {
    let people = m.new_group.chosen();
    if people.is_empty() {
        ui.label("Никто не выбран. Вернитесь назад, чтобы выбрать людей.");
        return;
    }
    ui.label(format!("Выбранные люди: {}", people.len()));
    let height = height(ui, top);
    let scope = m.scope;
    ScrollArea::vertical()
        .id_salt(("new-group-chosen", scope))
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, true])
        .show_rows(ui, ROW, people.len(), |ui, range| {
            for person in &people[range] {
                let hide = p.streamer.elsewhere(person.peer, None);
                let name = hide.name(shown(person));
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

fn unknown(ui: &mut Ui, m: &mut Model, p: Palette, settled: bool) -> Option<Choice> {
    ui.colored_label(
        p.danger,
        "Понятного ответа от Telegram нет. Группа могла быть создана.",
    );
    ui.label("Не создавайте её снова, пока не проверите список чатов. Новая группа может появиться в нём только после повторного подключения: нажмите «Отключиться от сети» в настройках и подключитесь ещё раз. Можно проверить и в другом приложении Telegram.");
    let chats = p.action(ui, "К списку чатов", true);
    if m.new_group.take_focus(Focus::Chats) {
        chats.request_focus();
    }
    (pressed(&chats) && settled).then_some(Choice::Back)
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
    let layer = egui::LayerId::new(egui::Order::Foreground, id);
    let top = ctx.memory(|memory| memory.top_modal_layer());
    if top.is_some_and(|top| top != layer) {
        // One window at a time. The keyboard belongs to the one already open.
        ctx.request_repaint_after(std::time::Duration::from_millis(150));
        return;
    }
    let fresh = top.is_none();
    let settled = settled(ctx, "new-group-report", id);
    let created = match m.dialog(report.group) {
        Some(dialog) => {
            let hide = p.streamer.elsewhere(report.group, dialog.group.as_deref());
            let title = crate::model::short_line(&dialog.title, 60);
            format!("Группа «{}» создана", hide.name(&title))
        }
        None => "Группа создана".into(),
    };
    let frame = egui::Frame::new()
        .fill(p.surface)
        .corner_radius(p.round)
        .inner_margin(14);
    let dialog = egui::Modal::new(id).frame(frame).show(ctx, |ui| {
        p.apply(ui);
        let size = ctx.content_rect().size();
        ui.set_width((size.x - 70.).clamp(240., 460.));
        ui.heading("Добавлены не все");
        ui.label(format!(
            "{created}, но этих людей Telegram в неё не добавил:"
        ));
        ScrollArea::vertical()
            .max_height((size.y - 330.).clamp(65., 350.))
            .show(ui, |ui| {
                for (name, person) in &report.people {
                    let name = if name.is_empty() { UNNAMED } else { name };
                    let hide = p.streamer.elsewhere(person.peer, None);
                    ui.strong(hide.name(name));
                    if person.premium {
                        ui.weak("Можно добавить с подпиской Telegram Premium.");
                    }
                }
            });
        ui.label(
            "Чаще всего это запрещают настройки приватности. Приглашения этим людям не отправлены.",
        );
        let close = p.action(ui, "Понятно", true);
        if fresh {
            close.request_focus();
        }
        pressed(&close) && settled
    });
    // A stray click outside must not hide the only list of these people.
    if dialog.inner
        || (dialog.is_top_modal
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)))
    {
        m.new_group.close_report();
        ctx.request_repaint();
    }
}
