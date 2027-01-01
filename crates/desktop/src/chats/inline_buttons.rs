// SPDX-License-Identifier: GPL-3.0-or-later
//! Inline button labels with bounded passive inspection and an explicitly gated ordinary callback.
//! The caller owns authorization, visible row identity, and row hit folding.
//! Nothing here sends a command or opens a URL. An explicitly chosen, current
//! secondary context menu may copy exact ordinary UTF-8 callback text locally.
use crate::theme::Palette;
use eframe::egui::{self, FontId, Galley, Id, Pos2, Rect, Sense, Ui, pos2, vec2};
use oblique_telegram::{
    GroupAction, GroupInfo, GroupKind, Message, MessageId, PeerId, Scope,
    inline_buttons::{Button, CallbackCopyKind, Effect, Keyboard},
};
use std::sync::{Arc, Weak};

pub(crate) mod callback;

const GAP: f32 = 3.;
const HEIGHT: f32 = 28.;
const MIN_WIDTH: f32 = 42.;

/// Only proven normal chats. Unknown/protected/withdrawn group rights, topics
/// and communities are not inferred from the message markup.
pub(super) fn allowed_chat(peer: PeerId, group: Option<&GroupInfo>) -> bool {
    match group {
        None => peer.0 > 0,
        Some(GroupInfo::Active(g)) => {
            !g.protected
                && !g.community
                && g.role.is_some()
                && matches!(
                    g.kind,
                    GroupKind::Group
                        | GroupKind::Supergroup
                        | GroupKind::Broadcast
                        | GroupKind::Gigagroup
                )
                && [&g.personal, &g.defaults]
                    .into_iter()
                    .flatten()
                    .all(|l| !l.actions.contains(&GroupAction::ViewMessages))
        }
        _ => false,
    }
}

pub(super) fn current_keyboard(
    row: &Message,
    peer: PeerId,
    allowed: bool,
) -> Option<&Arc<Keyboard>> {
    (allowed
        && row.peer == peer
        && row.id.0 > 0
        && row.date > 0
        && !row.extra.protected
        && row.extra.expires.is_none()
        && !row.extra.scheduled
        && !row.extra.marks.has_spoiler()
        && !row.extra.kind.withheld())
    .then_some(row.extra.inline.as_ref())
    .flatten()
}

fn description(effect: &Effect) -> String {
    match effect {
        Effect::WebLink { target, .. } => format!("Суффикс домена: {target}\nПолный адрес скрыт"),
        Effect::HiddenLink => "Ссылка скрыта: нестандартный или чувствительный адрес".into(),
        Effect::CallbackCommand(command) => format!("Запрос боту: {command}"),
        Effect::HiddenCallback => "Запрос боту: значение скрыто".into(),
        Effect::Authorization => "Авторизация: данные скрыты".into(),
        Effect::MiniApp => "Мини-приложение: адрес скрыт".into(),
        Effect::InlineQuery => "Встроенный поиск бота".into(),
        Effect::Copy => "Копирование текста: значение скрыто".into(),
        Effect::Game => "Запуск игры".into(),
        Effect::Payment => "Оплата".into(),
        Effect::UserProfile => "Открытие профиля".into(),
        Effect::Disabled => "Недоступная кнопка".into(),
    }
}

/// Menu leases keep only weak identity and widget IDs, never callback text.
/// The Arc allocation stays distinct even when a row is edited/replaced.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Identity {
    pub scope: Scope,
    pub peer: PeerId,
    pub secondary: bool,
    pub epoch: u64,
    pub message: MessageId,
}

#[derive(Clone)]
struct CopyLease {
    widget: Id,
    identity: Identity,
    keyboard: Weak<Keyboard>,
    seen: u64,
}
impl CopyLease {
    fn matches(&self, widget: Id, keyboard: &Arc<Keyboard>) -> bool {
        self.widget == widget && self.keyboard.ptr_eq(&Arc::downgrade(keyboard))
    }
}
fn menu_key() -> Id {
    Id::unique("inline-copy-menu-lease")
}
fn press_key() -> Id {
    Id::unique("inline-copy-right-press")
}
fn lease(ctx: &egui::Context, key: Id) -> Option<CopyLease> {
    ctx.data(|d| d.get_temp(key))
}
fn remember(ctx: &egui::Context, key: Id, lease: CopyLease) {
    ctx.data_mut(|d| d.insert_temp(key, lease));
}
fn forget(ctx: &egui::Context, key: Id) {
    ctx.data_mut(|d| d.remove::<CopyLease>(key));
}
fn close_copy(ctx: &egui::Context) {
    if let Some(l) = lease(ctx, menu_key()) {
        egui::Popup::close_id(ctx, l.widget.with("popup"));
    }
    forget(ctx, menu_key());
}

