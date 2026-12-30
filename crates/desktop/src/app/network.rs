// SPDX-License-Identifier: GPL-3.0-or-later
//! The Telegram worker captures one immutable route, including all retries.
//! Editing is available before its creation and after joined shutdown.
use super::App;
use eframe::egui::{TextEdit, Ui};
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

    pub(super) fn proxy_edited(&self) -> bool {
        match self.settings.proxy {
            Some(saved) => self.proxy.parse::<SocketAddr>() != Ok(saved),
            None => !self.proxy.is_empty(),
        }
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
            ui.weak("Чтобы сменить прокси или IPv6, заблокируйте и разблокируйте Oblique. Откройте настройки до подключения.");
            return false;
        }
        let mut changed = ui.checkbox(&mut self.settings.use_ipv6, "IPv6").changed();
        ui.label("Прокси SOCKS5");
        ui.add(
            TextEdit::singleline(&mut self.proxy)
                .hint_text("IP:порт или [IPv6]:порт")
                .char_limit(96),
        );
        ui.weak("Чтобы подключаться напрямую, очистите поле и сохраните.");
        ui.horizontal_wrapped(|ui| {
            if ui.button("Сохранить").clicked() {
                if self.proxy.is_empty() {
                    changed |= self.settings.proxy.take().is_some();
                } else if let Ok(address) = self.proxy.parse::<SocketAddr>()
                    && address.port() != 0
                    && !address.ip().is_multicast()
                    && !address.ip().is_unspecified()
                {
                    changed |= self.settings.proxy != Some(address);
                    self.settings.proxy = Some(address);
                    self.reset_proxy_input();
                } else {
                    self.model.fail("Проверьте адрес и порт SOCKS5.");
                }
            }
            if self.proxy_edited() && ui.button("Отменить правку").clicked() {
                self.reset_proxy_input();
            }
        });
        if self.proxy_edited() {
            ui.weak("Изменения прокси не сохранены. Подключение приостановлено.");
        }
        changed
    }
}
