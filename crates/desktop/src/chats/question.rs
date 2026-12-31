// SPDX-License-Identifier: GPL-3.0-or-later
//! What the questions before something is deleted have in common: they wait for
//! a deliberate answer, and the same events of the program end them.
use super::{deletion, removal};
use crate::{
    model::{Model, short_line},
    streamer::Hide,
    theme::Palette,
};
use eframe::egui::{self, Context, Id, Key, ModalResponse, PointerButton, Response, Ui};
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

/// A held key repeats, and a repeated press is not an answer.
pub(super) fn pressed(ctx: &Context, response: &Response) -> bool {
    let held = || {
        ctx.input(|i| {
            let mut presses = i.events.iter().filter_map(|event| match event {
                egui::Event::Key {
                    key: Key::Enter | Key::Space,
                    pressed: true,
                    repeat,
                    ..
                } => Some(*repeat),
                _ => None,
            });
            presses
                .next()
                .is_some_and(|first| first && presses.all(|repeat| repeat))
        })
    };
    response.clicked() && (response.clicked_by(PointerButton::Primary) || !held())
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
