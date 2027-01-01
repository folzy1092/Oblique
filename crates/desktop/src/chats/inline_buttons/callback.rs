// SPDX-License-Identifier: GPL-3.0-or-later
//! Native ordinary bot callback gesture and scoped response. Only the exact
//! drawn current button can produce an opaque intent. No raw payload, URL
//! click, automatic repeat, clipboard or persistent history is added here.
use super::{Identity, current_keyboard, inline_copy_modal_free};
use crate::{model::Model, theme::Palette};
use eframe::egui::{self, Context, Id, Rect, Response};
use oblique_telegram::{
    Command, Event, Failure, PeerId,
    bot_callback::{Answer, Intent, IntentWitness, Key, Kind},
    inline_buttons::{Button, Keyboard},
};
use std::sync::{Arc, Weak};

#[derive(Clone)]
struct Witness {
    key: Key,
    identity: Identity,
    keyboard: Weak<Keyboard>,
    widget: Id,
    hit: Rect,
    pass: u64,
}
impl Witness {
    fn same(&self, other: &Self) -> bool {
        self.key == other.key
            && self.identity == other.identity
            && self.widget == other.widget
            && self.hit == other.hit
            && self.keyboard.ptr_eq(&other.keyboard)
    }
}

pub(in crate::chats) struct Activation {
    witness: Witness,
    intent: Intent,
}
fn press_id() -> Id {
    Id::unique("bot-callback-primary-press")
}
fn focus_id() -> Id {
    Id::unique("bot-callback-keyboard-focus")
}
fn watch_id() -> Id {
    Id::unique("bot-callback-watch")
}
fn stamp_id() -> Id {
    Id::unique("bot-callback-current-paint")
}
fn get(ctx: &Context, id: Id) -> Option<Witness> {
    ctx.data(|d| d.get_temp(id))
}
fn put(ctx: &Context, id: Id, w: Witness) {
    ctx.data_mut(|d| d.insert_temp(id, w));
}
fn clear(ctx: &Context, id: Id) {
    ctx.data_mut(|d| d.remove::<Witness>(id));
}
fn forget_gestures(ctx: &Context) {
    clear(ctx, press_id());
    clear(ctx, focus_id());
}
fn forget_all(ctx: &Context) {
    forget_gestures(ctx);
    clear(ctx, watch_id());
    clear(ctx, stamp_id());
}

pub(crate) fn raw_clear(ctx: &Context) -> bool {
    !super::super::privacy_lost(ctx)
        && !egui::Popup::is_any_open(ctx)
        && ctx.memory(|m| m.top_modal_layer().is_none())
        && ctx.input(|i| {
            i.raw.viewport_id == egui::ViewportId::ROOT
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
        })
}

/// Record only the actual rendered exact chip and admit an explicit primary
/// click whose press belonged to that same allocation. A focused keyboard
/// button may activate only from a prior current focus and fresh Enter/Space.
pub(super) fn gesture(
    response: &Response,
    hit: Rect,
    keyboard: &Arc<Keyboard>,
    button: &Button,
    identity: Identity,
    key: Key,
    can_activate: bool,
) -> Option<Activation> {
    let ctx = &response.ctx;
    if !raw_clear(ctx) || !key.valid() || !button.callback_available() {
        return None;
    }
    let now = Witness {
        key,
        identity,
        keyboard: Arc::downgrade(keyboard),
        widget: response.id,
        hit,
        pass: ctx.cumulative_pass_nr(),
    };
    if get(ctx, watch_id()).is_some_and(|old| old.same(&now)) {
        put(ctx, stamp_id(), now.clone());
    }
    if !can_activate {
        return None;
    }
    let (pressed,down,fresh_key)=ctx.input(|i|(
        i.pointer.button_pressed(egui::PointerButton::Primary) && i.pointer.interact_pos().is_some_and(|pos|hit.contains(pos)),
        i.pointer.button_down(egui::PointerButton::Primary),
        i.raw.events.iter().any(|e|matches!(e,egui::Event::Key{key:egui::Key::Enter|egui::Key::Space,pressed:true,repeat:false,modifiers,..} if *modifiers==egui::Modifiers::NONE))
        && !i.raw.events.iter().any(|e|matches!(e,egui::Event::Key{key:egui::Key::Enter|egui::Key::Space,pressed:true,repeat:true,..})),
    ));
    if (pressed && response.contains_pointer())
        || (down
            && get(ctx, press_id())
                .is_some_and(|old| old.same(&now) && old.pass.saturating_add(1) >= now.pass))
    {
        put(ctx, press_id(), now.clone());
    }
    let pointer = response.clicked_by(egui::PointerButton::Primary)
        && get(ctx, press_id())
            .is_some_and(|old| old.same(&now) && old.pass.saturating_add(1) >= now.pass);
    let keyboard_click = fresh_key
        && response.has_focus()
        && response.clicked()
        && get(ctx, focus_id()).is_some_and(|old| {
            old.same(&now) && old.pass < now.pass && old.pass.saturating_add(1) >= now.pass
        });
    if response.has_focus() {
        put(ctx, focus_id(), now.clone());
    }
    if pointer || keyboard_click {
        forget_gestures(ctx);
        Some(Activation {
            witness: now,
            intent: button.callback_intent(key)?,
        })
    } else {
        None
    }
}

