// SPDX-License-Identifier: GPL-3.0-or-later
//! The panel of the search over all chats. It stands in place of their list
//! and paints its rows like the list does.
use super::*;
use crate::model::global_search::{Search, Stage};
use crate::model::held::Waits;
use egui::{Event, Id, Key, text_edit::TextEditState};
use oblique_telegram::Auth;

/// One field for the whole window, so that its words can be found and removed.
pub(crate) fn query_id() -> Id {
    Id::unique("global-message-query")
}

pub(crate) fn result_id(key: (PeerId, MessageId)) -> Id {
    Id::unique(("global-message", key))
}

/// The person closes the search and goes on writing where the cursor was.
pub(crate) fn dismiss(m: &mut Model) {
    // A result can have taken the place of that chat.
    let open = |peer: &PeerId| m.primary == Some(*peer) || m.secondary == Some(*peer);
    if let Some(back) = m.global_search.back.filter(open) {
        m.take_focus = Some(back);
    }
    m.global_search.close();
}

/// Once the search is closed, undo must not bring its words back.
pub(crate) fn tidy(ctx: &egui::Context, m: &Model) {
    if !m.global_search.is_open() {
        ctx.data_mut(|data| data.remove::<TextEditState>(query_id()));
    }
}

/// The mode for streamers can hide some chats only, while a search looks into
/// all of them. So there is none in it.
pub(super) fn button(ui: &mut Ui, m: &mut Model, p: &Palette) {
    let button = Button::new("Поиск по сообщениям")
        .fill(p.panel)
        .corner_radius(p.round);
    let ready = m.auth == Auth::Authorized && !p.streamer.on();
    let button = ui
        .add_enabled(ready, button)
        .on_disabled_hover_text("Недоступно без подключения и в режиме стримера");
    if button.is_pointer_button_down_on() || button.clicked() {
        // The press takes the cursor out of the message.
        let writes = |peer: &PeerId| {
            let id = chat_keys::composer_id(m.scope, *peer);
            ui.memory(|memory| memory.has_focus(id))
        };
        let mut panes = [m.primary, m.secondary].into_iter().flatten();
        m.global_search.back = panes.find(writes).or(m.global_search.back);
    }
    if button.clicked() {
        m.global_search.open();
        ui.ctx().request_repaint();
    }
}

/// Take a plain key from the field, with a modifier it belongs to the text.
/// Tells whether it was only held or has ended the composing of a word.
fn take(ui: &Ui, key: Key) -> Option<bool> {
    ui.input_mut(|input| {
        let composing = input.events.iter().any(|e| matches!(e, Event::Ime(_)));
        let mut taken = None;
        input.events.retain(|event| match event {
            Event::Key {
                key: pressed,
                pressed: true,
                repeat,
                modifiers,
                ..
            } if *pressed == key && modifiers.is_none() => {
                taken = Some(taken.unwrap_or(true) && (*repeat || composing));
                false
            }
            _ => true,
        });
        taken
    })
}

fn status(search: &Search, online: bool) -> Cow<'static, str> {
    let found = search.rows.len();
    match &search.stage {
        _ if search.too_long() => "Слишком длинный запрос. Сократите его.".into(),
        _ if search.opens() => "Открываем чат…".into(),
        Stage::Idle => "Запрос уходит в Telegram только по Enter или кнопке «Найти».".into(),
        Stage::Waits { .. } => "Поиск…".into(),
        Stage::More(_) if found == 0 => "На этой странице нет доступных сообщений".into(),
        Stage::More(_) => match search.count.filter(|&count| count > found) {
            Some(count) => format!("Показано {found} из {count}").into(),
            None => format!("Показано {found}, есть ещё").into(),
        },
        Stage::Complete if !search.hidden && found == 0 => "Ничего не найдено".into(),
        Stage::Complete if !search.hidden => format!("Найдено {found}").into(),
        Stage::Complete | Stage::Partial if found == 0 => {
            "Показать можно не всё: часть найденного скрыта или недоступна.".into()
        }
        Stage::Complete => {
            format!("Показано {found}. Часть найденного скрыта или недоступна.").into()
        }
        Stage::Partial => format!("Показано {found}. Если нужного нет, уточните запрос.").into(),
        Stage::Failed { error, .. } => crate::errors::network(*error).into(),
        Stage::Outdated if !online => "Нет соединения. Найденное могло измениться.".into(),
        Stage::Outdated => "История обновилась. Повторите поиск.".into(),
    }
}

