// SPDX-License-Identifier: GPL-3.0-or-later
//! What the menu of one chat changes in the list (OB-CHAT-MENU-01).
use super::{
    Command, Dialog, DialogFilter, Message, MessageId, Model, PeerId, Reading, has_unread,
};
use oblique_telegram::Failure;
use std::collections::HashSet;
use zeroize::Zeroize;

/// Told when it is not known whether Telegram has changed the mark.
pub(super) const MARK_UNKNOWN: &str = "Telegram не подтвердил отметку. Выберите её ещё раз.";

impl Model {
    /// Whether this is the account's own chat, once the account is known.
    pub(crate) fn saved_messages(&self, peer: PeerId) -> Option<bool> {
        self.notify_defaults.owner.map(|own| own == peer)
    }

    /// A message to this chat could still reach Telegram after the chat is gone.
    pub(crate) fn unsent(&self, peer: PeerId) -> bool {
        self.send_requested.contains_key(&peer) || self.pending.iter().any(|p| p.peer == peer)
    }

    /// This chat is being left or deleted right now, so nothing else may be
    /// asked about it, and no message may reach it afterwards.
    pub(crate) fn removing(&self, peer: PeerId) -> bool {
        self.removal.as_ref().is_some_and(|r| r.pending(peer))
    }

    /// The newest message may be unknown after a gap, and messages which are
    /// still unread may follow the one in the list.
    fn head_known(&self, peer: PeerId) -> bool {
        self.live_heads.get(&peer) != Some(&false)
    }

    /// Whether `mark_read` can change anything about this chat now.
    pub(crate) fn can_read(&self, dialog: &Dialog) -> bool {
        dialog.unread_mark == Some(true)
            || dialog.top_message.0 > dialog.read_inbox_max_id.0
            || self.head_known(dialog.peer)
    }

    pub(crate) fn marking(&self, peer: PeerId) -> bool {
        self.marking.contains_key(&peer) || self.reads.get(&peer).is_some_and(|r| !r.failed)
    }

    pub(crate) fn mark_unread(&mut self, peer: PeerId) {
        self.set_unread_mark(peer, true);
    }

    /// The messages and the manual mark are separate on the server, and neither
    /// request says anything about the other.
    pub(crate) fn mark_read(&mut self, peer: PeerId, through: MessageId) {
        let Some(dialog) = self.dialog(peer) else {
            return;
        };
        let marked = dialog.unread_mark == Some(true);
        self.read_whole(peer, through);
        if marked {
            self.set_unread_mark(peer, false);
        }
    }

    /// The number can stand for messages which are not here any more: they have
    /// expired, or the server has not told that they were removed. The view
    /// calls this while it is in use, like `request_read`.
    pub(crate) fn read_missing(&mut self, peer: PeerId, retry: bool) {
        let (Some(dialog), Some(t)) = (self.dialog(peer), self.timelines.get(&peer)) else {
            return;
        };
        let read = dialog.read_inbox_max_id.0;
        // Everything after the read position is loaded.
        let whole = t.end
            || t.before
                .is_some_and(|first| first.0 <= read.saturating_add(1));
        let start = t.rows.partition_point(|row| row.id.0 <= read);
        let top = dialog.top_message;
        if dialog.unread > 0
            && self.waits(peer).is_none()
            && !t.passive
            && !t.loading
            && t.renewal.is_none()
            && !t.refreshing_head
            && whole
            && !t.rows.range(start..).any(Message::counts)
            && self.reads.get(&peer).is_none_or(|r| r.failed && retry)
        {
            self.read_whole(peer, top);
        }
    }

    fn read_whole(&mut self, peer: PeerId, through: MessageId) {
        let Some(dialog) = self.dialog(peer) else {
            return;
        };
        let read = dialog.read_inbox_max_id;
        if dialog.unread > 0 && dialog.top_message.0 <= read.0 && self.head_known(peer) {
            // Telegram has nothing left to confirm. Only the count is wrong.
            self.inbox(peer, read, Some(0));
        } else if dialog.unread > 0
            && through.0 > read.0
            && self.reads.get(&peer).is_none_or(|r| r.failed)
        {
            let request = self.next_edit_request();
            let reading = Reading {
                request,
                through,
                failed: false,
                whole: true,
            };
            self.reads.insert(peer, reading);
            self.commands.push(Command::Read {
                peer,
                request,
                through,
            });
        }
    }

