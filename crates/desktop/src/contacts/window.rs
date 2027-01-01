// SPDX-License-Identifier: GPL-3.0-or-later
//! The window which adds or removes one contact, over the page or the chat it
//! was opened from. Its buttons are always visible, whatever the names are.
use super::{ADD, ADDING, CHECK, REFRESH, REMOVE, REMOVING, UNSURE};
use crate::chats::question::meant;
use crate::model::Model;
use crate::model::contacts::State;
use crate::model::contacts::people::{Form, Note, Stage, not_done, reason};
use crate::theme::Palette;
use eframe::egui::{self, Button, Context, Id, Key, TextEdit, Ui};
use oblique_telegram::contact_edit::{MAX_NAME, Standing};
use oblique_telegram::{Auth, PeerId};
use zeroize::Zeroizing;

#[derive(Clone, Copy)]
enum Action {
    Close,
    Confirm,
    Reread,
    Refresh,
}

pub fn show(ctx: &Context, m: &mut Model, p: Palette) {
    m.check_contact_window();
    if let Some(mut window) = m.contacts.people.take_window() {
        let id = Id::unique(("contact-window", m.scope, window.peer));
        let fields = fields();
        let fresh = std::mem::take(&mut window.fresh);
        let now = ctx.input(|i| i.time);
        if fresh {
            window.shown = now;
        }
        let account = m.scope.account.0;
        let hide = p.streamer.elsewhere(window.peer, None).name;
        let person = if hide {
            crate::streamer::HIDDEN.into()
        } else if window.name.is_empty() {
            super::UNNAMED.into()
        } else {
            crate::model::short_line(&window.name, 60)
        };
        let frame = egui::Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1., p.outline))
            .corner_radius(p.round)
            .inner_margin(16);
        let result = egui::Modal::new(id).frame(frame).show(ctx, |ui| {
            p.apply(ui);
            let screen = ctx.content_rect();
            ui.set_width((screen.width() - 64.).clamp(210., 396.));
            ui.heading(match window.stage {
                Stage::Remove(_) | Stage::Sending(None) => "Удалить из контактов?",
                Stage::Unknown => "Результат неизвестен",
                Stage::Outdated => "Ничего не изменено",
                _ => "Новый контакт",
            });
            ui.label(format!("Аккаунт №{account} · {person}"));
            let mut action = None;
            // Keep the buttons outside the scroll area.
            let height = (screen.height() - 240.).max(60.);
            let done = egui::ScrollArea::vertical()
                .id_salt("contact-body")
                .max_height(height)
                // Or a taller stage would grow line by line for several frames.
                .min_scrolled_height(height)
                .show(ui, |ui| match &mut window.stage {
                    Stage::Add(form) => add(ui, form, p, fields, fresh, hide),
                    stage => {
                        message(ui, stage, &person, p);
                        false
                    }
                })
                .inner;
            ui.add_space(4.);
            let focus = match () {
                () if fresh => Focus::Fresh,
                () if done => Focus::Main,
                () => Focus::Free,
            };
            let early = now - window.shown < 0.5;
            buttons(ui, &window.stage, focus, early, &mut action);
            action
        });
        // The second click of a pair may land next to the window. It must
        // neither close what the first has opened nor hide what it has started.
        // No click there takes typed names away.
        let waiting = matches!(window.stage, Stage::Sending(_));
        let typed = matches!(&window.stage, Stage::Add(form) if form.typed);
        let kept = typed || now - window.shown < 0.5;
        let beside = kept && result.backdrop_response.clicked();
        let close = (!waiting && !beside && result.should_close()).then_some(Action::Close);
        let action = result.inner.or(close);
        let editing = matches!(window.stage, Stage::Add(_));
        m.contacts.people.put_window(window);
        // Never leave a name in egui's memory of the text fields.
        if action.is_some() || (fresh && !editing) {
            forget(ctx, fields);
        }
        match action {
            Some(Action::Close) => m.close_contact_window(),
            Some(Action::Confirm) => m.confirm_contact(),
            Some(Action::Reread) => m.reread_contact(),
            Some(Action::Refresh) => {
                m.close_contact_window();
                m.request_contacts();
            }
            None => (),
        }
        if action.is_some() {
            ctx.request_repaint();
        }
    } else {
        // The connection or the list may have closed the window meanwhile.
        forget(ctx, fields());
        // One frame later: until then the closed window still keeps the focus
        // away from everything below it.
        if !crate::chat_keys::held(ctx)
            && let Some(id) = m.contacts.people.take_focus()
        {
            ctx.memory_mut(|memory| memory.request_focus(id));
            ctx.request_repaint();
        }
    }
}

