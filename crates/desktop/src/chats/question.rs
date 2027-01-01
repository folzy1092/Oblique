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
    self, Button, Context, Event, Id, Key, ModalResponse, PointerButton, Rect, Response, RichText,
    Ui, UiBuilder, accesskit::Action,
};
use oblique_telegram::{Scope, contact_projection::blank};
use std::{sync::Arc, time::Duration};

/// Long enough for the second click of a double click on the menu item, and to
/// see what the question is about.
const SETTLE: f64 = 0.5;

/// How long a question has been on the screen.
#[derive(Clone, Default)]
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

/// Whether the question at this `place` can be answered already. It is a new
/// one if the last frame was without it. This is for the windows which keep no
/// pause of their own.
pub(crate) fn settled(ctx: &Context, place: &str) -> bool {
    let id = Id::unique(("question", place));
    let pass = ctx.cumulative_pass_nr();
    let (last, mut pause): (u64, Pause) = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
    if last + 1 < pass {
        pause.again();
    }
    pause.first(ctx);
    let ready = pause.ready;
    ctx.data_mut(|d| d.insert_temp(id, (pass, pause)));
    ready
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

impl Click {
    /// Two answers in one frame are none.
    pub(super) fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::No, click) | (click, Self::No) => click,
            _ => Self::Unclear,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Control {
    /// Nothing can be lost here, so whoever wants out gets out.
    Cancel,
    Accept,
    /// Every click changes it, but egui tells only one of a frame.
    Tick,
}

/// egui gives every click of a frame to whatever is below the pointer at its
/// end, and every key to whatever has the focus then. When the window is busy
/// for a moment, one frame can hold a click and the way to another button, or
/// the end of a click which egui then finds too long.
pub(super) fn click(response: &Response, control: Control) -> Click {
    // The person has seen the last frame, and this one can lie elsewhere.
    let (seen, enabled) = response.ctx.viewport(|v| {
        let seen = v.prev_pass.widgets.get(response.id);
        seen.map_or((Rect::NOTHING, false), |w| (w.interact_rect, w.enabled))
    });
    // How often the main button was let go here, and what else it has done.
    let (mut here, mut beside, mut pointer) = (0, false, false);
    let (mut fresh, mut stray, mut moved) = (0, false, false);
    // What a screen reader asks for says itself which control it is about.
    let (mut asked, mut focused) = (0, false);
    response.ctx.input(|i| {
        for event in &i.events {
            match event {
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => {
                    pointer = true;
                    if !seen.contains(*pos) {
                        // It can have moved away since it was pressed.
                        beside |= *pressed || control != Control::Cancel;
                    } else if *button == PointerButton::Primary && !pressed {
                        here += 1;
                    }
                }
                Event::Key {
                    key,
                    pressed: true,
                    repeat,
                    modifiers: held,
                    ..
                } => match key {
                    // For egui these are clicks, too. But a held key repeats,
                    // and with Ctrl or Alt it is a shortcut.
                    Key::Enter | Key::Space if *repeat || held.ctrl || held.alt || held.command => {
                        stray = true;
                    }
                    Key::Enter | Key::Space => fresh += 1,
                    Key::Tab | Key::Escape => moved = true,
                    Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight => {
                        moved = true;
                    }
                    // The rest has no say here, as a letter which is held.
                    _ => (),
                },
                Event::AccessKitActionRequest(request) => match request.action {
                    Action::Focus => focused = true,
                    Action::Click if request.target_node == response.id.accesskit_id() => {
                        asked += 1;
                    }
                    _ => (),
                },
                _ => (),
            }
        }
    });
    if control == Control::Cancel && here > 0 {
        return Click::Own;
    }
    let clicked = response.clicked();
    // A click on a button which could not be pressed yet is no answer at all.
    let lost = here > 0 && !clicked && enabled && response.enabled();
    // Two of them can be meant for two buttons.
    let mixed = fresh > 0 && (pointer || moved || focused);
    let twice = control == Control::Tick && here + fresh + asked > 1;
    if lost || mixed || clicked && (beside || moved || twice) {
        return Click::Unclear;
    }
    // Another press in the same frame can still be an answer.
    let stray = stray && fresh == 0 && !response.clicked_by(PointerButton::Primary);
    if clicked && !stray {
        Click::Own
    } else {
        Click::No
    }
}

/// Whether the person has certainly answered with this button. It is for the
/// other windows whose answer cannot be taken back.
pub(crate) fn meant(response: &Response) -> bool {
    click(response, Control::Accept) == Click::Own
}

/// The same for a button which can appear where the last click was. Better still
/// it waits until its question has [`settled`].
pub(crate) fn pressed(response: &Response) -> bool {
    meant(response) && !repeated(response)
}

/// The clicks before this one were meant for something else.
fn repeated(response: &Response) -> bool {
    response.double_clicked() || response.triple_clicked()
}

/// For the button which cannot be taken back. The second click of a double one
/// was meant for something else.
pub(super) fn accepts(button: &Response) -> Click {
    match click(button, Control::Accept) {
        Click::Own if repeated(button) => Click::No,
        click => click,
    }
}

/// Whether the frame holds anything by which a control can be meant.
pub(super) fn any_press(ctx: &Context) -> bool {
    ctx.input(|i| {
        i.events.iter().any(|event| match event {
            Event::PointerButton { .. } | Event::AccessKitActionRequest(_) => true,
            Event::Key {
                key,
                pressed: true,
                repeat: false,
                ..
            } => matches!(
                key,
                Key::Enter
                    | Key::Space
                    | Key::Tab
                    | Key::Escape
                    | Key::ArrowUp
                    | Key::ArrowDown
                    | Key::ArrowLeft
                    | Key::ArrowRight
            ),
            _ => false,
        })
    })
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

/// Whether the person leaves a question without its buttons. A click beside it
/// does so when it can be answered already, but a pointer which has gone there
/// after an unclear click does not.
pub(super) fn left(dialog: &ModalResponse<()>, ready: bool, reply: Reply) -> bool {
    let ctx = &dialog.response.ctx;
    let escape = ctx.input(|i| i.key_pressed(Key::Escape));
    dialog.should_close() && (escape || ready && reply != Reply::Unclear)
}

/// The buttons below a question. The second one has this word, if there is one
/// at all, and can be pressed when it is ready. They are the same ones for this
/// ID, whatever else the question says by now.
pub(super) fn buttons(
    ui: &mut Ui,
    id: Id,
    p: Palette,
    first: bool,
    accept: Option<(&str, bool)>,
) -> Reply {
    let add = |ui: &mut Ui| {
        let cancel = ui.button("Отмена");
        if first {
            cancel.request_focus();
        }
        let mut confirms = Click::No;
        if let Some((word, ready)) = accept {
            let label = RichText::new(word).color(p.danger);
            confirms = accepts(&ui.add_enabled(ready, Button::new(label)));
        }
        match (click(&cancel, Control::Cancel), confirms) {
            (Click::Own, _) => Reply::Cancels,
            (Click::Unclear, _) | (_, Click::Unclear) => Reply::Unclear,
            (_, Click::Own) => Reply::Accepts,
            _ => Reply::Waits,
        }
    };
    let row = UiBuilder::new().scope_id(id.with("buttons"));
    let row = ui.scope_builder(row, |ui| ui.horizontal_wrapped(add).inner);
    row.inner
}

/// A box which lets more be deleted when it is on. If it is unclear what was
/// meant, it is off, so that the next click cannot delete too much.
pub(super) fn tick(ui: &mut Ui, on: &mut bool, label: &str) -> Click {
    let mut now = *on;
    let click = click(&ui.checkbox(&mut now, label), Control::Tick);
    match click {
        Click::No => (),
        Click::Own => *on = now,
        Click::Unclear => *on = false,
    }
    click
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
