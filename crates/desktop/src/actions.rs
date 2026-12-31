//! A message mutation targets one visible revision. The connection performs
//! a second check against Telegram before attempting the write.
use crate::{
    chats::indicators,
    model::{Model, held::Waits},
    theme::Palette,
};
use eframe::egui::{self, Button, TextEdit};
use oblique_telegram::{Command, Failure, Message, MessageId, PeerId, Scope, TextKind};
use std::sync::Arc;
use zeroize::Zeroize;

const LATE_WRITE: &str = "Результат правки неизвестен. Проверка и повтор не отменяют прежний запрос. Telegram может выполнить его позже.";

/// Told after unlocking, because the lock closes the window of a correction.
pub(crate) const LOST: &str =
    "Oblique заблокировался, и начатая правка сообщения не сохранилась. Внесите её ещё раз.";
pub(crate) const UNKNOWN: &str =
    "Oblique заблокировался, пока сохранялась правка сообщения. Проверьте это сообщение в чате.";

/// Told when a text which somebody has begun goes with its window.
pub(crate) const GONE: &str =
    "Начатая правка сообщения не сохранилась: сообщение изменилось, удалено или его чат закрыт.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Edit,
    // An empty editor keeps protected history out of egui's clipboard and undo state.
    Replace,
    Delete,
}

/// What has become of the message since the person began.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    Same,
    /// The connection is back, but it has not told yet what the chat allows.
    Waits,
    Gone,
}

enum EditState {
    Ready,
    Saving(u64),
    Rejected(Failure),
    Checking { request: u64, _ticket: Arc<()> },
    Verified,
}

pub struct Change {
    scope: Scope,
    pub peer: PeerId,
    pub id: MessageId,
    expected: String,
    /// The same text without the words which nobody has uncovered.
    shown: String,
    replacement: Option<String>,
    operation: Operation,
    fresh: bool,
    sensitive: bool,
    confirmed: bool,
    // A read sees a snapshot. Even a matching one cannot settle a timed-out write.
    unconfirmed_write: bool,
    state: EditState,
}

impl Change {
    // The worker remembers durably acknowledged sends and performs a fresh
    // peer, author, content and text check before any edit or deletion.
    pub fn eligible(row: &Message, operation: Operation) -> bool {
        row.outgoing
            && match row.text_kind {
                TextKind::Plain | TextKind::Acknowledged => true,
                // Its look would get lost.
                TextKind::Formatted => operation == Operation::Delete,
                TextKind::Poll | TextKind::Other => false,
            }
            && row.document.is_none()
            && crate::chats::content::free(row)
            && row.id.0 > 0
            && (operation != Operation::Delete || row.peer.0 > -1_000_000_000_000)
    }

    pub fn new(scope: Scope, row: &Message, operation: Operation) -> Option<Self> {
        if !Self::eligible(row, operation) {
            return None;
        }
        Some(Self {
            scope,
            peer: row.peer,
            id: row.id,
            expected: row.text.clone(),
            shown: row.uncovered().into_owned(),
            replacement: match operation {
                Operation::Edit => Some(row.text.clone()),
                Operation::Replace => Some(String::new()),
                Operation::Delete => None,
            },
            operation,
            fresh: true,
            sensitive: false,
            confirmed: false,
            unconfirmed_write: false,
            state: EditState::Ready,
        })
    }

