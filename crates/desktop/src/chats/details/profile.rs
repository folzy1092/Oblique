// SPDX-License-Identifier: GPL-3.0-or-later
//! What Telegram told about the open chat. Read once when the details open,
//! and again only if the person asks. Unknown values are named as such.
use super::super::{active_window, presence};
use super::{Model, Palette, PeerId, card, egui};
use crate::model::held::OFFLINE;
use crate::streamer::{HIDDEN, Hide};
use egui::{Button, Id, Label, RichText, Ui, UiBuilder};
use oblique_telegram::profile::{Person, Profile, Room, Subject};
use oblique_telegram::{Failure, GroupInfo};

/// A person's exact last visit under the name.
pub(super) fn visit(ui: &mut Ui, m: &Model, p: Palette, peer: PeerId) {
    if let Some(text) = presence::person(ui.ctx(), m, p, peer, presence::Form::Details) {
        ui.colored_label(p.muted, text);
    }
}

pub(super) fn refusal(error: Failure) -> String {
    match error {
        Failure::Denied => "Telegram не показывает этому аккаунту сведения о чате.".into(),
        Failure::Timeout => "Telegram не ответил вовремя.".into(),
        Failure::Unsupported => "Не удалось прочитать ответ Telegram.".into(),
        Failure::UnknownPeer => "Чат сейчас недоступен.".into(),
        Failure::Stale => "Соединение сменилось, пока сведения загружались.".into(),
        other => crate::errors::network(other),
    }
}

/// Returns true if the person asks to read the details again.
pub(super) fn show(ui: &mut Ui, m: &Model, p: Palette, peer: PeerId, hide: Hide) -> bool {
    let Some(details) = m.profile.details(peer) else {
        return false;
    };
    let mut again = false;
    card(ui, p, |ui| {
        ui.strong("Сведения");
        if let Some(profile) = details.data() {
            // The same conditions as for the copy buttons of shared files,
            // except the ban on copying messages: this is not one.
            let copy = m.change.is_none()
                && m.guard.pending.is_none()
                && !m.split_pick
                && ui.input(active_window);
            // A live update may already know a newer number.
            let members = match m.dialog(peer).and_then(|d| d.group.as_deref()) {
                Some(GroupInfo::Active(info)) => info.members,
                _ => None,
            };
            Fields {
                p,
                copy,
                members,
                contact: m.contacts.certain(peer),
                hide,
            }
            .all(ui, profile);
        } else if let Some(error) = details.error() {
            ui.colored_label(p.danger, refusal(error));
        }
        ui.add_space(4.);
        let label = match details.error() {
            _ if details.loading() => "Загрузка…",
            Some(_) => "Повторить",
            None => "Обновить",
        };
        // One lasting widget: neither the answer nor its length may take the
        // keyboard focus away from the person who pressed it.
        // The window may be open over the side panel with the same chat.
        let id = Id::unique(("details-again", m.scope, peer, ui.layer_id()));
        ui.scope_builder(UiBuilder::new().scope_id(id), |ui| {
            ui.horizontal(|ui| {
                let button = ui.add_enabled(m.online(), Button::new(label));
                let button = button.on_disabled_hover_text(OFFLINE);
                again = button.clicked() && !details.loading();
                if details.loading() {
                    ui.spinner();
                }
            });
        });
    });
    again
}

struct Fields {
    p: Palette,
    copy: bool,
    members: Option<u32>,
    /// What the loaded list says. It also knows a change made since then.
    contact: Option<bool>,
    hide: Hide,
}

impl Fields {
    fn title(&self, ui: &mut Ui, title: &str) {
        ui.add_space(4.);
        ui.label(RichText::new(title).small().color(self.p.muted));
    }

    fn line(&self, ui: &mut Ui, title: &str, value: &str) {
        self.title(ui, title);
        ui.label(value);
    }

    fn unknown(&self, ui: &mut Ui, title: &str, value: &str) {
        self.title(ui, title);
        ui.colored_label(self.p.muted, value);
    }

    /// A short value with its button beside it, or below if there is no room.
    fn short(&self, ui: &mut Ui, value: &str, hint: &str) {
        ui.scope(|ui| {
            // Otherwise every wrapped row is as tall as a normal button.
            ui.spacing_mut().interact_size.y = 18.;
            ui.horizontal_wrapped(|ui| self.copied(ui, value, hint));
        });
    }

