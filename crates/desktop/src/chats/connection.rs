// SPDX-License-Identifier: GPL-3.0-or-later
//! What the worker does about a lost connection, and what a person can do. The
//! line has room of its own below the list, or below the messages if there is
//! no list, so it hides nothing.
use crate::{errors, model::Model, theme::Palette};
use eframe::egui::{Frame, Margin, Panel, Rect, Stroke, Ui};
use oblique_telegram::Link;
use std::time::{Duration, Instant};

const NOT_SENT: &str = "Не отправлено: нет соединения. Текст остался в поле.";

/// A shorter break is over before anybody could read about it. MawGram waits
/// as long, see kConnectingStateDelay.
const QUIET: Duration = Duration::from_secs(1);
/// Only then a break seems worth a button.
const SHORT: Duration = Duration::from_secs(10);
/// So many seconds a press can still be meant for what was there before.
const AIMED: f64 = 1.;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pressed {
    Connect,
    Stop,
}

/// A control with its place, and since when it has been there.
#[derive(Clone, Copy)]
pub(crate) struct Control {
    rect: Rect,
    since: f64,
    /// It has come below the pointer, which has not left it yet.
    under: bool,
}

impl Control {
    /// The control is drawn here now.
    fn drawn(old: Option<Self>, ui: &Ui, rect: Rect) -> Self {
        let (now, pointer) = ui.input(|i| (i.time, i.pointer.latest_pos()));
        let over = pointer.is_some_and(|pos| rect.contains(pos));
        match old.filter(|old| old.rect == rect) {
            Some(old) => Self {
                under: old.under && over,
                ..old
            },
            None => Self {
                rect,
                since: now,
                under: over,
            },
        }
    }

    /// A press can be meant for it.
    fn ready(&self, ui: &Ui) -> bool {
        !self.under && !rests(ui, self.since)
    }
}

/// Whether it began less than a moment ago. The window is drawn again then.
fn rests(ui: &Ui, since: f64) -> bool {
    let rest = since + AIMED - ui.input(|i| i.time);
    if rest > 0. {
        let rest = Duration::from_secs_f64(rest);
        ui.ctx().request_repaint_after(rest);
    }
    rest > 0.
}

/// The two controls of the last frame.
pub(crate) type Controls = [Option<Control>; 2];

#[derive(Default)]
pub(crate) struct Line {
    /// Told by the application before each frame.
    pub(crate) link: Option<Link>,
    /// Taken by the application after it.
    pub(crate) pressed: Option<Pressed>,
    drawn: bool,
    height: f32,
    controls: Controls,
    /// The connection was seen to be back then. Nothing takes the place of the
    /// controls at once.
    back: Option<f64>,
}

impl Line {
    pub(crate) fn begin_frame(&mut self) {
        if !std::mem::take(&mut self.drawn) {
            self.controls = Default::default();
            self.back = None;
        }
    }

    /// Whether its room is still taken after the return.
    fn stays(&mut self, ui: &Ui) -> bool {
        if self.controls.iter().all(Option::is_none) {
            return false;
        }
        let now = ui.input(|i| i.time);
        rests(ui, *self.back.get_or_insert(now))
    }
}

/// The first place of a frame has it.
pub(super) fn line(ui: &mut Ui, m: &mut Model, p: Palette) {
    if m.line.drawn {
        return;
    }
    let held = m.held.as_ref();
    let held = held.map(|held| (held.since.elapsed(), held.refusal()));
    match held {
        Some((_, Some(rest))) => ui.ctx().request_repaint_after(rest),
        Some((lasts, _)) if lasts < QUIET => {
            return ui.ctx().request_repaint_after(QUIET - lasts);
        }
        Some(_) => (),
        None if m.line.stays(ui) => (),
        None => return,
    }
    let line = &mut m.line;
    line.drawn = true;
    if held.is_some() {
        line.back = None;
    }
    let frame = Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1., p.outline))
        .corner_radius(p.round)
        .inner_margin(10)
        .outer_margin(Margin::symmetric(1, 6));
    Panel::bottom("connection-line")
        .resizable(false)
        .show_separator_line(false)
        .frame(frame)
        .show(ui, |ui| {
            p.apply(ui);
            let Some((lasts, refusal)) = held else {
                ui.set_min_height(line.height);
                ui.label("Соединение восстановлено.");
                return;
            };
            if refusal.is_some() {
                ui.colored_label(p.danger, NOT_SENT);
            }
            // The event about the end of all attempts comes after the link.
            let link = match line.link {
                Some(link @ Link::Waiting { .. }) => link,
                _ => Link::Working,
            };
            let controls = Some(&mut line.controls);
            let pressed = attempt(ui, p, link, "Соединение…", lasts >= SHORT, controls);
            line.pressed = pressed.or(line.pressed);
            line.height = ui.min_rect().height();
        });
}

/// The same on the page for signing in, where nothing else was in this place.
pub(crate) fn attempt(
    ui: &mut Ui,
    p: Palette,
    link: Link,
    working: &str,
    stops: bool,
    mut controls: Option<&mut Controls>,
) -> Option<Pressed> {
    let known = controls.as_deref_mut().map(std::mem::take);
    let mut pressed = None;
    let mut offer = |ui: &mut Ui, which: Pressed, text: &str, primary: bool| {
        let old = known.and_then(|known| known[which as usize]);
        let ready = known.is_none() || old.is_some_and(|old| old.ready(ui));
        let button = |ui: &mut Ui| p.action(ui, text, primary);
        let button = ui.add_enabled_ui(ready, button).inner;
        if let Some(controls) = &mut controls {
            controls[which as usize] = Some(Control::drawn(old, ui, button.rect));
        }
        if button.clicked() {
            pressed = Some(which);
        }
    };
    let at = match link {
        Link::Waiting { at, .. } => at,
        Link::Working | Link::Idle | Link::Refused => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(working);
            });
            if stops {
                offer(ui, Pressed::Stop, "Остановить подключение", false);
            }
            return pressed;
        }
    };
    let wait = errors::pause(at.saturating_duration_since(Instant::now()).as_secs() + 1);
    ui.ctx().request_repaint_after(Duration::from_secs(1));
    match link {
        Link::Waiting { demanded: true, .. } => {
            ui.label(format!(
                "Telegram просит подождать {wait}. Потом Oblique подключится сам."
            ));
        }
        _ => {
            ui.label(format!("Нет соединения. Следующая попытка через {wait}."));
            if let Link::Waiting {
                left: Some(left), ..
            } = link
            {
                ui.label(format!("Осталось попыток: {left}. Потом Oblique ждёт вас."));
            }
            offer(ui, Pressed::Connect, "Подключиться сейчас", true);
        }
    }
    offer(ui, Pressed::Stop, "Остановить подключение", false);
    pressed
}