/// May be called from App::logic even when eframe does not paint.
pub(crate) fn revoke_inline_copy(ctx: &egui::Context) {
    close_copy(ctx);
    forget(ctx, press_key());
}

pub(crate) fn inline_copy_modal_free(model: &crate::model::Model) -> bool {
    !model.split_pick
        && model.change.is_none()
        && model.details.is_none()
        && model.save_document.is_none()
        && model.forward.is_none()
        && !model.forward_selection.blocking()
        && model.shot.is_none()
        && model.poll.is_none()
        && !super::moderation::blocking(model)
        && !model.reaction_picker.blocking()
        && model.removal.is_none()
        && model.guard.pending.is_none()
}

fn still_current(model: &crate::model::Model, l: &CopyLease, require_drawn: bool) -> bool {
    let k = l.identity;
    let pane = if k.secondary {
        model.secondary
    } else {
        model.primary
    };
    if model.scope != k.scope
        || pane != Some(k.peer)
        || (require_drawn && model.drawn[usize::from(k.secondary)] != Some(k.peer))
        || model.waits_for(k.peer, k.message).is_some()
        || !super::may_copy(model, k.peer)
        || !model
            .dialog(k.peer)
            .is_some_and(|d| allowed_chat(k.peer, d.group.as_deref()))
    {
        return false;
    }
    let Some(t) = model
        .timelines
        .get(&k.peer)
        .filter(|t| t.history_epoch == k.epoch)
    else {
        return false;
    };
    let Ok(index) = t.rows.binary_search_by_key(&k.message.0, |r| r.id.0) else {
        return false;
    };
    t.rows
        .get(index)
        .and_then(|r| current_keyboard(r, k.peer, true))
        .is_some_and(|keyboard| l.keyboard.ptr_eq(&Arc::downgrade(keyboard)))
}

/// Recheck current row/scope/rights even on logic-only worker updates.
pub(crate) fn reconcile_inline_copy(
    ctx: &egui::Context,
    model: &crate::model::Model,
    require_drawn: bool,
) {
    if !model.online() || !inline_copy_modal_free(model) {
        revoke_inline_copy(ctx);
        return;
    }
    if lease(ctx, menu_key()).is_some_and(|l| {
        !still_current(model, &l, require_drawn)
            || !egui::Popup::is_id_open(ctx, l.widget.with("popup"))
    }) {
        close_copy(ctx);
    }
    if lease(ctx, press_key()).is_some_and(|l| !still_current(model, &l, require_drawn)) {
        forget(ctx, press_key());
    }
}

/// Observe restrictions before model ingestion, including multiple opposite
/// sharing/group facts in one event. Later reopening cannot resurrect a lease.
pub(crate) fn inline_copy_before_event(ctx: &egui::Context, event: &oblique_telegram::Event) {
    let denies = |l: CopyLease| match event {
        oblique_telegram::Event::Repairing => true,
        oblique_telegram::Event::Auth(auth) => *auth != oblique_telegram::Auth::Authorized,
        oblique_telegram::Event::Sharing(rows) => rows
            .iter()
            .any(|(peer, closed)| *peer == l.identity.peer && *closed),
        oblique_telegram::Event::Groups(rows) => rows
            .iter()
            .any(|(peer, info)| *peer == l.identity.peer && !allowed_chat(*peer, Some(info))),
        _ => false,
    };
    if lease(ctx, menu_key()).is_some_and(denies) || lease(ctx, press_key()).is_some_and(denies) {
        revoke_inline_copy(ctx);
    }
}

#[cfg(all(test, feature = "lab"))]
pub(crate) fn inline_copy_pending(ctx: &egui::Context) -> bool {
    lease(ctx, menu_key()).is_some() || lease(ctx, press_key()).is_some()
}

