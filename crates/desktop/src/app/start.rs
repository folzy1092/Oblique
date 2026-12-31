// SPDX-License-Identifier: GPL-3.0-or-later
//! Connecting without a click. Whoever has gone offline stays offline, and
//! nobody asks Telegram again what it has already refused.
use super::{App, Page};
use crate::{errors, roster::OfflineStatus, theme::Palette};
use eframe::egui::{self, Frame, Stroke, Ui};
use oblique_store::{LocalStatus, Store};
use oblique_telegram::{self as tg, Auth, Command, Link, Network, Scope, Telegram};
use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{Duration, Instant},
};

/// The worker refuses what was on its way when the connection broke.
pub(super) const NOT_SIGNED_OUT: &str =
    "Вы не вышли из аккаунта: нет соединения. Повторите выход позже.";
const NOT_SENT: &str = "Не отправлено: нет соединения. Текст остался в поле.";

/// A shorter break is over before anybody could read about it. MawGram waits
/// as long, see kConnectingStateDelay.
const QUIET: Duration = Duration::from_secs(1);
/// Only then a break seems worth a button.
const SHORT: Duration = Duration::from_secs(10);

type Dial = dyn Fn(Scope, Arc<Store>, Network, egui::Context, Command) -> Result<Telegram, tg::Failure>
    + Send
    + Sync;

pub(super) struct Start {
    /// An account has just been opened and nobody has decided about it yet.
    opened: bool,
    /// The person has gone offline. Only the person ends this.
    held: bool,
    /// Places whose stored session was refused since this program started.
    refused: BTreeSet<u64>,
    pub(super) dial: Arc<Dial>,
    #[cfg(test)]
    pub(super) link: Option<Link>,
    /// Commands which have come as far as the worker, or its stand.
    #[cfg(test)]
    pub(super) let_through: usize,
}

impl Default for Start {
    fn default() -> Self {
        // No test may reach the network or the credentials of this computer.
        let dial: Arc<Dial> = if cfg!(test) {
            Arc::new(|_, _, _, _, _| Err(tg::Failure::Credentials))
        } else {
            Arc::new(crate::profile::connect)
        };
        Self {
            opened: false,
            held: false,
            refused: Default::default(),
            dial,
            #[cfg(test)]
            link: None,
            #[cfg(test)]
            let_through: 0,
        }
    }
}

impl Start {
    #[cfg(all(test, feature = "lab"))]
    pub(super) fn settled(&self) -> bool {
        !self.opened
    }

    pub(super) fn opened(&mut self) {
        self.opened = true;
    }

    pub(super) fn hold(&mut self) {
        self.held = true;
        self.opened = false;
    }

    /// The person has asked for the connection of this place.
    pub(super) fn by_hand(&mut self, slot: u64) {
        self.held = false;
        self.opened = false;
        self.refused.remove(&slot);
    }
}

impl App {
    pub(super) fn dial(&mut self, ctx: &egui::Context, command: Command) {
        if self.startup.lab || self.client.is_some() || self.job.is_some() || self.proxy_edited() {
            return;
        }
        let Some(local) = &self.local else { return };
        let store = local.store.clone();
        let scope = self.model.scope;
        let network = Network {
            ipv6: self.settings.use_ipv6,
            socks5: self.settings.proxy,
        };
        let wake = ctx.clone();
        let dial = self.start.dial.clone();
        self.run(ctx, move || {
            dial(scope, store, network, wake, command)
                .map(super::Completion::Connected)
                .map_err(errors::network)
        });
    }

    fn link(&self) -> Option<Link> {
        let link = self.client.as_ref().map(Telegram::link);
        #[cfg(test)]
        let link = link.map(|link| self.start.link.unwrap_or(link));
        link
    }

    /// Whether the worker goes on trying without the person.
    pub(super) fn repairs(&self) -> bool {
        let link = self.link();
        // The stand has no worker.
        #[cfg(test)]
        let link = link.or(self.start.link);
        matches!(link, Some(Link::Working | Link::Waiting { .. }))
    }

    /// Runs before every frame, also in a minimised window.
    pub(super) fn connect_by_itself(&mut self, ctx: &egui::Context) {
        let slot = self.settings.active;
        if self.model.auth == Auth::Authorized {
            self.start.refused.remove(&slot);
        } else if self.link() == Some(Link::Refused) {
            self.start.refused.insert(slot);
        }
        if !self.start.opened {
            return;
        }
        // The login page alone waits for a connection. Elsewhere the person
        // may be changing the very settings which it would use.
        if self.page != Page::Login
            || self.job.is_some()
            || self.wizard.busy()
            || self.updates.busy()
            || self.pending.is_some()
            || self.protection.is_some()
            || self.shield.is_some()
            || self.joining
            || self.save_error
            || self.read_error
            || self.proxy_edited()
            // The person settles an import first and need not ask again.
            || self.wizard.mismatch(&self.settings)
        {
            return;
        }
        let Some(local) = &self.local else { return };
        let status = match self.overview.offline_status(local, slot) {
            OfflineStatus::Waiting => return,
            status => status,
        };
        self.start.opened = false;
        if !self.start.held
            && !self.start.refused.contains(&slot)
            && matches!(status, OfflineStatus::Known(LocalStatus::SessionRecord))
        {
            self.dial(ctx, Command::Resume);
        }
    }