    fn found(&self, model: &Model) -> Found {
        if self.scope != model.scope
            || !model.shows_chats()
            || !(model.primary == Some(self.peer) || model.secondary == Some(self.peer))
            || model.dialog(self.peer).is_none()
            || model.group_unavailable(self.peer)
        {
            return Found::Gone;
        }
        if self.operation == Operation::Edit && !crate::chats::may_copy(model, self.peer) {
            return match model.waits(self.peer) {
                Some(Waits::Chat) => Found::Waits,
                _ => Found::Gone,
            };
        }
        let Some(t) = model.timelines.get(&self.peer) else {
            return Found::Gone;
        };
        let same = match t.rows.binary_search_by_key(&self.id.0, |m| m.id.0) {
            Ok(i) => {
                let row = &t.rows[i];
                Self::eligible(row, self.operation)
                    && row.peer == self.peer
                    && row.text == self.expected
            }
            // The loaded history does not reach so far back any more. The
            // worker looks at the message before it changes anything.
            Err(_) => !t.end && t.before.is_none_or(|first| self.id.0 < first.0),
        };
        if same { Found::Same } else { Found::Gone }
    }
    fn current(&self, model: &Model) -> bool {
        self.found(model) == Found::Same
    }
    fn pending(&self) -> Option<u64> {
        match self.state {
            EditState::Saving(request) | EditState::Checking { request, .. } => Some(request),
            _ => None,
        }
    }

    pub(crate) fn command(&mut self, model: &mut Model) -> Option<Command> {
        if self.pending().is_some()
            || model.waits_for(self.peer, self.id).is_some()
            || !self.current(model)
        {
            return None;
        }
        let (peer, id, expected) = (self.peer, self.id, self.expected.clone());
        if matches!(self.state, EditState::Rejected(_)) {
            let request = model.next_edit_request();
            let handle = Arc::new(());
            let ticket = Arc::downgrade(&handle);
            self.state = EditState::Checking {
                request,
                _ticket: handle,
            };
            return Some(Command::CheckEdit {
                request,
                peer,
                id,
                expected,
                ticket,
            });
        }
        match self.replacement.as_ref() {
            Some(text)
                if !text.trim().is_empty()
                    && text.trim() != expected.trim()
                    && indicators::excess(text) == 0
                    && (!matches!(self.state, EditState::Verified) || self.confirmed)
                    && (!model.guard.enabled
                        || self.confirmed
                        || !(self.sensitive || crate::paste_guard::looks_like_secret(text))) =>
            {
                let request = model.next_edit_request();
                self.state = EditState::Saving(request);
                self.confirmed = false;
                Some(Command::Edit {
                    request,
                    peer,
                    id,
                    expected,
                    text: text.clone(),
                })
            }
            Some(_) => None,
            None => Some(Command::DeleteForMe { peer, id, expected }),
        }
    }
}

pub(crate) fn edit_checked(m: &mut Model, peer: PeerId, id: MessageId, request: u64) {
    if let Some(change) = &mut m.change
        && (change.peer, change.id) == (peer, id)
        && matches!(change.state, EditState::Checking { request: active, .. } if active == request)
    {
        change.state = EditState::Verified;
        change.confirmed = false;
        change.fresh = true;
    }
}

pub(crate) fn edit_failed(
    m: &mut Model,
    peer: PeerId,
    id: MessageId,
    request: u64,
    error: Failure,
) {
    let Some(change) = &mut m.change else { return };
    if (change.peer, change.id, change.pending()) != (peer, id, Some(request)) {
        return;
    }
    if matches!(
        error,
        Failure::Stale | Failure::UnknownPeer | Failure::Revoked | Failure::Offline
    ) {
        m.change = None;
        m.network_error(error);
        return;
    }
    if matches!(change.state, EditState::Saving(_))
        && matches!(error, Failure::Timeout | Failure::Unconfirmed)
    {
        change.unconfirmed_write = true;
    }
    change.state = EditState::Rejected(error);
    change.confirmed = false;
    change.fresh = true;
}

/// The connection is being repaired. What was typed stays, and whatever was on
/// its way has to be checked before another attempt.
pub(crate) fn interrupt(m: &mut Model) {
    let Some(change) = &mut m.change else { return };
    let saving = matches!(change.state, EditState::Saving(_));
    if change.pending().is_some() {
        change.unconfirmed_write |= saving;
        change.state = EditState::Rejected(if saving {
            Failure::Unconfirmed
        } else {
            Failure::Offline
        });
        change.confirmed = false;
        change.fresh = true;
    }
}