/// A render-pass guard closes a menu on any absent current row, route,
/// authorization, streamer, raw focus or viewport loss. It never keeps
/// a strong reference or callback text between frames.
pub(super) struct CopyFrame {
    ctx: egui::Context,
    pass: u64,
}
impl CopyFrame {
    pub(super) fn begin(ctx: &egui::Context, allowed: bool) -> Self {
        let pass = ctx.cumulative_pass_nr();
        if !allowed
            || lease(ctx, menu_key()).is_some_and(|l| {
                l.seen.saturating_add(1) < pass
                    || l.keyboard.strong_count() == 0
                    || !egui::Popup::is_id_open(ctx, l.widget.with("popup"))
            })
        {
            close_copy(ctx);
        }
        if !allowed
            || lease(ctx, press_key())
                .is_some_and(|l| l.seen.saturating_add(1) < pass || l.keyboard.strong_count() == 0)
        {
            forget(ctx, press_key());
        }
        Self {
            ctx: ctx.clone(),
            pass,
        }
    }
}
impl Drop for CopyFrame {
    fn drop(&mut self) {
        if lease(&self.ctx, menu_key()).is_some_and(|l| {
            l.seen != self.pass || !egui::Popup::is_id_open(&self.ctx, l.widget.with("popup"))
        }) {
            close_copy(&self.ctx);
        }
        if lease(&self.ctx, press_key()).is_some_and(|l| l.seen != self.pass)
            || self
                .ctx
                .input(|i| !i.pointer.button_down(egui::PointerButton::Secondary))
        {
            forget(&self.ctx, press_key());
        }
    }
}

fn copy_context(
    response: &egui::Response,
    keyboard: &Arc<Keyboard>,
    button: &Button,
    hit: Rect,
    identity: Identity,
) {
    let kind = button.callback_copy_kind();
    if kind == CallbackCopyKind::None {
        return;
    }
    let ctx = &response.ctx;
    let pass = ctx.cumulative_pass_nr();
    let (pressed, down) = ctx.input(|i| {
        (
            i.pointer.button_pressed(egui::PointerButton::Secondary)
                && i.pointer
                    .interact_pos()
                    .is_some_and(|pos| hit.contains(pos)),
            i.pointer.button_down(egui::PointerButton::Secondary),
        )
    });
    if pressed && response.contains_pointer() && !egui::Popup::is_any_open(ctx) {
        remember(
            ctx,
            press_key(),
            CopyLease {
                widget: response.id,
                identity,
                keyboard: Arc::downgrade(keyboard),
                seen: pass,
            },
        );
    } else if down
        && let Some(mut l) = lease(ctx, press_key()).filter(|l| l.matches(response.id, keyboard))
    {
        l.seen = pass;
        remember(ctx, press_key(), l);
    }
    let right_release = response.clicked_by(egui::PointerButton::Secondary)
        && lease(ctx, press_key()).is_some_and(|l| l.matches(response.id, keyboard));
    let opening = right_release && !egui::Popup::is_any_open(ctx);
    if opening {
        forget(ctx, press_key());
        remember(
            ctx,
            menu_key(),
            CopyLease {
                widget: response.id,
                identity,
                keyboard: Arc::downgrade(keyboard),
                seen: pass,
            },
        );
    }
    let Some(mut l) = lease(ctx, menu_key()).filter(|l| l.matches(response.id, keyboard)) else {
        return;
    };
    if !opening && !egui::Popup::is_id_open(ctx, response.id.with("popup")) {
        close_copy(ctx);
        return;
    }
    l.seen = pass;
    remember(ctx, menu_key(), l);
    response.context_menu(|ui| {
        if kind == CallbackCopyKind::Unsupported {
            ui.add_enabled(
                false,
                egui::Button::new("Callback недоступен: не текст UTF-8"),
            );
        } else if ui.button("Скопировать callback").clicked()
            && !super::privacy_lost(ui.ctx())
            && lease(ui.ctx(), menu_key()).is_some_and(|l| l.matches(response.id, keyboard))
            && let Some(text) = button.callback_copy_text()
        {
            ui.ctx().copy_text(text.to_owned());
            ui.close();
            close_copy(ui.ctx());
        }
    });
}

