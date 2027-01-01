// SPDX-License-Identifier: GPL-3.0-or-later
//! Native host of the own-profile editor. The owner is obtained only from a
//! current worker's Owner event, including an empty account with no dialogs.
use super::{App, Page};
use crate::profile::self_edit_panel::{self as panel, Panel, Receipt, Target, Witness};
use crate::theme::Palette;
use eframe::egui;
use oblique_telegram::{self as tg, Auth, Command, Scope};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Identity {
    #[default]
    Idle,
    Asking,
    Failed,
    Verified(i64),
}
struct Pending {
    request: u64,
    witness: Witness,
    save: bool,
}
#[derive(Default)]
pub(super) struct SelfProfile {
    panel: Panel,
    scope: Option<Scope>,
    identity: Identity,
    revision: u64,
    request: u64,
    pending: Option<Pending>,
}
impl SelfProfile {
    pub(super) fn blocking(&self) -> bool {
        self.panel.blocking()
    }
    pub(super) fn revoke(&mut self) {
        self.panel.revoke();
        self.pending = None;
    }
    pub(super) fn forget_identity(&mut self) {
        self.revoke();
        self.identity = Identity::Idle;
        self.scope = None;
    }
    fn reconcile_scope(&mut self, scope: Scope) {
        if self.scope != Some(scope) {
            self.forget_identity();
            self.scope = Some(scope);
        }
    }
    fn owner(&mut self, scope: Scope, owner: i64) {
        self.reconcile_scope(scope);
        let identity = if owner > 0 {
            Identity::Verified(owner)
        } else {
            Identity::Failed
        };
        if self.identity != identity {
            self.revoke();
            self.identity = identity;
        }
    }
    fn target(
        &self,
        scope: Scope,
        auth: Auth,
        allowed: bool,
        model_owner: Option<i64>,
    ) -> Option<Target> {
        let Identity::Verified(owner) = self.identity else {
            return None;
        };
        (allowed && self.scope == Some(scope) && model_owner == Some(owner)).then_some(())?;
        Target::authorized(
            scope,
            self.revision,
            self.revision,
            &auth,
            Some(owner),
            owner,
        )
    }
    fn sync(&mut self, ctx: &egui::Context, target: Option<Target>) {
        self.panel.sync(ctx, target);
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.witness.ticket().strong_count() == 0)
        {
            self.pending = None;
        }
    }
    fn open(
        &mut self,
        ctx: &egui::Context,
        scope: Scope,
        auth: Auth,
        allowed: bool,
        owner: Option<i64>,
    ) -> bool {
        if self.blocking() {
            return false;
        }
        let Some(next) = self.revision.checked_add(1) else {
            return false;
        };
        self.revision = next;
        let target = self.target(scope, auth, allowed, owner);
        target.is_some_and(|clicked| self.panel.open(ctx, clicked, target))
    }
    fn dispatch(
        &mut self,
        ctx: &egui::Context,
        target: Option<Target>,
        submit: impl FnOnce(Command) -> bool,
    ) {
        self.sync(ctx, target);
        let Self {
            panel,
            request,
            pending,
            ..
        } = self;
        panel.dispatch(ctx, target, |cmd| {
            if pending.is_some() {
                return false;
            }
            let Some(number) = request.checked_add(1) else {
                return false;
            };
            *request = number;
            let (witness, serial_edit) = match cmd {
                panel::Command::Read(w) => (w, None),
                panel::Command::Save { read, serial, edit } => (read, Some((serial, edit))),
            };
            let current = witness.current();
            let owner = witness.owner();
            let ticket = witness.ticket().clone();
            let save = serial_edit.is_some();
            let command = match serial_edit {
                None => Command::ReadSelfProfile {
                    request: number,
                    current,
                    owner,
                    ticket,
                },
                Some((serial, edit)) => Command::SaveSelfProfile {
                    request: number,
                    current,
                    owner,
                    ticket,
                    serial,
                    edit: Some(edit),
                },
            };
            if !submit(command) {
                return false;
            }
            *pending = Some(Pending {
                request: number,
                witness,
                save,
            });
            true
        });
    }
    fn receive(
        &mut self,
        ctx: &egui::Context,
        target: Option<Target>,
        request: u64,
        receipt: Receipt,
    ) {
        self.sync(ctx, target);
        let save = matches!(&receipt, Receipt::Saved(_));
        let Some(p) = self
            .pending
            .take_if(|p| p.request == request && p.save == save)
        else {
            return;
        };
        self.panel.receive(ctx, target, &p.witness, receipt);
    }
}

