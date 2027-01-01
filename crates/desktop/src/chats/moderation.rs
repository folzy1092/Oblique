// SPDX-License-Identifier: GPL-3.0-or-later
//! Isolated owner-only basic-group moderation panel. The integration caller
//! must rederive Target from the actually drawn pane, authorized account,
//! current group rights, ordered recovery, focus and privacy on every event
//! (including logic-only events). Never infer admission from the roster.
use eframe::egui;
use oblique_telegram::{
    Failure, PeerId, Scope,
    moderation::{
        MemberRole, ModerationConsent, ModerationOutcome, ModerationTicket, ModerationView,
        RemovalIntent, RemovalSeal,
    },
};

use crate::{model::Model, streamer::Streamer};
pub(crate) use oblique_telegram::moderation::Target;
use oblique_telegram::{Auth, Command, GroupInfo, GroupKind, GroupRole};
use std::sync::atomic::{AtomicU64, Ordering};
static REQUEST: AtomicU64 = AtomicU64::new(1);
fn serial() -> Option<u64> {
    REQUEST
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .ok()
}
pub(crate) enum Action<V = ModerationView> {
    Open {
        request: u64,
        target: Target,
        ticket: ModerationTicket,
    },
    Remove(RemovalIntent<Target, V>),
}

pub(crate) fn modal_input_allowed(ctx: &egui::Context) -> bool {
    ctx.input(|i| {
        let raw = &i.raw;
        raw.viewport_id == egui::ViewportId::ROOT
            && raw.focused
            && i.focused
            && raw.viewports.get(&egui::ViewportId::ROOT).is_some_and(|v| {
                v.focused != Some(false)
                    && v.visible() != Some(false)
                    && v.minimized != Some(true)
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
pub(crate) trait Roster: Clone {
    fn scope(&self) -> Scope;
    fn peer(&self) -> PeerId;
    fn title(&self) -> &str;
    fn members(&self) -> impl Iterator<Item = (&str, MemberRole)>;
    fn username(&self, index: usize) -> Option<&str>;
    fn identity(&self, index: usize) -> Option<String>;
    fn can_remove(&self, index: usize) -> bool;
    fn uncertain(&self, index: usize) -> bool;
}

impl Roster for ModerationView {
    fn scope(&self) -> Scope {
        self.scope()
    }
    fn peer(&self) -> PeerId {
        self.peer()
    }
    fn title(&self) -> &str {
        self.title()
    }
    fn members(&self) -> impl Iterator<Item = (&str, MemberRole)> {
        self.members()
    }
    fn username(&self, index: usize) -> Option<&str> {
        self.username(index)
    }
    fn identity(&self, index: usize) -> Option<String> {
        self.action_identity(index)
    }
    fn can_remove(&self, index: usize) -> bool {
        self.can_remove(index)
    }
    fn uncertain(&self, index: usize) -> bool {
        self.uncertain(index)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Notice {
    Unavailable,
    Changed,
    RateLimited,
    Unknown,
    Accepted,
    ConfirmedAbsent,
}
impl Notice {
    pub(crate) fn text(self) -> &'static str {
        match self {
            Self::Unavailable => "Не удалось подтвердить доступ к участникам.",
            Self::Changed => "Список или права изменились. Проверьте участников заново.",
            Self::RateLimited => "Telegram ограничил запросы. Проверьте участников позже.",
            Self::Unknown => {
                "Результат удаления неизвестен. Не повторяйте действие, пока не проверите список."
            }
            Self::Accepted => "Telegram принял удаление, но новый состав группы не подтверждён.",
            Self::ConfirmedAbsent => "Участник удалён из группы.",
        }
    }
}

enum State<V> {
    Loading {
        request: u64,
        _consent: ModerationConsent,
    },
    Ready(V),
    Asking {
        view: V,
        index: usize,
        armed: bool,
    },
    Removing {
        request: u64,
        selection: RemovalSeal<Target, V>,
        _consent: ModerationConsent,
    },
    Finished(Notice),
}

pub(crate) struct Panel<V = ModerationView> {
    target: Target,
    state: State<V>,
}
impl<V: Roster> Panel<V> {
    pub(crate) fn begin(target: Target, request: u64) -> (Self, Action<V>) {
        let consent = ModerationConsent::default();
        let ticket = consent.ticket();
        (
            Self {
                target,
                state: State::Loading {
                    request,
                    _consent: consent,
                },
            },
            Action::Open {
                request,
                target,
                ticket,
            },
        )
    }
    /// Drop the entire panel (including the roster and pending consent) on
    /// any mismatch; report a generic uncertainty without retaining identity.
    pub(crate) fn revoke(panel: &mut Option<Self>, current: Option<Target>) -> Option<Notice> {
        if panel.as_ref().is_some_and(|p| Some(p.target) != current) {
            return panel.take().and_then(Self::close);
        }
        None
    }
    /// Revoke from immutable backend input before worker ingress, before
    /// painting, and before dispatch. An earlier widget may have consumed the
    /// mutable Escape/focus events. The root viewport is the only owner of
    /// the moderation action.
    pub(crate) fn sync_input(
        ctx: &egui::Context,
        panel: &mut Option<Self>,
        current: Option<Target>,
    ) -> (bool, Option<Notice>) {
        let focused_root = modal_input_allowed(ctx);
        if !focused_root {
            return (false, panel.take().and_then(Self::close));
        }
        let notice = Self::revoke(panel, current);
        (panel.is_some(), notice)
    }
    /// The caller also keeps request serials unique across panel lifetimes.
    /// The caller invokes this again immediately before dispatching a queued
    /// action, using the current drawn target rather than its old snapshot.
    pub(crate) fn admit_action(
        ctx: &egui::Context,
        panel: &mut Option<Self>,
        current: Option<Target>,
        action: &Action<V>,
    ) -> (bool, Option<Notice>) {
        let (active, notice) = Self::sync_input(ctx, panel, current);
        let admitted = active
            && panel.as_ref().is_some_and(|p| match action {
                Action::Open {
                    request,
                    target,
                    ticket,
                } => p.admits_open(*request, *target, ticket),
                Action::Remove(intent) => p.admits_remove(intent),
            });
        (admitted, notice)
    }
    fn admits_open(&self, request: u64, target: Target, ticket: &ModerationTicket) -> bool {
        target == self.target
            && matches!(&self.state, State::Loading {request: own, _consent:consent}
            if *own == request && consent.owns_pending(ticket))
    }
    fn admits_remove(&self, intent: &RemovalIntent<Target, V>) -> bool {
        intent.target() == &self.target
            && matches!(&self.state, State::Removing {request,selection,_consent:consent}
            if *request==intent.request() && selection.admits(intent,consent))
    }
    pub(crate) fn close(self) -> Option<Notice> {
        matches!(self.state, State::Removing { .. }).then_some(Notice::Unknown)
    }
    pub(crate) fn target(&self) -> Target {
        self.target
    }
    pub(crate) fn opened(
        &mut self,
        current: Option<Target>,
        request: u64,
        result: Result<V, Failure>,
    ) {
        if Some(self.target) != current
            || !matches!(self.state, State::Loading { request: r, .. } if r == request)
        {
            return;
        }
        self.state = match result {
            Ok(view) if view.scope() == self.target.scope && view.peer() == self.target.peer => {
                State::Ready(view)
            }
            Err(Failure::FloodWait(_)) => State::Finished(Notice::RateLimited),
            _ => State::Finished(Notice::Unavailable),
        };
    }
    fn ask(&mut self, current: Option<Target>, index: usize) {
        if Some(self.target) != current {
            return;
        }
        let State::Ready(view) = &self.state else {
            return;
        };
        if !view.can_remove(index) || view.identity(index).is_none() {
            return;
        }
        self.state = State::Asking {
            view: view.clone(),
            index,
            armed: false,
        };
    }
    fn back(&mut self) {
        if let State::Asking { view, .. } = &self.state {
            self.state = State::Ready(view.clone());
        }
    }
    fn confirm(&mut self, current: Option<Target>, request: u64) -> Option<Action<V>> {
        if Some(self.target) != current {
            return None;
        }
        let State::Asking {
            view,
            index,
            armed: true,
        } = &self.state
        else {
            return None;
        };
        if !view.can_remove(*index) || view.identity(*index).is_none() {
            return None;
        }
        // Move the confirmed roster into the packet. Only the worker-bound
        // action retains it; the pending panel keeps a weak identity seal.
        let State::Asking { view, index, .. } =
            std::mem::replace(&mut self.state, State::Finished(Notice::Unavailable))
        else {
            unreachable!("confirmation already checked the asking state")
        };
        let consent = ModerationConsent::default();
        let (selection, intent) = consent.select_removal(request, self.target, view, index);
        self.state = State::Removing {
            request,
            selection,
            _consent: consent,
        };
        Some(Action::Remove(intent))
    }
    fn finished_inner(
        &mut self,
        current: Option<Target>,
        request: u64,
        result: Result<bool, Failure>,
    ) {
        if Some(self.target) != current
            || !matches!(self.state, State::Removing { request: r, .. } if r == request)
        {
            return;
        }
        // A successful RPC with an absent refresh is not a failed/unknown RPC.
        // Never retain an old roster or imply success from a local edit.
        self.state = State::Finished(match result {
            Ok(true) => Notice::ConfirmedAbsent,
            Ok(false) => Notice::Accepted,
            Err(Failure::Changed | Failure::Stale | Failure::Denied) => Notice::Changed,
            Err(Failure::FloodWait(_)) => Notice::RateLimited,
            Err(_) => Notice::Unknown,
        });
    }
    fn refresh(&mut self, current: Option<Target>, request: u64) -> Option<Action<V>> {
        if Some(self.target) != current || !matches!(self.state, State::Finished(_)) {
            return None;
        }
        let consent = ModerationConsent::default();
        let ticket = consent.ticket();
        self.state = State::Loading {
            request,
            _consent: consent,
        };
        Some(Action::Open {
            request,
            target: self.target,
            ticket,
        })
    }
}
impl Panel<ModerationView> {
    pub(crate) fn finished(
        &mut self,
        current: Option<Target>,
        request: u64,
        result: Result<ModerationOutcome, Failure>,
    ) {
        self.finished_inner(current, request, result.map(|r| r.confirmed_absent));
    }
}

enum Click {
    None,
    Ask(usize),
    Back,
    Confirm,
    Refresh,
    Close,
}

/// Invoke before the underlying chat UI consumes input. The caller must fence
/// pointer/keyboard events for the modal frame and revoke on ordered chat
/// changes/privacy loss before passing any response into this panel.
pub(crate) fn show<V: Roster>(
    ctx: &egui::Context,
    panel: &mut Option<Panel<V>>,
    current: Option<Target>,
    next_request: impl FnOnce() -> Option<u64>,
) -> (Option<Action<V>>, Option<Notice>) {
    let (active, notice) = Panel::sync_input(ctx, panel, current);
    if !active {
        return (None, notice);
    }
    let Some(p) = panel.as_mut() else {
        return (None, notice);
    };
    let (neutral, repeated) = ctx.input(|i| {
        (
            !i.pointer.any_down()
                && !i.key_down(egui::Key::Enter)
                && !i.key_down(egui::Key::Space)
                && !i.raw.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::PointerButton { .. }
                            | egui::Event::Key {
                                key: egui::Key::Enter | egui::Key::Space,
                                ..
                            }
                    )
                }),
            i.raw.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key {
                        key: egui::Key::Enter | egui::Key::Space,
                        pressed: true,
                        repeat: true,
                        ..
                    }
                )
            }),
        )
    });
    let mut click = Click::None;
    let dialog = egui::Modal::new(egui::Id::unique((
        "moderation",
        p.target.scope,
        p.target.peer,
        p.target.secondary,
        p.target.epoch,
    )))
    .show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 70.).clamp(240., 460.));
        let height = (ctx.content_rect().height() - 260.).clamp(65., 350.);
        match &mut p.state {
            State::Loading { .. } => {
                ui.heading("Участники группы");
                ui.spinner();
                ui.label("Проверяем состав и права…");
            }
            State::Ready(view) => {
                ui.heading("Участники группы");
                ui.add(egui::Label::new(view.title()).wrap().selectable(false));
                ui.weak("Удаление доступно владельцу обычной группы.");
                egui::ScrollArea::vertical()
                    .max_height(height)
                    .show(ui, |ui| {
                        for (index, (name, role)) in view.members().enumerate() {
                            ui.push_id(index, |ui| {
                                ui.add(egui::Label::new(name).wrap().selectable(false));
                                let role = match role {
                                    MemberRole::Owner => "Владелец",
                                    MemberRole::Admin => "Администратор",
                                    MemberRole::Member => "Участник",
                                };
                                ui.horizontal_wrapped(|ui| {
                                    ui.weak(role);
                                    if let Some(username) = view.username(index) {
                                        ui.label(format!("@{username}"));
                                    }
                                    if view.uncertain(index) {
                                        ui.weak("Результат предыдущего удаления неизвестен");
                                    } else if view.can_remove(index)
                                        && ui.button("Удалить из группы…").clicked()
                                        && !repeated
                                    {
                                        click = Click::Ask(index);
                                    }
                                });
                                ui.separator();
                            });
                        }
                    });
            }
            State::Asking { view, index, armed } => {
                ui.heading("Удалить участника из группы?");
                ui.add(egui::Label::new(view.title()).wrap().selectable(false));
                if let Some(identity) = view.identity(*index) {
                    ui.add(
                        egui::Label::new(egui::RichText::new(identity).strong())
                            .wrap()
                            .selectable(false),
                    );
                    ui.label("Участник потеряет доступ к группе. Историю сообщений не удаляем.");
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Назад").clicked() {
                            click = Click::Back;
                        }
                        if ui
                            .add_enabled(
                                *armed && view.can_remove(*index),
                                egui::Button::new("Удалить участника"),
                            )
                            .clicked()
                            && !repeated
                        {
                            click = Click::Confirm;
                        }
                    });
                } else {
                    ui.label("Личность участника не подтверждена.");
                }
                if neutral {
                    *armed = true;
                }
            }
            State::Removing { .. } => {
                ui.heading("Удаляем участника…");
                ui.spinner();
                ui.weak("Закрытие окна не отменит уже отправленный запрос.");
            }
            State::Finished(notice) => {
                ui.heading("Участники группы");
                ui.label(notice.text());
                if ui.button("Проверить список").clicked() && !repeated {
                    click = Click::Refresh;
                }
            }
        }
        if ui.button("Закрыть").clicked() {
            click = Click::Close;
        }
    });
    if dialog.should_close() || matches!(click, Click::Close) {
        return (None, panel.take().and_then(Panel::close));
    }
    let action = match click {
        Click::Ask(index) => {
            p.ask(current, index);
            None
        }
        Click::Back => {
            p.back();
            None
        }
        Click::Confirm => next_request().and_then(|request| p.confirm(current, request)),
        Click::Refresh => next_request().and_then(|request| p.refresh(current, request)),
        _ => None,
    };
    if let Some(action) = action {
        let (admitted, notice) = Panel::admit_action(ctx, panel, current, &action);
        return (admitted.then_some(action), notice);
    }
    (None, None)
}