    fn set_unread_mark(&mut self, peer: PeerId, unread: bool) {
        if self.dialog(peer).is_none() || self.marking.contains_key(&peer) {
            return;
        }
        let request = self.next_edit_request();
        self.marking.insert(peer, request);
        self.commands.push(Command::MarkUnread {
            request,
            peer,
            unread,
        });
    }

    pub(super) fn unread_marked(&mut self, peer: PeerId, marked: Option<bool>) {
        if let Some(&index) = self.indices.get(&peer)
            && !self.group_unavailable(peer)
        {
            let dialog = &mut self.dialogs[index];
            let was_unread = has_unread(dialog);
            dialog.unread_mark = marked;
            let changed = was_unread != has_unread(dialog);
            if self.folders.custom(self.scope)
                || (self.dialog_filter == DialogFilter::Unread && changed)
            {
                self.refresh_filter_row(index);
            }
        }
    }

    pub(super) fn finish_marking(
        &mut self,
        request: u64,
        peer: PeerId,
        result: Result<bool, Failure>,
    ) {
        // An answer from an earlier connection means nothing now.
        if self.marking.get(&peer) != Some(&request) {
            return;
        }
        self.marking.remove(&peer);
        match result {
            Ok(marked) => self.unread_marked(peer, Some(marked)),
            Err(Failure::Unconfirmed) => {
                self.warn(MARK_UNKNOWN);
                self.unread_marked(peer, None);
            }
            Err(error) => self.network_error(error),
        }
    }

    /// The account has no such chat any more. Nothing here is asked of the
    /// server, and a later page of the list may bring the chat back as new.
    pub(crate) fn forget_chat(&mut self, peer: PeerId) {
        if self.secondary == Some(peer) {
            self.secondary = None;
        }
        if self.primary == Some(peer) {
            self.primary = self.secondary.take();
        }
        self.leave_list(&HashSet::from([peer]));
        // The question has said that the draft goes too.
        self.guard.forget(peer);
        self.replies.remove(&peer);
        self.send_options.remove(&peer);
        self.replaced_covered_draft(peer);
        self.reconnect.take_review(peer);
        self.erase_pair(peer);
        self.resume.forget(peer);
        if let Some(mut text) = self.drafts.remove(&peer.0) {
            text.zeroize();
        }
    }

    /// These chats go with their messages. What the person has written for them
    /// stays.
    pub(super) fn leave_list(&mut self, gone: &HashSet<PeerId>) {
        if gone.is_empty() {
            return;
        }
        self.hold_view(|peer| gone.contains(&peer));
        self.dialogs.retain(|dialog| !gone.contains(&dialog.peer));
        let rows = self.dialogs.iter().enumerate();
        self.indices = rows.map(|(i, dialog)| (dialog.peer, i)).collect();
        for &peer in gone {
            self.folders.forget(peer);
            self.untold.remove(&peer);
            self.unpaged.remove(&peer);
            self.timelines.remove(&peer);
            self.live_heads.remove(&peer);
            self.recent.reset(Some(peer));
            self.reads.remove(&peer);
            self.marking.remove(&peer);
            self.muting.remove(&peer);
            self.forget_found(peer);
            self.global_search.forget(peer);
        }
        self.timeline_order.retain(|peer| !gone.contains(peer));
        self.details.take_if(|(peer, _)| gone.contains(peer));
        self.refilter();
        self.commands.retain(|command| match command {
            Command::History { peer: p, .. }
            | Command::Search { peer: p, .. }
            | Command::SearchContext { peer: p, .. }
            | Command::Answered { peer: p, .. }
            | Command::Read { peer: p, .. }
            | Command::MarkUnread { peer: p, .. }
            | Command::Mute { peer: p, .. }
            | Command::PinDialog { peer: p, .. }
            | Command::Archive { peer: p, .. }
            | Command::Typing(p) => !gone.contains(p),
            _ => true,
        });
    }
}

#[cfg(test)]
mod tests;
