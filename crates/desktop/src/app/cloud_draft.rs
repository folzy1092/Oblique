// SPDX-License-Identifier: GPL-3.0-or-later
//! Native host for the explicit cloud-draft comparison. The panel and the
//! worker own their own proof/lease; the host owns visible editor admission,
//! the exact worker echo, raw input/recovery fences and the durable local CAS.
//! No automatic reads, writes, clipboard access, retries or message sending.

use super::{App, Local};
use crate::{
    cloud_draft_panel::{self as panel, Panel},
    model::Model,
    profile::cloud_draft as codec,
};
use eframe::egui::{self, Context, Ui};
use oblique_store::{DraftMark, Record};
use oblique_telegram::{
    Auth, Event, Failure, PeerId, Scope, SendOptions,
    cloud_drafts::{Body, Current, Error, Key, Outcome, Remote},
};
use zeroize::Zeroize;

/// The exact pane that painted the control, not a peer taken from a late
/// receipt. App must revoke on a route/lock/slot change before polling.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pane {
    pub(crate) peer: PeerId,
    pub(crate) secondary: bool,
}

pub(crate) use crate::model::cloud_draft::EditorProof;

/// Compute once from the actual App before drawing, and again from the App
/// immediately before doing anything with an action or receipt. The flags
/// are intentionally private; a row cannot manufacture local write authority.
#[derive(Clone, Copy)]
pub(crate) struct Gate {
    allowed: bool,
    writer_idle: bool,
}

/// Borrow only the actual host and its current App gate for native chat paint.
/// The appearance/stand render carries None and cannot do a private read.
pub(crate) struct Surface<'a> {
    pub(crate) host: &'a mut Host,
    pub(crate) gate: Gate,
}

impl App {
    pub(crate) fn cloud_draft_gate(&self, ctx: &Context) -> Gate {
        Gate {
            allowed: self.shared_history_route_allowed()
                && self.local.is_some()
                && self.settings.active == self.model.scope.account.0
                && self.model.drafts_ready
                && !self.read_error
                && !self.save_error
                && !self.photo_viewer_revoke
                && !self.chat_modal_blocking()
                && !self.self_profile.blocking()
                && !self.model.bot_callback.busy()
                && !self.model.cloud_draft_competing_call()
                && !self.model.links.modal_open()
                && !self.model.contacts.people.modal_open()
                && !self.settings.theme.streamer.on()
                && !self.unseen(ctx)
                && !self.model.away
                && !self.model.sync_delayed
                && !self.confirm_exit
                && root_input(ctx)
                // Chat shortcut handling retains only the composing widget's
                // ID across raw Preedit/Commit frames. A lingering candidate
                // must never become the local comparison body.
                && ctx.data(|d| d.get_temp::<egui::Id>(egui::Id::unique(("chat-ime", self.model.scope))).is_none())
                && self.model.online(),
            // DraftSaved is the writer's durable FIFO receipt, not save() or
            // flush() returning success. A pending empty-target snapshot may
            // contain no mark, so do not compare even if its mark looks old.
            writer_idle: self.local.is_some()
                && self.settings.active == self.model.scope.account.0
                && self.model.drafts_ready
                && !self.read_error
                && !self.save_error
                && self.draft_writes == 0
                && self.latest_draft_scope.is_none()
                && !self.model.draft_changed
                && self.save_at.is_none()
                && self.job.is_none()
                && self.pending.is_none()
                && self.protection.is_none()
                && self.shield.is_none()
                && !self.joining,
        }
    }

    pub(super) fn cloud_draft_before_poll(&mut self, ctx: &Context) {
        let mut host = std::mem::take(&mut self.cloud_draft);
        host.before_poll(self, ctx, |m, pane| m.cloud_draft_proof(pane.peer));
        self.cloud_draft = host;
    }

    pub(super) fn cloud_draft_after_poll(&mut self, ctx: &Context, drained: bool) {
        let mut host = std::mem::take(&mut self.cloud_draft);
        host.finish_ingress(
            self,
            ctx,
            drained,
            |m, pane| m.cloud_draft_proof(pane.peer),
            Model::reserve_cloud_draft_mark,
            Model::cloud_draft_bump,
        );
        self.cloud_draft = host;
    }