// Production adapter. The model stores only a scoped panel and the transient
// request from Details. No roster or consent survives navigation or privacy loss.
fn streamer_allowed(m: &Model, peer: PeerId, streamer: Streamer) -> bool {
    let hide = streamer.elsewhere(peer, m.dialog(peer).and_then(|d| d.group.as_deref()));
    !(hide.name || hide.text || hide.avatar || streamer.authors())
}
fn allowed_group(m: &Model, peer: PeerId) -> bool {
    m.online() && m.auth==Auth::Authorized && !m.sync_delayed && !m.away
    && super::may_copy(m,peer)
    && m.waits(peer).is_none() && !m.removing(peer)
    && m.dialog(peer).and_then(|d|d.group.as_deref()).is_some_and(
        |g| matches!(g,GroupInfo::Active(d)
            if d.kind==GroupKind::Group && matches!(d.role,Some(GroupRole::Owner | GroupRole::Admin | GroupRole::Member))
            && !d.protected && !d.community && super::pinned_bar::allowed_group(g)))
    && m.change.is_none() && m.guard.pending.is_none()
    && m.save_document.is_none() && m.forward.is_none() && m.shot.is_none()
    && m.poll.is_none() && m.removal.is_none() && m.deletion.is_none() && !m.split_pick
    && !m.global_search.is_open() && !m.reaction_picker.blocking()
}
fn current(m: &Model, target: Target) -> Option<Target> {
    let pane = usize::from(target.secondary);
    let selected = if target.secondary {
        m.secondary
    } else {
        m.primary
    };
    (m.scope == target.scope
        && (m.drawn[pane] == Some(target.peer) || m.moderation_source == Some(target))
        && selected == Some(target.peer)
        && m.details.is_none()
        && allowed_group(m, target.peer))
    .then_some(target)
}
pub(crate) fn available(m: &Model, peer: PeerId, streamer: Streamer) -> bool {
    #[cfg(feature = "lab")]
    if m.offline_fixture {
        return false;
    }
    m.moderation.is_none() && allowed_group(m, peer) && streamer_allowed(m, peer, streamer)
}
pub(crate) fn blocking(m: &Model) -> bool {
    m.moderation_covered || m.moderation.is_some() || m.moderation_wanted.is_some()
}
pub(crate) fn background_blocked(m: &Model) -> bool {
    blocking(m)
        || m.details.is_some_and(|(peer, _)| {
            m.dialog(peer)
                .and_then(|d| d.group.as_deref())
                .is_some_and(|g| matches!(g,GroupInfo::Active(g) if g.kind==GroupKind::Group))
        })
}
pub(crate) fn foreground(m: &Model) -> Option<oblique_telegram::moderation::Foreground> {
    use oblique_telegram::moderation::Foreground;
    let panel = m.moderation.as_ref()?;
    current(m, panel.target())?;
    Some(match &panel.state {
        State::Loading { request, _consent } => {
            Foreground::pending(panel.target(), *request, _consent)
        }
        State::Removing {
            request,
            _consent,
            selection,
        } => Foreground::removing(panel.target(), *request, _consent, selection),
        _ => Foreground::visible(panel.target()),
    })
}
pub(crate) fn dialogs(m: &mut Model, dialogs: &[oblique_telegram::Dialog]) {
    if let Some(p) = m.moderation.as_ref() {
        let peer = p.target().peer;
        if dialogs.iter().filter(|d| d.peer == peer).any(|fresh| {
            m.dialog(peer)
                .is_none_or(|old| old.group != fresh.group || old.title != fresh.title)
        }) {
            cancel(m);
        }
    }
}
fn report(m: &mut Model, notice: Option<Notice>) {
    if let Some(notice) = notice {
        // Never preserve the roster, selected identity, or peer in a notice.
        m.warn(notice.text());
    }
}
pub(crate) fn cancel(m: &mut Model) {
    if m.moderation.is_some() {
        m.moderation_covered = true;
    }
    m.moderation_source = None;
    let notice = m.moderation.take().and_then(Panel::close);
    m.moderation_wanted = None;
    m.commands.retain(|c| {
        !matches!(
            c,
            Command::OpenModeration { .. } | Command::RemoveBasicMember { .. }
        )
    });
    report(m, notice);
}
pub(crate) fn changed(m: &mut Model, peer: Option<PeerId>) {
    if m.moderation
        .as_ref()
        .is_some_and(|p| peer.is_none_or(|peer| peer == p.target().peer))
    {
        cancel(m);
    }
}
pub(crate) fn revoke(m: &mut Model) {
    if m.moderation
        .as_ref()
        .is_some_and(|p| current(m, p.target()).is_none())
    {
        cancel(m)
    }
}
pub(crate) fn sync(ctx: &egui::Context, m: &mut Model, streamer: Streamer) {
    // Conservatively revoke on viewport width changes before worker ingress;
    // a stored secondary selection is not evidence that the pane still fits.
    if m.moderation_width != ctx.content_rect().width()
        || m.moderation
            .as_ref()
            .is_some_and(|p| !streamer_allowed(m, p.target().peer, streamer))
    {
        cancel(m)
    }
    let target = m.moderation.as_ref().and_then(|p| current(m, p.target()));
    let was_active = m.moderation.is_some();
    let (active, notice) = Panel::sync_input(ctx, &mut m.moderation, target);
    if was_active && !active {
        m.moderation_source = None;
        m.moderation_covered = true;
    }
    if !active {
        m.commands.retain(|c| {
            !matches!(
                c,
                Command::OpenModeration { .. } | Command::RemoveBasicMember { .. }
            )
        });
    }
    report(m, notice);
}
fn queue(m: &mut Model, action: Action) {
    m.commands.push(match action {
        Action::Open {
            request,
            target,
            ticket,
        } => Command::OpenModeration {
            request,
            target,
            ticket,
        },
        Action::Remove(intent) => Command::RemoveBasicMember { intent },
    });
}
pub(crate) fn admits_command(m: &Model, command: &Command, streamer: Streamer) -> bool {
    let Some(p) = m.moderation.as_ref() else {
        return false;
    };
    if current(m, p.target()).is_none() || !streamer_allowed(m, p.target().peer, streamer) {
        return false;
    }
    match command {
        Command::OpenModeration {
            request,
            target,
            ticket,
        } => p.admits_open(*request, *target, ticket),
        Command::RemoveBasicMember { intent } => p.admits_remove(intent),
        _ => false,
    }
}
pub(crate) fn viewed(m: &mut Model, request: u64, result: Result<ModerationView, Failure>) {
    revoke(m);
    if let Some(p) = &mut m.moderation {
        p.opened(Some(p.target()), request, result);
    }
}
pub(crate) fn removed(m: &mut Model, request: u64, result: Result<ModerationOutcome, Failure>) {
    revoke(m);
    if let Some(p) = &mut m.moderation {
        p.finished(Some(p.target()), request, result);
    }
}
pub(crate) fn present(ctx: &egui::Context, m: &mut Model, streamer: Streamer) {
    if let Some(peer) = m.moderation_wanted.take()
        && available(m, peer, streamer)
        && modal_input_allowed(ctx)
        && m.details.is_none()
        && let Some(pane) = m.drawn.iter().position(|p| *p == Some(peer))
        && let Some(request) = serial()
    {
        let target = Target {
            scope: m.scope,
            peer,
            secondary: pane == 1,
            epoch: request,
        };
        if current(m, target) == Some(target) {
            let (panel, action) = Panel::begin(target, request);
            m.moderation = Some(panel);
            m.moderation_source = Some(target);
            m.moderation_covered = true;
            m.moderation_width = ctx.content_rect().width();
            m.text_selection.cover();
            m.typing.clear();
            super::revoke_inline_copy(ctx);
            queue(m, action);
        }
    }
    if m.moderation.is_none() {
        return;
    }
    sync(ctx, m, streamer);
    let target = m.moderation.as_ref().and_then(|p| current(m, p.target()));
    m.moderation_covered = true;
    let (action, notice) = show(ctx, &mut m.moderation, target, serial);
    if m.moderation.is_none() {
        m.moderation_source = None;
    }
    if let Some(action) = action {
        queue(m, action);
    }
    report(m, notice);
}
#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::AccountId;
    #[derive(Clone)]
    struct View {
        target: Target,
        eligible: bool,
        swapped: bool,
    }
    impl Roster for View {
        fn scope(&self) -> Scope {
            self.target.scope
        }
        fn peer(&self) -> PeerId {
            self.target.peer
        }
        fn title(&self) -> &str {
            "Synthetic group"
        }
        fn members(&self) -> impl Iterator<Item = (&str, MemberRole)> {
            [
                ("Owner", MemberRole::Owner),
                ("Member", MemberRole::Member),
                ("Other", MemberRole::Member),
            ]
            .into_iter()
        }
        fn username(&self, index: usize) -> Option<&str> {
            match (index, self.swapped) {
                (1, false) | (2, true) => Some("member"),
                (2, false) | (1, true) => Some("other"),
                _ => None,
            }
        }
        fn identity(&self, index: usize) -> Option<String> {
            self.username(index).map(|u| format!("@{u}"))
        }
        fn can_remove(&self, index: usize) -> bool {
            matches!(index, 1 | 2) && self.eligible
        }
        fn uncertain(&self, _: usize) -> bool {
            false
        }
    }
    fn target() -> Target {
        Target {
            scope: Scope {
                account: AccountId(1),
                generation: 1,
            },
            peer: PeerId(-2),
            secondary: false,
            epoch: 1,
        }
    }
    fn ready() -> Panel<View> {
        let t = target();
        let (mut p, a) = Panel::begin(t, 1);
        assert!(matches!(a, Action::Open { request: 1, target, .. } if target == t));
        p.opened(
            Some(t),
            1,
            Ok(View {
                target: t,
                eligible: true,
                swapped: false,
            }),
        );
        p
    }
    #[test]
    fn exact_confirmation_one_shot_no_automatic_mutation() {
        let t = target();
        let mut p = ready();
        p.ask(Some(t), 0);
        assert!(matches!(p.state, State::Ready(_)));
        p.ask(Some(t), 1);
        assert!(p.confirm(Some(t), 2).is_none());
        let State::Asking { armed, .. } = &mut p.state else {
            panic!()
        };
        *armed = true;
        assert!(
            matches!(p.confirm(Some(t), 2), Some(Action::Remove(intent)) if intent.request() == 2 && *intent.target() == t)
        );
        assert!(p.confirm(Some(t), 3).is_none());
        p.finished_inner(Some(t), 2, Err(Failure::Unconfirmed));
        assert!(matches!(p.state, State::Finished(Notice::Unknown)));
        assert!(matches!(
            p.refresh(Some(t), 3),
            Some(Action::Open { request: 3, .. })
        ));
        assert!(p.confirm(Some(t), 4).is_none());
    }
    #[test]
    fn stale_receipts_and_privacy_loss_drop_view() {
        let t = target();
        let mut p = ready();
        p.ask(Some(t), 1);
        let State::Asking { armed, .. } = &mut p.state else {
            panic!()
        };
        *armed = true;
        assert!(p.confirm(Some(Target { epoch: 2, ..t }), 2).is_none());
        let mut p = Some(p);
        assert_eq!(Panel::revoke(&mut p, None), None);
        assert!(p.is_none());
        let (mut p, _) = Panel::<View>::begin(t, 5);
        p.opened(
            Some(t),
            4,
            Ok(View {
                target: t,
                eligible: true,
                swapped: false,
            }),
        );
        assert!(matches!(p.state, State::Loading { .. }));
        p.opened(
            Some(t),
            5,
            Ok(View {
                target: Target {
                    peer: PeerId(-3),
                    ..t
                },
                eligible: true,
                swapped: false,
            }),
        );
        assert!(matches!(p.state, State::Finished(Notice::Unavailable)));
    }
    #[test]
    fn accepted_but_refresh_failed_never_claims_absence() {
        let t = target();
        let mut p = ready();
        p.ask(Some(t), 1);
        let State::Asking { armed, .. } = &mut p.state else {
            panic!()
        };
        *armed = true;
        let _ = p.confirm(Some(t), 2).unwrap();
        p.finished_inner(Some(t), 99, Ok(true));
        assert!(matches!(p.state, State::Removing { .. }));
        p.finished_inner(Some(t), 2, Ok(false));
        assert!(matches!(p.state, State::Finished(Notice::Accepted)));
        let mut p = ready();
        p.ask(Some(t), 1);
        let State::Asking { armed, .. } = &mut p.state else {
            panic!()
        };
        *armed = true;
        let _ = p.confirm(Some(t), 2).unwrap();
        assert_eq!(p.close(), Some(Notice::Unknown));
    }
    #[test]
    fn actual_modal_pointer_confirmation_and_sticky_focus_loss() {
        let t = target();
        let ctx = egui::Context::default();
        let mut panel = Some(ready());
        let mut actions = Vec::new();
        let mut notices = Vec::new();
        let mut frame = |events: Vec<egui::Event>| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(640., 600.),
                    )),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| {
                    let (action, notice) = show(ui.ctx(), &mut panel, Some(t), || Some(2));
                    actions.extend(action);
                    notices.extend(notice);
                },
            );
            output.textures_delta.clear();
            output
        };
        fn center(output: &egui::FullOutput, label: &str) -> egui::Pos2 {
            output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .expect("actual visible button label")
        }
        let _ = frame(vec![]);
        let pos = center(&frame(vec![]), "Удалить из группы…");
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = frame(vec![egui::Event::PointerMoved(pos), press(pos, true)]);
        let _ = frame(vec![press(pos, false)]);
        let _ = frame(vec![]);
        let confirm = center(&frame(vec![]), "Удалить участника");
        let _ = frame(vec![
            egui::Event::PointerMoved(confirm),
            press(confirm, true),
        ]);
        let _ = frame(vec![press(confirm, false)]);
        let _ = frame(vec![
            egui::Event::WindowFocused(false),
            egui::Event::WindowFocused(true),
        ]);
        drop(frame);
        assert!(matches!(actions.as_slice(), [Action::Remove(_)]));
        assert_eq!(notices, [Notice::Unknown]);
        assert!(panel.is_none());
    }
    #[test]
    fn caller_revocation_is_exact_and_clears_confirmation_or_pending() {
        let t = target();
        let mut p = Some(ready());
        p.as_mut().unwrap().ask(Some(t), 1);
        // Unrelated history reset: caller's current target remains exactly t.
        assert_eq!(Panel::revoke(&mut p, Some(t)), None);
        assert!(p.is_some());
        // Streamer or affected reset: the caller cannot certify this pane.
        assert_eq!(Panel::revoke(&mut p, None), None);
        assert!(p.is_none());
        let mut p = ready();
        p.ask(Some(t), 1);
        let State::Asking { armed, .. } = &mut p.state else {
            panic!()
        };
        *armed = true;
        let _ = p.confirm(Some(t), 2).unwrap();
        let mut p = Some(p);
        assert_eq!(
            Panel::revoke(&mut p, Some(Target { epoch: 2, ..t })),
            Some(Notice::Unknown)
        );
        assert!(p.is_none());
    }
    #[test]
    fn raw_unfocused_viewport_escape_close_revoke_confirmation() {
        let t = target();
        for case in 0..4 {
            let ctx = egui::Context::default();
            let mut p = ready();
            p.ask(Some(t), 1);
            let mut panel = Some(p);
            let mut input = egui::RawInput {
                focused: true,
                ..Default::default()
            };
            match case {
                0 => input.focused = false,
                1 => {
                    input
                        .viewports
                        .get_mut(&egui::ViewportId::ROOT)
                        .unwrap()
                        .focused = Some(false)
                }
                2 => input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .events
                    .push(egui::ViewportEvent::Close),
                _ => input.events.push(egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }),
            }
            let mut output = ctx.run_ui(input, |ui| {
                let (action, notice) = show(ui.ctx(), &mut panel, Some(t), || Some(2));
                assert!(action.is_none());
                assert!(notice.is_none());
            });
            output.textures_delta.clear();
            assert!(panel.is_none());
        }
    }
    #[test]
    fn raw_consumed_cancellation_revokes_before_ingress_and_queued_dispatch() {
        use egui::{Event, Key, Modifiers, RawInput, ViewportId, ViewportInfo};
        for mode in 0..7 {
            let ctx = egui::Context::default();
            let t = target();
            let mut p = ready();
            p.ask(Some(t), 1);
            let State::Asking { armed, .. } = &mut p.state else {
                panic!()
            };
            *armed = true;
            let act = p.confirm(Some(t), 2).unwrap();
            #[cfg(feature = "lab")]
            let ticket = match &p.state {
                State::Removing {
                    _consent: consent, ..
                } => consent.ticket(),
                _ => panic!("missing pending consent"),
            };
            let mut panel = Some(p);
            let mut raw = RawInput {
                focused: true,
                ..Default::default()
            };
            match mode {
                0 => raw.events.push(Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }),
                1 => raw
                    .events
                    .extend([Event::WindowFocused(false), Event::WindowFocused(true)]),
                2 => {
                    let other = ViewportId::from_hash_of("secondary");
                    raw.viewport_id = other;
                    raw.viewports.insert(
                        other,
                        ViewportInfo {
                            focused: Some(true),
                            ..Default::default()
                        },
                    );
                }
                3 => raw.viewports.get_mut(&ViewportId::ROOT).unwrap().focused = Some(false),
                4 => raw.viewports.get_mut(&ViewportId::ROOT).unwrap().minimized = Some(true),
                5 => raw
                    .viewports
                    .get_mut(&ViewportId::ROOT)
                    .unwrap()
                    .events
                    .push(egui::ViewportEvent::Close),
                _ => raw.focused = false,
            }
            let mut output = ctx.run_ui(raw, |ui| {
                ui.ctx().input_mut(|i| {
                    i.consume_key(Modifiers::NONE, Key::Escape);
                    i.events.retain(|e| !matches!(e, Event::WindowFocused(_)));
                });
                assert_eq!(
                    Panel::admit_action(ui.ctx(), &mut panel, Some(t), &act),
                    (false, Some(Notice::Unknown)),
                    "mode {mode}"
                );
                assert!(panel.is_none());
                #[cfg(feature = "lab")]
                assert!(ticket.canceled());
                assert_eq!(
                    Panel::sync_input(ui.ctx(), &mut panel, Some(t)),
                    (false, None)
                );
                // No panel remains to receive a late roster or removal receipt.
                assert!(panel.is_none());
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn queued_action_requires_exact_current_request_and_target() {
        let t = target();
        let ctx = egui::Context::default();
        let (p, action) = Panel::<View>::begin(t, 12);
        let mut panel = Some(p);
        let (_, wrong) = Panel::<View>::begin(t, 13);
        let (_other, same_id) = Panel::<View>::begin(t, 12);
        let mut output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |ui| {
                assert_eq!(
                    Panel::admit_action(ui.ctx(), &mut panel, Some(t), &wrong),
                    (false, None)
                );
                assert_eq!(
                    Panel::admit_action(ui.ctx(), &mut panel, Some(t), &same_id),
                    (false, None)
                );
                assert_eq!(
                    Panel::admit_action(ui.ctx(), &mut panel, Some(t), &action),
                    (true, None)
                );
                assert_eq!(
                    Panel::admit_action(
                        ui.ctx(),
                        &mut panel,
                        Some(Target { epoch: 2, ..t }),
                        &action
                    ),
                    (false, None)
                );
                assert!(panel.is_none());
            },
        );
        output.textures_delta.clear();
    }
    #[test]
    fn same_pending_ticket_cannot_replace_the_confirmed_member_or_roster() {
        let t = target();
        let mut p = ready();
        let State::Ready(shown) = &p.state else {
            panic!()
        };
        let view = shown.clone();
        let swapped = View {
            swapped: true,
            ..view.clone()
        };
        assert_eq!(view.identity(1).as_deref(), Some("@member"));
        assert_eq!(view.identity(2).as_deref(), Some("@other"));
        assert_eq!(swapped.identity(1).as_deref(), Some("@other"));
        assert!(view.can_remove(1) && view.can_remove(2) && swapped.can_remove(1));
        p.ask(Some(t), 1);
        let State::Asking { armed, .. } = &mut p.state else {
            panic!()
        };
        *armed = true;
        let exact = p.confirm(Some(t), 2).unwrap();
        let State::Removing {
            _consent: consent, ..
        } = &p.state
        else {
            panic!()
        };
        let wrong_index = Action::Remove(consent.select_removal(2, t, view.clone(), 2).1);
        let wrong_view = Action::Remove(consent.select_removal(2, t, swapped, 1).1);
        let reconstructed = Action::Remove(consent.select_removal(2, t, view, 1).1);
        let mut panel = Some(p);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |ui| {
                for foreign in [&wrong_index, &wrong_view, &reconstructed] {
                    assert_eq!(
                        Panel::admit_action(ui.ctx(), &mut panel, Some(t), foreign),
                        (false, None)
                    );
                }
                assert_eq!(
                    Panel::admit_action(ui.ctx(), &mut panel, Some(t), &exact),
                    (true, None)
                );
            },
        );
        output.textures_delta.clear();
    }
    #[test]
    fn recreated_panel_cannot_admit_an_old_remove_with_equal_id() {
        let t = target();
        let ctx = egui::Context::default();
        let make = || {
            let mut p = ready();
            p.ask(Some(t), 1);
            let State::Asking { armed, .. } = &mut p.state else {
                panic!()
            };
            *armed = true;
            let act = p.confirm(Some(t), 2).unwrap();
            (p, act)
        };
        let (old_panel, old_action) = make();
        let (p, action) = make();
        let mut panel = Some(p);
        let mut output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |ui| {
                assert_eq!(
                    Panel::admit_action(ui.ctx(), &mut panel, Some(t), &old_action),
                    (false, None)
                );
                assert_eq!(
                    Panel::admit_action(ui.ctx(), &mut panel, Some(t), &action),
                    (true, None)
                );
            },
        );
        output.textures_delta.clear();
        // Keep the foreign consent alive during the test, not just cancelled.
        drop(old_panel);
    }

    #[cfg(feature = "lab")]
    #[test]
    fn streamer_and_model_history_reset_revoke_native_roster_and_pending_mutation() {
        use oblique_telegram::{Event, GroupDetails};
        let scope = target().scope;
        let peer = PeerId(-42);
        let mut m = Model::new(scope);
        crate::model::fixture::load(&mut m, 3, 5);
        let mut dialogs = std::mem::take(&mut m.dialogs);
        dialogs[0].peer = peer;
        dialogs[0].group = Some(
            GroupInfo::Active(GroupDetails {
                kind: GroupKind::Group,
                members: Some(2),
                role: Some(GroupRole::Owner),
                protected: false,
                admin: Box::new([]),
                personal: None,
                defaults: None,
                community: false,
            })
            .into(),
        );
        m.indices.clear();
        m.filtered.clear();
        m.ingest(
            scope,
            Event::Dialogs {
                archived: false,
                dialogs,
                more: false,
            },
        );
        m.primary = Some(peer);
        m.secondary = None;
        m.drawn = [Some(peer), None];
        m.away = false;
        m.untold.remove(&peer);
        m.commands.clear();
        for bits in [1u32 | 4 | (1 << 9), 1 | 4 | (1 << 10), 1 | 4 | (1 << 11)] {
            assert!(!streamer_allowed(&m, peer, bits.into()));
        }
        assert!(streamer_allowed(&m, peer, (1u32 | (1 << 10)).into()));
        let view = ModerationView::lab_fixture(scope, peer);
        let target = Target { peer, ..target() };
        let make = || {
            let (mut panel, _) = Panel::begin(target, 10);
            panel.opened(Some(target), 10, Ok(view.clone()));
            panel.ask(Some(target), 1);
            let State::Asking { armed, .. } = &mut panel.state else {
                panic!()
            };
            *armed = true;
            panel
        };
        m.moderation = Some(make());
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let draw = |m: &mut Model, enabled: bool| {
            let streamer = if enabled {
                3u32.into()
            } else {
                Streamer::default()
            };
            let out = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900., 800.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    if !enabled {
                        m.moderation_width = ui.ctx().content_rect().width();
                    }
                    present(ui.ctx(), m, streamer);
                },
            );
            let painted=out.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().contains("fixture_member")));
            let spoken = out
                .platform_output
                .accesskit_update
                .as_ref()
                .is_some_and(|tree| {
                    tree.nodes.iter().any(|(_, n)| {
                        [n.label(), n.value(), n.description()]
                            .into_iter()
                            .flatten()
                            .any(|s| s.contains("fixture_member"))
                    })
                });
            out.drop_without_applying_deltas();
            (painted, spoken)
        };
        assert!(allowed_group(&m, peer), "fixture group not admitted");
        assert_eq!(current(&m, target), Some(target));
        // egui places a newly-created modal in its first sizing pass.
        let _ = draw(&mut m, false);
        assert!(
            m.moderation.is_some(),
            "fixture panel canceled on first pass"
        );
        assert_eq!(draw(&mut m, false), (true, true));
        assert_eq!(draw(&mut m, true), (false, false));
        assert!(m.moderation.is_none());
        let mut pending = make();
        let Action::Remove(intent) = pending.confirm(Some(target), 12).unwrap() else {
            panic!()
        };
        m.moderation = Some(pending);
        let command = Command::RemoveBasicMember { intent };
        assert!(admits_command(&m, &command, Streamer::default()));
        assert_eq!(draw(&mut m, true), (false, false));
        let Command::RemoveBasicMember { ref intent } = command else {
            panic!()
        };
        assert!(intent.canceled());
        m.ingest(
            scope,
            Event::ModerationViewed {
                request: 10,
                result: Ok(view.clone()),
            },
        );
        assert!(m.moderation.is_none());
        let mut panel = make();
        let Action::Remove(intent) = panel.confirm(Some(target), 11).unwrap() else {
            panic!()
        };
        m.moderation = Some(panel);
        let command = Command::RemoveBasicMember { intent };
        assert!(admits_command(&m, &command, Streamer::default()));
        m.ingest(
            scope,
            Event::HistoryReset {
                peer: Some(PeerId(-43)),
            },
        );
        assert!(admits_command(&m, &command, Streamer::default()));
        m.ingest(scope, Event::HistoryReset { peer: Some(peer) });
        assert!(!admits_command(&m, &command, Streamer::default()));
        assert!(m.moderation.is_none());
        let Command::RemoveBasicMember { ref intent } = command else {
            panic!()
        };
        assert!(intent.canceled());
        m.ingest(
            scope,
            Event::ModerationViewed {
                request: 10,
                result: Ok(view),
            },
        );
        assert!(m.moderation.is_none());
    }
}