/// Returns whether the search is open.
pub(super) fn panel(ui: &mut Ui, m: &mut Model, s: &Settings, p: &Palette) -> bool {
    if !m.global_search.is_open() {
        return false;
    }
    // A chat has stood in its place, and the keys go on here.
    let (shown, pass) = (Id::unique("search-shown"), ui.ctx().cumulative_pass_nr());
    let before = ui.data_mut(|data| std::mem::replace(data.get_temp_mut_or(shown, pass), pass));
    let free = m.primary.is_none() && ui.memory(|memory| memory.focused().is_none());
    m.global_search.focus |= before + 1 < pass && free;
    let typing = ui.memory(|memory| memory.has_focus(query_id()));
    let press = |key| typing.then(|| take(ui, key)).flatten();
    let (down, up) = (press(Key::ArrowDown), press(Key::ArrowUp));
    let mut enter = press(Key::Enter) == Some(false);
    let mut close = false;
    let mut find = false;
    let archive = m.archived;
    let waits = m.offline();
    let search = &mut m.global_search;
    let frame = p.panel_frame(9).corner_radius(12).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Поиск по сообщениям").strong().color(p.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close = ui.small_button("Закрыть").clicked();
            });
        });
        ui.weak(if archive {
            "Чаты архива"
        } else {
            "Все чаты вместе с архивом"
        });
        ui.horizontal(|ui| {
            let width = ui.available_width() - 62. - ui.spacing().item_spacing.x;
            let edit = ui.add_sized(
                [width.max(1.), 32.],
                TextEdit::singleline(&mut *search.query)
                    .id(query_id())
                    .event_filter(chat_keys::EDIT_KEYS)
                    .align(Align2::LEFT_CENTER)
                    .hint_text("Слово или фраза"),
            );
            if edit.changed() {
                search.edited();
            }
            if std::mem::take(&mut search.focus) {
                edit.request_focus();
            }
            let button = Button::new("Найти").min_size(vec2(62., 32.));
            let button = ui.add_enabled(search.ready() && waits.is_none(), button);
            find = Waits::over(waits, button).clicked();
        });
        ui.horizontal_wrapped(|ui| {
            if matches!(search.stage, Stage::Waits { .. }) || search.opens() {
                ui.spinner();
            }
            let status = ui.label(status(search, waits.is_none()));
            // Nobody has to look for what an answer says.
            ui.ctx().accesskit_node_builder(status.id, |node| {
                node.set_live(egui::accesskit::Live::Polite);
            });
        });
    });
    // The second click of the one which has opened it takes the cursor away.
    let twice = |i: &egui::InputState| {
        i.pointer
            .button_double_clicked(egui::PointerButton::Primary)
    };
    search.focus |= frame.response.contains_pointer() && ui.input(twice);
    if close {
        dismiss(m);
        ui.ctx().request_repaint();
        return true;
    }
    let mut reveal = None;
    if down == Some(false) && search.at_end() {
        // The button behind the last row.
        m.search_on();
    } else if let Some(down) = down.map(|_| true).or(up.map(|_| false)) {
        reveal = search.step(down);
    }
    let mut picked = None;
    if enter && let Some(key) = m.global_search.chosen {
        picked = Some(key);
        enter = false;
    }
    if enter || find {
        m.search_everywhere();
        m.global_search.focus = true;
    }
    picked = results(ui, m, s, p, reveal).or(picked);
    if let Some(key) = picked {
        m.open_found(key);
        ui.ctx().request_repaint();
    }
    true
}