/// The window goes with its text. A lock must not take either in silence.
pub(crate) fn lock(m: &mut Model) {
    let Some(change) = m.change.take() else {
        return;
    };
    if change.unconfirmed_write || matches!(change.state, EditState::Saving(_)) {
        m.say(UNKNOWN);
    } else if let Some(text) = &change.replacement
        && !text.is_empty()
        && *text != change.expected
    {
        m.say(LOST);
    }
}

/// The window goes with its text, and the person has to know it. The new words
/// of the message, if there are any, can be the ones which were typed here.
fn lose(m: &mut Model, change: &Change, now: Option<&str>) {
    let Some(typed) = change.replacement.as_deref().map(str::trim) else {
        return;
    };
    let begun = !typed.is_empty() && typed != change.expected.trim();
    if begun && now.map(str::trim) != Some(typed) {
        m.warn(GONE);
    }
}

/// The message has gone or may not be read here any more.
pub(crate) fn lost(m: &mut Model) {
    if let Some(change) = m.change.take() {
        lose(m, &change, None);
    }
}

/// Telegram tells a message anew. Its row need not be loaded any more.
pub(crate) fn told(m: &mut Model, row: &Message) {
    let changed = |change: &mut Change| {
        (change.peer, change.id) == (row.peer, row.id) && change.expected != row.text
    };
    if let Some(change) = m.change.take_if(changed) {
        lose(m, &change, Some(&row.text));
    }
}

fn row_text(m: &Model, change: &Change) -> Option<String> {
    let t = m.timelines.get(&change.peer)?;
    let row = t.rows.binary_search_by_key(&change.id.0, |row| row.id.0);
    Some(t.rows[row.ok()?].text.clone())
}

// A successful edit is delivered as an ordinary server message. Both that
// acknowledgement and a concurrent change invalidate the captured revision.
pub(crate) fn revoke(m: &mut Model) {
    let Some(change) = m.change.take() else {
        return;
    };
    if matches!(change.state, EditState::Ready) || change.found(m) != Found::Gone {
        m.change = Some(change);
    } else {
        let now = row_text(m, &change);
        lose(m, &change, now.as_deref());
    }
}
impl Drop for Change {
    fn drop(&mut self) {
        self.expected.zeroize();
        self.shown.zeroize();
        if let Some(value) = &mut self.replacement {
            value.zeroize();
        }
    }
}

