// SPDX-License-Identifier: GPL-3.0-or-later
//! What the questions before something is deleted have in common: they wait for
//! a deliberate answer, and the same events of the program end them.
use super::{deletion, removal};
use crate::{
    model::{Model, short_line},
    streamer::Hide,
    theme::Palette,
};
use eframe::egui::{
    self, Button, Context, Event, Id, Key, ModalResponse, PointerButton, Response, RichText, Ui,
};
use oblique_telegram::{Scope, contact_projection::blank};
use std::{sync::Arc, time::Duration};

/// Long enough for the second click of a double click on the menu item, and to
/// see what the question is about.
const SETTLE: f64 = 0.5;

/// How long a question has been on the screen.
#[derive(Default)]
pub(super) struct Pause {
    opened: Option<f64>,
    pub(super) ready: bool,
}

impl Pause {
    /// Call it once in every frame. Whether this is the first one.
    pub(super) fn first(&mut self, ctx: &Context) -> bool {
        let (now, held) = ctx.input(|i| {
            let keys = i.key_down(Key::Enter) || i.key_down(Key::Space);
            (i.time, keys || i.pointer.any_down())
        });
        let first = self.opened.is_none();
        self.ready |= !held && now - *self.opened.get_or_insert(now) >= SETTLE;
        if !self.ready {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        first
    }

    /// The question waits as if it had just appeared.
    pub(super) fn again(&mut self) {
        *self = Self::default();
    }
}

/// A request which was confirmed and waits for its answer.
pub(super) struct Sent {
    pub(super) request: u64,
    /// The only strong one. The worker stops when it is gone.
    pub(super) ticket: Option<Arc<()>>,
    pub(super) hidden: bool,
}

impl Sent {
    pub(super) fn new(request: u64, ticket: Arc<()>) -> Self {
        Self {
            request,
            ticket: Some(ticket),
            hidden: false,
        }
    }

    pub(super) fn withdraw(&mut self) {
        self.ticket = None;
        self.hidden = true;
    }
}

pub(super) fn dialog(
    ctx: &Context,
    id: Id,
    p: Palette,
    add: impl FnOnce(&mut Ui),
) -> ModalResponse<()> {
    // The system can have another theme than Oblique.
    let frame = egui::Frame::new()
        .fill(p.surface)
        .corner_radius(p.round)
        .inner_margin(14);
    egui::Modal::new(id).frame(frame).show(ctx, |ui| {
        p.apply(ui);
        ui.set_width((ctx.content_rect().width() - 64.).clamp(210., 396.));
        add(ui);
    })
}

/// The account and the chat which the question is about.
pub(super) fn name(ui: &mut Ui, scope: Scope, title: &str, hide: Hide) {
    let title = match short_line(title, 60) {
        title if title.chars().all(blank) => "Без имени".into(),
        title => title,
    };
    let account = scope.account.0;
    ui.strong(format!("Аккаунт №{account} · {}", hide.name(&title)));
}

/// Whether the person closes the message about such a request.
pub(super) fn waiting(ui: &mut Ui) -> bool {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label("Ждём ответа Telegram.");
    });
    ui.label("Закрытие этого сообщения не отменит запрос.");
    ui.button("Закрыть").clicked()
}

/// What the input of one frame means for one control of a question.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Click {
    No,
    Own,
    /// Nobody can say what was meant.
    Unclear,
}

/// egui gives every click of a frame to whatever is below the pointer at its
/// end, and every key to whatever has the focus then. When the window is busy
/// for a moment, one frame can hold a click and the way to another button.
pub(super) fn click(response: &Response) -> Click {
    let (mut here, mut elsewhere) = ([false; 2], false);
    let (mut fresh, mut repeated, mut other) = (false, false, false);
    response.ctx.input(|i| {
        for event in &i.events {
            match *event {
                Event::PointerButton { pos, pressed, .. } => {
                    if response.interact_rect.contains(pos) {
                        here[usize::from(pressed)] = true;
                    } else {
                        elsewhere = true;
                    }
                }
                Event::Key {
                    key,
                    pressed: true,
                    repeat,
                    ..
                } => match key {
                    Key::Enter | Key::Space if repeat => repeated = true,
                    Key::Enter | Key::Space => fresh = true,
                    _ => other = true,
                },
                _ => (),
            }
        }
    });
    // It was pressed and let go here, but the click can be somebody else's.
    let lost = here == [true; 2] && !response.clicked();
    // Two of them can be meant for two buttons.
    let mixed = fresh && (other || elsewhere || here.contains(&true));
    if lost || mixed || response.clicked() && (elsewhere || other) {
        return Click::Unclear;
    }
    // A held key repeats, and a repeated press is not an answer.
    let held = repeated && !fresh && !response.clicked_by(PointerButton::Primary);
    if response.clicked() && !held {
        Click::Own
    } else {
        Click::No
    }
}