fn current(m: &Model, w: &Witness) -> bool {
    let k = w.key;
    let identity = w.identity;
    if !m.online()
        || m.away
        || m.sync_delayed
        || m.held.is_some()
        || m.scope != k.scope
        || m.owner_peer() != Some(PeerId(k.owner))
        || identity.scope != k.scope
        || identity.peer != k.peer
        || identity.message != k.message
        || identity.secondary != k.secondary
        || !inline_copy_modal_free(m)
        || m.global_search.is_open()
        || m.deletion.is_some()
        || m.message_link.is_some()
        || m.links.modal_open()
        || m.contacts.people.modal_open()
        || m.cloud_draft_competing_call()
        || !super::super::may_copy(m, k.peer)
        || m.waits_for(k.peer, k.message).is_some()
        || [m.primary, m.secondary][usize::from(k.secondary)] != Some(k.peer)
        || m.drawn[usize::from(k.secondary)] != Some(k.peer)
        || !m.dialog(k.peer).is_some_and(|d| d.group.is_none())
        || !m
            .folders
            .facts(k.peer)
            .is_some_and(|f| f.kind == oblique_telegram::folder_projection::Kind::Bot)
        || !m.confirmed(k.peer, k.message)
    {
        return false;
    }
    let Some(t) = m
        .timelines
        .get(&k.peer)
        .filter(|t| t.history_epoch == identity.epoch)
    else {
        return false;
    };
    let Ok(index) = t.rows.binary_search_by_key(&k.message.0, |r| r.id.0) else {
        return false;
    };
    let Some(row) = t.rows.get(index) else {
        return false;
    };
    !row.outgoing
        && row.extra.mark == k.mark
        && current_keyboard(row, k.peer, true)
            .is_some_and(|keyboard| w.keyboard.ptr_eq(&Arc::downgrade(keyboard)))
}

