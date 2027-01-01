// SPDX-License-Identifier: GPL-3.0-or-later
//! Local, opt-in selection by display position. No global shortcut registration.
use super::{App, Auth, Model, Page, Scope};
use crate::{chat_keys, chats, roster::OfflineStatus};
use eframe::egui::{self, Context, Event, Key, Modifiers, Ui};

pub(super) fn setting(ui: &mut Ui, enabled: &mut bool) -> bool {
    let keys = if ui.ctx().os().is_mac() {
        "Cmd+1…9"
    } else {
        "Ctrl+1…9"
    };
    let changed = ui
        .checkbox(enabled, format!("Переключать аккаунты клавишами {keys}"))
        .changed();
    ui.weak("Цифра соответствует позиции в списке «Аккаунты». Сочетания работают в чатах вне полей ввода и на свободных местах. При смене места соединение закроется. Если в новом месте есть запись сеанса, Oblique подключится сам.");
    changed
}

// Accept exactly one fresh press. Reject whole batches with IME, pasted text,
// pointer actions, focus changes, competing shortcuts or already consumed input.
fn press(input: &egui::InputState, mac: bool) -> Option<(usize, usize, Modifiers)> {
    if input.events.is_empty()
        || input.events.len() != input.raw.events.len()
        || input.raw.viewport_id != egui::ViewportId::ROOT
        || !chats::active_window(input)
        || input.viewport().focused == Some(false)
        || input.viewport().close_requested()
        || input.pointer.any_down()
        || !input.raw.hovered_files.is_empty()
        || !input.raw.dropped_files.is_empty()
    {
        return None;
    }
    // egui-winit emits the physical modifier as a Key in addition to
    // ModifiersChanged. It can appear before, after or alongside the digit.
    // Only the platform's command modifier is part of this combination.
    let primary = |key| {
        if mac {
            matches!(key, Key::SuperLeft | Key::SuperRight)
        } else {
            matches!(key, Key::ControlLeft | Key::ControlRight)
        }
    };
    let mut pressed = None;
    for (event, e) in input.events.iter().enumerate() {
        match e {
            Event::Key { key, .. } if primary(*key) => (),
            Event::Key {
                key,
                modifiers,
                pressed: true,
                repeat: false,
                ..
            } if pressed.is_none() && modifiers.command => {
                pressed = Some((event, *key, *modifiers));
            }
            Event::Key {
                key,
                pressed: false,
                ..
            } if pressed.is_some_and(|(_, k, _)| k == *key) => (),
            Event::ModifiersChanged(_) | Event::PointerMoved(_) | Event::MouseMoved(_) => (),
            _ => return None,
        }
    }
    let (event, key, modifiers) = pressed?;
    if input
        .keys_down
        .iter()
        .any(|held| *held != key && !primary(*held))
    {
        return None;
    }
    let index = [
        Key::Num1,
        Key::Num2,
        Key::Num3,
        Key::Num4,
        Key::Num5,
        Key::Num6,
        Key::Num7,
        Key::Num8,
        Key::Num9,
    ]
    .iter()
    .position(|k| *k == key)?;
    Some((event, index, modifiers))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Choice {
    scope: Scope,
    page: Page,
    event: usize,
    slot: u64,
}

impl Choice {
    pub(super) fn apply(self, app: &mut App, ctx: &Context) {
        // Polling can change authorization, restore another profile, or open
        // a prompt. Never transfer a key across that boundary or queue it.
        if app.account_key(ctx) == Some(self) {
            ctx.input_mut(|input| input.events.remove(self.event));
            app.switch(ctx, self.slot);
        }
    }
}

fn profile_busy(app: &App) -> bool {
    app.job.is_some()
        || app.pending.is_some()
        || app.protection.is_some()
        || app.shield.is_some()
        || app.switch_ticket.is_some()
        || app.joining
        || app.confirm_exit
        || app.read_error
        || app.save_error
        || app.wizard.busy()
        || app.updates.busy()
        || app.updates.picking()
        || app.report_picker.is_some()
        || !app.entry.is_empty()
        || !app.repeat.is_empty()
}

fn chat_busy(m: &Model, ctx: &Context) -> bool {
    // Ordinary drafts go through App::switch and its save barrier. A reply
    // target or a volatile edit in *any* pane would be lost on reset.
    !m.drafts_ready
        || m.qr.is_some()
        // A pin lookup has only a weak view lease and cannot mutate or mark
        // history. The account switch revokes it; all other queued work still blocks.
        || m.commands.iter().any(|command| !matches!(command,
            oblique_telegram::Command::ReadPins { .. } | oblique_telegram::Command::ClosePins { .. }))
        || !m.send_requested.is_empty()
        || !m.pending.is_empty()
        || m.save_document.is_some()
        || m.incoming_call.is_some()
        || m.change.is_some()
        || m.removal.is_some()
        || m.deletion.is_some()
        || m.details.is_some()
        || m.guard.pending.is_some()
        || m.guard.has_transient()
        || !m.replies.is_empty()
        || m.split_pick
        || !m.filter.is_empty()
        // A click on a chat has only lent the focus to its empty field.
        || (ctx.text_edit_focused() && m.lent_focus.is_none())
        || ctx.memory(|mem| mem.top_modal_layer().is_some())
        || egui::Popup::is_any_open(ctx)
        || [m.primary, m.secondary]
            .into_iter()
            .flatten()
            .any(|peer| chat_keys::search_open(ctx, m.scope, peer))
}

impl App {
    pub(super) fn account_key(&mut self, ctx: &Context) -> Option<Choice> {
        if !self.settings.account_keys || !matches!(self.page, Page::Chats | Page::Login) {
            return None;
        }
        let mac = ctx.os().is_mac();
        let (event, index, modifiers) = ctx.input(|input| press(input, mac))?;
        let command = if mac {
            Modifiers::MAC_CMD
        } else {
            Modifiers::CTRL
        };
        let slot = *self.settings.slots.get(index)?;
        let m = &self.model;
        if modifiers != (command | Modifiers::COMMAND)
            || slot == self.settings.active
            || m.scope.account.0 != self.settings.active
            || profile_busy(self)
            || chat_busy(m, ctx)
        {
            return None;
        }
        match (self.page, m.auth) {
            (Page::Chats, _) if m.shows_chats() && (self.local.is_some() || self.startup.lab) => {}
            (Page::Login, Auth::Offline) if self.client.is_none() && self.draft_writes == 0 => {
                let status = self
                    .overview
                    .offline_status(self.local.as_ref()?, self.settings.active);
                if !matches!(
                    status,
                    OfflineStatus::Known(oblique_store::LocalStatus::Unbound)
                ) {
                    return None;
                }
            }
            _ => return None,
        }
        Some(Choice {
            scope: m.scope,
            page: self.page,
            event,
            slot,
        })
    }
}
