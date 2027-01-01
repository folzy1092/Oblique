// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit ordinary direct reaction picker. No network request is built
//! without a current admitted draw/row witness and a deliberate action.
//! The parent supplies an exact scope/pane/history/row revision; this panel
//! never infers permissions from a cached count or a retained message.
use eframe::egui;
use oblique_telegram::{
    Command, Failure, MessageId, ORDINARY_REACTIONS, PeerId, ReactionIntent, ReactionOutcome,
    ReactionSnapshot, Scope,
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

static REQUEST: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Target {
    pub scope: Scope,
    pub peer: PeerId,
    pub id: MessageId,
    /// Stable primary/secondary presentation slot; a moved row loses its lease.
    pub pane: u8,
    pub history_epoch: u64,
    pub row_revision: u64,
}

impl Target {
    fn valid(self) -> bool {
        self.scope.account.0 > 0
            && self.scope.generation > 0
            && self.peer.0 > 0
            && self.id.0 > 0
            && self.pane < 2
            && self.row_revision > 0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Status {
    Loading,
    Ready,
    Sending,
    Confirmed,
    AlreadySet,
    Changed,
    Unknown,
    Unavailable,
}

const UNKNOWN: &str = "Реакция не подтверждена. Проверьте сообщение.";
const CHANGED: &str = "Реакция изменилась на другом устройстве.";
const CONFIRMED: &str = "Реакция обновлена.";
const ALREADY_SET: &str = "Telegram подтвердил выбранную реакцию.";
const UNAVAILABLE: &str = "Telegram не принял эту реакцию.";

struct Panel {
    target: Target,
    ticket: Arc<()>,
    pending: Option<u64>,
    status: Status,
    snapshot: Option<ReactionSnapshot>,
}

#[derive(Default)]
pub(crate) struct Picker {
    panel: Option<Panel>,
    fence: bool,
    secondary_width: Option<f32>,
}

/// Current must be None immediately on privacy, focus, route or row loss.
/// The owner must call revoke at every such event, even without a paint.
impl Picker {
    pub(crate) fn target(&self) -> Option<Target> {
        self.panel.as_ref().map(|panel| panel.target)
    }

    pub(crate) fn foreground(&self) -> Option<oblique_telegram::ReactionView> {
        let p = self.panel.as_ref()?;
        Some(oblique_telegram::ReactionView::new(
            p.target.scope,
            p.target.peer,
            p.target.id,
            &p.ticket,
        ))
    }

    pub(crate) fn is_open(&self) -> bool {
        self.panel.is_some()
    }
    pub(crate) fn blocking(&self) -> bool {
        self.panel.is_some() || self.fence
    }
    fn note_width(&mut self, width: f32) {
        self.secondary_width = self
            .target()
            .filter(|t| t.pane == 1)
            .and_then(|_| width.is_finite().then_some(width));
    }
    fn shrank(&self, width: f32) -> bool {
        self.secondary_width
            .is_some_and(|old| !width.is_finite() || width < old - 0.5)
    }
    /// Keep a backdrop for the close/revocation release frame, including
    /// logic-only focus loss. A quiet follow-up paint retires the fence.
    pub(crate) fn fence_frame(&mut self, ctx: &egui::Context) {
        if self.panel.is_some() || !self.fence {
            return;
        }
        let busy = ctx.input(|i| {
            i.pointer.any_down()
                || i.key_down(egui::Key::Enter)
                || i.key_down(egui::Key::Space)
                || i.events.iter().chain(i.raw.events.iter()).any(|e| {
                    matches!(
                        e,
                        egui::Event::PointerButton { .. } | egui::Event::Key { .. }
                    )
                })
        });
        if !busy {
            self.fence = false;
        }
        ctx.request_repaint();
    }

    /// Return a neutral uncertainty notice on interruption of an in-flight
    /// write. The lease is dropped; no old snapshot survives.
    pub(crate) fn revoke(&mut self, current: Option<Target>) -> Option<&'static str> {
        if self.target().is_some() && self.target() != current {
            return self.close();
        }
        None
    }

    pub(crate) fn close(&mut self) -> Option<&'static str> {
        let panel = self.panel.take()?;
        self.fence = true;
        self.secondary_width = None;
        (panel.status == Status::Sending).then_some(UNKNOWN)
    }

    /// Explicit row menu or chip action: open only for this actual drawn row.
    /// No implicit reaction is sent from a hover, old count, or opening.
    pub(crate) fn open(&mut self, target: Target, current: Option<Target>) -> Option<Command> {
        if self.blocking() || !target.valid() || current != Some(target) {
            return None;
        }
        let mut panel = Panel {
            target,
            ticket: Arc::new(()),
            pending: None,
            status: Status::Loading,
            snapshot: None,
        };
        let command = panel.inspect()?;
        self.panel = Some(panel);
        Some(command)
    }

    /// A check is explicit, never enqueued by a receipt or a repaint.
    pub(crate) fn refresh(&mut self, current: Option<Target>) -> Option<Command> {
        self.revoke(current);
        let panel = self.panel.as_mut()?;
        if panel.pending.is_some() {
            return None;
        }
        panel.ticket = Arc::new(());
        panel.snapshot = None;
        panel.inspect()
    }

    /// Only a readable exact checked snapshot can generate a toggle.
    /// At the ordinary limit of one it replaces the previous selection.
    pub(crate) fn choose(&mut self, current: Option<Target>, emoji: &str) -> Option<Command> {
        self.revoke(current);
        let panel = self.panel.as_mut()?;
        if panel.pending.is_some() || panel.status != Status::Ready {
            return None;
        }
        let snapshot = panel.snapshot.as_ref().filter(|s| s.editable)?;
        let intent = ReactionIntent::new(&snapshot.own(), emoji)?;
        let request = next()?;
        panel.pending = Some(request);
        panel.status = Status::Sending;
        Some(Command::React {
            request,
            scope: panel.target.scope,
            peer: panel.target.peer,
            id: panel.target.id,
            intent,
            ticket: Arc::downgrade(&panel.ticket),
        })
    }

    /// Called after model's scope and current row/route/privacy checks.
    pub(crate) fn opened(
        &mut self,
        current: Option<Target>,
        request: u64,
        peer: PeerId,
        id: MessageId,
        result: Result<ReactionSnapshot, Failure>,
    ) {
        self.revoke(current);
        let Some(panel) = self.panel.as_mut().filter(|p| {
            p.pending == Some(request)
                && p.status == Status::Loading
                && p.target.peer == peer
                && p.target.id == id
        }) else {
            return;
        };
        panel.pending = None;
        match result {
            Ok(snapshot) if valid_snapshot(&snapshot) => {
                panel.status = if snapshot.editable {
                    Status::Ready
                } else {
                    Status::Unavailable
                };
                panel.snapshot = Some(snapshot);
            }
            _ => {
                panel.status = Status::Unavailable;
                panel.snapshot = None;
            }
        }
    }

    /// No optimistic totals and no automatic second write. Every outcome
    /// consumes the worker's one-use lease; next action requires inspection.
    pub(crate) fn finished(
        &mut self,
        current: Option<Target>,
        request: u64,
        peer: PeerId,
        id: MessageId,
        result: Result<ReactionOutcome, Failure>,
    ) {
        self.revoke(current);
        let Some(panel) = self.panel.as_mut().filter(|p| {
            p.pending == Some(request)
                && p.status == Status::Sending
                && p.target.peer == peer
                && p.target.id == id
        }) else {
            return;
        };
        panel.pending = None;
        panel.snapshot = None;
        match result {
            Ok(ReactionOutcome::Confirmed { snapshot, date })
                if date > 0 && valid_snapshot(&snapshot) && snapshot.editable =>
            {
                panel.snapshot = Some(snapshot);
                panel.status = Status::Confirmed;
            }
            Ok(ReactionOutcome::Changed(snapshot)) if valid_snapshot(&snapshot) => {
                panel.snapshot = Some(snapshot);
                panel.status = Status::Changed;
            }
            Ok(ReactionOutcome::AlreadySet) => panel.status = Status::AlreadySet,
            Ok(ReactionOutcome::Unconfirmed) => panel.status = Status::Unknown,
            Err(
                Failure::Denied
                | Failure::Unsupported
                | Failure::Input
                | Failure::FloodWait(_)
                | Failure::Stale
                | Failure::Changed,
            ) => {
                panel.status = Status::Unavailable;
            }
            // Transport and account errors after attempted write cannot prove
            // that nothing was applied. Never re-send.
            _ => panel.status = Status::Unknown,
        }
    }

    /// A different live row/update invalidates a ready lease. The UI caller
    /// must distinguish its own aggregate immediately preceding Reacted
    /// from independent updates: while sending, never discard the pending
    /// receipt merely because counters changed. Privacy loss always closes.
    pub(crate) fn changed(&mut self, peer: PeerId, id: MessageId) {
        let Some(panel) = self
            .panel
            .as_mut()
            .filter(|p| p.target.peer == peer && p.target.id == id)
        else {
            return;
        };
        if matches!(panel.status, Status::Ready | Status::Loading) {
            panel.ticket = Arc::new(());
            panel.pending = None;
            panel.snapshot = None;
            panel.status = Status::Changed;
        }
    }

    /// The caller fences all background input, supplies the current target
    /// from the actual displayed pane, and calls this only in the modal layer.
    /// Returns at most one explicit command; a repaint never sends anything.
    pub(crate) fn show(&mut self, ctx: &egui::Context, current: Option<Target>) -> Effect {
        let notice = self.revoke(current);
        let Some(panel) = self.panel.as_ref() else {
            return Effect {
                command: None,
                notice,
            };
        };
        let mut action = None;
        let repeat = ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::Key { repeat: true, .. }))
        });
        let dialog = egui::Modal::new(egui::Id::unique((
            "ordinary-reaction-picker",
            panel.target.scope,
            panel.target.peer,
            panel.target.id.0,
            panel.target.pane,
        )))
        .show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 48.).clamp(180., 380.));
            action = draw(ui, panel, repeat);
        });
        if dialog.should_close() || matches!(action, Some(Action::Close)) {
            return Effect {
                command: None,
                notice: self.close(),
            };
        }
        let command = match action {
            Some(Action::Choose(emoji)) => self.choose(current, emoji),
            Some(Action::Refresh) => self.refresh(current),
            _ => None,
        };
        Effect { command, notice }
    }
}