struct Pending {
    request: u64,
    witness: Witness,
    selected: IntentWitness,
    lease: Option<Arc<()>>,
    reply: Option<Result<Answer, Failure>>,
}
#[derive(Default)]
pub(crate) struct Host {
    pending: Option<Pending>,
    clear_gestures: bool,
}
impl Host {
    pub(crate) fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub(crate) fn revoke(&mut self, ctx: &Context) {
        self.pending = None;
        self.clear_gestures = false;
        forget_all(ctx);
    }
    pub(crate) fn retire(&mut self) {
        self.pending = None;
        self.clear_gestures = true;
    }
    fn sync(&mut self, m: &Model, ctx: &Context, allowed: bool, painted: bool) {
        if self.clear_gestures {
            self.clear_gestures = false;
            forget_all(ctx);
        }
        if !allowed || !raw_clear(ctx) {
            self.revoke(ctx);
            return;
        }
        if self.pending.as_ref().is_some_and(|p| {
            !current(m, &p.witness)
                || (painted
                    && !get(ctx, stamp_id()).is_some_and(|now| {
                        now.same(&p.witness) && now.pass == ctx.cumulative_pass_nr()
                    }))
        }) {
            self.revoke(ctx);
        }
        if get(ctx, press_id())
            .is_some_and(|w| !current(m, &w) || w.pass.saturating_add(1) < ctx.cumulative_pass_nr())
        {
            clear(ctx, press_id());
        }
        if get(ctx, focus_id())
            .is_some_and(|w| !current(m, &w) || w.pass.saturating_add(1) < ctx.cumulative_pass_nr())
        {
            clear(ctx, focus_id());
        }
    }
    /// A sticky scope or rights loss between two ordinary events must drop
    /// the strong pending permission before a later opposite event restores it.
    pub(crate) fn before_event(&mut self, ctx: &Context, event: &Event) {
        let witness = self
            .pending
            .as_ref()
            .map(|p| p.witness.clone())
            .or_else(|| get(ctx, press_id()))
            .or_else(|| get(ctx, focus_id()));
        let peer = witness.as_ref().map(|w| w.key.peer);
        let owner = witness.as_ref().map(|w| PeerId(w.key.owner));
        let revoked = match event {
            Event::Auth(_) | Event::Repairing | Event::Qr(_) | Event::SyncDelayed(_) => true,
            Event::Owner(next) => owner.is_some_and(|known| known != *next),
            Event::NotifyDefaults(defaults) => owner.is_some() && owner != defaults.owner,
            Event::HistoryReset { peer: affected } => affected.is_none() || peer == *affected,
            Event::Sharing(rows) => rows.iter().any(|(id, closed)| Some(*id) == peer && *closed),
            Event::Groups(rows) => rows.iter().any(|(id, _)| Some(*id) == peer),
            Event::FolderMetadata(rows) => rows.iter().any(|facts| {
                Some(facts.peer) == peer
                    && facts.kind != oblique_telegram::folder_projection::Kind::Bot
            }),
            _ => false,
        };
        if revoked {
            self.revoke(ctx);
        }
    }
    fn begin(&mut self, m: &mut Model, ctx: &Context, activation: Activation, allowed: bool) {
        if self.busy() || !allowed || !raw_clear(ctx) || !current(m, &activation.witness) {
            return;
        }
        let request = m.next_edit_request();
        let lease = Arc::new(());
        let ticket = Arc::downgrade(&lease);
        put(ctx, watch_id(), activation.witness.clone());
        put(ctx, stamp_id(), activation.witness.clone());
        self.pending = Some(Pending {
            request,
            witness: activation.witness,
            selected: activation.intent.witness(),
            lease: Some(lease),
            reply: None,
        });
        m.commands.push(Command::PressBotCallback {
            request,
            intent: activation.intent,
            ticket,
        });
    }
    pub(crate) fn admits(
        &self,
        m: &Model,
        request: u64,
        intent: &Intent,
        ticket: &Weak<()>,
    ) -> bool {
        self.pending.as_ref().is_some_and(|p| {
            p.request == request
                && p.witness.key == intent.key()
                && p.selected.matches(intent)
                && p.reply.is_none()
                && p.lease
                    .as_ref()
                    .is_some_and(|lease| ticket.ptr_eq(&Arc::downgrade(lease)))
                && current(m, &p.witness)
        })
    }
    pub(crate) fn receipt(&mut self, request: u64, key: Key, result: Result<Answer, Failure>) {
        if let Some(p) = self.pending.as_mut().filter(|p| {
            p.request == request && p.witness.key == key && p.reply.is_none() && p.lease.is_some()
        }) {
            p.lease = None;
            p.reply = Some(result);
        }
    }
    fn paint(&mut self, m: &Model, ctx: &Context, p: Palette, allowed: bool) {
        self.sync(m, ctx, allowed, true);
        let Some(pending) = self.pending.as_ref() else {
            return;
        };
        let (heading, body) = match pending.reply.as_ref() {
            None => ("Запрос боту", "Ожидаем ответ…"),
            Some(Ok(answer)) if answer.kind() == Kind::Alert => ("Сообщение бота", answer.text()),
            Some(Ok(answer)) if answer.kind() == Kind::Text => ("Ответ бота", answer.text()),
            Some(Ok(answer)) if answer.kind() == Kind::OmittedAction => (
                "Ответ бота",
                "Бот вернул действие, которое Oblique не открывает.",
            ),
            Some(Ok(_)) => ("Ответ бота", "Бот ответил без текста."),
            Some(Err(_)) => (
                "Ответ не подтвержден",
                "Запрос не будет повторен автоматически.",
            ),
        };
        let mut close = false;
        egui::Window::new(heading)
            .id(Id::unique((
                "bot-callback-answer",
                pending.witness.key.scope,
                pending.request,
            )))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0., -16.))
            .show(ctx, |ui| {
                p.apply(ui);
                ui.set_max_width(360.);
                ui.add(egui::Label::new(body).wrap().selectable(false));
                if ui.button("Закрыть").clicked() {
                    close = true;
                }
            });
        if close {
            self.revoke(ctx);
        }
    }
}

pub(crate) fn sync_model(m: &mut Model, ctx: &Context, allowed: bool) {
    let mut host = std::mem::take(&mut m.bot_callback);
    host.sync(m, ctx, allowed, false);
    m.bot_callback = host;
}
pub(in crate::chats) fn begin_model(
    m: &mut Model,
    ctx: &Context,
    activation: Activation,
    allowed: bool,
) {
    let mut host = std::mem::take(&mut m.bot_callback);
    host.begin(m, ctx, activation, allowed);
    m.bot_callback = host;
}
pub(in crate::chats) fn paint_model(m: &mut Model, ctx: &Context, p: Palette, allowed: bool) {
    let mut host = std::mem::take(&mut m.bot_callback);
    host.paint(m, ctx, p, allowed);
    m.bot_callback = host;
}

#[cfg(all(test, feature = "lab"))]
mod tests;
