// SPDX-License-Identifier: GPL-3.0-or-later
//! Native controls for the scoped selection. The host supplies only current
//! visible row hits, renders the bar once in that pane, and calls `sync` before
//! routing any unrelated input (also while hidden). No send/recipient/outbox.
use super::{Current, MAX, PickerInput, Refusal, Selection, plan_edit, root_input};
use crate::{
    chats::question::{self, Click, Control, Pause},
    theme::Palette,
};
use eframe::egui::{self, Context, Response, Ui};
use oblique_telegram::MessageId;

const STALE: &str = "Выбор отменен: чат, доступ или сообщения изменились.";
const LIMIT: &str = "Не более 100 сообщений за раз.";
const CHOOSE: &str = "Выбрать получателя";
const CANCEL: &str = "Отмена";
fn reason(error: Refusal) -> &'static str {
    match error {
        Refusal::Stale => STALE,
        Refusal::NotDrawn => "Сообщение больше не видно.",
        Refusal::Unavailable => "Недоступно для пересылки.",
        Refusal::IncompleteAlbum => "Сначала загрузите весь альбом.",
        Refusal::TooMany => LIMIT,
        Refusal::Empty => "Выберите сообщения для пересылки.",
        Refusal::AlreadyFrozen => "Выбор уже подтвержден.",
        Refusal::SameFrame => "Подтвердите выбор отдельным нажатием.",
    }
}

fn fresh_activation(ctx: &Context) -> bool {
    // Raw input survives a widget consuming its key. A repeat or modified
    // send shortcut is never the explicit selection/recipient gesture.
    !ctx.input(|i| i.raw.events.iter().any(|event| matches!(event,
        egui::Event::Key { key: egui::Key::Enter | egui::Key::Space, pressed: true, repeat, modifiers, .. }
        if *repeat || modifiers.ctrl || modifiers.alt || modifiers.command)))
}
fn raw_escape(ctx: &Context) -> bool {
    ctx.input(|i| {
        i.raw.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::Escape,
                    pressed: true,
                    ..
                }
            )
        })
    })
}