    pub(super) fn cloud_draft_protect_frame(&mut self, ctx: &Context) {
        let gate = self.cloud_draft_gate(ctx);
        if !gate.allowed {
            self.cloud_draft.revoke();
        }
    }

    pub(super) fn cloud_draft_frame(&mut self, ctx: &Context, covered: bool) {
        if covered {
            self.cloud_draft.revoke();
            return;
        }
        let mut host = std::mem::take(&mut self.cloud_draft);
        let proof = |m: &Model, pane: Pane| m.cloud_draft_proof(pane.peer);
        host.after_draw(self, ctx, proof);
        let work = host.perform(self, ctx, proof);
        self.cloud_draft = host;
        if self.cloud_draft.foreground() {
            crate::chats::calls::hide(&mut self.model);
        }
        let Some(work) = work else { return };
        let command = work.into_command();
        // The ordinary demo does not fabricate a cloud receipt. Actual
        // production uses the same scoped Telegram dispatcher and weak lease.
        #[cfg(test)]
        {
            self.start.let_through += 1;
        }
        self.desk.submitted(&command);
        // Native tests can observe the real registered command after the
        // actual painted control and dispatch gate, using no real account.
        #[cfg(test)]
        if let Some(commands) = &mut self.cloud_draft.test_commands {
            commands.push(command);
            return;
        }
        let result = self
            .client
            .as_ref()
            .filter(|_| !self.startup.lab)
            .ok_or(Failure::Offline)
            .and_then(|client| client.submit(self.model.scope, command));
        if result.is_err() {
            // This is the one exact pending action; a local queue refusal
            // cannot be treated as success or retried without another gesture.
            self.cloud_draft.fail_waiting();
            ctx.request_repaint();
        }
    }
}

fn root_input(ctx: &Context) -> bool {
    !crate::chats::privacy_lost(ctx)
        && ctx.memory(|m| m.top_modal_layer().is_none())
        && !egui::Popup::is_any_open(ctx)
        && ctx.input(|i| {
            i.raw.viewport_id == egui::ViewportId::ROOT
                && !i.viewport().close_requested()
                && !i.raw.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Key {
                            key: egui::Key::Escape,
                            pressed: true,
                            ..
                        } | egui::Event::WindowFocused(false)
                    )
                })
        })
}

/// Only an input-free root pass may apply a delayed comparison. UI logic
/// runs before ordinary composer paint: a raw key, paste, click or IME event
/// could otherwise overwrite a newer edit not yet applied to Model. This is
/// stricter than the gate for a deliberate on-screen panel button.
fn receipt_input(ctx: &Context) -> bool {
    root_input(ctx)
        && !ctx.input(|i| {
            i.pointer.any_down()
                || i.raw.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Text(_)
                            | egui::Event::Paste(_)
                            | egui::Event::PasteImage(_)
                            | egui::Event::Copy
                            | egui::Event::MiddleClickPaste { .. }
                            | egui::Event::Ime(_)
                            | egui::Event::Key { .. }
                            | egui::Event::PointerButton { .. }
                            | egui::Event::Touch { .. }
                            | egui::Event::Cut
                            | egui::Event::WindowFocused(_)
                    )
                })
        })
}

fn composer_input(ctx: &Context, scope: Scope, pane: Pane) -> bool {
    let id = crate::chat_keys::composer_id(scope, pane.peer);
    ctx.memory(|m| m.owns_ime_events(id) || m.has_focus(id))
        && ctx.input(|i| {
            i.raw.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Text(_)
                        | egui::Event::Paste(_)
                        | egui::Event::PasteImage(_)
                        | egui::Event::MiddleClickPaste { .. }
                        | egui::Event::Ime(_)
                        | egui::Event::Cut
                        | egui::Event::Key { pressed: true, .. }
                )
            })
        })
}