pub fn confirm(ctx: &egui::Context, m: &mut Model, p: Palette) {
    let Some(mut change) = m.change.take() else {
        return;
    };
    let dialog = egui::Id::unique(("change", change.scope, change.peer, change.id));
    let editor = dialog.with("edit");
    let forget = || ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(editor));
    let found = change.found(m);
    if found == Found::Gone {
        forget();
        let now = row_text(m, &change);
        return lose(m, &change, now.as_deref());
    }
    // A deletion, revocation or disconnect can remove the old modal without
    // a cancel click. Never inherit its selection or undo history on reopening.
    if std::mem::take(&mut change.fresh) {
        forget();
    }
    let mut ok = false;
    let mut cancel = false;
    let result = egui::Modal::new(dialog).show(ctx, |ui| {
        let screen = ctx.content_rect();
        ui.set_width((screen.width() - 64.).clamp(210., 396.));
        let editing = change.replacement.is_some();
        ui.heading(if editing {
            "Изменить сообщение"
        } else {
            "Удалить у себя?"
        });
        let chat = m.dialog(change.peer);
        let hide = p
            .streamer
            .elsewhere(change.peer, chat.and_then(|d| d.group.as_deref()));
        if let Some(chat) = chat {
            let title = crate::model::short_line(hide.name(&chat.title), 60);
            ui.label(format!("Аккаунт №{} · {title}", change.scope.account.0));
        }
        let warning_top = ui.cursor().top();
        if change.unconfirmed_write {
            ui.colored_label(p.danger, LATE_WRITE);
        }
        let late_warning_height = ui.cursor().top() - warning_top;
        if found == Found::Waits {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Обновляем чат…");
            });
            ui.label("Начатая правка сохранилась. Продолжить можно, когда чат обновится.");
            cancel = ui.button("Отмена").clicked();
            return;
        }
        if change.pending().is_some() {
            let saving = matches!(change.state, EditState::Saving(_));
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(if saving { "Сохраняем изменения…" } else { "Проверяем сообщение…" });
            });
            ui.label(if saving {
                "Результат пока неизвестен. Закрытие окна не отменит запрос. Текст правки исчезнет из редактора."
            } else {
                "Проверка не изменяет сообщение. При закрытии окна текст правки исчезнет из редактора."
            });
            cancel = ui.button("Закрыть").clicked();
            return;
        }
        let rejected = matches!(change.state, EditState::Rejected(_));
        let verified = matches!(change.state, EditState::Verified);
        if let EditState::Rejected(error) = change.state {
            if matches!(error, Failure::Timeout | Failure::Unconfirmed) {
                if !change.unconfirmed_write {
                    ui.label("Проверка не завершена. Проверьте сообщение ещё раз.");
                }
            } else {
                ui.label(crate::errors::network(error));
            }
        } else if verified {
            ui.label("На момент проверки текст совпал с исходным.");
        }
        // Keep warnings, confirmation and actions outside both scroll areas.
        // A character limit alone cannot bound the height of a multiline preview.
        let warning_height = late_warning_height + match change.state {
            EditState::Verified => 72.,
            EditState::Rejected(_) => 48.,
            _ => 0.,
        };
        let body_height = (screen.height() - 268. - warning_height).clamp(96., 320.);
        let preview_height = match change.operation {
            Operation::Delete => body_height,
            Operation::Replace => body_height * 0.32,
            Operation::Edit => 0.,
        };
        if change.operation != Operation::Edit {
            egui::ScrollArea::vertical()
                .id_salt("original")
                .min_scrolled_height(28.)
                .max_height(preview_height)
                .show(ui, |ui| {
                    let preview = crate::model::text_prefix(&change.shown, 128);
                    ui.add(egui::Label::new(hide.text(preview)).selectable(false));
                });
        }
        if change.operation == Operation::Replace {
            ui.label("Копирование недоступно. Введите новый текст сообщения.");
        }
        let valid = if let Some(value) = &mut change.replacement {
            let edit = egui::ScrollArea::vertical()
                .id_salt("replacement")
                .min_scrolled_height(42.)
                .max_height((body_height - preview_height).min(200.))
                .show(ui, |ui| {
                    TextEdit::multiline(value)
                        .desired_width(f32::INFINITY)
                        .desired_rows(3)
                        .char_limit(indicators::TEXT_LIMIT)
                        .id(editor)
                        .show(ui)
                })
                .inner;
            let mut state = edit.state;
            let was_sensitive = change.sensitive;
            if edit.response.changed() {
                change.confirmed = false;
                change.sensitive = value != &change.expected
                    && !value.is_empty()
                    && (change.sensitive || crate::paste_guard::sensitive_edit(ctx, value));
            }
            if was_sensitive || change.sensitive {
                state.clear_undoer();
            }
            if change.sensitive && m.guard.enabled {
                ui.label("Сообщение может содержать пароль или ключ. Все участники чата увидят изменения.");
                if !rejected {
                    ui.checkbox(&mut change.confirmed, "Я проверил чат и хочу сохранить изменения");
                }
            } else if verified {
                ui.checkbox(&mut change.confirmed, "Я подтверждаю повторное сохранение");
            }
            let excess = indicators::excess(value);
            if let Some((label, color)) = indicators::count_label(ui, editor, value, excess, p) {
                ui.colored_label(color, label);
            }
            value.trim() != change.expected.trim()
                && !value.trim().is_empty()
                && excess == 0
                && (!verified || change.confirmed)
                && (!m.guard.enabled || !change.sensitive || change.confirmed)
        } else {
            ui.label("Это сообщение исчезнет из вашей истории на всех устройствах. У собеседника оно останется. Отменить удаление нельзя.");
            true
        };
        ui.horizontal_wrapped(|ui| {
            cancel = ui.button("Отмена").clicked();
            let action = if rejected {
                "Проверить сообщение"
            } else if editing {
                "Сохранить изменения"
            } else {
                "Удалить у меня"
            };
            let waits = m.waits_for(change.peer, change.id);
            let ready = waits.is_none() && (rejected || valid);
            let button = ui.add_enabled(ready, Button::new(action));
            ok = Waits::over(waits, button).clicked();
        });
    });
    if ok || cancel || (change.pending().is_none() && result.should_close()) {
        forget();
        if !ok && change.unconfirmed_write {
            m.warn(LATE_WRITE);
        } else if cancel && matches!(change.state, EditState::Saving(_)) {
            m.warn("Результат правки неизвестен. Проверьте сообщение в чате.");
        }
        if ok && let Some(command) = change.command(m) {
            m.commands.push(command);
            if change.pending().is_some() {
                m.change = Some(change);
            }
        }
    } else {
        m.change = Some(change);
    }
}