/// The rows, and behind them what can be done to get more. Returns the message
/// which was clicked.
fn results(
    ui: &mut Ui,
    m: &mut Model,
    s: &Settings,
    p: &Palette,
    reveal: Option<usize>,
) -> Option<(PeerId, MessageId)> {
    let search = &m.global_search;
    let more = match search.stage {
        Stage::More(_) => Some("Ещё сообщения"),
        _ if search.can_retry() => Some("Повторить"),
        _ => None,
    };
    let height = if s.compact { 54. } else { 68. };
    ui.spacing_mut().item_spacing.y = 3.;
    let count = search.rows.len();
    let salt = "global-message-results";
    let mut area = ScrollArea::vertical();
    if let Some(row) = reveal {
        let top = row as f32 * (height + ui.spacing().item_spacing.y);
        let id = ui.make_persistent_id(egui::IdSalt::new(salt));
        let offset = egui::scroll_area::State::load(ui.ctx(), id)
            .map_or(0., |state| state.clamped_offset().y);
        let bottom = top + height - ui.available_height().max(height);
        area = area.vertical_scroll_offset(offset.clamp(bottom, top));
    }
    let times = when::Times::new(dialog_mute::Badges::new(&m.clock).now());
    let (mut picked, mut on) = (None, false);
    let rows = count + usize::from(more.is_some());
    area.id_salt(salt)
        .auto_shrink([false, false])
        .show_rows(ui, height, rows, |ui, range| {
            for index in range {
                let Some(row) = search.rows.get(index) else {
                    on = p.action(ui, more.unwrap_or_default(), false).clicked();
                    continue;
                };
                // The list knows a newer name than the answer.
                let title = m.dialog(row.key.0).map_or(&row.title, |d| &d.title);
                let chosen = search.chosen == Some(row.key);
                let (_, r) = ui.allocate_space(vec2(ui.available_width(), height));
                let response = ui.interact(r, result_id(row.key), Sense::click());
                response.widget_info(|| {
                    let label = format!("{}: {}", times.read(title, &row.head), row.line);
                    egui::WidgetInfo::selected(egui::Role::Button, true, chosen, label)
                });
                if chosen {
                    // The cursor stays in the field, so a screen reader has to
                    // be told which row the arrows have reached.
                    let row = response.id.accesskit_id();
                    ui.ctx().accesskit_node_builder(query_id(), |node| {
                        node.set_active_descendant(row);
                    });
                }
                // Rows can move between the press and the release. They also
                // come where "Ещё сообщения" has been pressed a moment ago.
                let pointer = response.clicked_by(egui::PointerButton::Primary);
                let again = response.double_clicked() || response.triple_clicked();
                if response.clicked()
                    && !again
                    && (!pointer || pointer_released_here(&response, egui::PointerButton::Primary))
                {
                    picked = Some(row.key);
                }
                if chosen || response.hovered() || response.has_focus() {
                    let fill = if chosen { p.selected } else { p.panel };
                    ui.painter().rect_filled(r, p.round, fill);
                }
                let (left, right) = (r.left() + 11., r.right() - 10.);
                let (upper, lower) = (r.center().y - 10., r.center().y + 12.);
                let mut painter = ui.painter_at(Rect::from_min_max(
                    pos2(left, r.top()),
                    pos2(right, r.bottom()),
                ));
                let line = when::paint_name(&painter, pos2(left, lower), &row.head, p);
                painter.text(
                    line,
                    Align2::LEFT_CENTER,
                    preview_line(&row.line, false),
                    FontId::proportional(14.),
                    p.muted,
                );
                let mut clip = painter.clip_rect();
                clip.max.x = times.paint(&painter, pos2(right, upper), &row.head, p);
                painter.shrink_clip_rect(clip);
                painter.text(
                    pos2(left, upper),
                    Align2::LEFT_CENTER,
                    text_prefix(title, 80),
                    FontId::proportional(16.),
                    p.chat_name,
                );
            }
        });
    if on {
        m.search_on();
        m.global_search.focus = true;
    }
    picked
}