fn editor(model: &Model, pane: Pane, proof: EditorProof, gate: Gate) -> Option<(Current, Body)> {
    let peer = pane.peer;
    let owner = model.owner_peer()?.0;
    let visible = if pane.secondary {
        model.secondary
    } else {
        model.primary
    };
    let current = Current {
        key: Key {
            scope: model.scope,
            peer,
            owner,
        },
        revision: proof.revision,
        ordinary: proof.ordinary,
    };
    if !gate.allowed
        || !current.key.valid()
        || current.revision == 0
        || !current.ordinary
        || !model.online()
        || !model.drafts_ready
        || model.sync_delayed
        || model.away
        || model.held.is_some()
        || model.cloud_draft_competing_call()
        || model.links.modal_open()
        || model.contacts.people.modal_open()
        || visible != Some(peer)
        || model.drawn[usize::from(pane.secondary)] != Some(peer)
        || model.waits(peer).is_some()
        || !crate::chats::may_copy(model, peer)
        || !model.pin_peer_supported(peer)
        || !model.dialog(peer).is_some_and(|d| d.group.is_none())
        || !crate::chats::inline_copy_modal_free(model)
        || model.deletion.is_some()
        || model.message_link.is_some()
        || model.global_search.is_open()
        || model.removing(peer)
        || model.replies.contains_key(&peer)
        || model.send_options(peer) != SendOptions::default()
        || model.draft_review(peer).is_some()
        || model.text_selection.has_pending(peer)
        || model.text_selection.blocked(peer)
        || model.guard.transient(peer)
        || model.guard.pending.is_some()
        || model.send_requested.contains_key(&peer)
        || model.sends_next(peer)
        || model.resume.view.second(peer).is_some()
    {
        return None;
    }
    let text = model.composer(peer);
    if crate::paste_guard::looks_like_secret(text) {
        return None;
    }
    Some((current, Body::new(text.to_owned()).ok()?))
}

struct Intent {
    pass: u64,
    pane: Pane,
    current: Current,
    local: Body,
    action: panel::view::Action,
}

/// Adapter for the actual worker registration. The captured request and weak
/// lease are delivered exactly, never recreated from current editor state.
pub(crate) enum Work {
    Read(panel::Read),
    Write(panel::Write),
}

impl Work {
    /// Move the exact opaque worker intent and weak UI lease. Never recreate
    /// either from Model after drawing or after the queue returns.
    pub(crate) fn into_command(self) -> oblique_telegram::Command {
        let request = |request: panel::Request| oblique_telegram::CloudDraftRequest {
            serial: request.serial(),
            current: request.current,
        };
        match self {
            Self::Read(read) => oblique_telegram::Command::InspectCloudDraft {
                request: request(read.request),
                ticket: read.lease,
            },
            Self::Write(write) => oblique_telegram::Command::SaveCloudDraft {
                request: request(write.request),
                ticket: write.lease,
                upload: Some(write.upload),
            },
        }
    }
}