#[cfg(test)]
mod recovery;

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::{AccountId, Event, GroupDetails, GroupInfo, GroupKind};

    #[test]
    fn long_multiline_content_keeps_actions_and_warnings_visible_in_small_window() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420., 480.));
        for (operation, state) in [
            (Operation::Delete, EditState::Ready),
            (Operation::Replace, EditState::Ready),
            (Operation::Edit, EditState::Ready),
            (Operation::Replace, EditState::Rejected(Failure::Timeout)),
            (Operation::Edit, EditState::Rejected(Failure::Timeout)),
            (Operation::Replace, EditState::Verified),
            (Operation::Edit, EditState::Verified),
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut m = Model::new(Scope {
                account: AccountId(1),
                generation: 1,
            });
            crate::model::fixture::load(&mut m, 1, 2);
            let title = "Ш".repeat(46);
            m.dialogs[0].title = format!("Студия{}{}", "\n".repeat(7), title);
            let row = &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows[1];
            row.text = format!("А{}Б", "\n".repeat(120));
            let original = row.text.clone();
            m.change = Change::new(m.scope, row, operation);
            let editing = operation != Operation::Delete;
            let rejected = matches!(state, EditState::Rejected(_));
            let uncertain = !matches!(state, EditState::Ready);
            if editing {
                let change = m.change.as_mut().unwrap();
                change.replacement = Some(format!("{}{}", "\n".repeat(90), "👋".repeat(2049)));
                change.sensitive = true;
                change.unconfirmed_write = uncertain;
                change.state = state;
            }
            let p = crate::theme::Theme::default().palette(false);
            let mut render = || {
                ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        focused: true,
                        ..Default::default()
                    },
                    |ui| {
                        p.apply(ui);
                        confirm(&ctx, &mut m, p);
                    },
                )
            };
            for _ in 0..3 {
                render().drop_without_applying_deltas();
            }
            let out = render();
            let visible = |label: &str| {
                let (rect, clip) = out
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == label => {
                            Some((t.visual_bounding_rect(), s.clip_rect))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("Missing label {label}"));
                assert!(
                    screen.intersect(clip).contains_rect(rect),
                    "{label} at {rect:?}"
                );
                rect
            };
            // A text label can be fully visible while the bottom of its
            // button lies outside the viewport. Also inspect the widget bounds.
            let button = |label: &str, disabled: bool| {
                let text = visible(label);
                let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
                let node = &nodes
                    .iter()
                    .find(|(_, node)| {
                        node.role() == egui::Role::Button && node.label() == Some(label)
                    })
                    .unwrap()
                    .1;
                assert_eq!(node.is_disabled(), disabled);
                let bounds = node.bounds().unwrap();
                let rect = egui::Rect::from_min_max(
                    egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
                    egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
                );
                assert!(
                    screen.contains_rect(rect) && rect.contains(text.center()),
                    "{label} at {rect:?}"
                );
                rect
            };
            visible(&format!("Аккаунт №1 · Студия {title}"));
            let cancel = button("Отмена", false);
            let action = if editing {
                visible(
                    "Сообщение может содержать пароль или ключ. Все участники чата увидят изменения.",
                );
                assert!(visible("−92").bottom() < cancel.top());
                if uncertain {
                    visible(LATE_WRITE);
                }
                if rejected {
                    button("Проверить сообщение", false)
                } else {
                    visible("Я проверил чат и хочу сохранить изменения");
                    button("Сохранить изменения", true)
                }
            } else {
                button("Удалить у меня", false)
            };
            assert!(!cancel.intersects(action));
            out.drop_without_applying_deltas();
            assert_eq!(m.change.as_ref().unwrap().expected, original);
            assert!(m.commands.is_empty());
        }
    }

    #[test]
    fn edit_counter_respects_preference_but_keeps_overflow_warning() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        crate::model::fixture::load(&mut m, 1, 2);
        let peer = PeerId(1);
        let row = m.timelines[&peer].rows[1].clone();
        let editor = egui::Id::unique(("change", m.scope, peer, row.id)).with("edit");
        m.change = Change::new(m.scope, &row, Operation::Edit);
        let mut p = crate::theme::Theme::default().palette(false);
        ctx.run_ui(Default::default(), |_| confirm(&ctx, &mut m, p))
            .drop_without_applying_deltas();
        for (value, enabled, expected) in [
            ("👋a".into(), true, Some("Количество символов — 2")),
            ("👋a".into(), false, None),
            (String::new(), true, None),
            (
                "👋".repeat(2049),
                false,
                Some("Превышение лимита в единицах UTF-16 — 2"),
            ),
        ] {
            m.change.as_mut().unwrap().replacement = Some(value);
            p.chars_counter = enabled;
            let out = ctx.run_ui(Default::default(), |_| confirm(&ctx, &mut m, p));
            let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
            let node = &nodes
                .iter()
                .find(|(key, _)| *key == editor.accesskit_id())
                .unwrap()
                .1;
            assert_eq!(node.description(), expected);
            out.drop_without_applying_deltas();
        }
        assert!(
            m.change
                .as_mut()
                .unwrap()
                .replacement
                .as_ref()
                .is_some_and(|v| indicators::excess(v) == 2)
        );
        assert!(m.change.take().unwrap().command(&mut m).is_none());
        assert!(m.commands.is_empty());
    }

    #[test]
    fn protection_revokes_the_prefilled_editor_and_replacement_starts_empty() {
        let mut m = Model::new(Scope {
            account: AccountId(3),
            generation: 1,
        });
        crate::model::fixture::load(&mut m, 1, 2);
        let peer = PeerId(-73);
        let mut row = m.timelines[&PeerId(1)].rows[1].clone();
        row.peer = peer;
        let mut info = GroupDetails {
            kind: GroupKind::Group,
            members: None,
            role: None,
            protected: false,
            admin: Box::default(),
            personal: None,
            defaults: None,
            community: false,
        };
        m.dialogs[0].peer = peer;
        m.dialogs[0].group = Some(GroupInfo::Active(info.clone()).into());
        m.indices.clear();
        m.indices.insert(peer, 0);
        m.open(peer);
        crate::model::fixture::history(&mut m, peer, None, vec![row.clone()]);
        m.commands.clear();
        let ctx = egui::Context::default();
        let editor = egui::Id::unique(("change", m.scope, peer, row.id)).with("edit");
        let frame = |m: &mut Model, events| {
            let output = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    events,
                    ..Default::default()
                },
                |_| confirm(&ctx, m, crate::theme::Theme::default().palette(false)),
            );
            assert!(!output.platform_output.commands.iter().any(|cmd| matches!(
                cmd,
                egui::OutputCommand::CopyText(s) | egui::OutputCommand::TextSelectionSettled(s)
                    if !s.is_empty() && row.text.contains(s)
            )));
            output.drop_without_applying_deltas();
        };
        m.change = Change::new(m.scope, &row, Operation::Edit);
        frame(&mut m, vec![]);
        assert_eq!(
            m.change.as_ref().unwrap().replacement.as_ref(),
            Some(&row.text)
        );
        let mut state = TextEdit::load_state(&ctx, editor).unwrap();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(row.text.chars().count()),
            )));
        state.store(&ctx, editor);
        ctx.memory_mut(|mem| mem.request_focus(editor));
        info.protected = true;
        m.ingest(
            m.scope,
            Event::Groups(vec![(peer, GroupInfo::Active(info).into())]),
        );
        frame(&mut m, vec![egui::Event::Copy]);
        assert!(m.change.is_none() && TextEdit::load_state(&ctx, editor).is_none());
        assert!(m.commands.is_empty());
        let mut stale = Change::new(m.scope, &row, Operation::Edit).unwrap();
        stale.replacement = Some("changed".into());
        assert!(stale.command(&mut m).is_none());
        m.change = Change::new(m.scope, &row, Operation::Replace);
        frame(&mut m, vec![]);
        assert_eq!(m.change.as_ref().unwrap().replacement.as_deref(), Some(""));
        let mut update = m.change.take().unwrap();
        assert!(update.command(&mut m).is_none());
        update.replacement = Some("replacement".into());
        assert!(
            matches!(update.command(&mut m).as_ref(), Some(Command::Edit {text, expected, ..}) if text == "replacement" && expected == &row.text)
        );
        assert!(m.drafts.is_empty() && !m.guard.transient(peer));
    }

    #[test]
    fn a_caption_or_rich_revision_invalidates_a_pending_mutation_even_for_identical_text() {
        let mut model = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        crate::model::fixture::load(&mut model, 4, 20);
        let mut row = model.timelines[&PeerId(1)].rows[1].clone();
        for kind in [TextKind::Plain, TextKind::Acknowledged] {
            row.text_kind = kind;
            model.ingest(model.scope, Event::Message(row.clone()));
            let mut changes = [Operation::Edit, Operation::Replace, Operation::Delete]
                .map(|op| Change::new(model.scope, &row, op).unwrap());
            for change in &mut changes {
                if let Some(text) = &mut change.replacement {
                    *text = "new text".into();
                }
                assert!(change.command(&mut model).is_some());
            }
            row.text_kind = TextKind::Other;
            model.ingest(model.scope, Event::Message(row.clone()));
            for change in &mut changes {
                assert!(Change::new(model.scope, &row, change.operation).is_none());
                assert!(!change.current(&model));
                assert!(change.command(&mut model).is_none());
            }
        }
    }

    #[test]
    fn only_confirm_current_outgoing_revision_and_generation() {
        let mut model = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        crate::model::fixture::load(&mut model, 4, 20);
        let peer = PeerId(1);
        let row = model.timelines[&peer].rows[1].clone();
        let mut edit = Change::new(model.scope, &row, Operation::Edit).unwrap();
        assert!(edit.command(&mut model).is_none());
        edit.replacement = Some("one".into());
        assert!(matches!(
            edit.command(&mut model),
            Some(Command::Edit { .. })
        ));
        let mut delete = Change::new(model.scope, &row, Operation::Delete).unwrap();
        assert!(matches!(
            delete.command(&mut model),
            Some(Command::DeleteForMe { .. })
        ));
        model.scope.generation += 1;
        assert!(delete.command(&mut model).is_none());
        model.scope.generation -= 1;
        let mut changed = row.clone();
        changed.text = "different".into();
        model
            .timelines
            .get_mut(&peer)
            .unwrap()
            .results
            .push(row.clone());
        model.ingest(model.scope, Event::Message(changed));
        assert!(model.timelines[&peer].results.is_empty());
        assert!(delete.command(&mut model).is_none());
        assert!(edit.command(&mut model).is_none());
        let mut incoming = row.clone();
        incoming.outgoing = false;
        assert!(Change::new(model.scope, &incoming, Operation::Edit).is_none());
        let mut channel = row;
        channel.peer = PeerId(-1_000_000_000_003);
        assert!(Change::new(model.scope, &channel, Operation::Delete).is_none());
    }
}
