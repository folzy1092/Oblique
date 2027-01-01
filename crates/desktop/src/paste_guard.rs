// SPDX-License-Identifier: GPL-3.0-or-later
//! The last safe draft and its cursor remain intact while a suspected secret
//! is being edited. Only the transient composer can see the replacement.
//! A warning owns a single revision of one chat, never a reusable permission.
mod detect;

use crate::{chat_keys, chats::question::meant, model::Model, theme::Palette};
pub(crate) use detect::looks_like_secret;
use eframe::egui::{self, Context, Ui};
use oblique_telegram::{Auth, MessageId, PeerId, Scope};
use std::collections::HashMap;
use zeroize::Zeroizing;

/// Told after unlocking. It names neither the text nor its chat.
pub(crate) const LOST: &str = "Oblique заблокировался, и набранный текст с возможным паролем или ключом не сохранился. Такой текст хранится только в памяти.";

/// The same loss on the way to the import.
pub(crate) const CLOSED: &str = "Соединение закрыто, и набранный текст с возможным паролем или ключом не сохранился. Такой текст хранится только в памяти.";

/// The question went together with the focus of the window.
pub(crate) const NOT_SENT: &str = "Сообщение не отправлено: вы переключились на другое окно до подтверждения. Текст остался в поле ввода.";

/// Everything else in the composers has been saved by now.
pub(crate) fn lock(m: &mut Model) {
    if m.guard.has_transient() {
        m.say(LOST);
    }
}

pub fn default_enabled() -> bool {
    true
}

pub fn imported(profile: Option<&oblique_migration::Profile>) -> bool {
    profile
        .and_then(|p| p.bool("exd_paste_guard"))
        .unwrap_or_else(default_enabled)
}

// Deliberately neither Debug nor Serialize. Dropped on disconnect or switch.
pub struct Guard {
    pub enabled: bool,
    volatile: HashMap<PeerId, Zeroizing<String>>,
    pub pending: Option<Prompt>,
}

impl Default for Guard {
    fn default() -> Self {
        Self {
            enabled: default_enabled(),
            volatile: HashMap::new(),
            pending: None,
        }
    }
}

pub struct Prompt {
    selected: oblique_telegram::SendOptions,
    pub force_silent: bool,
    scope: Scope,
    pub peer: PeerId,
    reply: Option<MessageId>,
    quote_stamp: Option<u64>,
    text: Zeroizing<String>,
}

impl Prompt {
    pub fn new(m: &Model, peer: PeerId, force_silent: bool) -> Self {
        Self {
            scope: m.scope,
            selected: m.send_options(peer),
            force_silent,
            peer,
            reply: m.replies.get(&peer).copied(),
            quote_stamp: m.text_selection.prompt_stamp(peer),
            text: Zeroizing::new(m.composer(peer).to_owned()),
        }
    }

    pub fn current(&self, m: &Model) -> bool {
        self.unchanged(m) && !m.send_requested.contains_key(&self.peer)
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// Nothing has changed except that its chat is no longer open.
    pub(crate) fn left(&self, m: &Model) -> bool {
        self.scope == m.scope
            && m.auth == Auth::Authorized
            && m.primary != Some(self.peer)
            && m.secondary != Some(self.peer)
            && self.quote_stamp == m.text_selection.prompt_stamp(self.peer)
            && self.text.as_str() == m.composer(self.peer)
    }

    /// The same text with the same choices, still open in this account.
    pub(crate) fn unchanged(&self, m: &Model) -> bool {
        self.scope == m.scope
            && self.selected == m.send_options(self.peer)
            && self.reply == m.replies.get(&self.peer).copied()
            && self.quote_stamp == m.text_selection.prompt_stamp(self.peer)
            && self.text.as_str() == m.composer(self.peer)
            && m.auth == Auth::Authorized
            && m.change.is_none()
            && m.drafts_ready
            && m.dialog(self.peer).is_some()
            && !m.group_unavailable(self.peer)
            && (m.primary == Some(self.peer) || m.secondary == Some(self.peer))
    }
}

impl Guard {
    pub fn has_transient(&self) -> bool {
        !self.volatile.is_empty()
    }

    pub fn transient(&self, peer: PeerId) -> bool {
        self.volatile.contains_key(&peer)
    }