pub(crate) enum Receipt {
    Read(Result<Remote, Failure>),
    Write(Result<Outcome, Failure>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Expected {
    Read,
    Write,
}
struct Waiting {
    request: panel::Request,
    kind: Expected,
}
struct Received {
    request: panel::Request,
    receipt: Receipt,
}

/// Owning one panel across both chat panes. A single outstanding read/write
/// and at most one buffered receipt; a duplicate or wrong echo cannot advance
/// the phase. App calls `finish_ingress` only when the worker poll exhausted
/// its FIFO, never at the per-frame 64-event cap.
#[derive(Default)]
pub(crate) struct Host {
    panel: Panel,
    pane: Option<Pane>,
    pane_width: Option<f32>,
    intent: Option<Intent>,
    waiting: Option<Waiting>,
    received: Option<Received>,
    identity: Option<(Scope, i64)>,
    identity_conflict: bool,
    comparison_seen: Option<(Current, u64, f64)>,
    #[cfg(test)]
    test_commands: Option<Vec<oblique_telegram::Command>>,
}

impl Host {
    pub(super) fn foreground(&self) -> bool {
        self.pane.is_some() || self.intent.is_some() || self.waiting.is_some()
    }

    pub(crate) fn revoke(&mut self) {
        self.panel.close();
        self.pane = None;
        self.pane_width = None;
        self.intent = None;
        self.waiting = None;
        self.received = None;
        self.comparison_seen = None;
    }

    pub(crate) fn reset_identity(&mut self) {
        self.revoke();
        self.identity = None;
        self.identity_conflict = false;
    }

    fn owner(&mut self, scope: Scope, owner: Option<PeerId>) {
        if self.identity.is_some_and(|(old, _)| old != scope) {
            self.reset_identity();
        }
        let Some(owner) = owner.map(|p| p.0) else {
            self.revoke();
            return;
        };
        if owner <= 0 || self.identity.is_some_and(|(_, old)| old != owner) {
            self.revoke();
            self.identity_conflict = true;
        }
        self.identity = Some((scope, owner));
    }

    /// Invalidation before processing model events (including during a single
    /// batch where a later event restores the final projection). Old body and
    /// leases are retired immediately, not at the next visible paint.
    pub(crate) fn before_event(&mut self, scope: Scope, event: &Event) {
        match event {
            Event::Auth(auth) if *auth != Auth::Authorized => self.reset_identity(),
            Event::Auth(_) | Event::Repairing | Event::Qr(_) | Event::SyncDelayed(_) => {
                self.revoke()
            }
            Event::Owner(owner) => self.owner(scope, Some(*owner)),
            Event::NotifyDefaults(defaults) => self.owner(scope, defaults.owner),
            Event::IncomingCall(Some(hint))
                if self.identity.is_some_and(|(current_scope, owner)| {
                    current_scope == scope
                        && crate::model::cloud_draft::actionable_call(hint, scope, owner)
                }) =>
            {
                self.revoke();
            }
            _ => {}
        }
        let Some(peer) = self.pane.map(|p| p.peer) else {
            return;
        };
        let changed = match event {
            Event::HistoryReset { peer: affected } => affected.is_none_or(|p| p == peer),
            Event::Sharing(rows) => rows.iter().any(|(p, _)| *p == peer),
            Event::Groups(rows) => rows.iter().any(|(p, _)| *p == peer),
            Event::PeerDialog { dialog, .. } => dialog.peer == peer,
            Event::Dialogs { dialogs, .. } => dialogs.iter().any(|d| d.peer == peer),
            Event::ChatRemoved { peer: p, .. }
            | Event::Pending { peer: p, .. }
            | Event::SendFailed { peer: p, .. }
            | Event::Sent { peer: p, .. }
            | Event::ScheduleAccepted { peer: p, .. } => *p == peer,
            _ => false,
        };
        if changed {
            self.revoke();
        }
    }

    pub(crate) fn hint(&mut self, key: Key) {
        if self.identity != Some((key.scope, key.owner))
            || self.pane.is_none_or(|pane| pane.peer != key.peer)
        {
            return;
        }
        self.panel.remote_changed(key);
        if self
            .waiting
            .as_ref()
            .is_some_and(|w| w.request.current.key == key)
        {
            self.waiting = None;
            self.received = None;
        }
        self.comparison_seen = None;
    }

    fn reconcile(
        &mut self,
        model: &Model,
        ctx: &Context,
        gate: Gate,
        proof: impl Fn(&Model, Pane) -> EditorProof,
    ) {
        self.owner(model.scope, model.owner_peer());
        let Some(pane) = self.pane else {
            return;
        };
        let width = ctx.content_rect().width();
        let geometry = width.is_finite()
            && self
                .pane_width
                .is_none_or(|old| !pane.secondary || width >= old - 0.5);
        let Some((current, local)) =
            (!self.identity_conflict && geometry && !composer_input(ctx, model.scope, pane))
                .then(|| editor(model, pane, proof(model, pane), gate))
                .flatten()
        else {
            self.revoke();
            return;
        };
        self.panel.reconcile(Some(current));
        if self
            .waiting
            .as_ref()
            .is_some_and(|w| w.request.current != current)
        {
            self.waiting = None;
            self.received = None;
            self.comparison_seen = None;
        }
        if self.intent.as_ref().is_some_and(|i| i.current != current) {
            self.intent = None;
        }
        if self.panel.status(current, &local) == panel::Status::Closed
            && self.waiting.is_none()
            && self.intent.is_none()
        {
            self.pane = None;
            self.pane_width = None;
            self.comparison_seen = None;
        }
    }

    /// Call again after actual chat paint, when Model.drawn represents this
    /// frame rather than the previous one. A collapsed/replaced pane must
    /// retire the comparison even if it did not draw a control.
    pub(crate) fn after_draw(
        &mut self,
        app: &App,
        ctx: &Context,
        proof: impl Fn(&Model, Pane) -> EditorProof,
    ) {
        self.reconcile(&app.model, ctx, app.cloud_draft_gate(ctx), proof);
    }

    /// Call before polling worker events even in a logic-only frame. A raw
    /// interaction in a pending phase makes a later result unprovable. Never
    /// hold that result until the owner stops editing; a new explicit gesture
    /// is the recovery path.
    pub(crate) fn before_poll(
        &mut self,
        app: &App,
        ctx: &Context,
        proof: impl Fn(&Model, Pane) -> EditorProof,
    ) {
        self.reconcile(&app.model, ctx, app.cloud_draft_gate(ctx), proof);
        if self.waiting.is_some() && !receipt_input(ctx) {
            self.fail_waiting();
        }
    }

    fn fail_waiting(&mut self) {
        if let Some(wait) = self.waiting.take() {
            self.panel.failure(wait.request, wait.request.current);
        }
        self.received = None;
        self.intent = None;
        self.comparison_seen = None;
    }

    /// Called only by the actual composer pane, with the freshly recomputed
    /// editor proof and actual App gate. Action is captured with its source
    /// text/revision; there is no dispatch in paint and at most one intent.
    pub(crate) fn draw(
        &mut self,
        ui: &mut Ui,
        model: &Model,
        pane: Pane,
        proof: EditorProof,
        gate: Gate,
    ) {
        self.owner(model.scope, model.owner_peer());
        if self.identity_conflict || self.pane.is_some_and(|old| old != pane) {
            return;
        }
        let Some((current, local)) = editor(model, pane, proof, gate) else {
            if self.pane == Some(pane) {
                self.revoke();
            }
            return;
        };
        self.panel.reconcile(Some(current));
        let status = self.panel.status(current, &local);
        let ctx = ui.ctx().clone();
        let frame = ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT);
        let time = ctx.input(|i| i.time);
        let settled = if matches!(status, panel::Status::Compare(_)) {
            let seen = self
                .comparison_seen
                .filter(|(old, _, _)| *old == current)
                .unwrap_or((current, frame, time));
            self.comparison_seen = Some(seen);
            let settled = frame > seen.1 && time - seen.2 >= 0.5;
            if !settled {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            settled
        } else {
            self.comparison_seen = None;
            false
        };
        // The panel itself can resize history, which may enqueue an anchor-
        // only local snapshot. Keep the exact comparison visible while that
        // FIFO settles; disable new actions and never defer a local CAS.
        let writer_idle = gate.writer_idle && !model.draft_changed;
        let mut action = panel::view::draw_ready(
            ui,
            &self.panel,
            current,
            &local,
            writer_idle,
            writer_idle && settled,
        );
        let unintentional = ctx.input(|i| {
            i.raw.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key {
                        key: egui::Key::Enter | egui::Key::Space,
                        pressed: true,
                        repeat,
                        modifiers,
                        ..
                    } if *repeat || *modifiers != egui::Modifiers::NONE
                )
            })
        });
        if matches!(
            action,
            Some(panel::view::Action::KeepLocal | panel::view::Action::UseCloud)
        ) && (!settled || unintentional)
        {
            action = None;
        }
        if action == Some(panel::view::Action::Close) {
            self.revoke();
            return;
        }
        if let Some(action) = action
            && self.intent.is_none()
        {
            self.intent = Some(Intent {
                pass: ctx.cumulative_pass_nr(),
                pane,
                current,
                local,
                action,
            });
        }
    }

    /// The host maps this only to scoped InspectCloudDraft/SaveCloudDraft.
    /// A rejected local queue submission must call `receive` with the exact
    /// captured request and a scoped failure, not retry it.
    pub(crate) fn perform(
        &mut self,
        app: &App,
        ctx: &Context,
        proof: impl Fn(&Model, Pane) -> EditorProof,
    ) -> Option<Work> {
        let intent = self.intent.take()?;
        if self.waiting.is_some() || intent.pass != ctx.cumulative_pass_nr() {
            return None;
        }
        if !app.cloud_draft_gate(ctx).writer_idle {
            // A view-only write may have appeared after paint. No action
            // crosses the queue until the next deliberate, enabled gesture.
            return None;
        }
        self.owner(app.model.scope, app.model.owner_peer());
        if self.identity_conflict {
            return None;
        }
        let Some((current, local)) = editor(
            &app.model,
            intent.pane,
            proof(&app.model, intent.pane),
            app.cloud_draft_gate(ctx),
        ) else {
            self.revoke();
            return None;
        };
        if current != intent.current || local != intent.local || !root_input(ctx) {
            self.revoke();
            return None;
        }
        let width = ctx.content_rect().width();
        if !width.is_finite() {
            self.revoke();
            return None;
        }
        self.pane = Some(intent.pane);
        self.pane_width = Some(width);
        self.waiting = None;
        self.received = None;
        self.comparison_seen = None;
        let work = match intent.action {
            panel::view::Action::Inspect => self.panel.open(current, &local).map(Work::Read),
            panel::view::Action::UseCloud => self.panel.use_cloud(current, &local).map(Work::Read),
            panel::view::Action::KeepLocal => {
                self.panel.keep_local(current, &local).map(Work::Write)
            }
            panel::view::Action::Close => {
                self.revoke();
                return None;
            }
        }
        .ok()?;
        let (request, kind) = match &work {
            Work::Read(read) => (read.request, Expected::Read),
            Work::Write(write) => (write.request, Expected::Write),
        };
        self.waiting = Some(Waiting { request, kind });
        Some(work)
    }

    /// Worker event fields are captured by value, not taken from the mutable
    /// current model. A matching duplicate makes this observation uncertain.
    pub(crate) fn receive(&mut self, serial: u64, current: Current, receipt: Receipt) {
        let request = panel::Request::from_worker(serial, current);
        let kind = match &receipt {
            Receipt::Read(_) => Expected::Read,
            Receipt::Write(_) => Expected::Write,
        };
        if !self
            .waiting
            .as_ref()
            .is_some_and(|w| w.request == request && w.kind == kind)
        {
            return;
        }
        if self.received.is_some() {
            self.fail_waiting();
            return;
        }
        self.received = Some(Received { request, receipt });
    }

    /// Call only after processing all accepted worker events and all local
    /// writer receipts in this ingress pass. `drained` means actual Ok(None)
    /// from the current client, not hitting a bounded event loop or error.
    /// Reservation uses Model's same per-peer DraftVersion and an ID newer than
    /// every previous draft mark. `applied` advances actual model revision.
    pub(crate) fn finish_ingress(
        &mut self,
        app: &mut App,
        ctx: &Context,
        drained: bool,
        proof: impl Fn(&Model, Pane) -> EditorProof,
        reserve: impl FnOnce(&mut Model, Current) -> Result<(u64, DraftMark), oblique_store::Error>,
        applied: impl FnOnce(&mut Model),
    ) {
        self.reconcile(&app.model, ctx, app.cloud_draft_gate(ctx), &proof);
        if self.received.is_none() {
            return;
        }
        if !drained || !receipt_input(ctx) {
            self.fail_waiting();
            return;
        }
        let Some(Received { request, receipt }) = self.received.take() else {
            return;
        };
        let Some(pane) = self.pane else {
            self.revoke();
            return;
        };
        let Some((current, local)) = editor(
            &app.model,
            pane,
            proof(&app.model, pane),
            app.cloud_draft_gate(ctx),
        ) else {
            self.revoke();
            return;
        };
        if request.current != current
            || !self.waiting.as_ref().is_some_and(|w| w.request == request)
        {
            self.revoke();
            return;
        }
        self.waiting = None;
        match receipt {
            Receipt::Read(Ok(remote)) if !crate::paste_guard::looks_like_secret(remote.text()) => {
                self.panel.observed(
                    request,
                    current,
                    &local,
                    remote,
                    |bound, expected, cloud| {
                        durable_apply(
                            app,
                            ctx,
                            Apply {
                                pane,
                                bound,
                                expected,
                                cloud,
                            },
                            proof,
                            reserve,
                            applied,
                        )
                    },
                );
            }
            Receipt::Write(Ok(outcome)) => self.panel.uploaded(request, current, &local, outcome),
            Receipt::Read(_) | Receipt::Write(_) => self.panel.failure(request, current),
        }
        ctx.request_repaint();
    }
}

