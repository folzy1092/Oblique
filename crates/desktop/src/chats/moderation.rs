// SPDX-License-Identifier: GPL-3.0-or-later
//! Native transient basic-group participant panel. Start from group details;
//! no roster access in lab/offline, no auto-removal or history revocation.
use super::{active_window, may_copy};
use crate::model::Model;
use eframe::egui;
use oblique_telegram::{
    Auth, Command, Failure, GroupInfo, GroupKind, MemberRole, ModerationConsent, ModerationOutcome,
    ModerationView, PeerId, Scope,
};
use std::sync::atomic::{AtomicU64, Ordering};
static REQUEST: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Panel {
    scope: Scope,
    peer: PeerId,
    ticket: ModerationConsent,
    pending: Option<u64>,
    view: Option<ModerationView>,
    selected: Option<usize>,
    confirm: bool,
    notice: Option<&'static str>,
}
fn streamer_allowed(m: &Model, peer: PeerId, streamer: crate::streamer::Streamer) -> bool {
    let group = m.dialog(peer).and_then(|d| d.group.as_deref());
    let hide = streamer.elsewhere(peer, group);
    !(hide.name || hide.text || hide.avatar || streamer.authors())
}
fn admitted(m: &Model, peer: PeerId) -> bool {
    m.auth == Auth::Authorized
        && (m.primary == Some(peer) || m.secondary == Some(peer))
        && may_copy(m, peer)
        && m.dialog(peer).and_then(|d| d.group.as_deref()).is_some_and(
            |g| matches!(g,GroupInfo::Active(d) if d.kind==GroupKind::Group && !d.protected),
        )
        && m.change.is_none()
        && m.guard.pending.is_none()
        && m.save_document.is_none()
        && m.forward.is_none()
        && m.shot.is_none()
        && m.poll.is_none()
        && !m.split_pick
}
/// Inspect the raw batch too: focus loss followed by regain or a consumed
/// Escape in the same frame must not retain destructive consent.
pub(crate) fn input_allowed(i: &egui::InputState) -> bool {
    i.raw.viewport_id == egui::ViewportId::ROOT
        && active_window(i)
        && i.viewport().focused != Some(false)
        && !i.viewport().close_requested()
        && !i.raw.events.iter().any(|e| {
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
        && !i.key_pressed(egui::Key::Escape)
}
fn safe_frame(ctx: &egui::Context) -> bool {
    ctx.input(input_allowed)
}
impl Panel {
    fn current(&self, m: &Model) -> bool {
        self.scope == m.scope && admitted(m, self.peer) && m.details.is_none()
    }
    fn request(&mut self, commands: &mut Vec<Command>, remove: bool) {
        if self.pending.is_some() {
            return;
        }
        let Ok(request) =
            REQUEST.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        else {
            self.notice = Some("Действие недоступно.");
            return;
        };
        self.ticket = ModerationConsent::default();
        let ticket = self.ticket.ticket();
        let cmd = if remove {
            let (Some(view), Some(index)) = (&self.view, self.selected) else {
                return;
            };
            if !self.confirm || !view.can_remove(index) {
                return;
            }
            Command::RemoveBasicMember {
                request,
                view: view.clone(),
                index,
                ticket,
            }
        } else {
            Command::OpenModeration {
                request,
                scope: self.scope,
                peer: self.peer,
                ticket,
            }
        };
        self.pending = Some(request);
        self.confirm = false;
        self.selected = None;
        self.view = None;
        self.notice = None;
        commands.push(cmd);
    }
}
/// Read-only affordance; live worker still verifies fresh roster.
pub(crate) fn available(m: &Model, peer: PeerId, streamer: crate::streamer::Streamer) -> bool {
    if !streamer_allowed(m, peer, streamer) || !admitted(m, peer) || m.moderation.is_some() {
        return false;
    }
    #[cfg(feature = "lab")]
    if m.offline_fixture {
        return false;
    }
    true
}
/// Caller must close the originating details panel, reject other overlays and
/// apply any streamer privacy state before beginning the roster request.
pub(crate) fn begin(
    ctx: &egui::Context,
    m: &mut Model,
    peer: PeerId,
    streamer: crate::streamer::Streamer,
) -> bool {
    if !streamer_allowed(m, peer, streamer)
        || !safe_frame(ctx)
        || m.moderation.is_some()
        || !admitted(m, peer)
        || m.details.is_some()
    {
        return false;
    }
    #[cfg(feature = "lab")]
    if m.offline_fixture {
        return false;
    }
    let mut panel = Panel {
        scope: m.scope,
        peer,
        ticket: ModerationConsent::default(),
        pending: None,
        view: None,
        selected: None,
        confirm: false,
        notice: None,
    };
    panel.request(&mut m.commands, false);
    m.moderation = Some(panel);
    true
}
pub(crate) fn cancel(m: &mut Model) {
    m.moderation = None;
    m.commands.retain(|c| {
        !matches!(
            c,
            Command::OpenModeration { .. } | Command::RemoveBasicMember { .. }
        )
    });
}
pub(crate) fn revoke(m: &mut Model) {
    if m.moderation.as_ref().is_some_and(|p| !p.current(m)) {
        cancel(m);
    }
}
pub(crate) fn revoke_streamer(m: &mut Model, streamer: crate::streamer::Streamer) {
    if m
        .moderation
        .as_ref()
        .is_some_and(|p| !streamer_allowed(m, p.peer, streamer))
    {
        cancel(m);
    }
}
/// Last dispatch boundary: the current panel must own the still-pending consent.
pub(crate) fn admits_command(
    m: &Model,
    command: &Command,
    streamer: crate::streamer::Streamer,
) -> bool {
    let Some(p) = m.moderation.as_ref() else {
        return false;
    };
    if !p.current(m) || !streamer_allowed(m, p.peer, streamer) {
        return false;
    }
    match command {
        Command::OpenModeration {
            request,
            scope,
            peer,
            ticket,
        } => {
            p.pending == Some(*request)
                && *scope == p.scope
                && *peer == p.peer
                && p.ticket.owns_pending(ticket)
        }
        Command::RemoveBasicMember {
            request,
            view,
            index,
            ticket,
        } => {
            p.pending == Some(*request)
                && view.scope() == p.scope
                && view.peer() == p.peer
                && view.can_remove(*index)
                && p.ticket.owns_pending(ticket)
        }
        _ => false,
    }
}
pub(crate) fn changed(m: &mut Model, peer: Option<PeerId>) {
    let affected = |p| peer.is_none_or(|target| target == p);
    if m.moderation.as_ref().is_some_and(|p| affected(p.peer)) {
        cancel(m);
    }
    m.commands.retain(|c| match c {
        Command::OpenModeration { peer, .. } => !affected(*peer),
        Command::RemoveBasicMember { view, .. } => !affected(view.peer()),
        _ => true,
    });
}
pub(crate) fn viewed(m: &mut Model, request: u64, result: Result<ModerationView, Failure>) {
    revoke(m);
    let Some(p) = m.moderation.as_mut() else {
        return;
    };
    if p.pending != Some(request) {
        return;
    }
    p.pending = None;
    p.selected = None;
    p.confirm = false;
    p.view = result
        .ok()
        .filter(|v| v.scope() == p.scope && v.peer() == p.peer);
    if p.view.is_none() {
        p.notice = Some("Список участников недоступен. Обнови данные.");
    }
}
pub(crate) fn removed(m: &mut Model, request: u64, result: Result<ModerationOutcome, Failure>) {
    revoke(m);
    let Some(p) = m.moderation.as_mut() else {
        return;
    };
    if p.pending != Some(request) {
        return;
    }
    p.pending = None;
    p.selected = None;
    p.confirm = false;
    match result {
        Ok(outcome) => {
            p.view = outcome
                .view
                .filter(|v| v.scope() == p.scope && v.peer() == p.peer);
            p.notice = Some(if outcome.confirmed_absent && p.view.is_some() {
                "Участник удален из группы."
            } else {
                "Запрос принят, но новый состав группы не подтвержден. Обнови данные."
            });
            if !outcome.confirmed_absent {
                p.view = None;
            }
        }
        Err(Failure::Unconfirmed) => {
            p.view = None;
            p.notice = Some("Результат удаления неизвестен. Повторной отправки не будет.");
        }
        Err(_) => {
            p.view = None;
            p.notice = Some("Состав или права изменились. Обнови список.");
        }
    }
}

pub(super) fn show(
    ctx: &egui::Context,
    m: &mut Model,
    split: bool,
    streamer: crate::streamer::Streamer,
) {
    revoke_streamer(m, streamer);
    revoke(m);
    let Some(panel) = m.moderation.as_ref() else {
        return;
    };
    if !safe_frame(ctx)
        || (!split && m.secondary == Some(panel.peer))
        || ctx.input(|i| i.key_pressed(egui::Key::Escape))
    {
        cancel(m);
        return;
    }
    let mut panel = m.moderation.take().unwrap();
    let mut close = false;
    let mut action = None;
    let modal=egui::Modal::new(egui::Id::unique(("basic-group-members",panel.scope,panel.peer))).show(ctx,|ui|{
        ui.set_width((ctx.content_rect().width()-70.).clamp(240.,460.));ui.heading("Участники");
        if let Some(notice)=panel.notice {ui.label(notice);}
        if let Some(v)=&panel.view {
            ui.add(egui::Label::new(egui::RichText::new(v.title()).strong()).wrap().selectable(false));
            if panel.confirm {
                if let Some(i)=panel.selected && let Some(identity)=v.action_identity(i) {
                    ui.label("Подтверди выбранного участника:");
                    ui.monospace(identity);
                    ui.label(format!("Удалить из группы «{}»?",v.title()));
                    ui.label("История сообщений останется. В группе появится служебное сообщение об удалении.");
                    ui.horizontal(|ui|{
                        if ui.button("Отмена").clicked(){panel.confirm=false;}
                        if ui.add_enabled(v.can_remove(i),egui::Button::new("Удалить из группы")).clicked(){action=Some(true);}
                    });
                }
            }else{
                egui::ScrollArea::vertical().max_height((ctx.content_rect().height()-200.).clamp(80.,350.)).show(ui,|ui|{
                    for (i,(name,role)) in v.members().enumerate(){
                        ui.horizontal(|ui|{
                            ui.vertical(|ui| {
                                if let Some(username) = v.username(i) {
                                    ui.monospace(format!("@{username}"));
                                    ui.weak(name);
                                } else {
                                    ui.add(egui::Label::new(name).wrap().selectable(false));
                                }
                            });
                            ui.weak(match role{MemberRole::Owner=>"Владелец",MemberRole::Admin=>"Админ",MemberRole::Member=>"Участник"});
                            if v.can_remove(i)&&ui.button("Удалить…").clicked(){panel.selected=Some(i);panel.confirm=true;}
                            else if role == MemberRole::Member && v.action_identity(i).is_none() {
                                ui.weak("Личность не подтверждена");
                            }
                        });
                    }
                });
            }
        }else if panel.pending.is_some(){ui.spinner();ui.label("Ожидание ответа Telegram…");}
        ui.horizontal(|ui|{
            if ui.add_enabled(panel.pending.is_none(),egui::Button::new("Обновить")).clicked(){action=Some(false);}
            if ui.button("Закрыть").clicked(){close=true;}
        });
    });
    if close || modal.should_close() {
        return;
    }
    if let Some(remove) = action
        && safe_frame(ctx)
    {
        panel.request(&mut m.commands, remove);
    }
    m.moderation = Some(panel);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "lab")]
    #[test]
    fn streamer_revokes_visible_confirmation_and_pending_removal() {
        use oblique_telegram::{AccountId, Event, GroupDetails, GroupRole};
        let scope = Scope {
            account: AccountId(2),
            generation: 1,
        };
        let peer = PeerId(-42);
        let mut m = Model::new(scope);
        crate::model::fixture::load(&mut m, 3, 5);
        let mut dialogs = std::mem::take(&mut m.dialogs);
        dialogs[0].peer = peer;
        dialogs[0].group = Some(GroupInfo::Active(GroupDetails {
            kind: GroupKind::Group,
            members: Some(2),
            role: Some(GroupRole::Owner),
            protected: false,
            admin: Box::new([]),
            personal: None,
            defaults: None,
        })
        .into());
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
        m.commands.clear();
        // Each group privacy component blocks the roster independently.
        for bits in [1u32 | 4 | (1 << 9), 1 | 4 | (1 << 10), 1 | 4 | (1 << 11)] {
            assert!(!streamer_allowed(&m, peer, bits.into()));
        }
        assert!(streamer_allowed(&m, peer, (1u32 | (1 << 10)).into()));
        let view = ModerationView::lab_fixture(scope, peer);
        let panel = || Panel {
            scope,
            peer,
            ticket: ModerationConsent::default(),
            pending: None,
            view: Some(view.clone()),
            selected: Some(1),
            confirm: true,
            notice: None,
        };
        m.moderation = Some(panel());
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let draw = |m: &mut Model, enabled: bool| {
            let streamer = if enabled {
                3u32.into()
            } else {
                crate::streamer::Streamer::default()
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
                    show(ui.ctx(), m, false, streamer);
                },
            );
            let painted = out.shapes.iter().any(
                |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains("fixture_member")),
            );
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
        assert_eq!(draw(&mut m, false), (true, true));
        assert_eq!(draw(&mut m, true), (false, false));
        assert!(m.moderation.is_none());

        // Test a pending mutation without submitting a live operation.
        let mut p = panel();
        p.request(&mut m.commands, true);
        let command = m.commands.pop().unwrap();
        let Command::RemoveBasicMember {
            request,
            ref ticket,
            ..
        } = command
        else {
            panic!("synthetic removal");
        };
        let ticket = ticket.clone();
        m.moderation = Some(p);
        assert!(admits_command(&m, &command, crate::streamer::Streamer::default()));
        revoke_streamer(&mut m, 3u32.into());
        assert!(!admits_command(&m, &command, crate::streamer::Streamer::default()));
        assert!(m.moderation.is_none() && m.commands.is_empty());
        // A retained worker ticket cannot authorize a dispatch after UI cancellation.
        assert!(ticket.canceled());
        m.ingest(
            scope,
            Event::ModerationViewed {
                request,
                result: Ok(view),
            },
        );
        assert!(m.moderation.is_none());
    }
    #[test]
    fn history_reset_cancels_only_the_affected_pending_roster() {
        let scope = Scope {
            account: oblique_telegram::AccountId(2),
            generation: 1,
        };
        let peer = PeerId(-42);
        let mut m = Model::new(scope);
        let mut panel = Panel {
            scope,
            peer,
            ticket: ModerationConsent::default(),
            pending: None,
            view: None,
            selected: None,
            confirm: false,
            notice: None,
        };
        panel.request(&mut m.commands, false);
        m.moderation = Some(panel);
        changed(&mut m, Some(PeerId(-43)));
        assert!(m.moderation.is_some());
        assert_eq!(m.commands.len(), 1);
        changed(&mut m, Some(peer));
        assert!(m.moderation.is_none() && m.commands.is_empty());
    }
    #[test]
    fn raw_focus_loss_escape_close_and_unfocused_viewport_revoke_consent() {
        for kind in 0..6 {
            let ctx = egui::Context::default();
            let mut raw = egui::RawInput {
                focused: true,
                ..Default::default()
            };
            match kind {
                0 => raw.events.extend([
                    egui::Event::WindowFocused(false),
                    egui::Event::WindowFocused(true),
                ]),
                1 => raw.events.push(egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: Some(egui::Key::Escape),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }),
                2 => {
                    raw.viewports
                        .get_mut(&egui::ViewportId::ROOT)
                        .unwrap()
                        .focused = Some(false)
                }
                3 => raw
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .events
                    .push(egui::ViewportEvent::Close),
                _ => {}
            }
            ctx.run_ui(raw, |ui| {
                if kind == 5 {
                    ui.ctx().input_mut(|i| {
                        let old = i.raw.viewport_id;
                        i.raw.viewport_id = egui::ViewportId::from_hash_of("synthetic-secondary");
                        assert!(!input_allowed(i));
                        i.raw.viewport_id = old;
                    });
                } else {
                    assert_eq!(ui.ctx().input(input_allowed), kind == 4);
                }
            })
            .drop_without_applying_deltas();
        }
    }
}