    pub fn forget(&mut self, peer: PeerId) {
        self.volatile.remove(&peer);
        if self.pending.as_ref().is_some_and(|q| q.peer == peer) {
            self.pending = None;
        }
    }
}

// Inspect only an edit delivered to the composer, never poll the OS clipboard.
// The resulting text may omit part of a paste at the character limit, or a
// surrounding sentence may hide an otherwise recognizable lone password.
pub fn sensitive_edit(ctx: &Context, value: &str) -> bool {
    looks_like_secret(value)
        || ctx.input(|i| {
            i.events.iter().any(|event| match event {
                egui::Event::Paste(text) | egui::Event::MiddleClickPaste { text, .. } => {
                    text.chars().nth(4096).is_some() || looks_like_secret(text)
                }
                _ => false,
            })
        })
}

fn is_preedit(ctx: &Context, id: egui::Id, text: &str) -> bool {
    ctx.memory(|mem| mem.owns_ime_events(id))
        && ctx.input(|i| {
            let mut preedit = false;
            for event in &i.events {
                match event {
                    egui::Event::Ime(egui::ImeEvent::Preedit { text: value, .. }) => {
                        // TextEdit truncates by Unicode scalars, including
                        // when the composition exceeds its character limit.
                        preedit =
                            crate::model::text_prefix(value, crate::chats::indicators::TEXT_LIMIT)
                                == text;
                    }
                    egui::Event::Text(_)
                    | egui::Event::Paste(_)
                    | egui::Event::MiddleClickPaste { .. }
                    | egui::Event::Ime(egui::ImeEvent::Commit(_)) => return false,
                    _ => (),
                }
            }
            preedit
        })
}

impl Model {
    pub fn composer(&self, peer: PeerId) -> &str {
        if self.awaiting_submission(peer) {
            return &self.send_requested[&peer].preedit;
        }
        self.stored_composer(peer)
    }

    pub(crate) fn stored_composer(&self, peer: PeerId) -> &str {
        self.guard
            .volatile
            .get(&peer)
            .map(|s| s.as_str())
            .or_else(|| self.saved_composer(peer))
            .unwrap_or_default()
    }

    pub fn update_composer(&mut self, ctx: &Context, peer: PeerId, text: String) {
        // A real editor gesture invalidates a prior comparison even if IME,
        // truncation or undo restores exactly the same bytes.
        self.cloud_draft_bump();
        // Whoever writes here must not be taken to a found message.
        self.global_search.leave(peer);
        // Keep only an uncommitted composition in the submitted field. Let
        // TextEdit see it on the next frame, without changing the saved
        // revision, its cursor or the temporary draft underneath.
        // Backspace and Delete can also cancel the whole composition without
        // a matching empty Preedit event. No committed input exists yet.
        if self.awaiting_submission(peer)
            && (text.is_empty() || is_preedit(ctx, chat_keys::composer_id(self.scope, peer), &text))
            && let Some(submitted) = self.send_requested.get_mut(&peer)
        {
            submitted.preedit = Zeroizing::new(text);
            return;
        }
        use egui::Event::{Ime, MiddleClickPaste, Paste, Text};
        let typed = |e: &egui::Event| {
            matches!(
                e,
                Text(_) | Paste(_) | MiddleClickPaste { .. } | Ime(egui::ImeEvent::Commit(_))
            )
        };
        let typed = ctx.input(|i| i.events.iter().any(typed));
        let text = match self.next_sends.next_line(peer, &text).filter(|_| typed) {
            Some(text) => {
                if let Some(t) = self.timelines.get_mut(&peer) {
                    t.restore_cursor = Some(text.chars().count());
                }
                text
            }
            None => text,
        };
        // TextEdit can report a deletion or an empty IME event in the blank
        // field after Send. The hidden submission still owns its revision.
        // A nonempty replacement may intentionally repeat the submitted text.
        if text.is_empty() && self.composer(peer).is_empty() {
            return;
        }
        // Taint survives edits to the prefix or suffix. A fragment of an API
        // key can stop matching while the user is still deleting it.
        // The submitted value is hidden. Input in the blank editor starts a
        // new composition and gets its own paste and sensitivity checks.
        let covered = self.guard.transient(peer);
        let previous = covered && !self.awaiting_submission(peer);
        let next = self.drafts.contains_key(&peer.0)
            && (self.send_requested.contains_key(&peer) || self.resume.view.second(peer).is_some());
        // Committing IME input ends the candidate, even if the new draft
        // is later erased while the original is still being submitted.
        if let Some(submitted) = self.send_requested.get_mut(&peer) {
            submitted.preedit = Default::default();
        }
        self.guard.forget(peer);
        if text.is_empty() {
            // Emptying the editor is not a choice between two saved drafts.
            // A temporary overlay must not erase the draft underneath it,
            // even while the first submission is still in flight.
            if next && (previous || !self.send_requested.contains_key(&peer)) {
                ctx.request_repaint();
                return;
            }
            self.replaced_covered_draft(peer);
            if next {
                self.erase_next_during_submission(peer);
            } else {
                self.draft_changed |= self.drafts.remove(&peer.0).is_some();
            }
        } else if (previous && self.saved_composer(peer) != Some(text.as_str()))
            || sensitive_edit(ctx, &text)
        {
            // A paste truncated to the saved text can still contain a secret.
            self.guard.volatile.insert(peer, Zeroizing::new(text));
        } else if next {
            let repeated_cursor = (self.resume.view.second(peer).is_none()
                && self.drafts.get(&peer.0) == Some(&text))
            .then(|| self.resume.view.cursor(peer))
            .flatten();
            self.resume.view.set_second(peer, text);
            if repeated_cursor.is_some() {
                self.resume.view.set_cursor(peer, repeated_cursor);
            }
            self.draft_changed = true;
        } else if self.drafts.get(&peer.0) != Some(&text) {
            if covered {
                self.replaced_covered_draft(peer);
            }
            self.drafts.insert(peer.0, text);
            self.draft_changed = true;
        }
        self.composer_edited(peer);
        if previous != self.guard.transient(peer) {
            ctx.request_repaint();
        }
    }