fn codec_error(error: codec::Error) -> Error {
    match error {
        codec::Error::Invalid => Error::Invalid,
        codec::Error::Stale => Error::Stale,
        codec::Error::Changed => Error::Changed,
        codec::Error::Storage(_) => Error::Denied,
    }
}

struct Apply<'a> {
    pane: Pane,
    bound: Current,
    expected: &'a Body,
    cloud: &'a str,
}

/// Synchronous, one-shot conditional write using the native encrypted store
/// and codec, only after the actual FIFO writer receipts drained. No save
/// queue, outbox, send, snapshot restore or unrelated peer rewrite here.
fn durable_apply(
    app: &mut App,
    ctx: &Context,
    apply: Apply<'_>,
    proof: impl Fn(&Model, Pane) -> EditorProof,
    reserve: impl FnOnce(&mut Model, Current) -> Result<(u64, DraftMark), oblique_store::Error>,
    applied: impl FnOnce(&mut Model),
) -> Result<(), Error> {
    let Apply {
        pane,
        bound,
        expected,
        cloud,
    } = apply;
    if !receipt_input(ctx) {
        return Err(Error::Stale);
    }
    if !app.cloud_draft_gate(ctx).writer_idle {
        return Err(Error::Denied);
    }
    let fresh = || {
        editor(
            &app.model,
            pane,
            proof(&app.model, pane),
            app.cloud_draft_gate(ctx),
        )
    };
    let (current, actual) = fresh().ok_or(Error::Stale)?;
    if current != bound || &actual != expected {
        return Err(Error::Changed);
    }
    let (mark_request, mark) = reserve(&mut app.model, current).map_err(|_| Error::Denied)?;
    let context = codec::Context {
        scope: bound.key.scope,
        peer: pane.peer,
        owner: bound.key.owner,
        revision: bound.revision,
        mark_request,
        ordinary: bound.ordinary,
    };
    let (after, actual) = editor(
        &app.model,
        pane,
        proof(&app.model, pane),
        app.cloud_draft_gate(ctx),
    )
    .ok_or(Error::Stale)?;
    if after != bound || &actual != expected || !app.cloud_draft_gate(ctx).writer_idle {
        return Err(Error::Stale);
    }
    let store = app
        .local
        .as_ref()
        .map(|local: &Local| local.store.clone())
        .ok_or(Error::Denied)?;
    let loaded = store
        .read(Record::Drafts(context.scope.account.0))
        .map_err(|_| Error::Denied)?;
    let change = codec::prepare(
        context,
        context,
        expected.text(),
        actual.text(),
        cloud,
        loaded,
    )
    .map_err(codec_error)?;
    let (latest, actual) = editor(
        &app.model,
        pane,
        proof(&app.model, pane),
        app.cloud_draft_gate(ctx),
    )
    .ok_or(Error::Stale)?;
    if latest != bound || !receipt_input(ctx) || !app.cloud_draft_gate(ctx).writer_idle {
        return Err(Error::Stale);
    }
    let change = change.take(context, actual.text()).map_err(codec_error)?;
    if change.context() != context {
        return Err(Error::Stale);
    }
    let saved = store
        .compare_write_draft_record(
            context.scope.account.0,
            context.owner,
            pane.peer.0,
            &mark,
            change.expected(),
            change.replacement(),
        )
        .map_err(|_| Error::Denied)?;
    if !saved {
        return Err(Error::Changed);
    }
    // Only the durable receipt can change the editor. The native codec already
    // preserved every unrelated record entry, cursor and paired draft.
    if let Some(mut old) = app.model.drafts.remove(&pane.peer.0) {
        old.zeroize();
    }
    if !cloud.is_empty() {
        app.model.drafts.insert(pane.peer.0, cloud.to_owned());
    }
    let end = cloud.chars().count();
    app.model
        .resume
        .view
        .set_cursor(pane.peer, (!cloud.is_empty()).then_some(end));
    if let Some(timeline) = app.model.timelines.get_mut(&pane.peer) {
        timeline.restore_cursor = Some(end);
    }
    let id = crate::chat_keys::composer_id(bound.key.scope, pane.peer);
    let mut state = egui::text_edit::TextEditState::default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(end),
        )));
    state.store(ctx, id);
    applied(&mut app.model);
    Ok(())
}

#[cfg(test)]
mod tests;