    /// Only the end of the worker interrupts an attempt at once. It also
    /// gives up its route, which can then be changed.
    pub(super) fn stop_connection(&mut self, ctx: &egui::Context) {
        if self.job.is_some() {
            return;
        }
        let Some(client) = self.client.take() else {
            return;
        };
        self.start.hold();
        // As after a lost worker: the next one tells only news.
        self.model.forget_facts();
        self.desk.submitted(&Command::Disconnect);
        self.change_auth(ctx, Auth::Offline);
        self.run(ctx, move || {
            client.shutdown().map_err(errors::network)?;
            Ok(super::Completion::Stopped)
        });
    }

    /// The import changes what a connection is made of, so it needs the
    /// profile alone. The way to it stays visible all the same.
    pub(super) fn import_entry(&mut self, ui: &mut Ui, p: Palette) {
        if self.client.is_none() {
            if p.action(ui, "Перенос настроек", false).clicked() {
                self.go(Page::Wizard);
            }
            return;
        }
        let returns = matches!(self.model.auth, Auth::Authorized | Auth::Offline)
            && !self.start.held
            && !self.start.refused.contains(&self.settings.active);
        ui.weak(if returns {
            "Перенос настроек возможен только без подключения к Telegram. Когда вы закончите, Oblique подключится сам."
        } else {
            "Перенос настроек возможен только без подключения к Telegram."
        });
        if p.action(ui, "Закрыть подключение и открыть перенос", false)
            .clicked()
        {
            self.defer(super::AfterSave::Import);
            ui.ctx().request_repaint();
        }
    }

    /// Whoever was online before the import need not connect again by hand.
    pub(super) fn disconnect_for_import(&mut self, ctx: &egui::Context) {
        let held = self.start.held;
        let lost = self.model.guard.has_transient();
        self.stop_connection(ctx);
        if lost {
            self.model.say(crate::paste_guard::CLOSED);
        }
        self.start.held = held;
        self.start.opened = !held;
        self.go(Page::Wizard);
    }

    /// What the worker does by itself. False if it waits for the person.
    pub(super) fn show_attempt(&mut self, ui: &mut Ui, p: Palette) -> bool {
        if self.model.auth != Auth::Offline {
            return false;
        }
        match self.link() {
            None | Some(Link::Idle | Link::Refused) => return false,
            Some(link) => self.attempt(ui, p, link, "Подключаемся к Telegram…", true),
        }
        true
    }

    /// The same beside the chats which wait for it. It lies over the foot of
    /// the list, so nothing moves.
    pub(super) fn connection_line(&mut self, ctx: &egui::Context, p: Palette) {
        let Some(held) = &self.model.held else { return };
        let (lasts, refusal) = (held.since.elapsed(), held.refusal());
        let Some(place) = held.place else { return };
        if let Some(rest) = refusal {
            ctx.request_repaint_after(rest);
        } else if lasts < QUIET {
            ctx.request_repaint_after(QUIET - lasts);
            return;
        }
        let area = egui::Area::new(egui::Id::unique("connection-line"))
            .fixed_pos(place.left_bottom())
            .pivot(egui::Align2::LEFT_BOTTOM);
        area.show(ctx, |ui| {
            p.apply(ui);
            let frame = Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1., p.outline))
                .corner_radius(p.round)
                .inner_margin(10);
            frame.show(ui, |ui| {
                ui.set_max_width((place.width() - 20.).max(120.));
                if refusal.is_some() {
                    ui.colored_label(p.danger, NOT_SENT);
                }
                // The event about the end of all attempts comes after the link.
                let link = match self.link() {
                    Some(link @ Link::Waiting { .. }) => link,
                    _ => Link::Working,
                };
                self.attempt(ui, p, link, "Соединение…", lasts >= SHORT);
            });
        });
    }

    /// The sign-in page tells about a wait which Telegram demands, and what
    /// comes after it.
    pub(super) fn leave_wait_to_page(&mut self) {
        let demanded = matches!(self.link(), Some(Link::Waiting { demanded: true, .. }));
        if self.page == Page::Login && self.model.auth == Auth::Offline && demanded {
            self.model.drop_wait();
        }
    }

    fn attempt(&mut self, ui: &mut Ui, p: Palette, link: Link, working: &str, stops: bool) {
        match link {
            Link::Working | Link::Idle | Link::Refused => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(working);
                });
                if !stops {
                    return;
                }
            }
            Link::Waiting { at, demanded, .. } if demanded => {
                let wait =
                    errors::pause(at.saturating_duration_since(Instant::now()).as_secs() + 1);
                ui.label(format!(
                    "Telegram просит подождать {wait}. Потом Oblique подключится сам."
                ));
                ui.ctx().request_repaint_after(Duration::from_secs(1));
            }
            Link::Waiting { at, left, .. } => {
                let wait =
                    errors::pause(at.saturating_duration_since(Instant::now()).as_secs() + 1);
                ui.label(format!("Нет соединения. Следующая попытка через {wait}."));
                if let Some(left) = left {
                    ui.label(format!("Осталось попыток: {left}. Потом Oblique ждёт вас."));
                }
                ui.ctx().request_repaint_after(Duration::from_secs(1));
                if p.action(ui, "Подключиться сейчас", true).clicked() {
                    self.connect_now();
                }
            }
        }
        if p.action(ui, "Остановить подключение", false).clicked() {
            self.stop_connection(ui.ctx());
        }
    }

    pub(super) fn connect_now(&mut self) {
        self.start.by_hand(self.settings.active);
        self.submit(Command::Connect);
    }
}