    pub fn needs_warning(&self, peer: PeerId) -> bool {
        self.guard.enabled && (self.guard.transient(peer) || looks_like_secret(self.composer(peer)))
    }
}

pub fn warning(ui: &mut Ui, m: &mut Model, peer: PeerId, p: Palette) {
    if let Some((first, second)) = m.draft_pair(peer) {
        let mut keep = None;
        let group = m.dialog(peer).and_then(|d| d.group.as_deref());
        let hide = p.streamer.elsewhere(peer, group).text;
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(p.danger, "Два черновика");
            ui.menu_button("Выбрать черновик", |ui| {
                ui.set_width(268.);
                if hide {
                    // Nobody should delete a text without seeing it.
                    ui.label(
                        "Тексты скрыты режимом стримера. Выключите его, чтобы выбрать черновик.",
                    );
                    if ui.button("Закрыть").clicked() {
                        ui.close();
                    }
                    return;
                }
                for (title, text) in [("Первый", first), ("Второй · в поле", second)]
                {
                    ui.strong(title);
                    egui::ScrollArea::vertical()
                        .id_salt((m.scope, peer, title))
                        .min_scrolled_height(30.)
                        .max_height(68.)
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(text).wrap().selectable(true));
                        });
                }
                ui.label("Нужны оба? Скопируйте текст до удаления.");
                if meant(&ui.button("Удалить второй и вернуть первый")) {
                    keep = Some(true);
                }
                if meant(&ui.button("Удалить первый и оставить второй"))
                {
                    keep = Some(false);
                }
                if keep.is_some() || ui.button("Отмена").clicked() {
                    ui.close();
                }
            });
        });
        if let Some(first) = keep {
            if first {
                m.keep_saved_draft(peer);
            } else {
                m.keep_next_draft(peer);
            }
            ui.data_mut(|d| {
                d.remove::<egui::text_edit::TextEditState>(chat_keys::composer_id(m.scope, peer))
            });
        }
        return;
    }
    if let Some((warning, confirm)) = m.draft_review(peer) {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(p.danger, warning);
            if ui.small_button(confirm).clicked() {
                m.accept_draft_review(peer);
                ui.ctx().request_repaint();
            }
        });
    }
    if !m.guard.transient(peer) || m.awaiting_submission(peer) {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        if m.guard.enabled {
            ui.colored_label(
                p.danger,
                "Возможен пароль или ключ. Изменения не сохраняются.",
            );
        } else {
            ui.colored_label(p.muted, "Изменения только в памяти.");
        }
        let restore = if m.drafts.contains_key(&peer.0) {
            "Вернуть черновик"
        } else {
            "Очистить"
        };
        if ui.small_button(restore).clicked() {
            m.guard.forget(peer);
            let id = chat_keys::composer_id(m.scope, peer);
            ui.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(id));
            if let Some(t) = m.timelines.get_mut(&peer) {
                t.restore_cursor = m.resume.view.cursor(peer);
            }
            ui.ctx().request_repaint();
        }
    });
}

pub fn confirm(ctx: &Context, m: &mut Model, split: bool, p: Palette) {
    let Some(prompt) = &m.guard.pending else {
        return;
    };
    let peer = prompt.peer;
    if !prompt.current(m) || (!split && m.secondary == Some(peer)) || !ctx.input(|i| i.focused) {
        m.guard.pending = None;
        return;
    }
    let id = egui::Id::unique(("secret-send", prompt.scope, peer));
    let mut accept = false;
    let mut cancel = false;
    let dialog = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 64.).clamp(210., 396.));
        ui.heading("Отправить секрет?");
        if let Some(chat) = m.dialog(peer) {
            let hide = p.streamer.elsewhere(peer, chat.group.as_deref());
            ui.strong(format!(
                "Аккаунт №{} · {}",
                m.scope.account.0,
                crate::model::short_line(hide.name(&chat.title), 60)
            ));
        }
        if let Some(date) = prompt.selected.schedule_date {
            ui.label(format!("Отправка {}", crate::chats::schedule::label(date)));
        }
        if prompt.force_silent || prompt.selected.silent {
            ui.label("Без звука");
        }
        if prompt.selected.no_webpage {
            ui.label("Без превью ссылок");
        }
        ui.label(concat!(
            "Сообщение может содержать токен, ключ или пароль. ",
            "Все участники чата смогут его использовать."
        ));
        ui.horizontal_wrapped(|ui| {
            cancel = meant(&ui.button("Отмена"));
            let send = egui::RichText::new("Всё равно отправить").color(p.danger);
            accept = meant(&ui.button(send));
        });
    });
    if cancel || dialog.should_close() {
        m.guard.pending = None;
    } else if accept {
        m.confirm_send();
    }
}

#[cfg(test)]
mod tests;