/// The same for every person, so that what was typed can always be found.
fn fields() -> Id {
    Id::unique("contact-window-names")
}

/// The button of an open private chat. Only the list can tell whether it adds
/// or removes, so it is requested once per connection, as on its own page.
pub fn chat_button(ui: &mut Ui, m: &Model, p: Palette, peer: PeerId) -> Option<Wish> {
    if m.auth != Auth::Authorized {
        return None;
    }
    let people = &m.contacts.people;
    let state = m.contacts.state();
    let waiting = match people.changing(peer) {
        Some(true) => Some(ADDING),
        Some(false) => Some(REMOVING),
        None => matches!(state, State::Idle | State::Loading).then_some("Загрузка контактов…"),
    };
    if let Some(text) = waiting {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(text);
        });
        return (state == State::Idle).then_some(Wish::Refresh);
    }
    ui.push_id(("contact-change", peer), |ui| {
        if people.unsure() {
            ui.colored_label(p.danger, UNSURE);
        }
        if let State::Failed(error) = state {
            let error = crate::errors::network(error);
            ui.colored_label(p.danger, format!("Не удалось загрузить контакты. {error}"));
            // Telegram can still say what it knows about this one person.
            let may = m.may_ask_about(peer);
            let ask = ui.add_enabled_ui(may, |ui| p.action(ui, CHECK, false));
            if ask.inner.clicked() {
                return Some(Wish::Change(ask.inner.id));
            }
        }
        if people.unsure() || matches!(state, State::Failed(_)) {
            let refresh = p.action(ui, REFRESH, false);
            return refresh.clicked().then_some(Wish::Refresh);
        }
        let title = if m.contacts.listed(peer).is_some() {
            REMOVE
        } else {
            ADD
        };
        let button = ui.add_enabled_ui(!people.blocked(), |ui| p.action(ui, title, false));
        button
            .inner
            .clicked()
            .then_some(Wish::Change(button.inner.id))
    })
    .inner
}

pub enum Wish {
    /// Open the window and return the focus here afterwards.
    Change(Id),
    Refresh,
}

pub fn fulfil(m: &mut Model, peer: PeerId, wish: Wish) {
    match wish {
        Wish::Refresh => m.request_contacts(),
        Wish::Change(id) if m.contacts.listed(peer).is_some() => m.begin_removing(peer, id, id),
        Wish::Change(id) => {
            let name = m.dialog(peer).map(|dialog| dialog.title.clone());
            m.begin_adding(peer, &name.unwrap_or_default(), id, id);
        }
    }
}

fn forget(ctx: &Context, id: Id) {
    for field in ["first", "last"] {
        ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(id.with(field)));
    }
}

/// Returns whether Enter has just left the last field.
fn add(ui: &mut Ui, form: &mut Form, p: Palette, id: Id, fresh: bool, hide: bool) -> bool {
    if fresh {
        forget(ui.ctx(), id);
    }
    if form.removed {
        ui.label("Проверка показала, что этого человека уже нет в ваших контактах.");
    }
    if let Some(note) = form.note {
        warning(ui, note, true, p);
    }
    let first = field(ui, "Имя", &mut form.first, id.with("first"), hide);
    let last = field(ui, "Фамилия", &mut form.last, id.with("last"), hide);
    form.typed |= first.changed() || last.changed();
    if fresh {
        first.request_focus();
    }
    // Enter moves on, but never sends anything from a text field. While it is
    // held down it does not move at all.
    let enter = !repeated(ui);
    let done = |field: &egui::Response| {
        // egui reports a lost focus for one frame more.
        let now = ui.memory(|memory| memory.had_focus_last_frame(field.id));
        now && field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
    };
    let (first_done, last_done) = (done(&first), done(&last));
    if first_done {
        let next = if enter { &last } else { &first };
        next.request_focus();
    } else if last_done && !enter {
        last.request_focus();
    }
    if form.asks_phone {
        let before = form.share_phone;
        let choice = ui.checkbox(
            &mut form.share_phone,
            "Показывать этому человеку мой номер телефона",
        );
        if repeated(ui) && !choice.clicked_by(egui::PointerButton::Primary) {
            form.share_phone = before;
        }
    } else {
        ui.colored_label(
            p.muted,
            "Этот человек сможет увидеть ваш номер телефона, если настройки конфиденциальности Telegram разрешают это контактам.",
        );
    }
    enter && last_done
}

