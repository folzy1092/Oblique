// SPDX-License-Identifier: GPL-3.0-or-later
//! Native, non-persistent self-profile form. The host supplies the *current*
//! session and visible page on each call (None on lock, switch, ordering gap,
//! streamer/privacy mode or another overlay), even while draining events.
//! Worker must retain the exact observation under this ticket and serial, use
//! a fresh authenticated read before the one mutation and verify its readback.
//! A late Telegram write cannot be undone by closing this panel. There is no
//! remote compare-and-set; do not retry an uncertain write.
use eframe::egui;
use oblique_telegram::{
    Auth, Scope,
    self_profile_edit::{
        Current, Edit, Error, MAX_BIO, MAX_NAME,
        presentation::{Snapshot, Verified},
    },
};
use std::sync::{Arc, Weak};
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    current: Current,
    owner: i64,
    page_epoch: u64,
}
impl Target {
    /// Neither the displayed title nor a contact's ID is the self identity.
    pub(crate) fn authorized(
        scope: Scope,
        revision: u64,
        page_epoch: u64,
        auth: &Auth,
        session_owner: Option<i64>,
        displayed_user: i64,
    ) -> Option<Self> {
        let owner = session_owner?;
        (*auth == Auth::Authorized
            && owner > 0
            && owner == displayed_user
            && (1..=100).contains(&scope.account.0)
            && scope.generation > 0
            && revision > 0
            && page_epoch > 0)
            .then_some(Self {
                current: Current { scope, revision },
                owner,
                page_epoch,
            })
    }
}

/// Read-only access for the actor; the panel holds the only strong lease.
#[derive(Clone)]
pub(crate) struct Witness {
    target: Target,
    lease: Weak<()>,
}
impl Witness {
    pub(crate) fn current(&self) -> Current {
        self.target.current
    }
    pub(crate) fn owner(&self) -> i64 {
        self.target.owner
    }
    pub(crate) fn ticket(&self) -> &Weak<()> {
        &self.lease
    }
}
pub(crate) enum Command {
    Read(Witness),
    Save {
        read: Witness,
        serial: u64,
        edit: Edit,
    },
}

/// A fresh identity/phase check is required for every reply, including failures.
pub(crate) enum Receipt {
    Read(Result<Snapshot, Error>),
    Saved(Result<Verified, Error>),
}
type Values = [Zeroizing<String>; 3];
struct Draft {
    before: Values,
    fields: Values,
    serial: u64,
    invalid: bool,
}
impl Draft {
    fn new(serial: u64, values: [&str; 3]) -> Self {
        let before = values.map(|s| Zeroizing::new(s.to_owned()));
        Self {
            fields: before.clone(),
            before,
            serial,
            invalid: false,
        }
    }
    fn changed(&self) -> bool {
        self.before != self.fields
    }
    fn edit(&self) -> Result<Edit, Error> {
        let [first, last, bio] = std::array::from_fn(|i| {
            (self.before[i] != self.fields[i]).then(|| self.fields[i].as_str().to_owned())
        });
        Edit::new(first, last, bio)
    }
}
enum Phase {
    ReadQueued,
    Reading,
    Editing(Draft),
    SaveQueued(u64, Edit),
    Saving(u64),
    Done,
    Changed,
    Unknown,
    Unavailable,
}
struct Form {
    target: Target,
    lease: Arc<()>,
    phase: Phase,
    armed: bool,
}
impl Form {
    fn witness(&self) -> Witness {
        Witness {
            target: self.target,
            lease: Arc::downgrade(&self.lease),
        }
    }
    fn matches(&self, w: &Witness) -> bool {
        self.target == w.target && w.lease.ptr_eq(&Arc::downgrade(&self.lease))
    }
}
#[derive(Default)]
pub(crate) struct Panel {
    form: Option<Form>,
    fence: bool,
    erase: bool,
}