struct Chip {
    rect: Rect,
    text: Arc<Galley>,
    row: usize,
    column: usize,
}

pub(super) struct Strip {
    chips: Vec<Chip>,
    pub(super) height: f32,
    partial: bool,
    width: f32,
}

/// Admission is distinct from painting the current watched button.
pub(super) struct CallbackGate {
    pub key: oblique_telegram::bot_callback::Key,
    pub admit: bool,
}

/// Geometry and scoped widget identity for one actual current history row.
pub(super) struct Placement {
    pub origin: Pos2,
    pub visible: Rect,
    pub id: Id,
    pub identity: Identity,
}

impl Strip {
    /// Measure from the same existing message bubble width; wrap only if a
    /// server row cannot fit the compact width. Layout holds glyphs and local
    /// indices only, never URL/callback payloads. Parent must use the current
    /// row keyboard at paint time, not one captured in a prior layout pass.
    pub(super) fn layout(ui: &Ui, keyboard: &Keyboard, width: f32, p: Palette) -> Option<Self> {
        if !width.is_finite() || width < MIN_WIDTH {
            return None;
        }
        let max_columns = ((width + GAP) / (MIN_WIDTH + GAP)).floor().max(1.) as usize;
        let mut chips = Vec::new();
        let mut y = GAP;
        for (row, buttons) in keyboard.rows().iter().enumerate() {
            for (chunk, values) in buttons.chunks(max_columns).enumerate() {
                let w =
                    (width - GAP * (values.len().saturating_sub(1) as f32)) / values.len() as f32;
                for (i, button) in values.iter().enumerate() {
                    let rect = Rect::from_min_size(pos2(i as f32 * (w + GAP), y), vec2(w, HEIGHT));
                    let text = ui.painter().layout_no_wrap(
                        button.label().to_owned(),
                        FontId::proportional(13.),
                        p.text,
                    );
                    chips.push(Chip {
                        rect,
                        text,
                        row,
                        column: chunk * max_columns + i,
                    });
                }
                y += HEIGHT + GAP;
            }
        }
        let partial = keyboard.partial();
        (!chips.is_empty()).then_some(Self {
            chips,
            height: y + if partial { 18. } else { 0. },
            partial,
            width,
        })
    }

    /// The caller must pass the currently admitted keyboard of the exact
    /// visible peer/message/scope, verified after raw focus/lock/streamer/
    /// access restrictions. IDs must include account generation, pane and row.
    /// No tooltip or label paint is permitted when the witness is absent.
    #[cfg(all(test, feature = "lab"))]
    pub(super) fn paint(
        &self,
        ui: &Ui,
        keyboard: Option<&Arc<Keyboard>>,
        placement: Placement,
        p: Palette,
        inspect: bool,
    ) {
        let _ = self.paint_with_callback(ui, keyboard, placement, p, inspect, None);
    }

