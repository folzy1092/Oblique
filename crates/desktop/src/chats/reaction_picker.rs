// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit ordinary direct reaction picker. No network request is built
//! without a current admitted draw/row witness and a deliberate action.
//! The parent supplies an exact scope/pane/history/row revision; this panel
//! never infers permissions from a cached count or a retained message.
use eframe::egui;
use oblique_telegram::{Command, Failure, MessageId, PeerId, ReactionIntent, ReactionOutcome,
    ReactionSnapshot, Scope, ORDINARY_REACTIONS};
use std::sync::{Arc, atomic::{AtomicU64, Ordering}};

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
        self.scope.account.0 > 0 && self.scope.generation > 0 && self.peer.0 > 0
            && self.id.0 > 0 && self.pane < 2 && self.row_revision > 0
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
}

/// Current must be None immediately on privacy, focus, route or row loss.
/// The owner must call revoke at every such event, even without a paint.
impl Picker {
    pub(crate) fn target(&self) -> Option<Target> {
        self.panel.as_ref().map(|panel| panel.target)
    }

    pub(crate) fn is_open(&self) -> bool { self.panel.is_some() }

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
        (panel.status == Status::Sending).then_some(UNKNOWN)
    }

    /// Explicit row menu or chip action: open only for this actual drawn row.
    /// No implicit reaction is sent from a hover, old count, or opening.
    pub(crate) fn open(&mut self, target: Target, current: Option<Target>) -> Option<Command> {
        if self.panel.is_some() || !target.valid() || current != Some(target) {
            return None;
        }
        let mut panel = Panel {
            target, ticket: Arc::new(()), pending: None,
            status: Status::Loading, snapshot: None,
        };
        let command = panel.inspect()?;
        self.panel = Some(panel);
        Some(command)
    }

    /// A check is explicit, never enqueued by a receipt or a repaint.
    pub(crate) fn refresh(&mut self, current: Option<Target>) -> Option<Command> {
        self.revoke(current);
        let panel = self.panel.as_mut()?;
        if panel.pending.is_some() { return None; }
        panel.ticket = Arc::new(());
        panel.snapshot = None;
        panel.inspect()
    }

    /// Only a readable exact checked snapshot can generate a toggle.
    /// At the ordinary limit of one it replaces the previous selection.
    pub(crate) fn choose(&mut self, current: Option<Target>, emoji: &str) -> Option<Command> {
        self.revoke(current);
        let panel = self.panel.as_mut()?;
        if panel.pending.is_some() || panel.status != Status::Ready { return None; }
        let snapshot = panel.snapshot.as_ref().filter(|s| s.editable)?;
        let intent = ReactionIntent::new(&snapshot.own(), emoji)?;
        let request = next()?;
        panel.pending = Some(request);
        panel.status = Status::Sending;
        Some(Command::React {
            request, scope: panel.target.scope, peer: panel.target.peer, id: panel.target.id,
            intent, ticket: Arc::downgrade(&panel.ticket),
        })
    }

    /// Called after model's scope and current row/route/privacy checks.
    pub(crate) fn opened(&mut self, current: Option<Target>, request: u64, peer: PeerId,
                        id: MessageId, result: Result<ReactionSnapshot, Failure>) {
        self.revoke(current);
        let Some(panel) = self.panel.as_mut().filter(|p| p.pending == Some(request)
            && p.status == Status::Loading && p.target.peer == peer && p.target.id == id) else { return; };
        panel.pending = None;
        match result {
            Ok(snapshot) if valid_snapshot(&snapshot) => {
                panel.status = if snapshot.editable { Status::Ready } else { Status::Unavailable };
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
    pub(crate) fn finished(&mut self, current: Option<Target>, request: u64, peer: PeerId,
                          id: MessageId, result: Result<ReactionOutcome, Failure>) {
        self.revoke(current);
        let Some(panel) = self.panel.as_mut().filter(|p| p.pending == Some(request)
            && p.status == Status::Sending && p.target.peer == peer && p.target.id == id) else { return; };
        panel.pending = None;
        panel.snapshot = None;
        match result {
            Ok(ReactionOutcome::Confirmed { snapshot, date }) if date > 0 && valid_snapshot(&snapshot) && snapshot.editable => {
                panel.snapshot = Some(snapshot);
                panel.status = Status::Confirmed;
            }
            Ok(ReactionOutcome::Changed(snapshot)) if valid_snapshot(&snapshot) => {
                panel.snapshot = Some(snapshot);
                panel.status = Status::Changed;
            }
            Ok(ReactionOutcome::AlreadySet) => panel.status = Status::AlreadySet,
            Ok(ReactionOutcome::Unconfirmed) => panel.status = Status::Unknown,
            Err(Failure::Denied | Failure::Unsupported | Failure::Input | Failure::FloodWait(_) | Failure::Stale | Failure::Changed) => {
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
        let Some(panel) = self.panel.as_mut().filter(|p| p.target.peer == peer && p.target.id == id) else { return; };
        if panel.status == Status::Ready {
            panel.ticket = Arc::new(());
            panel.snapshot = None;
            panel.status = Status::Changed;
        }
    }

    /// The caller fences all background input, supplies the current target
    /// from the actual displayed pane, and calls this only in the modal layer.
    /// Returns at most one explicit command; a repaint never sends anything.
    pub(crate) fn show(&mut self, ctx: &egui::Context, current: Option<Target>) -> Effect {
        let notice = self.revoke(current);
        let Some(panel) = self.panel.as_ref() else { return Effect { command: None, notice }; };
        let mut action = None;
        let repeat = ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { repeat: true, .. })));
        let dialog = egui::Modal::new(egui::Id::new(("ordinary-reaction-picker", panel.target.scope,
            panel.target.peer, panel.target.id.0, panel.target.pane))).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 48.).clamp(180., 380.));
            action = draw(ui, panel, repeat);
        });
        if dialog.should_close() || matches!(action, Some(Action::Close)) {
            return Effect { command: None, notice: self.close() };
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
    REQUEST.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1)).ok()
}

