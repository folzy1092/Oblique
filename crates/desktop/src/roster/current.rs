// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-ACCOUNT-STATUS-01: an honest view of the one active account. A saved
//! local session is not an authenticated connection. No account data is read,
//! no counter is persisted, and an inactive account never receives a count.
use crate::model::{DialogPage, Model};
use oblique_telegram::dialog_mute::UnixTime;
use oblique_telegram::{Auth, Event, Link, PeerId, Scope};

/// The current worker's verified identity observation. Kept only in memory
/// outside the roster page: leaving and reopening that page cannot hide a
/// contradictory owner observation in the same scope.
#[derive(Default)]
pub(crate) struct OwnerFence {
    scope: Option<Scope>,
    bound: Option<PeerId>,
    live: Option<PeerId>,
    authorized: bool,
    conflict: bool,
    list_seen: bool,
    list_doubt: bool,
    delayed: bool,
}

impl OwnerFence {
    /// Call for each accepted event, including the ones between two frames.
    /// The caller has already checked the worker's exact active scope.
    pub(crate) fn observe(&mut self, scope: Scope, event: &Event) {
        if self.scope != Some(scope) {
            *self = Self {
                scope: Some(scope),
                ..Self::default()
            };
        }
        match event {
            Event::Auth(Auth::Authorized) => {
                if !self.authorized {
                    self.live = None;
                    self.list_seen = false;
                    self.list_doubt = false;
                }
                self.authorized = true;
            }
            Event::Auth(_) | Event::Repairing | Event::Qr(_) => {
                self.authorized = false;
                self.live = None;
                self.list_seen = false;
                self.list_doubt = false;
                self.delayed = false;
            }
            Event::Owner(owner) => self.owner(Some(*owner)),
            Event::NotifyDefaults(defaults) => self.owner(defaults.owner),
            // End can mean a repeated cursor, a missing anchor or a cached
            // empty answer: it is NOT evidence of a complete server list.
            // A nonempty current main page only proves some loaded rows.
            // Never let even that re-establish a gap-invalidated observation
            // within the same authorization (the unseen older rows may still
            // be stale); require real renewal and new owner/list evidence.
            Event::Dialogs {
                archived: false,
                dialogs,
                ..
            } if self.authorized && !self.delayed && !self.list_doubt && !dialogs.is_empty() => {
                self.list_seen = true;
            }
            Event::SyncDelayed(delayed) => {
                if self.delayed || *delayed {
                    self.list_seen = false;
                    self.list_doubt = true;
                }
                self.delayed = *delayed;
            }
            Event::HistoryReset { .. } => {
                self.list_seen = false;
                self.list_doubt = true;
            }
            _ => (),
        }
    }

    fn owner(&mut self, owner: Option<PeerId>) {
        if let Some(owner) = owner {
            if owner.0 <= 0 || self.bound.is_some_and(|known| known != owner) {
                self.conflict = true;
            } else {
                self.bound = Some(owner);
            }
            self.live = (self.authorized && !self.conflict).then_some(owner);
        } else {
            // Missing defaults cannot establish a current owner or erase a
            // previous identity contradiction.
            self.live = None;
        }
    }

