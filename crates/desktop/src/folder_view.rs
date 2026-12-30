// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only folder tab surface. The integration owns the account worker,
//! request correlation, dialog metadata and the existing chat-list rendering.

use eframe::egui::{ScrollArea, Ui};
use oblique_telegram::folder_projection::{
    DialogFacts, DialogMetadata, FolderBook, Kind, LoadStatus, MAX_DIALOGS, Tab, TabId, Visible,
};
use oblique_telegram::{Dialog, GroupInfo, GroupKind, PeerId, Scope};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Refresh(Scope),
    Choose(Scope, TabId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Surface {
    Hidden,
    Refresh,
    Empty,
    Loading,
    Failure,
    Tabs,
}

fn surface(book: &FolderBook, scope: Scope) -> Surface {
    match book.status(scope) {
        LoadStatus::Inactive => Surface::Hidden,
        LoadStatus::Idle => Surface::Refresh,
        LoadStatus::Loading => Surface::Loading,
        LoadStatus::Failed => Surface::Failure,
        LoadStatus::Ready if book.tabs(scope).len() > 1 => Surface::Tabs,
        LoadStatus::Ready => Surface::Empty,
    }
}

#[derive(Default)]
pub(crate) struct FolderState {
    pub book: FolderBook,
    metadata: HashMap<PeerId, DialogMetadata>,
    pub unknown: usize,
    pub limited: bool,
}

impl FolderState {
    pub fn clear(&mut self, scope: Scope) {
        self.book.suspend(scope);
        self.metadata = HashMap::new();
        self.unknown = 0;
        self.limited = false;
    }

    pub fn custom(&self, scope: Scope) -> bool {
        matches!(self.book.selected(scope), Some(TabId::Folder(_)))
    }

    pub fn update(&mut self, rows: Vec<DialogMetadata>) {
        for row in rows {
            if self.metadata.len() < MAX_DIALOGS || self.metadata.contains_key(&row.peer) {
                self.metadata.insert(row.peer, row);
            }
        }
    }

    pub fn project(&mut self, scope: Scope, dialogs: &[Dialog]) -> Option<Visible> {
        self.unknown = 0;
        self.limited = false;
        if dialogs.len() > MAX_DIALOGS {
            self.limited = true;
            return None;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_secs()).ok())
            .and_then(|n| oblique_telegram::dialog_mute::UnixTime::new(n).ok());
        let facts: Vec<_> = dialogs
            .iter()
            .map(|d| {
                let metadata = self.metadata.get(&d.peer);
                let kind = match d.group.as_deref() {
                    Some(GroupInfo::Active(g)) => match g.kind {
                        GroupKind::Broadcast => Kind::Channel,
                        GroupKind::Community => Kind::Community,
                        _ => Kind::Group,
                    },
                    Some(_) => Kind::Unknown,
                    None => metadata.map_or(Kind::Unknown, |m| m.kind),
                };
                let muted = now.and_then(|now| d.mute.effective(None, now).is_muted());
                let read = if d.unread > 0 || d.unread_mark == Some(true) {
                    Some(false)
                } else if d.unread_mark == Some(false) {
                    Some(true)
                } else {
                    None
                };
                DialogFacts {
                    peer: d.peer,
                    kind,
                    archived: Some(d.archived),
                    muted,
                    read,
                    has_unread_mention: metadata.and_then(|m| m.has_unread_mention),
                }
            })
            .collect();
        match self.book.visible(scope, &facts)? {
            Ok(visible) => {
                self.unknown = visible.unknown;
                Some(visible)
            }
            Err(_) => {
                self.limited = true;
                None
            }
        }
    }
}

/// Draw above the existing dialog list. A selection does not open a chat or
/// change its read state. A refresh is an explicit, read-only request.
/// Keep the ordinary All list accessible while loading/error; apply folder
/// visibility only from a ready, current snapshot.
pub fn show(ui: &mut Ui, book: &FolderBook, scope: Scope) -> Option<Action> {
    match surface(book, scope) {
        Surface::Hidden => None,
        Surface::Refresh => ui
            .small_button("Папки Telegram")
            .clicked()
            .then_some(Action::Refresh(scope)),
        Surface::Empty => {
            ui.horizontal(|ui| {
                ui.label("Нет пользовательских папок");
                ui.small_button("Обновить")
                    .clicked()
                    .then_some(Action::Refresh(scope))
            })
            .inner
        }
        Surface::Loading => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Загрузка папок…");
            });
            None
        }
        Surface::Failure => {
            ui.horizontal(|ui| {
                ui.label("Не удалось загрузить папки");
                ui.small_button("Повторить")
                    .clicked()
                    .then_some(Action::Refresh(scope))
            })
            .inner
        }
        Surface::Tabs => {
            let mut action = None;
            ScrollArea::horizontal()
                .id_salt(("telegram-folders", scope.account.0, scope.generation))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for tab in book.tabs(scope) {
                            let id = tab.id();
                            let title = match tab {
                                Tab::All => "Все чаты",
                                Tab::Folder(f) => f.title(),
                            };
                            let chosen = book.selected(scope) == Some(id);
                            let response = ui
                                .push_id(id, |ui| ui.selectable_label(chosen, title))
                                .inner;
                            if response.clicked() {
                                action = Some(Action::Choose(scope, id));
                            }
                        }
                        if ui.small_button("Обновить").clicked() {
                            action = Some(Action::Refresh(scope));
                        }
                    })
                });
            action
        }
    }
}

/// The folder list is only as complete as the locally loaded dialog pages.
/// A zero-row folder is not an authoritative empty server folder.
pub fn loaded_hint(ui: &mut Ui, unknown: usize, more_pages: bool, limited: bool) {
    if limited {
        ui.small("Слишком много загруженных чатов для безопасного фильтра");
    }
    if unknown > 0 {
        ui.small("Некоторые чаты не удалось отнести к папке");
    }
    if more_pages {
        ui.small("Показаны только загруженные чаты");
    }
}

/// The ordinary tab keeps the exact historical scroll-ID hash. A custom
/// folder adds its own ID without changing global/archive scroll restoration.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollSalt {
    pub scope: Scope,
    pub archived: bool,
    pub filter: crate::model::DialogFilter,
    pub custom: Option<TabId>,
}

impl std::hash::Hash for ScrollSalt {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self.custom {
            Some(id) => std::hash::Hash::hash(
                &("dialogs-folder", self.scope, self.archived, self.filter, id),
                state,
            ),
            None => {
                std::hash::Hash::hash(&("dialogs", self.scope, self.archived, self.filter), state)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::{AccountId, folder_projection::Invalid};

    #[test]
    fn only_active_scope_shows_real_loading_and_failure() {
        let a = Scope {
            account: AccountId(1),
            generation: 1,
        };
        let b = Scope {
            account: AccountId(2),
            generation: 2,
        };
        let mut book = FolderBook::default();
        assert!(surface(&book, a) == Surface::Hidden);
        assert!(book.activate(a));
        assert!(surface(&book, a) == Surface::Refresh);
        let pending = book.begin(a).unwrap();
        assert!(surface(&book, a) == Surface::Loading);
        assert!(book.complete(pending, Err(Invalid::Malformed)));
        assert!(surface(&book, a) == Surface::Failure);
        assert!(book.activate(b));
        assert!(surface(&book, a) == Surface::Hidden);
        assert!(surface(&book, b) == Surface::Refresh);
    }
}