impl Panel {
    fn inspect(&mut self) -> Option<Command> {
        let request = next()?;
        self.pending = Some(request);
        self.status = Status::Loading;
        Some(Command::InspectReaction {
            request, scope: self.target.scope, peer: self.target.peer, id: self.target.id,
            ticket: Arc::downgrade(&self.ticket),
        })
    }
}

fn valid_snapshot(snapshot: &ReactionSnapshot) -> bool {
    snapshot.chips.len() <= ORDINARY_REACTIONS.len()
        && snapshot.chips.iter().enumerate().all(|(i, &(emoji,count,_))| {
            ORDINARY_REACTIONS.contains(&emoji) && (1..=2).contains(&count)
                && !snapshot.chips[..i].iter().any(|&(other,_,_)| other == emoji)
        })
}

fn label(emoji: &str) -> &'static str {
    match emoji {
        "👍" => "Нравится", "👎" => "Не нравится", "❤️" => "Сердце", "🔥" => "Огонь",
        "🥰" => "Восторг", "👏" => "Браво", "😁" => "Улыбка", "🤔" => "Думаю", _ => "",
    }
}

#[derive(Clone, Copy)]
enum Action { Choose(&'static str), Refresh, Close }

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
    if panel.pending.is_some() { ui.spinner(); }
    let mut action = None;
    if let Some(snapshot) = panel.snapshot.as_ref() {
        let own = snapshot.own();
        let editable = panel.status == Status::Ready && snapshot.editable;
        if !snapshot.editable { ui.weak("Состав реакций поддерживается не полностью."); }
        ui.horizontal_wrapped(|ui| {
            for &emoji in ORDINARY_REACTIONS {
                let mine = own.contains(&emoji);
                let count = snapshot.chips.iter().find(|&&(key,_,_)| key == emoji).map_or(0, |&(_,n,_)| n);
                let glyph = emoji.trim_end_matches('\u{fe0f}');
                let show_emoji = ui.fonts_mut(|fonts| fonts.has_glyphs(&egui::FontId::proportional(17.), glyph));
                let text = if show_emoji { format!("{glyph} {}", label(emoji)) } else { label(emoji).to_owned() };
                let text = if count > 0 { format!("{text} · {count}") } else { text };
                let enabled = editable && ReactionIntent::new(&own, emoji).is_some();
                let response = ui.add_enabled(enabled, egui::Button::selectable(mine, text).min_size(egui::vec2(44., 30.)));
                if response.clicked() && !repeat && action.is_none() { action = Some(Action::Choose(emoji)); }
            }
        });
    }
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(panel.pending.is_none(), egui::Button::new("Проверить")).clicked() && !repeat {
            action = Some(Action::Refresh);
        }
        if ui.button("Закрыть").clicked() { action = Some(Action::Close); }
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::AccountId;

    fn target() -> Target {
        Target { scope: Scope{account:AccountId(2),generation:3}, peer:PeerId(6),id:MessageId(8),
            pane:0, history_epoch:1,row_revision:2 }
    }

    fn snapshot() -> ReactionSnapshot { ReactionSnapshot { chips: vec![("👍",1,true)], editable:true } }

    fn setup() -> (Picker, u64, std::sync::Weak<()>) {
        let mut picker = Picker::default();
        let Command::InspectReaction{request,ref ticket,..} = picker.open(target(),Some(target())).unwrap() else { panic!() };
        (picker,request,ticket.clone())
    }

    #[test]
    fn exact_current_row_and_scope_open_explicitly() {
        let t=target();
        let mut p=Picker::default();
        assert!(p.open(t,None).is_none());
        assert!(p.open(t,Some(Target{pane:1,..t})).is_none());
        let (mut p,request,lease)=setup();
        assert_eq!(lease.strong_count(),1);
        assert!(p.open(t,Some(t)).is_none());
        p.opened(Some(t),request+1,t.peer,t.id,Ok(snapshot()));
        assert!(p.choose(Some(t),"🔥").is_none());
        p.opened(Some(t),request,t.peer,t.id,Ok(snapshot()));
        let r=p.choose(Some(t),"🔥").unwrap();
        assert!(matches!(r,Command::React{scope,peer,id,ref ticket,..}
            if scope == t.scope && peer == t.peer && id == t.id && ticket.ptr_eq(&lease)));
        assert!(p.choose(Some(t),"👏").is_none());
    }

    #[test]
    fn unknown_never_automatically_retries_and_refresh_changes_lease() {
        let t=target();
        let (mut p,request,lease)=setup();
        p.opened(Some(t),request,t.peer,t.id,Ok(snapshot()));
        let Command::React{request, ..}=p.choose(Some(t),"👍").unwrap() else { panic!() };
        p.finished(Some(t),request,t.peer,t.id,Ok(ReactionOutcome::Unconfirmed));
        assert!(p.choose(Some(t),"👍").is_none());
        let Command::InspectReaction{request:next,ref ticket,..}=p.refresh(Some(t)).unwrap() else { panic!() };
        assert_eq!(lease.strong_count(),0);
        assert_ne!(request,next);
        assert!(!ticket.ptr_eq(&lease));
        assert!(p.refresh(Some(t)).is_none());
    }

    #[test]
    fn stale_focus_scope_row_and_receipts_never_restore_panel() {
        let t=target();
        for changed in [None,Some(Target{scope:Scope{generation:4,..t.scope},..t}),
            Some(Target{history_epoch:3,..t}),Some(Target{row_revision:4,..t}),Some(Target{pane:1,..t})] {
            let (mut p,request,lease)=setup();
            p.revoke(changed);
            p.opened(Some(t),request,t.peer,t.id,Ok(snapshot()));
            assert!(!p.is_open());
            assert_eq!(lease.strong_count(),0);
            assert!(p.choose(Some(t),"🔥").is_none());
        }
    }

    #[test]
    fn independent_update_consumes_ready_lease_and_cancel_sends_no_command() {
        let t=target();
        let (mut p,request,lease)=setup();
        p.opened(Some(t),request,t.peer,t.id,Ok(snapshot()));
        p.changed(t.peer,MessageId(99));
        assert_eq!(lease.strong_count(),1);
        p.changed(t.peer,t.id);
        assert_eq!(lease.strong_count(),0);
        assert!(p.choose(Some(t),"🔥").is_none());
        assert!(p.close().is_none());
    }

    #[test]
    fn no_optimistic_counts_and_success_needs_new_check() {
        let t=target();
        let (mut p,request,_)=setup();
        p.opened(Some(t),request,t.peer,t.id,Ok(snapshot()));
        let Command::React{request,..}=p.choose(Some(t),"🔥").unwrap() else { panic!() };
        assert_eq!(p.panel.as_ref().unwrap().snapshot.as_ref().unwrap().own(),vec!["👍"]);
        let next=ReactionSnapshot{chips:vec![("🔥",1,true)],editable:true};
        p.finished(Some(t),request,t.peer,t.id,Ok(ReactionOutcome::Confirmed{snapshot:next,date:1}));
        assert_eq!(p.panel.as_ref().unwrap().snapshot.as_ref().unwrap().own(),vec!["🔥"]);
        assert!(p.choose(Some(t),"🔥").is_none());
        assert!(p.refresh(Some(t)).is_some());
    }

    #[test]
    fn close_during_write_warns_neutrally_and_drops_ticket() {
        let t=target();
        let (mut p,request,lease)=setup();
        p.opened(Some(t),request,t.peer,t.id,Ok(snapshot()));
        let _=p.choose(Some(t),"🔥").unwrap();
        assert_eq!(p.close(),Some(UNKNOWN));
        assert_eq!(lease.strong_count(),0);
    }
    #[test]
    fn native_modal_pointer_action_is_explicit_and_never_optimistic() {
        use egui::{Context, Event, PointerButton, Pos2, RawInput, Rect, Shape};
        let ctx = Context::default();
        let t = target();
        let (mut picker, request, _) = setup();
        picker.opened(Some(t), request, t.peer, t.id, Ok(snapshot()));
        fn frame(ctx: &Context, picker: &mut Picker, events: Vec<Event>) -> (Option<Command>, Option<Rect>) {
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(360.,480.))),
                focused: true, events, ..Default::default() };
            let mut effect = None;
            let output = ctx.run_ui(input, |_| { effect = Some(picker.show(ctx, Some(target()))); });
            let bounds = output.shapes.iter().find_map(|s| match &s.shape {
                Shape::Text(text) if text.galley.text().contains("Огонь") => Some(crate::text_layout_bounds(text)),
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
        let click = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() };
        assert!(frame(&ctx, &mut picker, vec![Event::PointerMoved(pos)]).0.is_none());
        assert!(frame(&ctx, &mut picker, vec![click(true)]).0.is_none());
        assert!(matches!(frame(&ctx, &mut picker, vec![click(false)]).0, Some(Command::React{..})));
        assert_eq!(picker.panel.as_ref().unwrap().snapshot.as_ref().unwrap().own(), vec!["👍"]);
        assert!(frame(&ctx, &mut picker, vec![click(true),click(false)]).0.is_none());
    }

}