pub(crate) struct Effect {
    pub command: Option<Command>,
    pub notice: Option<&'static str>,
}

fn next() -> Option<u64> {
    REQUEST
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .ok()
}

impl Panel {
    fn inspect(&mut self) -> Option<Command> {
        let request = next()?;
        self.pending = Some(request);
        self.status = Status::Loading;
        Some(Command::InspectReaction {
            request,
            scope: self.target.scope,
            peer: self.target.peer,
            id: self.target.id,
            ticket: Arc::downgrade(&self.ticket),
        })
    }
}

fn valid_snapshot(snapshot: &ReactionSnapshot) -> bool {
    snapshot.chips.len() <= ORDINARY_REACTIONS.len()
        && snapshot
            .chips
            .iter()
            .enumerate()
            .all(|(i, &(emoji, count, _))| {
                ORDINARY_REACTIONS.contains(&emoji)
                    && (1..=2).contains(&count)
                    && !snapshot.chips[..i]
                        .iter()
                        .any(|&(other, _, _)| other == emoji)
            })
}

fn label(emoji: &str) -> &'static str {
    match emoji {
        "👍" => "Нравится",
        "👎" => "Не нравится",
        "❤️" => "Сердце",
        "🔥" => "Огонь",
        "🥰" => "Восторг",
        "👏" => "Браво",
        "😁" => "Улыбка",
        "🤔" => "Думаю",
        _ => "",
    }
}

