// SPDX-License-Identifier: GPL-3.0-or-later
//! What the chat list knows for a notification (OB-NOTIFY-01).
use super::{DialogPage, Model};
use crate::notification_policy::Chat;
use oblique_telegram::dialog_mute::UnixTime;
use oblique_telegram::{Auth, Command, GroupInfo, MessageId, PeerId};

impl Model {
    /// `None` until the list has loaded the chat.
    pub(crate) fn notice_chat(&self, peer: PeerId, front: [Option<PeerId>; 2]) -> Option<Chat<'_>> {
        let dialog = self.dialog(peer)?;
        let read = if self.group_unavailable(peer) {
            // Nothing in it may be seen any more.
            MessageId(i32::MAX)
        } else {
            dialog.read_inbox_max_id
        };
        let newest = || self.timelines.get(&peer).is_some_and(|t| t.at_bottom);
        let open = dialog.group.as_deref().is_none_or(GroupInfo::may_copy);
        Some(Chat {
            title: &dialog.title,
            mute: dialog.mute,
            inherited: self.mute_default(dialog),
            read,
            front: front.contains(&Some(peer)) && newest(),
            protected: !open || self.closed_sharing.contains(&peer),
        })
    }

    /// The number for the taskbar button, and whether all of it is muted. A
    /// marked chat counts as one message. The archive stays out: it is loaded
    /// only when the person opens it, and the number must not jump then.
    pub(crate) fn unread_total(&self, now: UnixTime, with_muted: bool) -> (u32, bool) {
        let mut total = 0_u32;
        let mut loud = false;
        for dialog in self.dialogs.iter().filter(|dialog| !dialog.archived) {
            let unread = match dialog.unread {
                0 => u32::from(dialog.unread_mark == Some(true)),
                count => count,
            };
            if unread == 0 || self.group_unavailable(dialog.peer) {
                continue;
            }
            let mute = dialog.mute.effective(self.mute_default(dialog), now);
            let muted = mute.is_muted() == Some(true);
            if with_muted || !muted {
                total = total.saturating_add(unread);
                loud |= !muted;
            }
        }
        (total, total > 0 && !loud)
    }

    /// This delivery has raised the number of unread messages. An edit which
    /// is not marked as one looks like a new message and does not.
    pub(crate) fn counted(&self, peer: PeerId, id: MessageId) -> bool {
        self.recent.counted(peer, id)
    }

    pub(crate) fn withdrawn(&self, peer: PeerId, id: MessageId) -> bool {
        self.recent.removed(peer, id)
    }

    /// The first page is there, so a chat outside it has to be asked for.
    pub(crate) fn chats_listed(&self) -> bool {
        self.auth == Auth::Authorized
            && !matches!(self.pages[0], DialogPage::Initial | DialogPage::Loading)
    }

    /// Only a person can write from a chat which the list has not loaded and
    /// be asked for alone. False while another answer is awaited.
    pub(crate) fn find_for_notice(&mut self, peer: PeerId) -> bool {
        if self.contacts.asking_for_notice() {
            return false;
        }
        if self.chats_listed() && peer.0 > 0 && self.dialog(peer).is_none() {
            self.next_request += 1;
            let request = self.next_request;
            self.contacts.ask_for_notice(request, peer);
            self.commands.push(Command::PeerDialog { request, peer });
        }
        true
    }
}
