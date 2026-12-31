// SPDX-License-Identifier: GPL-3.0-or-later
//! The unread mark and the end of one chat in its menu (OB-CHAT-MENU-01).
//! MawGram 005e8da8, window/window_peer_menu.cpp.
use super::{mute_menu, removal};
use crate::{
    model::{Model, held::Waits},
    theme::Palette,
    unread_badge,
};
use eframe::egui::{Button, IntoAtoms, Response, RichText, Ui};
use oblique_telegram::{Dialog, MessageId, PeerId};
use removal::{Kind, Offer};

#[derive(Clone, Copy)]
enum Mark {
    /// Up to the message which was the newest when the menu opened.
    Read(MessageId),
    Unread,
}

/// What the menu of one chat offers right now. The items which are shown stay
/// as they were when the menu opened, and are only enabled while this agrees.
#[derive(Clone, Copy)]
pub(super) struct Items {
    mark: Option<Mark>,
    /// Whether the chat could be marked as read, and as unread.
    can: [bool; 2],
    marking: bool,
    /// Until then the menu is only there to be read.
    waits: Option<Waits>,
    removal: Option<Offer>,
    /// Set while an answer about some chat is on its way. True for this chat.
    removing: Option<bool>,
}

pub(super) enum Choice {
    Read(MessageId),
    Unread,
    Remove(Kind),
}

impl Items {
    pub(super) fn of(m: &Model, d: &Dialog) -> Self {
        // As with mutes, a forum keeps its marks in topics, and a group which
        // is not known for certain may turn out to be one.
        let markable = |unread| match d.group.as_deref() {
            None => d.peer.0 > 0,
            Some(group) => group.can_mark(d.peer, unread),
        };
        let unread = unread_badge::is_unread(d.unread, d.unread_mark);
        let mark = if unread {
            Mark::Read(d.top_message)
        } else {
            Mark::Unread
        };
        Self {
            mark: markable(!unread).then_some(mark),
            can: [markable(false) && m.can_read(d), markable(true)],
            marking: m.marking(d.peer),
            waits: m.waits(d.peer),
            removal: removal::offer(m, d),
            removing: m.removal.as_ref().map(|r| r.pending(d.peer)),
        }
    }

    pub(super) fn opened(self, ui: &Ui) -> Self {
        mute_menu::opened(ui, "chat-items", self)
    }

    /// Pins, mutes and marks would reach the chat after its end.
    pub(super) fn free(self) -> bool {
        self.waits.is_none() && self.removing != Some(true)
    }

    pub(super) fn item<'a>(
        self,
        ui: &mut Ui,
        allowed: bool,
        label: impl IntoAtoms<'a>,
    ) -> Response {
        let button = ui.add_enabled(allowed && self.free(), Button::new(label));
        Waits::over(self.waits, button)
    }

    pub(super) fn mark(self, ui: &mut Ui, now: Self) -> Option<Choice> {
        let [read, unread] = now.can;
        let (label, allowed, choice) = match self.mark? {
            Mark::Read(through) => ("Пометить прочитанным", read, Choice::Read(through)),
            Mark::Unread => ("Пометить непрочитанным", unread, Choice::Unread),
        };
        let label = if now.marking {
            "Меняем отметку…"
        } else {
            label
        };
        now.item(ui, allowed && !now.marking, label)
            .clicked()
            .then(|| {
                ui.close();
                choice
            })
    }

    pub(super) fn removal(self, ui: &mut Ui, now: Self, p: &Palette) -> Option<Choice> {
        let offer = self.removal?;
        ui.separator();
        let Offer::Ask(kind) = offer else {
            ui.add_enabled(false, Button::new("Выйти нельзя: вы владелец"));
            return None;
        };
        let label = match now.removing {
            Some(true) => RichText::new(kind.working()),
            _ => RichText::new(kind.item()).color(p.danger),
        };
        let allowed = now.removal == Some(offer) && now.removing.is_none();
        let button = now.item(ui, allowed, label);
        button.clicked().then(|| {
            ui.close();
            Choice::Remove(kind)
        })
    }
}

pub(super) fn apply(m: &mut Model, peer: PeerId, choice: Choice) {
    match choice {
        Choice::Read(through) => m.mark_read(peer, through),
        Choice::Unread => m.mark_unread(peer),
        Choice::Remove(kind) => removal::ask(m, peer, kind),
    }
}

#[cfg(test)]
mod tests;
