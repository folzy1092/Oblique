// SPDX-License-Identifier: GPL-3.0-or-later
//! The Telegram worker captures one immutable route, including all retries.
//! Editing is available before its creation and after joined shutdown.
use super::App;
use crate::chats::question::meant;
use eframe::egui::{self, TextEdit, Ui};
use oblique_telegram::Auth;
use std::net::SocketAddr;
use zeroize::Zeroize;

impl App {
    pub(super) fn route_label(&self) -> &'static str {
        if self.settings.proxy.is_some() {
            "Через SOCKS5"
        } else {
            "Напрямую"
        }
    }

    fn proxy_input(&self) -> Result<Option<SocketAddr>, ()> {
        if self.proxy.is_empty() {
            return Ok(None);
        }
        let address = self.proxy.parse::<SocketAddr>().map_err(|_| ())?;
        if address.port() == 0 || address.ip().is_multicast() || address.ip().is_unspecified() {
            return Err(());
        }
        Ok(Some(address))
    }

    pub(super) fn proxy_edited(&self) -> bool {
        self.proxy_input() != Ok(self.settings.proxy)
    }

    pub(super) fn reset_proxy_input(&mut self) {
        self.proxy.zeroize();
        if let Some(address) = self.settings.proxy {
            self.proxy = address.to_string();
        }
    }

    pub(super) fn network_controls(&mut self, ui: &mut Ui) -> bool {
        ui.strong("Сеть");
        ui.label(self.route_label());
        // Offline describes the transport, not the lifetime of the worker.
        // Disconnect, failed login and rejected restores can all leave a
        // worker able to dial again using its original configuration.
        if self.client.is_some() || self.job.is_some() {
            if matches!(self.model.auth, Auth::Offline | Auth::RestoreRejected) {
                ui.weak("Прокси и IPv6 меняются только без подключения.");
                if self.job.is_none() && ui.button("Закрыть подключение и изменить").clicked()
                {
                    self.stop_connection(ui.ctx());
                }
            } else {
                ui.weak(
                    "Чтобы сменить прокси или IPv6, сначала отключитесь от сети или отмените вход.",
                );
            }
            return false;
        }
        let mut changed = ui.checkbox(&mut self.settings.use_ipv6, "IPv6").changed();
        ui.label("Прокси SOCKS5");
        ui.add(
            TextEdit::singleline(&mut self.proxy)
                .hint_text("IP:порт или [IPv6]:порт")
                .char_limit(96),
        );
        // Validation belongs to this draft. A model-wide failure would
        // outlive cancellation and overwrite unrelated notices.
        let draft = self.proxy_input();
        if draft.is_err() {
            ui.colored_label(
                ui.visuals().error_fg_color,
                "Проверьте адрес и порт SOCKS5.",
            );
        } else {
            ui.weak("Чтобы подключаться напрямую, очистите поле и сохраните.");
        }
        ui.horizontal_wrapped(|ui| {
            let save = ui.add_enabled(draft.is_ok(), egui::Button::new("Сохранить"));
            if meant(&save)
                && let Ok(address) = draft
            {
                changed |= self.settings.proxy != address;
                self.settings.proxy = address;
                self.reset_proxy_input();
            }
            if draft != Ok(self.settings.proxy) && meant(&ui.button("Отменить правку"))
            {
                self.reset_proxy_input();
            }
        });
        if self.proxy_edited() {
            ui.weak("Изменения прокси не сохранены. Подключение приостановлено.");
        }
        changed
    }
}