    pub(super) fn paint_with_callback(
        &self,
        ui: &Ui,
        keyboard: Option<&Arc<Keyboard>>,
        placement: Placement,
        p: Palette,
        inspect: bool,
        callback_gate: Option<CallbackGate>,
    ) -> Option<callback::Activation> {
        let keyboard = keyboard?;
        let callback_key = callback_gate.as_ref().map(|gate| gate.key);
        let can_activate = callback_gate.is_some_and(|gate| gate.admit);
        let mut activation = None;
        let Placement {
            origin,
            visible,
            id,
            identity,
        } = placement;
        let painter = ui.painter_at(visible);
        for chip in &self.chips {
            let Some(button) = keyboard
                .rows()
                .get(chip.row)
                .and_then(|row| row.get(chip.column))
            else {
                continue;
            };
            let rect = chip.rect.translate(origin.to_vec2());
            let hit = rect.intersect(visible);
            if !hit.is_positive() || chip.text.text() != button.label() {
                continue;
            }
            painter.rect_filled(rect, p.round.min(9), p.high);
            let text_area = rect.shrink2(vec2(5., 2.)).intersect(visible);
            if text_area.is_positive() {
                let text = chip.text.clone();
                let x = rect.center().x - text.size().x / 2.;
                let y = rect.center().y - text.size().y / 2.;
                ui.painter_at(text_area)
                    .galley(pos2(x.max(text_area.left()), y), text, p.text);
            }
            // Passive secondary copy/hover stays independent of explicit
            // ordinary verified bot activation. No other action is executable.
            if !inspect {
                continue;
            }
            let actionable = callback_key.is_some() && button.callback_available();
            let response = ui.interact(
                hit,
                id.with((chip.row, chip.column)),
                if button.callback_copy_kind() == CallbackCopyKind::None && !actionable {
                    Sense::focusable_noninteractive()
                } else {
                    Sense::click()
                },
            );
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    if actionable {
                        egui::Role::Button
                    } else {
                        egui::Role::Label
                    },
                    !actionable || can_activate,
                    button.label(),
                )
            });
            #[cfg(test)]
            if button.label() == "Открыть" {
                ui.ctx().data_mut(|data| {
                    data.insert_temp(Id::unique("inline-test-focus"), response.id)
                });
            }
            copy_context(&response, keyboard, button, hit, identity);
            if let Some(key) = callback_key
                && let Some(chosen) = callback::gesture(
                    &response,
                    hit,
                    keyboard,
                    button,
                    identity,
                    key,
                    can_activate && activation.is_none(),
                )
            {
                activation = Some(chosen);
            }
            let focused = response.has_focus();
            let hovered = response.hovered()
                && ui.input(|i| i.pointer.hover_pos().is_some_and(|pos| hit.contains(pos)));
            if (hovered || focused) && !egui::Popup::is_any_open(ui.ctx()) {
                let tip = description(button.effect());
                let tip = if actionable {
                    format!(
                        "{tip}\n{}",
                        if can_activate {
                            "Запросить ответ бота"
                        } else {
                            "Ожидается ответ бота"
                        }
                    )
                } else {
                    format!("{tip}\nДействие пока недоступно")
                };
                // Render only from this frame's witness; no persistent app
                // tooltip string or target is retained.
                if focused {
                    response.show_tooltip_text(tip);
                } else {
                    response.on_hover_text(tip);
                }
            }
        }
        if self.partial && keyboard.partial() {
            let top = origin.y + self.height - 18.;
            let label_rect =
                Rect::from_min_size(pos2(origin.x, top), vec2(self.width, 18.)).intersect(visible);
            ui.painter_at(label_rect).text(
                pos2(origin.x, top),
                egui::Align2::LEFT_TOP,
                "Часть кнопок не показана",
                FontId::proportional(11.),
                p.muted,
            );
        }
        activation
    }

    /// The history uses this to consume passive pointer presses without
    /// selection/read receipts underneath the inspection surface.
    pub(super) fn pressed(&self, ui: &Ui, origin: Pos2, visible: Rect) -> bool {
        ui.input(|i| {
            i.pointer.any_pressed()
                && !i
                    .events
                    .iter()
                    .any(|e| matches!(e, egui::Event::MouseWheel { .. }))
                && i.pointer.interact_pos().is_some_and(|pos| {
                    visible.contains(pos)
                        && self
                            .chips
                            .iter()
                            .any(|c| c.rect.translate(origin.to_vec2()).contains(pos))
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn descriptions_do_not_invent_underlying_requests() {
        assert_eq!(
            description(&Effect::CallbackCommand("menu:next".into())),
            "Запрос боту: menu:next"
        );
        assert_eq!(
            description(&Effect::Authorization),
            "Авторизация: данные скрыты"
        );
        assert_eq!(
            description(&Effect::MiniApp),
            "Мини-приложение: адрес скрыт"
        );
        assert_eq!(
            description(&Effect::WebLink {
                target: "example.test".into(),
                redacted: true
            }),
            "Суффикс домена: example.test\nПолный адрес скрыт"
        );
    }

    #[cfg(feature = "lab")]
    #[test]
    fn real_history_hover_inspects_without_activating_and_revokes() {
        use crate::{
            model::{Model, fixture},
            profile::Settings,
        };
        use eframe::egui::{Context, Event, RawInput, Shape};
        use oblique_telegram::{AccountId, MessageId, Scope};
        let ctx = Context::default();
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 3, 6);
        let peer = PeerId(1);
        let t = m.timelines.get_mut(&peer).unwrap();
        let row = t.rows.back_mut().unwrap();
        let target = row.id;
        row.extra.inline = Some(Arc::new(Keyboard::lab()));
        row.byline.end = oblique_telegram::RowEnd::Buttons;
        t.passive = true;
        let mut settings = Settings::default();
        let mut time = 0.;
        let mut draw =
            |m: &mut Model, settings: &mut Settings, events: Vec<Event>, focused: bool| {
                time += 1.;
                let p = settings.theme.palette(false);
                let mut out = ctx.run_ui(
                    RawInput {
                        focused,
                        time: Some(time),
                        events,
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1500., 760.))),
                        ..Default::default()
                    },
                    |ui| {
                        p.apply(ui);
                        crate::chats::render(ui, m, settings, p, &mut Default::default());
                    },
                );
                assert!(
                    out.platform_output.commands.is_empty(),
                    "inspection must not copy/open anything"
                );
                let labels: Vec<_> = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        Shape::Text(t) => {
                            Some((t.galley.text().to_owned(), t.pos + t.galley.size() / 2.))
                        }
                        _ => None,
                    })
                    .collect();
                out.textures_delta.clear();
                labels
            };
        let mut labels = Vec::new();
        for _ in 0..3 {
            labels = draw(&mut m, &mut settings, vec![], true);
        }
        let pos = labels
            .iter()
            .find(|(t, _)| t == "Открыть")
            .expect("real history rendered inline label")
            .1;
        let _ = draw(&mut m, &mut settings, vec![Event::PointerMoved(pos)], true);
        let mut tooltip = false;
        for _ in 0..3 {
            let got = draw(&mut m, &mut settings, vec![], true);
            tooltip |= got.iter().any(|(t, _)| t.contains("example.test"));
        }
        assert!(tooltip, "real hover reveals destination");
        assert!(
            m.timelines.get(&peer).unwrap().passive,
            "hover is not a read action"
        );
        // Real pointer press/release and keyboard activation through the
        // actual focusable inspection widget must never send a command.
        m.commands.clear();
        for pressed in [true, false] {
            let _ = draw(
                &mut m,
                &mut settings,
                vec![Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
                true,
            );
        }
        let focus = ctx
            .data(|data| data.get_temp::<Id>(Id::unique("inline-test-focus")))
            .expect("inline widget id");
        ctx.memory_mut(|mem| mem.request_focus(focus));
        let _ = draw(&mut m, &mut settings, vec![], true);
        assert!(ctx.memory(|mem| mem.has_focus(focus)));
        for key in [egui::Key::Enter, egui::Key::Space] {
            for pressed in [true, false] {
                let _ = draw(
                    &mut m,
                    &mut settings,
                    vec![Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    true,
                );
            }
        }
        assert!(m.commands.iter().all(|c| !matches!(
            c,
            oblique_telegram::Command::Send { .. }
                | oblique_telegram::Command::Read { .. }
                | oblique_telegram::Command::CopyMessageLink { .. }
                | oblique_telegram::Command::Typing(_)
        )));
        assert!(m.timelines.get(&peer).unwrap().passive);
        let labels = draw(
            &mut m,
            &mut settings,
            vec![Event::WindowFocused(false)],
            false,
        );
        assert!(!labels.iter().any(|(t, _)| t.contains("example.test")));
        settings.theme.streamer.set(crate::streamer::MODE, true);
        let labels = draw(
            &mut m,
            &mut settings,
            vec![Event::WindowFocused(true)],
            true,
        );
        assert!(
            !labels
                .iter()
                .any(|(t, _)| t == "Открыть" || t.contains("example.test"))
        );
        settings.theme.streamer.set(crate::streamer::MODE, false);
        let index = m.dialogs.iter().position(|d| d.peer == peer).unwrap();
        m.dialogs[index].group = Some(Arc::new(oblique_telegram::GroupInfo::Active(
            oblique_telegram::GroupDetails {
                kind: GroupKind::Group,
                members: Some(3),
                role: Some(oblique_telegram::GroupRole::Member),
                protected: false,
                admin: Box::new([]),
                personal: Some(oblique_telegram::Limits {
                    actions: Box::new([GroupAction::ViewMessages]),
                    until_date: 0,
                }),
                defaults: None,
                community: false,
            },
        )));
        let labels = draw(&mut m, &mut settings, vec![], true);
        assert!(
            !labels
                .iter()
                .any(|(t, _)| t == "Открыть" || t.contains("example.test"))
        );
        m.dialogs[index].group = None;
        let row = m
            .timelines
            .get_mut(&peer)
            .unwrap()
            .rows
            .iter_mut()
            .find(|r| r.id == target)
            .unwrap();
        row.extra.protected = true;
        assert!(current_keyboard(row, peer, true).is_none());
        let labels = draw(&mut m, &mut settings, vec![], true);
        assert!(
            !labels
                .iter()
                .any(|(t, _)| t == "Открыть" || t.contains("example.test"))
        );
        assert_ne!(target, MessageId(0));
    }

    #[cfg(feature = "lab")]
    #[test]
    fn right_click_explicitly_copies_exact_callback_and_stale_menu_dies() {
        use crate::{
            model::{Model, fixture},
            profile::Settings,
        };
        use eframe::egui::{Context, Event, OutputCommand, RawInput, Shape};
        use oblique_telegram::{AccountId, Scope};
        let ctx = Context::default();
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 3, 6);
        let peer = PeerId(1);
        let t = m.timelines.get_mut(&peer).unwrap();
        let row = t.rows.back_mut().unwrap();
        let target = row.id;
        row.extra.inline = Some(Arc::new(Keyboard::lab()));
        row.byline.end = oblique_telegram::RowEnd::Buttons;
        t.passive = true;
        let mut settings = Settings::default();
        let mut time = 0.;
        let mut draw = |m: &mut Model, settings: &mut Settings, events: Vec<Event>| {
            // A real click must release within egui's 0.8 s threshold.
            time += 0.05;
            let p = settings.theme.palette(false);
            let mut out = ctx.run_ui(
                RawInput {
                    focused: true,
                    time: Some(time),
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1500., 760.))),
                    ..Default::default()
                },
                |ui| {
                    p.apply(ui);
                    crate::chats::render(ui, m, settings, p, &mut Default::default());
                },
            );
            let copies: Vec<_> = out
                .platform_output
                .commands
                .drain(..)
                .map(|command| match command {
                    OutputCommand::CopyText(text) => text,
                    _ => panic!("unexpected output operation"),
                })
                .collect();
            let labels: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Text(t) => {
                        Some((t.galley.text().to_owned(), t.pos + t.galley.size() / 2.))
                    }
                    _ => None,
                })
                .collect();
            out.textures_delta.clear();
            (labels, copies)
        };
        let mut labels = Vec::new();
        for _ in 0..3 {
            let frame = draw(&mut m, &mut settings, vec![]);
            assert!(frame.1.is_empty());
            labels = frame.0;
        }
        let pos = labels
            .iter()
            .find(|(t, _)| t == "Далее")
            .expect("inline callback label")
            .1;
        let input = |button, pressed, pos| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = draw(&mut m, &mut settings, vec![Event::PointerMoved(pos)]);
        for _ in 0..14 {
            let frame = draw(&mut m, &mut settings, vec![]);
            assert!(frame.0.iter().all(|(t, _)| !t.contains("confirm:123")));
            assert!(frame.1.is_empty());
        }
        let frame = draw(&mut m, &mut settings, vec![]);
        assert!(frame.0.iter().all(|(t, _)| !t.contains("confirm:123")));
        assert!(frame.1.is_empty());
        // Ordinary click never copies or executes a callback.
        for pressed in [true, false] {
            assert!(
                draw(
                    &mut m,
                    &mut settings,
                    vec![input(egui::PointerButton::Primary, pressed, pos)]
                )
                .1
                .is_empty()
            );
        }
        m.commands.clear();
        // Right click merely opens the menu. Actual selection is a separate click.
        for pressed in [true, false] {
            assert!(
                draw(
                    &mut m,
                    &mut settings,
                    vec![input(egui::PointerButton::Secondary, pressed, pos)]
                )
                .1
                .is_empty()
            );
        }
        assert!(lease(&ctx, menu_key()).is_some());
        let frame = draw(&mut m, &mut settings, vec![]);
        assert!(frame.1.is_empty());
        let menu = frame
            .0
            .iter()
            .find(|(t, _)| t == "Скопировать callback")
            .expect("actual menu item")
            .1;
        let _ = draw(&mut m, &mut settings, vec![Event::PointerMoved(menu)]);
        assert!(
            draw(
                &mut m,
                &mut settings,
                vec![input(egui::PointerButton::Primary, true, menu)]
            )
            .1
            .is_empty()
        );
        assert_eq!(
            draw(
                &mut m,
                &mut settings,
                vec![input(egui::PointerButton::Primary, false, menu)]
            )
            .1,
            ["confirm:123"]
        );
        assert!(m.commands.iter().all(|c| !matches!(
            c,
            oblique_telegram::Command::Send { .. }
                | oblique_telegram::Command::Read { .. }
                | oblique_telegram::Command::CopyMessageLink { .. }
                | oblique_telegram::Command::Typing(_)
        )));
        assert!(m.timelines.get(&peer).unwrap().passive);
        assert!(lease(&ctx, menu_key()).is_none());

        // Re-opening then replacing even an identical-looking row invalidates
        // the weak identity; the old context menu cannot copy the new payload.
        let _ = draw(&mut m, &mut settings, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            assert!(
                draw(
                    &mut m,
                    &mut settings,
                    vec![input(egui::PointerButton::Secondary, pressed, pos)]
                )
                .1
                .is_empty()
            );
        }
        assert!(lease(&ctx, menu_key()).is_some());
        m.timelines
            .get_mut(&peer)
            .unwrap()
            .rows
            .iter_mut()
            .find(|r| r.id == target)
            .unwrap()
            .extra
            .inline = Some(Arc::new(Keyboard::lab()));
        let frame = draw(&mut m, &mut settings, vec![]);
        assert!(frame.1.is_empty() && lease(&ctx, menu_key()).is_none());
        assert!(frame.0.iter().all(|(t, _)| t != "Скопировать callback"));

        // Permission revocation also destroys a live menu before copy.
        let _ = draw(&mut m, &mut settings, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            assert!(
                draw(
                    &mut m,
                    &mut settings,
                    vec![input(egui::PointerButton::Secondary, pressed, pos)]
                )
                .1
                .is_empty()
            );
        }
        assert!(lease(&ctx, menu_key()).is_some());
        settings.theme.streamer.set(crate::streamer::MODE, true);
        let frame = draw(&mut m, &mut settings, vec![]);
        assert!(frame.1.is_empty() && lease(&ctx, menu_key()).is_none());
        assert!(frame.0.iter().all(|(t, _)| t != "Скопировать callback"));
    }

    #[cfg(feature = "lab")]
    #[test]
    fn layout_is_bounded_and_absent_witness_paints_nothing() {
        let ctx = egui::Context::default();
        let k = Keyboard::lab();
        let p = crate::theme::Theme::default().palette(false);
        for width in [60., 200.] {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(360., 480.))),
                    ..Default::default()
                },
                |ui| {
                    let strip = Strip::layout(ui, &k, width, p).unwrap();
                    assert_eq!(strip.chips.len(), 2);
                    assert!(
                        strip
                            .chips
                            .iter()
                            .all(|c| c.rect.right() <= width + 0.001 && c.rect.left() >= 0.)
                    );
                    assert!(strip.height <= 2. * (HEIGHT + GAP) + GAP);
                    strip.paint(
                        ui,
                        None,
                        Placement {
                            origin: Pos2::ZERO,
                            visible: Rect::from_min_size(Pos2::ZERO, vec2(width, 100.)),
                            id: Id::unique("fixture"),
                            identity: Identity {
                                scope: Scope {
                                    account: oblique_telegram::AccountId(1),
                                    generation: 1,
                                },
                                peer: PeerId(1),
                                secondary: false,
                                epoch: 1,
                                message: MessageId(1),
                            },
                        },
                        p,
                        false,
                    );
                },
            );
            assert!(!out.shapes.iter().any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().contains("Открыть") || t.galley.text().contains("Далее"))));
            out.textures_delta.clear();
        }
    }
}
