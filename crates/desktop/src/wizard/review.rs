// SPDX-License-Identifier: GPL-3.0-or-later
//! Explain the boundary of a settings import without inspecting the source.
use super::{compare, gesture_changes, saved_values, state};
use crate::{profile::Settings, theme::Palette};
use eframe::egui;
use oblique_migration::{Display, Profile, Scheme};

#[derive(Default, PartialEq)]
pub(super) enum Section {
    #[default]
    Login,
    Local,
    Other,
}

pub(super) fn scope(ui: &mut egui::Ui, section: &mut Section, active: &Settings, first: bool) {
    ui.collapsing("Что останется в прежнем клиенте", |ui| {
        ui.label("Число аккаунтов и размер локальных данных неизвестны. Мастер не открывает файлы авторизации.");
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(section, Section::Login, "Аккаунты");
            ui.selectable_value(section, Section::Local, "Чаты и файлы");
            ui.selectable_value(section, Section::Other, "Защита и плагины");
        });
        match section {
            Section::Login => {
                ui.label("Oblique не поддерживает формат сеансов версии 0.7.0. Мастер не видит активный аккаунт и порядок аккаунтов.");
                if first {
                    ui.label("После переноса выберите число пустых мест, их порядок и первое место. Создайте локальный профиль Oblique.");
                } else {
                    ui.strong(format!(
                        "В Oblique выбрано место №{}. Всего мест — {}.",
                        active.active,
                        active.slots.len()
                    ));
                    ui.label("Выбор и порядок мест сохранятся. Записи сеансов можно проверить в разделе «Аккаунты».");
                }
                ui.label("Вход по QR-коду или телефону создаёт новый сеанс Telegram для каждого аккаунта.");
            }
            Section::Local => {
                ui.label("Облачные чаты и контакты доступны через Telegram после входа. Мастер их не копирует.");
                ui.label("Проверьте локальные черновики и очередь отправки в прежнем клиенте. Мастер ничего не отправляет.");
                ui.label("Кэш, загрузки, файлы обоев и позиции воспроизведения остаются на месте. Сохраните исходную папку.");
            }
            Section::Other => {
                ui.label("Блокировка Oblique действует отдельно от облачного пароля Telegram. Пароли, ключи и данные кошелька не переносятся.");
                ui.label("Прокси настройте отдельно. Плагины, их данные и разрешения мастер не копирует.");
            }
        }
        ui.weak("Для возврата завершите Oblique. Если окно ушло в трей, выберите «Выйти» в меню значка. Затем откройте прежний клиент.");
    });
}

pub(super) fn display_fields(ui: &mut egui::Ui, display: Display) {
    ui.strong("Дополнительные параметры Oblique");
    let scheme = match display.scheme {
        Scheme::System => "Система",
        Scheme::Dark => "Тёмная",
        Scheme::Light => "Светлая",
    };
    ui.label(format!("Тема  {scheme}"));
    for (name, value) in [
        ("Компактный список", display.compact),
        ("Сведения о чате справа", display.profile),
        ("Скрыть архив на панели", display.hide_archive),
    ] {
        ui.label(format!("{name}  {}", state(value)));
    }
    if let Some(index) = display.player_index {
        ui.label(format!("Плеер в основной группе  №{}", index + 1));
    }
    if let Some(radius) = display.small_radius {
        ui.label(format!("Скругление  {radius} вместо 8"));
    }
}

pub(super) enum Export {
    Journal(Profile),
    Current(Profile),
}

impl Export {
    pub(super) fn profile(&self) -> &Profile {
        match self {
            Self::Journal(p) | Self::Current(p) => p,
        }
    }

    pub(super) fn saved_notice(&self) -> &'static str {
        match self {
            Self::Journal(_) => "Сохранён основной набор из журнала переноса.",
            Self::Current(_) => "Текущее оформление и параметры чатов сохранены в файл.",
        }
    }

    pub(super) fn show(&self, ui: &mut egui::Ui, active: &Settings, p: Palette) {
        let profile = self.profile();
        let count = profile.preferences().explicit_keys().count();
        match self {
            Self::Journal(_) => {
                ui.heading("Основной набор из журнала");
                ui.label("В файл войдёт только основной набор из отчёта о переносе. Ручные изменения в Oblique не войдут.");
            }
            Self::Current(_) => {
                ui.heading("Текущее оформление");
                ui.label("В файл войдут оформление, действия в чате, проверка перед отправкой и другие совместимые параметры из журнала, если они есть.");
            }
        }
        ui.label("Без отдельных пресетов, данных аккаунтов, чатов и настроек подключения.");
        if profile.display().is_some() {
            ui.label(format!("Формат v3 · Параметров в основном наборе — {count}. Дополнительно сохраняются настройки интерфейса. Старые версии Oblique не откроют файл."));
        } else {
            let (version, defaults) = if profile.uses_native_defaults() {
                ("v2", "Oblique")
            } else {
                ("v1", "версии 0.7.0")
            };
            ui.label(format!("Формат {version} · Параметров — {count}. Для пропущенных полей действуют стандартные значения {defaults}."));
        }
        // Compare only the consumer-visible subset, on the same defaults
        // that a new installation will use when opening this file.
        let mut restored = Settings::default();
        restored.restore_import(Some(profile));
        if active.appearance_differs(&restored) {
            ui.colored_label(p.danger, "Настройки в новом профиле будут отличаться.");
            ui.collapsing(
                "Сейчас → новый профиль из файла",
                |ui| {
                    compare(ui, active, &restored);
                    gesture_changes(ui, active.theme, restored.theme);
                },
            );
        }
        if !restored.paste_guard {
            ui.colored_label(
                p.danger,
                "В файле отключены предупреждения перед отправкой паролей и ключей.",
            );
        }
        ui.collapsing("Все параметры файла", |ui| {
            if let Some(display) = profile.display() {
                display_fields(ui, display);
            }
            ui.strong("Основной набор");
            saved_values(
                ui,
                profile.preferences(),
                profile.preferences().explicit_keys(),
            );
        });
        ui.weak("Файл .obliquepreset не зашифрован. Выберите новое имя вне папки tdata.");
    }
}