impl App {
    fn self_profile_allowed(&self, ctx: &egui::Context) -> bool {
        self.page == Page::Settings
            && self.model.auth == Auth::Authorized
            && self.model.held.is_none()
            && !self.model.sync_delayed
            && self.client.is_some()
            && self.local.is_some()
            && !self.settings.theme.streamer.on()
            && !self.desk.screen_locked
            && !self.unseen(ctx)
            && self.pending.is_none()
            && self.protection.is_none()
            && self.shield.is_none()
            && self.job.is_none()
            && !self.joining
            && !self.photo_viewer.is_open()
            && !self.chat_modal_blocking()
    }
    fn self_profile_target(&self, ctx: &egui::Context) -> Option<Target> {
        self.self_profile.target(
            self.model.scope,
            self.model.auth,
            self.self_profile_allowed(ctx),
            self.model.owner_peer().map(|p| p.0),
        )
    }
    pub(super) fn sync_self_profile(&mut self, ctx: &egui::Context) {
        self.self_profile.reconcile_scope(self.model.scope);
        // A newer identity from any normal model event must invalidate a
        // previously verified owner; never leave an enabled but dead button.
        if matches!(self.self_profile.identity, Identity::Verified(owner) if self.model.owner_peer() != Some(tg::PeerId(owner)))
        {
            self.self_profile.revoke();
            self.self_profile.identity = Identity::Idle;
        }
        let target = self.self_profile_target(ctx);
        self.self_profile.sync(ctx, target);
    }
    /// A short local identity request (no profile fields or remote mutation).
    fn ask_self_profile_owner(&mut self, ctx: &egui::Context) {
        if !self.self_profile_allowed(ctx) || self.self_profile.identity == Identity::Asking {
            return;
        }
        let scope = self.model.scope;
        self.self_profile.identity = if self.client.as_ref().is_some_and(|c| {
            c.submit(scope, Command::SelfProfileIdentity { scope })
                .is_ok()
        }) {
            Identity::Asking
        } else {
            Identity::Failed
        };
    }
    pub(super) fn self_profile_settings(&mut self, ui: &mut egui::Ui, p: Palette) -> bool {
        let ctx = ui.ctx().clone();
        self.sync_self_profile(&ctx);
        let allowed = self.self_profile_allowed(&ctx);
        if !allowed {
            ui.label("Мой профиль доступен при подключении к Telegram и без режима приватности.");
            return false;
        }
        if self.self_profile.identity == Identity::Idle {
            self.ask_self_profile_owner(&ctx);
        }
        match self.self_profile.identity {
            Identity::Verified(_) => {
                if p.action(ui, "Мой профиль", false).clicked()
                    && self.self_profile.open(
                        &ctx,
                        self.model.scope,
                        self.model.auth,
                        allowed,
                        self.model.owner_peer().map(|p| p.0),
                    )
                {
                    ctx.request_repaint();
                    return true;
                }
            }
            Identity::Failed => {
                ui.weak("Не удалось подтвердить ваш аккаунт.");
                if p.action(ui, "Проверить аккаунт", false).clicked() {
                    self.ask_self_profile_owner(&ctx);
                }
            }
            _ => {
                ui.weak("Проверяем ваш аккаунт…");
            }
        }
        ui.add_space(12.);
        false
    }
    pub(super) fn self_profile_owner(&mut self, owner: tg::PeerId) {
        if self.model.auth == Auth::Authorized {
            self.self_profile.owner(self.model.scope, owner.0);
        }
    }
    pub(super) fn self_profile_identity_failed(&mut self) {
        if self.self_profile.identity == Identity::Asking {
            self.self_profile.identity = Identity::Failed;
        }
    }
    pub(super) fn self_profile_receipt(
        &mut self,
        ctx: &egui::Context,
        request: u64,
        receipt: Receipt,
    ) {
        self.sync_self_profile(ctx);
        let target = self.self_profile_target(ctx);
        self.self_profile.receive(ctx, target, request, receipt);
    }
    pub(super) fn show_self_profile(&mut self, ctx: &egui::Context) {
        self.sync_self_profile(ctx);
        let target = self.self_profile_target(ctx);
        self.self_profile.panel.show(ctx, target);
        let target = self.self_profile_target(ctx);
        let client = self.client.as_ref();
        let scope = self.model.scope;
        self.self_profile.dispatch(ctx, target, |command| {
            client.is_some_and(|c| c.submit(scope, command).is_ok())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Key, Modifiers, Pos2, RawInput, Rect, Vec2};
    use tg::{AccountId, self_profile_edit::Error};
    fn scope() -> Scope {
        Scope {
            account: AccountId(1),
            generation: 1,
        }
    }
    fn run(ctx: &Context, events: Vec<Event>, mut f: impl FnMut(&Context)) {
        let mut out = ctx.run_ui(
            RawInput {
                focused: true,
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700., 500.))),
                ..Default::default()
            },
            |ui| f(ui.ctx()),
        );
        out.textures_delta.clear();
    }
    fn active(s: &SelfProfile) -> Option<Target> {
        s.target(scope(), Auth::Authorized, true, Some(11))
    }
    #[test]
    fn owner_event_required_and_scoped_failure_does_not_consume_new_form() {
        let ctx = Context::default();
        let mut s = SelfProfile::default();
        run(&ctx, vec![], |ctx| {
            assert!(!s.open(ctx, scope(), Auth::Authorized, true, Some(11)));
            s.owner(scope(), 12);
            assert!(!s.open(ctx, scope(), Auth::Authorized, true, Some(11)));
            s.owner(scope(), 11);
            assert!(s.open(ctx, scope(), Auth::Authorized, true, Some(11)));
            let target = active(&s);
            let mut first = None;
            s.dispatch(ctx, target, |cmd| {
                let Command::ReadSelfProfile {
                    request,
                    current,
                    owner,
                    ref ticket,
                } = cmd
                else {
                    panic!()
                };
                assert_eq!(current.scope, scope());
                assert_eq!(owner, 11);
                first = Some((request, ticket.clone()));
                true
            });
            let (request, weak) = first.unwrap();
            s.dispatch(ctx, target, |_| panic!("duplicate read"));
            s.revoke();
            assert_eq!(weak.strong_count(), 0);
            s.panel.show(ctx, target);
            assert!(s.open(ctx, scope(), Auth::Authorized, true, Some(11)));
            let new_target = active(&s);
            s.dispatch(ctx, new_target, |_| true);
            let new = s.pending.as_ref().unwrap().request;
            s.receive(ctx, new_target, request, Receipt::Read(Err(Error::Denied)));
            s.receive(ctx, new_target, new, Receipt::Saved(Err(Error::Uncertain)));
            assert_eq!(s.pending.as_ref().unwrap().request, new);
            s.receive(ctx, new_target, new, Receipt::Read(Err(Error::Denied)));
            assert!(s.pending.is_none());
            assert!(s.blocking());
            s.dispatch(ctx, new_target, |_| panic!("no read retry"));
        });
    }
    #[test]
    fn consumed_raw_escape_revokes_host_pending_before_receipt_or_dispatch() {
        let ctx = Context::default();
        let mut s = SelfProfile::default();
        let mut request = 0;
        let mut weak = None;
        run(&ctx, vec![], |ctx| {
            s.owner(scope(), 11);
            assert!(s.open(ctx, scope(), Auth::Authorized, true, Some(11)));
            let t = active(&s);
            s.dispatch(ctx, t, |_| true);
            let p = s.pending.as_ref().unwrap();
            request = p.request;
            weak = Some(p.witness.ticket().clone());
        });
        run(
            &ctx,
            vec![Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            |ctx| {
                ctx.input_mut(|i| {
                    i.consume_key(Modifiers::NONE, Key::Escape);
                });
                let t = active(&s);
                s.receive(ctx, t, request, Receipt::Read(Err(Error::Stale)));
                s.dispatch(ctx, t, |_| panic!("hidden dispatch"));
                assert!(s.pending.is_none());
                assert_eq!(weak.as_ref().unwrap().strong_count(), 0);
                assert!(s.blocking());
            },
        );
        run(&ctx, vec![], |ctx| {
            let t = active(&s);
            s.panel.show(ctx, t);
            assert!(!s.blocking());
        });
    }
    #[test]
    fn queue_refusal_and_owner_change_do_not_replay_read() {
        let ctx = Context::default();
        let mut s = SelfProfile::default();
        run(&ctx, vec![], |ctx| {
            s.owner(scope(), 11);
            assert!(s.open(ctx, scope(), Auth::Authorized, true, Some(11)));
            let t = active(&s);
            s.dispatch(ctx, t, |_| false);
            assert!(s.pending.is_none());
            s.dispatch(ctx, t, |_| panic!("replay"));
            s.owner(scope(), 12);
            assert!(active(&s).is_none());
            s.panel.show(ctx, None);
            assert!(!s.blocking());
        });
    }
}