    /// `hint` names the button for screen readers. Values never become IDs.
    fn copied(&self, ui: &mut Ui, value: &str, hint: &str) {
        ui.add(Label::new(value).wrap());
        if ui
            .add_enabled(self.copy, Button::new("Копировать").small())
            .accessible_name(hint)
            .on_hover_text(hint)
            .clicked()
        {
            ui.ctx().copy_text(value.to_owned());
        }
    }

    fn all(&self, ui: &mut Ui, profile: &Profile) {
        self.marks(ui, profile);
        match &profile.subject {
            Subject::Person(person) => {
                let title = if person.bot {
                    "Описание"
                } else {
                    "О себе"
                };
                self.about(ui, profile, title, "Не указано или скрыто");
                self.usernames(ui, profile);
                self.person(ui, person);
            }
            Subject::Room(room) => {
                self.about(ui, profile, "Описание", "Не указано");
                self.usernames(ui, profile);
                self.room(ui, room);
            }
        }
    }

    fn marks(&self, ui: &mut Ui, profile: &Profile) {
        if let Subject::Person(person) = &profile.subject {
            for (set, text) in [
                (person.own, "Это ваш аккаунт"),
                (person.deleted, "Аккаунт удалён"),
                (person.bot, "Бот"),
            ] {
                if set {
                    ui.label(text);
                }
            }
        }
        if profile.verified {
            ui.label("Подлинность подтверждена Telegram");
        }
        for (set, text) in [
            (profile.scam, "Telegram предупреждает: это мошенники"),
            (profile.fake, "Telegram предупреждает: это подделка"),
        ] {
            if set {
                ui.colored_label(self.p.danger, text);
            }
        }
    }

    fn about(&self, ui: &mut Ui, profile: &Profile, title: &str, missing: &str) {
        match &profile.about {
            Some(_) if self.hide.name || self.hide.text => self.unknown(ui, title, HIDDEN),
            Some(about) => {
                self.title(ui, title);
                self.copied(ui, about, "Копировать описание");
            }
            None => self.unknown(ui, title, missing),
        }
    }

    fn usernames(&self, ui: &mut Ui, profile: &Profile) {
        let title = match profile.usernames.len() {
            0 => return self.unknown(ui, "Имя пользователя", "Не указано"),
            _ if self.hide.name => return self.unknown(ui, "Имя пользователя", HIDDEN),
            1 => "Имя пользователя",
            _ => "Имена пользователя",
        };
        self.title(ui, title);
        for name in &profile.usernames {
            self.short(ui, &format!("@{name}"), &format!("Копировать @{name}"));
        }
    }

    fn person(&self, ui: &mut Ui, person: &Person) {
        const PHONE: &str = "Телефон";
        match &person.phone {
            Some(_) if self.hide.name => self.unknown(ui, PHONE, HIDDEN),
            Some(phone) => {
                self.title(ui, PHONE);
                self.short(ui, &format!("+{}", phone.as_str()), "Копировать телефон");
            }
            None if person.own => self.unknown(ui, PHONE, "Ваш номер здесь не показывается"),
            None if person.bot => (),
            None => self.unknown(ui, PHONE, "Неизвестен или скрыт"),
        }
        if person.own || person.bot {
            return;
        }
        let contact = if self.contact.unwrap_or(person.contact) {
            "Есть в контактах"
        } else {
            "Нет в контактах"
        };
        self.line(ui, "Контакт", contact);
        match person.common_groups {
            Some(n) => self.line(ui, "Общие группы", &n.to_string()),
            None => self.unknown(ui, "Общие группы", "Неизвестно"),
        }
    }

    fn room(&self, ui: &mut Ui, room: &Room) {
        let title = if room.broadcast {
            "Подписчики"
        } else {
            "Участники"
        };
        match self.members.or(room.members) {
            Some(n) => self.line(ui, title, &n.to_string()),
            None => self.unknown(ui, title, "Неизвестно"),
        }
        match room.online {
            Some(n) => self.line(ui, "Сейчас в сети", &n.to_string()),
            None => self.unknown(ui, "Сейчас в сети", "Неизвестно"),
        }
    }
}