fn fields_id(i: usize) -> egui::Id {
    egui::Id::unique(("oblique-own-profile-edit-field", i))
}
fn forget_editors(ctx: &egui::Context) {
    for id in (0..3).map(fields_id) {
        ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(id));
        ctx.memory_mut(|m| m.surrender_focus(id));
    }
}
fn focused_root(ctx: &egui::Context) -> bool {
    ctx.input(|i| {
        let raw = &i.raw;
        raw.viewport_id == egui::ViewportId::ROOT
            && raw.focused
            && i.focused
            && raw.viewports.get(&egui::ViewportId::ROOT).is_some_and(|v| {
                v.focused != Some(false)
                    && v.minimized != Some(true)
                    && v.visible() != Some(false)
                    && !v.close_requested()
            })
            && !raw.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::WindowFocused(false)
                        | egui::Event::Key {
                            key: egui::Key::Escape,
                            pressed: true,
                            ..
                        }
                )
            })
    })
}
fn quiet(ctx: &egui::Context) -> bool {
    ctx.input(|i| {
        !i.pointer.any_down()
            && !i.key_down(egui::Key::Enter)
            && !i.key_down(egui::Key::Space)
            && !i.raw.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::PointerButton { .. }
                        | egui::Event::Key { .. }
                        | egui::Event::Touch { .. }
                )
            })
    })
}
impl Panel {
    pub(crate) fn blocking(&self) -> bool {
        self.form.is_some() || self.fence
    }
    /// Drop the only authorization lease synchronously, including navigation
    /// without egui context. Editor widget state is cleared on the next sync.
    pub(crate) fn revoke(&mut self) {
        if self.form.take().is_some() {
            self.fence = true;
            self.erase = true;
        }
    }
    pub(crate) fn close(&mut self, ctx: &egui::Context) {
        self.revoke();
        if std::mem::take(&mut self.erase) {
            forget_editors(ctx);
        }
    }
    /// Call immediately when the host hides/revokes the previously visible self
    /// form, even when it later restores the same target in the same event batch.
    pub(crate) fn sync(&mut self, ctx: &egui::Context, target: Option<Target>) -> bool {
        if std::mem::take(&mut self.erase) {
            forget_editors(ctx);
        }
        let focused = focused_root(ctx);
        if !focused || self.form.as_ref().is_some_and(|f| Some(f.target) != target) {
            self.close(ctx);
        }
        focused
    }
    pub(crate) fn open(
        &mut self,
        ctx: &egui::Context,
        clicked: Target,
        current: Option<Target>,
    ) -> bool {
        if !self.sync(ctx, current) || self.blocking() || current != Some(clicked) {
            return false;
        }
        self.form = Some(Form {
            target: clicked,
            lease: Arc::new(()),
            phase: Phase::ReadQueued,
            armed: false,
        });
        true
    }

    /// Synchronously transfers at most one command to the actor's admission
    /// point. No caller-owned pending action, background queue or replay.
    pub(crate) fn dispatch(
        &mut self,
        ctx: &egui::Context,
        current: Option<Target>,
        submit: impl FnOnce(Command) -> bool,
    ) {
        if !self.sync(ctx, current) {
            return;
        }
        let Some(f) = &mut self.form else {
            return;
        };
        let cmd = match std::mem::replace(&mut f.phase, Phase::Unavailable) {
            Phase::ReadQueued => {
                f.phase = Phase::Reading;
                Command::Read(f.witness())
            }
            Phase::SaveQueued(serial, edit) => {
                f.phase = Phase::Saving(serial);
                Command::Save {
                    read: f.witness(),
                    serial,
                    edit,
                }
            }
            other => {
                f.phase = other;
                return;
            }
        };
        if !submit(cmd) {
            f.phase = if matches!(f.phase, Phase::Saving(_)) {
                Phase::Unknown
            } else {
                Phase::Unavailable
            };
            f.lease = Arc::new(());
        }
    }

