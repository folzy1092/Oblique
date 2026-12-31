// SPDX-License-Identifier: GPL-3.0-or-later
//! The chats stay on the screen while the worker repairs the connection
//! (OB-RECONNECT-VIEW-01). `auth` is `Offline` all that time, so everything
//! which asks for `Authorized` stays closed. Only what the person reads or
//! writes for themselves asks for `shows_chats` instead.
use super::{Auth, Model, PeerId, Timeline};
use std::time::Instant;

/// Shown over what waits for the connection.
pub(crate) const OFFLINE: &str = "Нет соединения";

impl Model {
    /// The connection takes commands.
    pub(crate) fn online(&self) -> bool {
        self.auth == Auth::Authorized
    }

    /// The chats are on the screen, with a connection or while it is repaired.
    pub(crate) fn shows_chats(&self) -> bool {
        self.online() || self.held.is_some()
    }

    /// The only way to another state of the account. None of them holds the
    /// chats, so nobody can forget to let them go.
    pub(super) fn set_auth(&mut self, auth: Auth) {
        self.held = None;
        if self.auth != auth {
            self.first_page = false;
        }
        self.auth = auth;
    }

    pub(super) fn is_open(&self, peer: PeerId) -> bool {
        self.primary == Some(peer) || self.secondary == Some(peer)
    }

    /// The connection is back. The rows of the list stay where they are, and
    /// this connection describes each of them again.
    pub(super) fn renew_list(&mut self) {
        self.untold = self.dialogs.iter().map(|dialog| dialog.peer).collect();
        self.unpaged = self.untold.clone();
        self.contacts.paged_anew();
        self.reload_panes();
        for &peer in self.replies.keys() {
            self.reconnect.require_reply(peer);
        }
        self.pages = Default::default();
        self.reader = Default::default();
        self.notify_asked = false;
        self.notify_retry = Default::default();
        self.folders.history_reset(self.scope, None, &self.dialogs);
        self.folders.plan.revisit_now(Instant::now());
        // In this order, because the worker adds the dates to a page only after
        // it was asked for the folders. Without them the rows would jump.
        self.request_folders();
        self.request_dialogs();
    }

    /// Closed chats load again when somebody opens them, the open ones after
    /// this connection has described them.
    fn reload_panes(&mut self) {
        let open = [self.primary, self.secondary].into_iter().flatten();
        for peer in self.timeline_order.clone() {
            self.remember_unread(peer);
        }
        let mut old = std::mem::take(&mut self.timelines);
        self.timeline_order.clear();
        for peer in open {
            self.next_history_epoch += 1;
            let old = old.remove(&peer).unwrap_or_default();
            let mut pane = Timeline {
                history_epoch: self.next_history_epoch,
                restore_cursor: self.resume.view.cursor(peer),
                ..Default::default()
            };
            pane.restore_anchor(old.anchor);
            self.timelines.insert(peer, pane);
            self.timeline_order.push_back(peer);
        }
    }

    /// This connection has described the chat, so what an open one waits for
    /// can be asked now.
    pub(super) fn told(&mut self, peer: PeerId) {
        if self.untold.remove(&peer) && self.is_open(peer) {
            self.request_history(peer);
            if let Some(t) = self.timelines.get_mut(&peer) {
                t.seek_saved_place();
            }
        }
    }

    /// The state during a break, without what happens at its beginning.
    #[cfg(all(test, feature = "lab"))]
    pub(crate) fn hold(&mut self) {
        assert!(self.online());
        self.auth = Auth::Offline;
        self.held = Some(Instant::now());
    }
}

#[cfg(all(test, feature = "lab"))]
mod tests;
