// SPDX-License-Identifier: GPL-3.0-or-later
//! The last safe draft and its cursor remain intact while a suspected secret
//! is being edited. Only the transient composer can see the replacement.
//! A warning owns a single revision of one chat, never a reusable permission.
mod detect;

use crate::{chat_keys, model::Model, theme::Palette};
pub(crate) use detect::looks_like_secret;
use eframe::egui::{self, Context, Ui};
use oblique_telegram::{Auth, MessageId, PeerId, Scope};
use std::collections::HashMap;
use zeroize::Zeroizing;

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
            text: Zeroizing::new(m.composer(peer).to_owned()),
        }
    }

    pub fn current(&self, m: &Model) -> bool {
        self.scope == m.scope
            && self.selected == m.send_options(self.peer)
            && self.reply == m.replies.get(&self.peer).copied()
            && self.text.as_str() == m.composer(self.peer)
            && m.auth == Auth::Authorized
            && m.change.is_none()
            && m.drafts_ready
            && m.dialog(self.peer).is_some()
            && !m.group_unavailable(self.peer)
            && (m.primary == Some(self.peer) || m.secondary == Some(self.peer))
            && !m.send_requested.contains_key(&self.peer)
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

impl Model {
    pub fn composer(&self, peer: PeerId) -> &str {
        if self.awaiting_submission(peer) {
            return "";
        }
        self.stored_composer(peer)
    }

    pub(crate) fn stored_composer(&self, peer: PeerId) -> &str {
        self.guard
            .volatile
            .get(&peer)
            .map(|s| s.as_str())
            .or_else(|| self.drafts.get(&peer.0).map(String::as_str))
            .unwrap_or_default()
    }

    pub fn update_composer(&mut self, ctx: &Context, peer: PeerId, text: String) {
        // Taint survives edits to the prefix or suffix. A fragment of an API
        // key can stop matching while the user is still deleting it.
        // The submitted value is hidden. Input in the blank editor starts a
        // new composition and gets its own paste and sensitivity checks.
        let previous = self.guard.transient(peer) && !self.awaiting_submission(peer);
        self.guard.forget(peer);
        if text.is_empty() {
            self.draft_changed |= self.drafts.remove(&peer.0).is_some();
        } else if self.drafts.get(&peer.0) != Some(&text) {
            if previous || sensitive_edit(ctx, &text) {
                self.guard.volatile.insert(peer, Zeroizing::new(text));
            } else {
                self.drafts.insert(peer.0, text);
                self.draft_changed = true;
            }
        }
        self.composer_edited(peer, previous);
        if previous != self.guard.transient(peer) {
            ctx.request_repaint();
        }
    }

    pub fn needs_warning(&self, peer: PeerId) -> bool {
        self.guard.enabled && (self.guard.transient(peer) || looks_like_secret(self.composer(peer)))
    }
}

pub fn warning(ui: &mut Ui, m: &mut Model, peer: PeerId, p: Palette) {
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
            cancel = ui.button("Отмена").clicked();
            accept = ui
                .button(egui::RichText::new("Всё равно отправить").color(p.danger))
                .clicked();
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