/// Whether Enter or Space is held down. It pressed something else before.
fn repeated(ui: &Ui) -> bool {
    ui.input(|i| {
        i.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key {
                    key: Key::Enter | Key::Space,
                    pressed: true,
                    repeat: true,
                    ..
                }
            )
        })
    })
}

fn field(
    ui: &mut Ui,
    title: &str,
    text: &mut Zeroizing<String>,
    id: Id,
    hide: bool,
) -> egui::Response {
    let title = ui.label(title);
    ui.add(
        TextEdit::singleline(&mut **text)
            .id(id)
            .char_limit(MAX_NAME)
            .password(hide)
            .align(egui::Align2::LEFT_CENTER)
            .desired_width(f32::INFINITY),
    )
    .labelled_by(title.id)
}

fn warning(ui: &mut Ui, note: Note, adding: bool, p: Palette) {
    let text = format!("{} {}", not_done(adding), reason(note));
    ui.colored_label(p.danger, text);
}

fn message(ui: &mut Ui, stage: &Stage, person: &str, p: Palette) {
    let waiting = |ui: &mut Ui, text| {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(text);
        });
    };
    match stage {
        Stage::Reading(_) => waiting(ui, "Загружаем сведения…"),
        Stage::Unread(error) => {
            let error = crate::errors::network(*error);
            ui.colored_label(p.danger, format!("Не удалось загрузить сведения. {error}"));
        }
        Stage::Barred(standing) => {
            ui.label(match standing {
                Standing::Listed => "Этот человек уже в ваших контактах.",
                Standing::Bot => "Бота нельзя добавить в контакты.",
                Standing::Own => "Это ваш аккаунт. Его нельзя добавить в контакты.",
                Standing::Deleted => "Этот аккаунт удалён. Его нельзя добавить в контакты.",
                Standing::Stranger => "Этого человека нельзя добавить в контакты.",
            });
        }
        Stage::Remove(note) => {
            if let Some(note) = *note {
                warning(ui, note, false, p);
            }
            ui.label(format!(
                "Контакт «{person}» исчезнет на всех ваших устройствах. Чат с этим человеком останется."
            ));
        }
        Stage::Sending(form) => {
            waiting(ui, if form.is_some() { ADDING } else { REMOVING });
            ui.label("Результат пока неизвестен. Закрытие окна не отменит запрос.");
        }
        Stage::Unknown => {
            ui.label("Telegram не подтвердил изменение. Возможно, оно уже выполнено. Обновите список контактов, чтобы проверить.");
        }
        Stage::Outdated => {
            ui.label("Сведения об этом человеке изменились, пока окно было открыто. Обновите список контактов и проверьте его.");
        }
        Stage::Add(_) => (),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    /// The first frame of a stage.
    Fresh,
    /// The last field has passed it on.
    Main,
    Free,
}

fn buttons(ui: &mut Ui, stage: &Stage, focus: Focus, early: bool, action: &mut Option<Action>) {
    // The harmless button gets the focus of a new stage. In the form the first
    // field has already taken it. While a change is under way nothing has it,
    // or a second Enter would close the window.
    let (close, main) = match stage {
        Stage::Reading(_) => ("Отмена", None),
        Stage::Unread(_) => ("Закрыть", Some(("Повторить", Action::Reread, true))),
        Stage::Barred(Standing::Listed) | Stage::Unknown | Stage::Outdated => {
            ("Закрыть", Some((REFRESH, Action::Refresh, true)))
        }
        Stage::Barred(_) | Stage::Sending(_) => ("Закрыть", None),
        Stage::Add(form) => (
            "Отмена",
            Some(("Добавить", Action::Confirm, form.complete())),
        ),
        Stage::Remove(_) => ("Отмена", Some(("Удалить", Action::Confirm, true))),
    };
    let held = repeated(ui);
    // Neither a held key nor the second click of the pair which has opened
    // this window is a choice in it.
    let chosen = |button: &egui::Response| {
        let pointer = button.clicked_by(egui::PointerButton::Primary);
        meant(button) && if pointer { !early } else { !held }
    };
    ui.horizontal_wrapped(|ui| {
        let close = ui.button(close);
        if focus == Focus::Fresh && !matches!(stage, Stage::Add(_) | Stage::Sending(_)) {
            close.request_focus();
        }
        if chosen(&close) {
            *action = Some(Action::Close);
        }
        if let Some((title, main, enabled)) = main {
            let button = ui.add_enabled(enabled, Button::new(title));
            if focus == Focus::Main {
                button.request_focus();
            } else if chosen(&button) {
                *action = Some(main);
            }
        }
    });
}