    pub(crate) fn receive(
        &mut self,
        ctx: &egui::Context,
        current: Option<Target>,
        request: &Witness,
        receipt: Receipt,
    ) {
        if !self.sync(ctx, current) {
            return;
        }
        let Some(f) = self.form.as_mut().filter(|f| f.matches(request)) else {
            return;
        };
        let fits = |s: &Snapshot| s.matches(request.current(), request.owner(), request.ticket());
        let next = match (&f.phase, receipt) {
            (Phase::Reading, Receipt::Read(Ok(s))) if fits(&s) => {
                Phase::Editing(Draft::new(s.serial(), s.fields()))
            }
            (Phase::Reading, Receipt::Read(_)) => Phase::Unavailable,
            (Phase::Saving(n), Receipt::Saved(Ok(v)))
                if fits(v.snapshot()) && v.snapshot().serial() > *n =>
            {
                Phase::Done
            }
            (Phase::Saving(_), Receipt::Saved(Err(Error::Changed))) => Phase::Changed,
            (Phase::Saving(_), Receipt::Saved(_)) => Phase::Unknown,
            _ => return,
        };
        if !matches!(next, Phase::Editing(_)) {
            f.lease = Arc::new(());
        }
        f.phase = next;
        f.armed = false;
    }

    fn queue_save(&mut self, ctx: &egui::Context, current: Option<Target>) {
        if !self.sync(ctx, current) {
            return;
        }
        let Some(f) = self.form.as_mut().filter(|f| f.armed) else {
            return;
        };
        let Phase::Editing(draft) = &mut f.phase else {
            return;
        };
        match draft.edit() {
            Ok(edit) => {
                f.phase = Phase::SaveQueued(draft.serial, edit);
                f.armed = false;
                forget_editors(ctx);
            }
            Err(_) => draft.invalid = true,
        }
    }

    pub(crate) fn show(&mut self, ctx: &egui::Context, current: Option<Target>) {
        if !self.sync(ctx, current) {
            return;
        }
        let neutral = quiet(ctx);
        let Some(f) = self.form.as_mut() else {
            if neutral && std::mem::take(&mut self.fence) {
                ctx.request_repaint();
            }
            return;
        };
        let armed = f.armed;
        let key_repeat = ctx.input(|i| {
            i.raw
                .events
                .iter()
                .any(|e| matches!(e, egui::Event::Key { repeat: true, .. }))
        });
        let mut save = false;
        let mut close = false;
        let response = egui::Modal::new(egui::Id::unique("oblique-own-profile-edit")).show(ctx, |ui| {
            ui.heading("Мой профиль");
            match &mut f.phase {
                Phase::Editing(d) => {
                    let mut edited = false;
                    for (i,label) in ["Имя", "Фамилия", "О себе"].into_iter().enumerate() {
                        let label = ui.label(label);
                        let id = fields_id(i);
                        let mut field = egui::TextEdit::singleline(&mut *d.fields[i]).id(id).show(ui);
                        edited |= field.response.response.labelled_by(label.id).changed();
                        field.state.clear_undoer();
                        field.state.store(ctx, id);
                    }
                    if edited { d.invalid = false; }
                    if d.invalid {
                        ui.label(format!("Имя обязательно. Лимиты в единицах UTF-16: имя и фамилия по {MAX_NAME}, описание {MAX_BIO}. Уберите пробелы по краям и управляющие символы."));
                    }
                    ui.horizontal_wrapped(|ui| {
                        close = ui.button("Отмена").clicked();
                        save = ui.add_enabled(armed && !key_repeat && !edited && d.changed(),
                            egui::Button::new("Сохранить")).clicked();
                    });
                }
                phase => {
                    ui.label(match phase {
                        Phase::ReadQueued | Phase::Reading => "Загружаем ваш профиль…",
                        Phase::SaveQueued(..) | Phase::Saving(_) => "Проверяем изменение в Telegram…",
                        Phase::Done => "Изменения подтверждены в Telegram.",
                        Phase::Changed => "Профиль изменился. Откройте его заново перед сохранением.",
                        Phase::Unknown => "Результат не подтвержден. Откройте профиль заново и проверьте его. Повторно ничего не отправлено.",
                        _ => "Не удалось получить ваш профиль.",
                    });
                    close = ui.button("Закрыть").clicked();
                }
            }
        });
        if neutral && !f.armed {
            f.armed = true;
            ctx.request_repaint();
        }
        if close || response.should_close() {
            self.close(ctx);
            ctx.request_repaint();
        } else if save {
            self.queue_save(ctx, current);
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests;