    fn eligible(&self, model: &Model) -> bool {
        self.scope == Some(model.scope)
            && self.authorized
            && !self.conflict
            && self.live.is_some()
            && self.live == model.owner_peer()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Connection {
    Unknown,
    Disconnected,
    Connecting,
    Recovering,
    Login,
    Connected,
    Synchronizing,
}

impl Connection {
    fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Подключение не подтверждено",
            Self::Disconnected => "Не подключено",
            Self::Connecting => "Подключаемся…",
            Self::Recovering => "Восстанавливаем связь…",
            Self::Login => "Требуется вход",
            Self::Connected => "Подключено к Telegram",
            Self::Synchronizing => "Подключено · обновляем данные…",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Unread {
    Unknown,
    Hidden,
    Known(u64),
    AtLeast(u64),
}

/// A frame-local presentation, carrying no owner identifier or row content.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Current {
    active: u64,
    connection: Connection,
    unread: Unread,
    others_offline: bool,
}

impl Current {
    pub(crate) fn unknown(active: u64) -> Self {
        Self {
            active,
            connection: Connection::Unknown,
            unread: Unread::Unknown,
            others_offline: false,
        }
    }

    /// Only the one real worker belonging to this exact slot *and* generation
    /// can claim a live connection. A pending slot change or unknown owner
    /// may not lend its old facts to the new account.
    pub(crate) fn observe(
        active: u64,
        model: &Model,
        owner: &OwnerFence,
        worker: Option<(Scope, Link)>,
        transition: bool,
        streamer: bool,
        now: UnixTime,
    ) -> Self {
        if !(1..=100).contains(&active)
            || model.scope.account.0 != active
            || model.scope.generation == 0
            || transition
            || worker.is_some_and(|(scope, _)| scope != model.scope)
        {
            return Self::unknown(active);
        }
        let mut current = Self {
            others_offline: true,
            ..Self::unknown(active)
        };
        let link = worker.map(|(_, link)| link);
        let authorized = model.auth == Auth::Authorized;
        current.connection = match link {
            None | Some(Link::Idle | Link::Refused) if authorized => Connection::Unknown,
            None | Some(Link::Idle | Link::Refused) => Connection::Disconnected,
            Some(Link::Waiting { .. }) => Connection::Recovering,
            Some(Link::Working) => match model.auth {
                Auth::Authorized if !owner.eligible(model) || model.held.is_some() => {
                    Connection::Unknown
                }
                Auth::Authorized if model.sync_delayed => Connection::Synchronizing,
                Auth::Authorized => Connection::Connected,
                Auth::Offline if model.held.is_some() => Connection::Recovering,
                Auth::Offline => Connection::Connecting,
                _ => Connection::Login,
            },
        };
        // Never reuse the shell's retained reconnect count: it belongs to a
        // previous observation. End isn't a true server-total proof, so even
        // a current number describes only the loaded main list. Use the
        // existing badge convention: non-archived, including muted chats,
        // mark-as-unread = 1. Do not equate an unknown manual mark with false.
        // The small roster is not a second unbounded each-frame counter.
        const ROSTER_DIALOG_BUDGET: usize = 10_000;
        current.unread = if streamer {
            Unread::Hidden
        } else if current.connection == Connection::Connected
            && model.pages[0] == DialogPage::End
            && model.list_read()
            && owner.list_seen
            && !owner.list_doubt
            && !owner.delayed
            && model.dialogs.len() <= ROSTER_DIALOG_BUDGET
            && model.untold.is_empty()
            && model.dialogs.iter().any(|dialog| !dialog.archived)
        {
            let count = model
                .unread_chats(now)
                .map(|(_, unread, _)| u64::from(unread))
                .sum();
            let uncertain_mark = model.dialogs.iter().any(|dialog| {
                !dialog.archived && dialog.unread == 0 && dialog.unread_mark.is_none()
            });
            match (uncertain_mark, count) {
                (true, 0) => Unread::Unknown,
                (true, count) => Unread::AtLeast(count),
                (false, count) => Unread::Known(count),
            }
        } else {
            Unread::Unknown
        };
        current
    }

    /// All status below is for this exact selected slot. Even if a caller
    /// retained a previous frame by mistake, it cannot move its count.
    pub(crate) fn current_label(self, active: u64) -> &'static str {
        if self.active == active {
            self.connection.label()
        } else {
            Connection::Unknown.label()
        }
    }

    pub(crate) fn unread_label(self, active: u64) -> String {
        match (self.active == active, self.unread) {
            (true, Unread::Known(count)) => {
                format!("Непрочитанное в загруженных чатах (без архива): {count}")
            }
            (true, Unread::AtLeast(count)) => {
                format!("Непрочитанное в загруженных чатах (без архива): не менее {count}")
            }
            (true, Unread::Hidden) => "Непрочитанное скрыто".into(),
            _ => "Непрочитанное: неизвестно".into(),
        }
    }

    pub(crate) fn other_label(self, active: u64) -> &'static str {
        if self.active == active && self.others_offline {
            "Другие места не подключены; их счётчики неизвестны."
        } else {
            "Подключение других мест и их счётчики не подтверждены."
        }
    }
}

#[cfg(test)]
mod tests;