/// Only selection metadata, a generic transient notice and an input fence.
#[derive(Default)]
pub(crate) struct Toolbar {
    selection: Selection,
    pause: Pause,
    acted: Option<u64>,
    notice: Option<(Refusal, f64)>,
}
impl Toolbar {
    /// Call after `sync` before host copy/send/find/navigation shortcuts. This
    /// does not block the genuine destination picker created by the adapter.
    pub(crate) fn blocking(&self) -> bool {
        self.selection.blocking()
    }
    pub(crate) fn active(&self) -> bool {
        self.selection.session.is_some()
    }
    pub(crate) fn valid_source(&self, current: Option<&Current<'_>>) -> bool {
        self.selection
            .session
            .as_ref()
            .is_none_or(|s| current.is_some_and(|c| s.valid(c)))
    }
    pub(crate) fn refusal(&self) -> Option<&'static str> {
        self.notice.map(|(notice, _)| reason(notice))
    }
    pub(crate) fn sync(&mut self, ctx: &Context, current: Option<&Current<'_>>) -> bool {
        let was_open = self.selection.session.is_some();
        let active = self.selection.sync(ctx, current);
        if was_open && !active {
            self.pause.again();
            if raw_escape(ctx) {
                self.notice = None;
            } else {
                self.warn(ctx, Refusal::Stale);
            }
        }
        if self
            .notice
            .is_some_and(|(_, until)| ctx.input(|i| i.time) > until)
        {
            self.notice = None;
        }
        active
    }
    fn warn(&mut self, ctx: &Context, refusal: Refusal) {
        self.notice = Some((refusal, ctx.input(|i| i.time) + 3.));
        ctx.request_repaint_after(std::time::Duration::from_secs(3));
    }
    fn action(&mut self, ctx: &Context) -> bool {
        let frame = ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT);
        if self.acted == Some(frame) {
            return false;
        }
        self.acted = Some(frame);
        true
    }
    /// The entry from a real row context-menu control (e.g. "Выбрать"). A
    /// hover or ordinary click on the message body is not this action.
    pub(crate) fn begin(
        &mut self,
        response: &Response,
        current: Option<&Current<'_>>,
        id: MessageId,
    ) -> bool {
        let ctx = &response.ctx;
        self.sync(ctx, current);
        if self.blocking()
            || !root_input(ctx)
            || !fresh_activation(ctx)
            || !question::pressed(response)
            || !self.action(ctx)
        {
            return false;
        }
        let Some(current) = current else {
            self.warn(ctx, Refusal::Stale);
            return false;
        };
        match self.selection.begin(ctx, current, id) {
            Ok(()) => {
                self.notice = None;
                self.pause.again();
                ctx.request_repaint();
                true
            }
            Err(error) => {
                self.warn(ctx, error);
                false
            }
        }
    }
    /// An actual checkbox for each currently drawn row, using the existing
    /// native widget style and a stable source-bound ID. It is not a bubble
    /// gesture: the caller keeps the normal row hit disabled in selection mode.
    pub(crate) fn row(
        &mut self,
        ui: &mut Ui,
        current: Option<&Current<'_>>,
        id: MessageId,
    ) -> Option<Response> {
        if !self.sync(ui.ctx(), current) {
            return None;
        }
        let current = current?;
        let row = current.row(id)?;
        if !row.drawn {
            return None;
        }
        let label = if row.message.extra.album.is_some() {
            "Выбрать альбом"
        } else {
            "Выбрать"
        };
        let session = self.selection.session.as_ref()?;
        let check = plan_edit(session, current, id);
        let mut selected = self.selection.contains(id);
        let target = session.target;
        let response = ui
            .push_id(
                (
                    "forward-selection-row",
                    target.scope,
                    target.source,
                    target.pane_epoch,
                    id.0,
                ),
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let checkbox = ui
                            .add_enabled(check.is_ok(), egui::Checkbox::new(&mut selected, label));
                        if let Err(error) = &check {
                            ui.weak(reason(*error));
                        }
                        checkbox
                    })
                    .inner
                },
            )
            .inner;
        if check.is_ok()
            && fresh_activation(ui.ctx())
            && question::click(&response, Control::Tick) == Click::Own
            && self.action(ui.ctx())
        {
            match self.selection.toggle(ui.ctx(), current, id) {
                Ok(()) => {
                    self.notice = None;
                    self.pause.again();
                    ui.ctx().request_repaint();
                }
                Err(error) => self.warn(ui.ctx(), error),
            }
        }
        Some(response)
    }
    /// One concise primary action: confirm rows and choose a recipient. The
    /// existing recipient question separately asks whether to actually send.
    /// Returns only the borrowed, unsent picker input; prepare/install it in the
    /// same root pass, not after queueing an event or another frame.
    pub(crate) fn show<'a>(
        &mut self,
        ui: &mut Ui,
        current: Option<&'a Current<'a>>,
        p: Palette,
    ) -> Option<PickerInput<'a>> {
        if !self.sync(ui.ctx(), current) {
            // No count, row IDs or source details can remain after revocation.
            if root_input(ui.ctx())
                && let Some((notice, _)) = self.notice
            {
                ui.weak(reason(notice));
            }
            return None;
        }
        let current = current?;
        self.pause.first(ui.ctx());
        let s = self.selection.session.as_ref()?;
        let ready = self.pause.ready
            && !s.frozen
            && !s.rows.is_empty()
            && ui.ctx().cumulative_frame_nr_for(egui::ViewportId::ROOT) > s.last_change;
        let count = self.selection.count();
        let notice = self.notice.map(|(notice, _)| notice);
        let (cancel, choose) = p
            .panel_frame(9)
            .corner_radius(p.round)
            .show(ui, |ui| {
                p.apply(ui);
                ui.horizontal_wrapped(|ui| {
                    ui.strong(format!("Выбрано: {count} из {MAX}"));
                    let cancel = ui.button(CANCEL);
                    let choose = ui.add_enabled(ready, egui::Button::new(CHOOSE));
                    (cancel, choose)
                })
                .inner
            })
            .inner;
        if count == MAX {
            ui.weak(LIMIT);
        }
        if !ready {
            ui.weak("Подтвердите выбор отдельным нажатием.");
        }
        if let Some(notice) = notice {
            ui.weak(reason(notice));
        }
        // Cancel wins on ambiguous input. Never let a double click on a prior
        // row become the primary action; the existing question pause has settled.
        if question::click(&cancel, Control::Cancel) == Click::Own && self.action(ui.ctx()) {
            self.selection.cancel(ui.ctx());
            self.pause.again();
            self.notice = None;
            ui.ctx().request_repaint();
            return None;
        }
        if !ready
            || !fresh_activation(ui.ctx())
            || question::accepts(&choose) != Click::Own
            || !self.action(ui.ctx())
        {
            return None;
        }
        if let Err(error) = self.selection.freeze(ui.ctx(), current) {
            self.warn(ui.ctx(), error);
            return None;
        }
        let picker = self.selection.take_for_picker(ui.ctx(), current);
        self.notice = None;
        self.pause.again();
        ui.ctx().request_repaint();
        picker
    }
}

#[cfg(test)]
mod tests;