#[derive(Clone, Copy)]
enum Action {
    Choose(&'static str),
    Refresh,
    Close,
}

fn draw(ui: &mut egui::Ui, panel: &Panel, repeat: bool) -> Option<Action> {
    ui.heading("Реакции");
    let status = match panel.status {
        Status::Loading => "Проверяем сообщение…",
        Status::Ready => "Выберите или уберите свою реакцию.",
        Status::Sending => "Отправляем реакцию…",
        Status::Confirmed => CONFIRMED,
        Status::AlreadySet => ALREADY_SET,
        Status::Changed => CHANGED,
        Status::Unknown => UNKNOWN,
        Status::Unavailable => UNAVAILABLE,
    };
    ui.label(status);
    if panel.pending.is_some() {
        ui.spinner();
    }
    let mut action = None;
    if let Some(snapshot) = panel.snapshot.as_ref() {
        let own = snapshot.own();
        let editable = panel.status == Status::Ready && snapshot.editable;
        if !snapshot.editable {
            ui.weak("Состав реакций поддерживается не полностью.");
        }
        ui.horizontal_wrapped(|ui| {
            for &emoji in ORDINARY_REACTIONS {
                let mine = own.contains(&emoji);
                let count = snapshot
                    .chips
                    .iter()
                    .find(|&&(key, _, _)| key == emoji)
                    .map_or(0, |&(_, n, _)| n);
                let glyph = emoji.trim_end_matches('\u{fe0f}');
                let show_emoji =
                    ui.fonts_mut(|fonts| fonts.has_glyphs(&egui::FontId::proportional(17.), glyph));
                let text = if show_emoji {
                    format!("{glyph} {}", label(emoji))
                } else {
                    label(emoji).to_owned()
                };
                let text = if count > 0 {
                    format!("{text} · {count}")
                } else {
                    text
                };
                let enabled = editable && ReactionIntent::new(&own, emoji).is_some();
                let response = ui.add_enabled(
                    enabled,
                    egui::Button::selectable(mine, text).min_size(egui::vec2(44., 30.)),
                );
                if response.clicked() && !repeat && action.is_none() {
                    action = Some(Action::Choose(emoji));
                }
            }
        });
    }
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(panel.pending.is_none(), egui::Button::new("Проверить"))
            .clicked()
            && !repeat
        {
            action = Some(Action::Refresh);
        }
        if ui.button("Закрыть").clicked() {
            action = Some(Action::Close);
        }
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::AccountId;

    fn target() -> Target {
        Target {
            scope: Scope {
                account: AccountId(2),
                generation: 3,
            },
            peer: PeerId(6),
            id: MessageId(8),
            pane: 0,
            history_epoch: 1,
            row_revision: 2,
        }
    }

    fn snapshot() -> ReactionSnapshot {
        ReactionSnapshot {
            chips: vec![("👍", 1, true)],
            editable: true,
        }
    }

    fn setup() -> (Picker, u64, std::sync::Weak<()>) {
        let mut picker = Picker::default();
        let Command::InspectReaction {
            request,
            ref ticket,
            ..
        } = picker.open(target(), Some(target())).unwrap()
        else {
            panic!()
        };
        (picker, request, ticket.clone())
    }

    #[test]
    fn exact_current_row_and_scope_open_explicitly() {
        let t = target();
        let mut p = Picker::default();
        assert!(p.open(t, None).is_none());
        assert!(p.open(t, Some(Target { pane: 1, ..t })).is_none());
        let (mut p, request, lease) = setup();
        assert_eq!(lease.strong_count(), 1);
        assert!(p.open(t, Some(t)).is_none());
        p.opened(Some(t), request + 1, t.peer, t.id, Ok(snapshot()));
        assert!(p.choose(Some(t), "🔥").is_none());
        p.opened(Some(t), request, t.peer, t.id, Ok(snapshot()));
        let r = p.choose(Some(t), "🔥").unwrap();
        assert!(matches!(r,Command::React{scope,peer,id,ref ticket,..}
            if scope == t.scope && peer == t.peer && id == t.id && ticket.ptr_eq(&lease)));
        assert!(p.choose(Some(t), "👏").is_none());
    }

    #[test]
    fn unknown_never_automatically_retries_and_refresh_changes_lease() {
        let t = target();
        let (mut p, request, lease) = setup();
        p.opened(Some(t), request, t.peer, t.id, Ok(snapshot()));
        let Command::React { request, .. } = p.choose(Some(t), "👍").unwrap() else {
            panic!()
        };
        p.finished(
            Some(t),
            request,
            t.peer,
            t.id,
            Ok(ReactionOutcome::Unconfirmed),
        );
        assert!(p.choose(Some(t), "👍").is_none());
        let Command::InspectReaction {
            request: next,
            ref ticket,
            ..
        } = p.refresh(Some(t)).unwrap()
        else {
            panic!()
        };
        assert_eq!(lease.strong_count(), 0);
        assert_ne!(request, next);
        assert!(!ticket.ptr_eq(&lease));
        assert!(p.refresh(Some(t)).is_none());
    }

    #[test]
    fn stale_focus_scope_row_and_receipts_never_restore_panel() {
        let t = target();
        for changed in [
            None,
            Some(Target {
                scope: Scope {
                    generation: 4,
                    ..t.scope
                },
                ..t
            }),
            Some(Target {
                history_epoch: 3,
                ..t
            }),
            Some(Target {
                row_revision: 4,
                ..t
            }),
            Some(Target { pane: 1, ..t }),
        ] {
            let (mut p, request, lease) = setup();
            p.revoke(changed);
            p.opened(Some(t), request, t.peer, t.id, Ok(snapshot()));
            assert!(!p.is_open());
            assert_eq!(lease.strong_count(), 0);
            assert!(p.choose(Some(t), "🔥").is_none());
        }
    }

    #[test]
    fn independent_update_consumes_ready_lease_and_cancel_sends_no_command() {
        let t = target();
        let (mut p, request, lease) = setup();
        p.opened(Some(t), request, t.peer, t.id, Ok(snapshot()));
        p.changed(t.peer, MessageId(99));
        assert_eq!(lease.strong_count(), 1);
        p.changed(t.peer, t.id);
        assert_eq!(lease.strong_count(), 0);
        assert!(p.choose(Some(t), "🔥").is_none());
        assert!(p.close().is_none());
    }

    #[test]
    fn no_optimistic_counts_and_success_needs_new_check() {
        let t = target();
        let (mut p, request, _) = setup();
        p.opened(Some(t), request, t.peer, t.id, Ok(snapshot()));
        let Command::React { request, .. } = p.choose(Some(t), "🔥").unwrap() else {
            panic!()
        };
        assert_eq!(
            p.panel.as_ref().unwrap().snapshot.as_ref().unwrap().own(),
            vec!["👍"]
        );
        let next = ReactionSnapshot {
            chips: vec![("🔥", 1, true)],
            editable: true,
        };
        p.finished(
            Some(t),
            request,
            t.peer,
            t.id,
            Ok(ReactionOutcome::Confirmed {
                snapshot: next,
                date: 1,
            }),
        );
        assert_eq!(
            p.panel.as_ref().unwrap().snapshot.as_ref().unwrap().own(),
            vec!["🔥"]
        );
        assert!(p.choose(Some(t), "🔥").is_none());
        assert!(p.refresh(Some(t)).is_some());
    }

    #[test]
    fn close_during_write_warns_neutrally_and_drops_ticket() {
        let t = target();
        let (mut p, request, lease) = setup();
        p.opened(Some(t), request, t.peer, t.id, Ok(snapshot()));
        let _ = p.choose(Some(t), "🔥").unwrap();
        assert_eq!(p.close(), Some(UNKNOWN));
        assert_eq!(lease.strong_count(), 0);
    }
    #[test]
    fn native_modal_pointer_action_is_explicit_and_never_optimistic() {
        use egui::{Context, Event, PointerButton, Pos2, RawInput, Rect, Shape};
        let ctx = Context::default();
        let t = target();
        let (mut picker, request, _) = setup();
        picker.opened(Some(t), request, t.peer, t.id, Ok(snapshot()));
        fn frame(
            ctx: &Context,
            picker: &mut Picker,
            events: Vec<Event>,
        ) -> (Option<Command>, Option<Rect>) {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(360., 480.))),
                focused: true,
                events,
                ..Default::default()
            };
            let mut effect = None;
            let output = ctx.run_ui(input, |_| {
                effect = Some(picker.show(ctx, Some(target())));
            });
            let bounds = output.shapes.iter().find_map(|s| match &s.shape {
                Shape::Text(text) if text.galley.text().contains("Огонь") => {
                    Some(crate::text_layout_bounds(text))
                }
                _ => None,
            });
            output.drop_without_applying_deltas();
            (effect.unwrap().command, bounds)
        }
        let (cmd, _) = frame(&ctx, &mut picker, vec![]);
        assert!(cmd.is_none());
        let (cmd, bounds) = frame(&ctx, &mut picker, vec![]);
        assert!(cmd.is_none());
        let pos = bounds.expect("real picker reaction choice").center();
        let click = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        assert!(
            frame(&ctx, &mut picker, vec![Event::PointerMoved(pos)])
                .0
                .is_none()
        );
        assert!(frame(&ctx, &mut picker, vec![click(true)]).0.is_none());
        assert!(matches!(
            frame(&ctx, &mut picker, vec![click(false)]).0,
            Some(Command::React { .. })
        ));
        assert_eq!(
            picker
                .panel
                .as_ref()
                .unwrap()
                .snapshot
                .as_ref()
                .unwrap()
                .own(),
            vec!["👍"]
        );
        assert!(
            frame(&ctx, &mut picker, vec![click(true), click(false)])
                .0
                .is_none()
        );
    }
}