/// What the person does with the buttons of a question.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Reply {
    Waits,
    Cancels,
    Accepts,
    /// The question has to wait anew for a deliberate answer.
    Unclear,
}

/// The buttons below a question. The second one has this word, if there is one
/// at all, and can be pressed when it is ready.
pub(super) fn buttons(ui: &mut Ui, p: Palette, first: bool, accept: Option<(&str, bool)>) -> Reply {
    let row = ui.horizontal_wrapped(|ui| {
        let cancel = ui.button("Отмена");
        if first {
            cancel.request_focus();
        }
        let mut reply = match click(&cancel) {
            Click::No => Reply::Waits,
            Click::Own => Reply::Cancels,
            Click::Unclear => Reply::Unclear,
        };
        if let Some((word, ready)) = accept {
            let label = RichText::new(word).color(p.danger);
            let accept = ui.add_enabled(ready, Button::new(label));
            // The clicks before this one were meant for something else.
            let repeated = accept.double_clicked() || accept.triple_clicked();
            match click(&accept) {
                Click::Unclear => reply = Reply::Unclear,
                Click::Own if reply == Reply::Waits && !repeated => reply = Reply::Accepts,
                _ => (),
            }
        }
        reply
    });
    row.inner
}

/// A box which lets more be deleted when it is on. Whether it is unclear what
/// was meant. Then it is off, so that the next click cannot delete too much.
pub(super) fn tick(ui: &mut Ui, on: &mut bool, label: &str) -> bool {
    let mut now = *on;
    let click = click(&ui.checkbox(&mut now, label));
    match click {
        Click::No => (),
        Click::Own => *on = now,
        Click::Unclear => *on = false,
    }
    click == Click::Unclear
}

/// Another page is shown. A question is withdrawn, but a request goes on.
pub(crate) fn close(m: &mut Model) {
    removal::close(m);
    deletion::close(m);
}

/// The screen is being locked or the account changed. This also stops a request
/// which has not been sent yet, and the worker says whether it was in time.
pub(crate) fn withdraw(m: &mut Model) {
    removal::withdraw(m);
    deletion::withdraw(m);
}

/// The connection or the model is gone, and with it the answer.
pub(crate) fn cancel(m: &mut Model) {
    removal::cancel(m);
    deletion::cancel(m);
}

/// Why another account or the import has to wait for an answer.
pub(crate) fn busy(m: &Model) -> Option<&'static str> {
    if m.removal.as_ref().is_some_and(|r| r.busy()) {
        Some(removal::WAIT)
    } else {
        let deletion = m.deletion.as_ref().is_some_and(|d| d.busy());
        deletion.then_some(deletion::WAIT)
    }
}

/// What a question names has changed.
pub(crate) fn revoke(m: &mut Model) {
    removal::revoke(m);
    deletion::revoke(m);
}

/// The notice of an account comes back after a lock or a change of the account.
pub(crate) fn recalled(m: &mut Model) {
    removal::recalled(m);
    deletion::recalled(m);
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Pos2, RawInput, Rect, Shape, Theme, vec2};

    /// The system can be dark while Oblique is light.
    #[test]
    fn a_question_has_the_colours_of_oblique() {
        for (night, system) in [(true, Theme::Light), (false, Theme::Dark)] {
            let ctx = Context::default();
            ctx.set_theme(system);
            let theme = crate::theme::Theme {
                night: Some(night),
                ..Default::default()
            };
            let p = theme.palette(false);
            let mut fills = vec![];
            let mut inks = vec![];
            // It appears gradually.
            for time in 0..3 {
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(420., 480.))),
                    time: Some(time.into()),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    dialog(ui.ctx(), Id::unique("question"), p, |ui| {
                        ui.label("Удалить?");
                    });
                });
                out.textures_delta.clear();
                (fills, inks) = Default::default();
                for shape in out.shapes {
                    match shape.shape {
                        Shape::Rect(r) if r.fill.a() == 255 => fills.push(r.fill),
                        Shape::Text(t) => inks.push(t.fallback_color),
                        _ => (),
                    }
                }
            }
            assert_eq!((fills, inks), (vec![p.surface], vec![p.text]));
        }
    }
}
