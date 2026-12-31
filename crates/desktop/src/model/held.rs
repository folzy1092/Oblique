// SPDX-License-Identifier: GPL-3.0-or-later
//! The chats stay on the screen while the worker repairs the connection
//! (OB-RECONNECT-VIEW-01). `auth` is `Offline` all that time, so everything
//! which asks for `Authorized` stays closed. Only what the person reads or
//! writes for themselves asks for `shows_chats` instead.
use super::{Auth, Model};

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
        self.auth = auth;
    }

    /// The state during a break, without what happens at its beginning.
    #[cfg(all(test, feature = "lab"))]
    pub(crate) fn hold(&mut self) {
        assert!(self.online());
        self.auth = Auth::Offline;
        self.held = Some(std::time::Instant::now());
    }
}

#[cfg(all(test, feature = "lab"))]
mod tests;
