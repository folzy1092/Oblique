// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only folder tab surface. The integration owns the account worker,
//! request correlation, dialog metadata and the existing chat-list rendering.

use eframe::egui::{ScrollArea, Ui};
use oblique_telegram::Scope;
use oblique_telegram::folder_projection::{FolderBook, LoadStatus, Tab, TabId};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Refresh(Scope),
    Choose(Scope, TabId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Surface {
    Hidden,
    Refresh,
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
        LoadStatus::Ready => Surface::Refresh,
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
pub fn loaded_hint(ui: &mut Ui, unknown: usize, more_pages: bool) {
    if unknown > 0 {
        ui.small("Некоторые чаты не удалось отнести к папке");
    }
    if more_pages {
        ui.small("Показаны только загруженные чаты");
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
