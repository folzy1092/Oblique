// SPDX-License-Identifier: GPL-3.0-or-later
//! «Копировать ссылку» in the menu of a message. The ordinary press asks
//! Telegram once, because only the server knows the public form. Ctrl gives the
//! form for members without a request. Every link comes checked from the worker
//! crate, so here only the press itself can lose its meaning.
use super::active_window;
use crate::{model::Model, streamer::Streamer};
use eframe::egui;
use oblique_telegram::{Failure, GroupInfo, GroupKind, MessageId, MessageLink, PeerId};
use std::sync::Arc;

#[cfg(test)]
mod tests;

pub struct PendingLink {
    request: u64,
    peer: PeerId,
    link: Option<MessageLink>,
    /// Dropping it stops a command which has not been sent yet.
    _ticket: Arc<()>,
}

/// MawGram tells supergroups from channels. An unknown kind gets the wording
/// that suits both.
pub(crate) fn label(group: Option<&GroupInfo>) -> &'static str {
    match group {
        Some(GroupInfo::Active(info)) if info.kind == GroupKind::Broadcast => {
            "Копировать ссылку на публикацию"
        }
        _ => "Копировать ссылку на сообщение",
    }
}

/// The latest press wins, so an earlier answer cannot replace its link.
pub(crate) fn begin(ctx: &egui::Context, m: &mut Model, peer: PeerId, id: MessageId) {
    cancel(m);
    if ctx.input(|i| i.modifiers.command) {
        if let Some(link) = MessageLink::private(peer, id) {
            copy(ctx, m, &link);
        }
        return;
    }
    if m.waits_for(peer, id).is_some() {
        return;
    }
    let ticket = Arc::new(());
    let request = m.copy_link(peer, id, Arc::downgrade(&ticket));
    m.message_link = Some(PendingLink {
        request,
        peer,
        link: None,
        _ticket: ticket,
    });
}

pub(crate) fn cancel(m: &mut Model) {
    m.message_link = None;
}

/// The clipboard may already hold something from the other window.
pub(crate) fn interrupt(m: &mut Model) {
    if let Some(told) = cut_off(m) {
        m.warn(told);
    }
}

/// Returns what the person has to know about it.
pub(crate) fn cut_off(m: &mut Model) -> Option<&'static str> {
    let pending = m.message_link.take();
    pending.map(|_| "Ссылка не скопирована: действие прервано до ответа Telegram.")
}

/// Another window or Escape takes the press back, even if this window has the
/// focus again within the same frame.
pub(crate) fn left(input: &egui::InputState) -> bool {
    use egui::{Event, Key};
    !active_window(input)
        || input.events.iter().any(|event| {
            matches!(
                event,
                Event::WindowFocused(false)
                    | Event::Key {
                        key: Key::Escape,
                        pressed: true,
                        ..
                    }
            )
        })
}

pub(crate) fn finished(m: &mut Model, request: u64, result: Result<MessageLink, Failure>) {
    let pending = m.message_link.as_mut();
    let Some(pending) = pending.filter(|p| p.request == request) else {
        return;
    };
    match result {
        Ok(link) => pending.link = Some(link),
        Err(error) => {
            cancel(m);
            failed(m, error);
        }
    }
}

pub(crate) fn failed(m: &mut Model, error: Failure) {
    let reason = crate::errors::network(match error {
        // Its text advises checking the result, but nothing was changed.
        Failure::Timeout => Failure::Slow,
        error => error,
    });
    m.warn(format!("Ссылка не скопирована. {reason}"));
}

/// Runs before the chats take the input of this frame. The page, the account
/// and the focus have been checked by then.
pub(super) fn show(ctx: &egui::Context, m: &mut Model, streamer: Streamer) {
    let Some(pending) = &m.message_link else {
        return;
    };
    let peer = pending.peer;
    let group = m.dialog(peer).and_then(|d| d.group.as_deref());
    // The mode may have been turned on while the answer was on its way.
    let hide = streamer.elsewhere(peer, group);
    let open = m.primary == Some(peer) || m.secondary == Some(peer);
    if !open || hide.name || hide.text {
        cancel(m);
    }
    let ready = m.message_link.take_if(|p| p.link.is_some());
    if let Some(link) = ready.and_then(|p| p.link) {
        copy(ctx, m, &link);
    }
}

fn copy(ctx: &egui::Context, m: &mut Model, link: &MessageLink) {
    ctx.copy_text(link.as_str().to_owned());
    m.say(if !link.is_public() {
        "Ссылка скопирована. Она откроется только у участников этого чата."
    } else if ctx.os().is_mac() {
        "Публичная ссылка скопирована. С Cmd копируется ссылка только для участников."
    } else {
        "Публичная ссылка скопирована. С Ctrl копируется ссылка только для участников."
    });
    // The notice is above the chats and has been drawn already.
    ctx.request_repaint();
}
