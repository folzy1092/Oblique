// SPDX-License-Identifier: GPL-3.0-or-later
//! Declaration review is user initiated. Only the I/O worker opens files.
use eframe::egui::Ui;
use oblique_plugins::{self as api, Consent, Error, Metadata, Review};
use oblique_store::Store;
use std::sync::Arc;

#[derive(Default)]
pub enum Pane {
    #[default]
    Idle,
    Review(Box<Review>),
    Entries(Vec<Metadata>),
    Confirm(Box<Metadata>),
    Saved,
    Removed,
    Failed(Error),
}

pub enum Action {
    Choose,
    Refresh,
    Keep(Box<Review>),
    Remove(Box<Metadata>),
}

impl Action {
    pub fn perform(self, store: Arc<Store>) -> Pane {
        self.execute(&store).unwrap_or_else(Pane::Failed)
    }

    fn execute(self, store: &Store) -> Result<Pane, Error> {
        let quarantine = store.plugin_quarantine();
        match self {
            Action::Choose => {
                let Some(path) = rfd::FileDialog::new()
                    .set_title("Выберите файл плагина или metainfo.json")
                    .add_filter("Плагин или описание", &["plugin", "py", "json"])
                    .pick_file()
                else {
                    return Ok(Pane::Idle);
                };
                Ok(Pane::Review(Box::new(api::preview(&path)?)))
            }
            Action::Refresh => api::list(quarantine).map(Pane::Entries),
            Action::Keep(review) => {
                review.quarantine(quarantine, Consent::KeepDisabled)?;
                Ok(Pane::Saved)
            }
            Action::Remove(metadata) => {
                api::remove(quarantine, &metadata)?;
                Ok(Pane::Removed)
            }
        }
    }
}

fn reason(error: Error) -> &'static str {
    match error {
        Error::Unsupported => {
            "Поддерживаются .plugin, .py и отдельный metainfo.json. Архивы не открываются."
        }
        Error::UnsafePath => "Выберите обычный локальный файл без ссылок и служебных данных.",
        Error::Unavailable => "Файл занят, перемещён или недоступен.",
        Error::Manifest => "Не удалось безопасно прочитать описание плагина.",
        Error::Limit => "Файл превышает ограничение размера или сложности.",
        Error::Changed => "Файл изменился. Выберите его ещё раз для проверки.",
        Error::Declined => "Сохранение отменено.",
        Error::Duplicate => "Копия с таким идентификатором уже есть в карантине.",
        Error::Stale => "Копия изменилась или удалена. Обновите список.",
        Error::Full => "Карантин заполнен. Допускается до 32 записей и до 4 МиБ.",
        Error::Corrupt => {
            "Карантин повреждён или использует неизвестную версию. Сохраните профиль для проверки."
        }
        Error::Storage => "Зашифрованное хранилище занято или недоступно.",
    }
}

fn describe(ui: &mut Ui, item: &Metadata) {
    ui.strong(&item.name);
    ui.label(format!(
        "{}  ·  {}  ·  {} Б",
        item.id, item.version, item.bytes
    ));
    if let Some(sdk) = &item.sdk_version {
        ui.label(format!("Версия SDK {sdk}"));
    }
    if item.requests_dependencies {
        ui.label("Заявлены дополнительные зависимости.");
    }
    match &item.permissions {
        Some(values) if !values.is_empty() => {
            ui.label("Заявленные разрешения");
            ui.monospace(
                values
                    .iter()
                    .map(|p| p.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        _ => {
            ui.label("Разрешения не указаны. Безопасность кода неизвестна.");
        }
    }
}

impl Pane {
    pub fn ui(&mut self, ui: &mut Ui) -> Option<Action> {
        ui.label("Карантин общий для аккаунтов этого локального профиля. Запуск плагинов отключён. Код, зависимости и разрешения не активируются.");
        match self {
            Self::Review(review) => {
                ui.strong("Непроверенные сведения из файла");
                describe(ui, review.metadata());
                ui.label("В зашифрованном профиле сохранится весь выбранный файл, включая возможные личные комментарии. Проверьте его содержимое перед сохранением.");
                if ui.button("Сохранить отключённую копию").clicked()
                    && let Self::Review(value) = std::mem::take(self)
                {
                    return Some(Action::Keep(value));
                }
                if ui.button("Отменить").clicked() {
                    *self = Self::Idle;
                }
                return None;
            }
            Self::Entries(items) => {
                ui.label(format!("Отключённых копий — {}", items.len()));
                for (i, item) in items.iter().enumerate() {
                    ui.separator();
                    if ui
                        .push_id(i, |ui| {
                            describe(ui, item);
                            ui.button("Удалить копию…").clicked()
                        })
                        .inner
                    {
                        *self = Self::Confirm(Box::new(item.clone()));
                        return None;
                    }
                }
            }
            Self::Confirm(item) => {
                describe(ui, item);
                ui.label("Удалить только эту копию из карантина Oblique? Исходный файл останется на месте.");
                if ui.button("Удалить из карантина").clicked()
                    && let Self::Confirm(value) = std::mem::take(self)
                {
                    return Some(Action::Remove(value));
                }
                return ui.button("Отменить").clicked().then_some(Action::Refresh);
            }
            Self::Saved => {
                ui.label("Копия сохранена в карантине.");
            }
            Self::Removed => {
                ui.label("Копия удалена из карантина.");
            }
            Self::Failed(error) => {
                ui.label(reason(*error));
            }
            Self::Idle => {}
        }
        if ui.button("Выбрать один файл…").clicked() {
            return Some(Action::Choose);
        }
        ui.button("Показать копии")
            .clicked()
            .then_some(Action::Refresh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_actions_only_and_no_implicit_replace_or_delete() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("synthetic.plugin");
        let bytes = b"__id__ = 'lab_plugin'\n__name__ = 'Offline'\n__version__ = '1'\n";
        std::fs::write(&path, bytes).unwrap();
        let root = crate::lab_dir(&temp).unwrap();
        let key = b"only fabricated test data";
        let store = Arc::new(Store::create(&root.join("data"), key, b"{}").unwrap());
        let review = api::preview(&root.join("synthetic.plugin")).unwrap();
        assert!(
            matches!(Action::Refresh.perform(store.clone()), Pane::Entries(rows) if rows.is_empty())
        );
        assert!(matches!(
            Action::Keep(Box::new(review)).perform(store.clone()),
            Pane::Saved
        ));
        drop(store);
        let store = Arc::new(Store::open(&root.join("data"), key, false).unwrap());
        let Pane::Entries(mut items) = Action::Refresh.perform(store.clone()) else {
            panic!()
        };
        assert_eq!(items.len(), 1);
        let copy = items.pop().unwrap();
        assert!(matches!(
            Action::Remove(Box::new(copy)).perform(store.clone()),
            Pane::Removed
        ));
        assert!(matches!(Action::Refresh.perform(store), Pane::Entries(rows) if rows.is_empty()));
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
}