/// Actual history integration. Only a completely ordinary currently visible
/// direct message can ask the worker for a fresh reaction inspection.
use crate::model::Model;
use oblique_telegram::{Auth, Event, Message};

#[derive(Clone, Copy)]
pub(super) struct Authority {
    scope: Scope,
    peer: PeerId,
    pane: u8,
    history_epoch: u64,
    row_revision: u64,
}

fn ordinary(row: &Message) -> bool {
    row.id.0 > 0
        && row.date > 0
        && row.text_kind.ordinary()
        && matches!(row.extra.kind, oblique_telegram::Kind::Text)
        && row.document.is_none()
        && !row.extra.protected
        && row.extra.expires.is_none()
        && !row.extra.scheduled
        && row.extra.above.is_none()
        && row.extra.inline.is_none()
        && !row.extra.marks.has_spoiler()
        && row.extra.marks.fit(&row.text)
}

impl Authority {
    pub(super) fn current(model: &Model, peer: PeerId) -> Option<Self> {
        if !model.online()
            || model.sync_delayed
            || model.away
            || model.split_pick
            || model.global_search.is_open()
            || super::moderation::blocking(model)
            || model.change.is_some()
            || model.details.is_some()
            || model.save_document.is_some()
            || model.forward.is_some()
            || model.shot.is_some()
            || model.poll.is_some()
            || model.removal.is_some()
            || model.guard.pending.is_some()
            || !super::may_copy(model, peer)
            || model.waits(peer).is_some()
            || !model
                .owner_peer()
                .is_some_and(|owner| owner.0 > 0 && owner != peer)
            || peer.0 <= 0
            || !model.dialog(peer).is_some_and(|d| d.group.is_none())
        {
            return None;
        }
        let pane = if model.primary == Some(peer) {
            0
        } else if model.secondary == Some(peer) {
            1
        } else {
            return None;
        };
        let timeline = model.timelines.get(&peer)?;
        Some(Self {
            scope: model.scope,
            peer,
            pane,
            history_epoch: timeline.history_epoch,
            row_revision: timeline.shared_revision.checked_add(1)?,
        })
    }
    pub(super) fn row(self, timeline: &crate::model::Timeline, row: &Message) -> Option<Target> {
        if timeline.history_epoch != self.history_epoch
            || timeline.shared_revision.checked_add(1) != Some(self.row_revision)
            || row.peer != self.peer
            || !ordinary(row)
            || timeline.waits_for(None, row.id).is_some()
        {
            return None;
        }
        Some(Target {
            scope: self.scope,
            peer: self.peer,
            id: row.id,
            pane: self.pane,
            history_epoch: self.history_epoch,
            row_revision: self.row_revision,
        })
    }
}
fn current(model: &Model, target: Target) -> Option<Target> {
    let authority = Authority::current(model, target.peer)?;
    let timeline = model.timelines.get(&target.peer)?;
    let index = timeline
        .rows
        .binary_search_by_key(&target.id.0, |row| row.id.0)
        .ok()?;
    let row = timeline.rows.get(index)?;
    authority.row(timeline, row).filter(|key| *key == target)
}
pub(super) fn begin(model: &mut Model, target: Target, ctx: &egui::Context) {
    if model.drawn[usize::from(target.pane)] != Some(target.peer)
        || !super::moderation::modal_input_allowed(ctx)
    {
        return;
    }
    let fresh = current(model, target);
    let Some(command) = model.reaction_picker.open(target, fresh) else {
        return;
    };
    model.reaction_picker.note_width(ctx.content_rect().width());
    // Existing quote remains explicitly revoked rather than silently becoming
    // ordinary text; other privacy-bearing controls cannot share this modal.
    model.text_selection.cover();
    model.typing.clear();
    super::revoke_inline_copy(ctx);
    model.commands.push(command);
    ctx.request_repaint();
}
pub(crate) fn close_model(model: &mut Model) {
    if let Some(notice) = model.reaction_picker.close() {
        model.warn(notice);
    }
}
pub(crate) fn reconcile(model: &mut Model, allowed: bool, width: f32) {
    let target = model.reaction_picker.target();
    let fresh = target
        .filter(|_| allowed && !model.reaction_picker.shrank(width))
        .and_then(|key| current(model, key));
    if let Some(notice) = model.reaction_picker.revoke(fresh) {
        model.warn(notice);
    }
}
pub(crate) fn before_event(model: &mut Model, event: &Event) {
    let Some(key) = model.reaction_picker.target() else {
        return;
    };
    // Observe the restrictive event before ingestion, even if a later
    // queued event restores the final projection without another paint.
    let denied = match event {
        Event::Repairing | Event::SyncDelayed(true) | Event::Owner(_) => true,
        Event::Auth(auth) => *auth != Auth::Authorized,
        Event::Sharing(rows) => rows
            .iter()
            .any(|(peer, closed)| *peer == key.peer && *closed),
        Event::Groups(rows) => rows.iter().any(|(peer, _)| *peer == key.peer),
        Event::HistoryReset { peer } => peer.is_none_or(|peer| peer == key.peer),
        Event::Deleted { peer, ids } => {
            peer.is_none_or(|peer| peer == key.peer) && ids.contains(&key.id)
        }
        Event::Message(row) | Event::RecoveredMessage(row) => {
            row.peer == key.peer && row.id == key.id
        }
        Event::History { peer, messages, .. } => {
            *peer == key.peer && messages.iter().any(|row| row.id == key.id)
        }
        Event::ChatRemoved { peer, .. } => *peer == key.peer,
        Event::PeerDialog { dialog, .. } => dialog.peer == key.peer && dialog.group.is_some(),
        Event::Dialogs { dialogs, .. } => dialogs
            .iter()
            .any(|d| d.peer == key.peer && d.group.is_some()),
        _ => false,
    };
    if denied || current(model, key).is_none() {
        close_model(model);
        return;
    }
    match event {
        Event::ReactionCounts { peer, id, .. } => model.reaction_picker.changed(*peer, *id),
        Event::PageReactionCounts { peer, rows } if rows.iter().any(|(id, _)| *id == key.id) => {
            model.reaction_picker.changed(*peer, key.id);
        }
        _ => (),
    }
}
pub(crate) fn opened(
    model: &mut Model,
    request: u64,
    peer: PeerId,
    id: MessageId,
    result: Result<ReactionSnapshot, Failure>,
) {
    let fresh = model
        .reaction_picker
        .target()
        .and_then(|key| current(model, key));
    model
        .reaction_picker
        .opened(fresh, request, peer, id, result);
}
pub(crate) fn finished(
    model: &mut Model,
    request: u64,
    peer: PeerId,
    id: MessageId,
    result: Result<ReactionOutcome, Failure>,
) {
    let fresh = model
        .reaction_picker
        .target()
        .and_then(|key| current(model, key));
    model
        .reaction_picker
        .finished(fresh, request, peer, id, result);
}
pub(crate) fn show_model(model: &mut Model, ctx: &egui::Context) -> Option<Command> {
    if !super::moderation::modal_input_allowed(ctx) {
        close_model(model);
        return None;
    }
    let fresh = model
        .reaction_picker
        .target()
        .and_then(|key| current(model, key));
    let effect = model.reaction_picker.show(ctx, fresh);
    if let Some(notice) = effect.notice {
        model.warn(notice);
    }
    model.reaction_picker.fence_frame(ctx);
    effect.command
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use eframe::egui::{
        Context, Event as Input, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2,
    };
    use oblique_telegram::AccountId;

    #[test]
    fn actual_history_context_menu_inspects_then_explicit_picker_reacts() {
        let ctx = Context::default();
        let mut model = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        crate::model::fixture::load(&mut model, 3, 5);
        model.ingest(model.scope, Event::Owner(PeerId(99)));
        let peer = model.primary.unwrap();
        let row = model
            .timelines
            .get_mut(&peer)
            .unwrap()
            .rows
            .back_mut()
            .unwrap();
        row.text = "Ordinary reaction target".into();
        let id = row.id;
        model.timelines.get_mut(&peer).unwrap().passive = true;
        let mut settings = crate::profile::Settings::default();
        let mut time = 0.;
        let mut draw = |m: &mut Model, events: Vec<Input>, modal: bool| {
            time += 0.05;
            let p = settings.theme.palette(false);
            let mut out = ctx.run_ui(
                RawInput {
                    focused: true,
                    time: Some(time),
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1500., 760.))),
                    ..Default::default()
                },
                |ui| {
                    p.apply(ui);
                    if modal {
                        if let Some(command) = super::show_model(m, ui.ctx()) {
                            m.commands.push(command);
                        }
                    } else {
                        super::super::render(ui, m, &mut settings, p, &mut Default::default());
                    }
                },
            );
            assert!(
                out.platform_output
                    .commands
                    .iter()
                    .all(|c| !matches!(c, egui::OutputCommand::CopyText(_)))
            );
            let labels: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Text(t) => Some((
                        t.galley.text().to_owned(),
                        crate::text_layout_bounds(t).center(),
                    )),
                    _ => None,
                })
                .collect();
            out.textures_delta.clear();
            labels
        };
        let mut labels = Vec::new();
        for _ in 0..4 {
            labels = draw(&mut model, vec![], false);
        }
        let point = |labels: &[(String, Pos2)], label: &str| {
            labels
                .iter()
                .find(|(t, _)| t == label)
                .map(|(_, p)| *p)
                .expect(label)
        };
        let body = point(&labels, "Ordinary reaction target");
        let click = |button, pressed, pos| Input::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        model.commands.clear();
        draw(
            &mut model,
            vec![
                Input::PointerMoved(body),
                click(PointerButton::Secondary, true, body),
            ],
            false,
        );
        assert!(
            model.timelines[&peer].passive,
            "right press must remain passive"
        );
        assert!(
            model
                .commands
                .iter()
                .all(|c| !matches!(c, Command::Read { .. })),
            "right press must not acknowledge history"
        );
        draw(
            &mut model,
            vec![click(PointerButton::Secondary, false, body)],
            false,
        );
        assert!(
            model.timelines[&peer].passive,
            "right release must remain passive"
        );
        assert!(
            model
                .commands
                .iter()
                .all(|c| !matches!(c, Command::Read { .. }))
        );
        let mut labels = draw(&mut model, vec![], false);
        let menu = point(&labels, "Реакция…");
        draw(
            &mut model,
            vec![
                Input::PointerMoved(menu),
                click(PointerButton::Primary, true, menu),
            ],
            false,
        );
        assert!(
            model.timelines[&peer].passive,
            "menu press must remain passive"
        );
        assert!(
            model
                .commands
                .iter()
                .all(|c| !matches!(c, Command::Read { .. }))
        );
        draw(
            &mut model,
            vec![click(PointerButton::Primary, false, menu)],
            false,
        );
        assert!(model.reaction_picker.is_open());
        assert!(model.timelines[&peer].passive);
        assert!(
            model
                .commands
                .iter()
                .all(|c| !matches!(c, Command::React { .. } | Command::Read { .. }))
        );
        let request = model
            .commands
            .iter()
            .find_map(|c| match c {
                Command::InspectReaction {
                    request,
                    scope,
                    peer: to,
                    id: target,
                    ..
                } => {
                    assert_eq!((*scope, *to, *target), (model.scope, peer, id));
                    Some(*request)
                }
                _ => None,
            })
            .expect("actual menu inspection");
        model.commands.clear();
        model.ingest(
            model.scope,
            Event::ReactionOpened {
                request,
                peer,
                id,
                result: Ok(ReactionSnapshot {
                    chips: vec![],
                    editable: true,
                }),
            },
        );
        for _ in 0..3 {
            labels = draw(&mut model, vec![], true);
        }
        let fire = labels
            .iter()
            .find(|(t, _)| t.ends_with("Огонь"))
            .map(|(_, p)| *p)
            .expect("actual fire choice");
        assert!(model.commands.is_empty());
        draw(
            &mut model,
            vec![
                Input::PointerMoved(fire),
                click(PointerButton::Primary, true, fire),
            ],
            true,
        );
        draw(
            &mut model,
            vec![click(PointerButton::Primary, false, fire)],
            true,
        );
        let ticket = match model.commands.last().unwrap() {
            Command::React {
                scope,
                peer: to,
                id: target,
                ticket,
                ..
            } => {
                assert_eq!((*scope, *to, *target), (model.scope, peer, id));
                ticket.clone()
            }
            _ => panic!("explicit reaction command required"),
        };
        assert_eq!(model.commands.len(), 1);
        assert_eq!(ticket.strong_count(), 1);
        model.ingest(
            model.scope,
            Event::Sharing(vec![(peer, true), (peer, false)]),
        );
        assert_eq!(ticket.strong_count(), 0);
        assert!(!model.reaction_picker.is_open());
        assert!(model.reaction_picker.blocking());
    }
}
