// SPDX-License-Identifier: GPL-3.0-or-later
//! Locks an unlocked profile which nobody has touched for a while.
use super::App;
use crate::attachment;
use eframe::egui::{self, Event, ImeEvent, InputState, Pos2, Ui};
use oblique_telegram::Auth;
use std::time::{Duration, Instant, SystemTime};

/// The reference offers the same times and starts with one hour. It stays
/// connected while it is locked. The lock here ends the connection, so nobody
/// may lose new messages to it without having chosen that.
pub const DEFAULT: u32 = 0;
const CHOICES: [(u32, &str); 5] = [
    (0, "Выключено"),
    (60, "1 минута"),
    (300, "5 минут"),
    (3600, "1 час"),
    (18_000, "5 часов"),
];
/// After the computer has slept, a timer knows nothing of the time passed.
const CHECK: Duration = Duration::from_secs(20);

pub(super) struct IdleLock {
    steady: Instant,
    /// The steady clock may stand still while the computer sleeps.
    wall: SystemTime,
    pointer: Option<Pos2>,
    /// The last sign of a person at this window, or its last focus.
    input: (Instant, SystemTime),
    /// The frame whose input was the last to be looked at.
    frame: Option<f64>,
    /// What each of the clocks has counted beyond the running time.
    #[cfg(test)]
    pub(super) passed: [Duration; 2],
}

impl Default for IdleLock {
    fn default() -> Self {
        Self {
            steady: Instant::now(),
            wall: SystemTime::now(),
            input: (Instant::now(), SystemTime::now()),
            pointer: None,
            frame: None,
            #[cfg(test)]
            passed: Default::default(),
        }
    }
}

impl IdleLock {
    fn touch(&mut self) {
        *self = Self {
            pointer: self.pointer,
            input: self.input,
            frame: self.frame,
            ..Default::default()
        };
    }

    fn time(&self) -> Duration {
        self.beyond((self.steady, self.wall))
    }

    fn beyond(&self, (steady, wall): (Instant, SystemTime)) -> Duration {
        let steady = steady.elapsed();
        // A clock which was set back says nothing.
        let wall = wall.elapsed().unwrap_or_default();
        #[cfg(test)]
        let (steady, wall) = (steady + self.passed[0], wall + self.passed[1]);
        steady.max(wall)
    }

    /// Whether these events come from a person at this window. Sounds, new
    /// messages and changes of the window itself do not.
    fn used(&mut self, input: &InputState) -> bool {
        // A minimised window keeps the input of its last picture.
        if self.frame.replace(input.time) == Some(input.time) {
            return false;
        }
        let mut used = false;
        for event in &input.events {
            used |= match event {
                // The system may repeat the position of a resting pointer.
                Event::PointerMoved(pos) => self.pointer.replace(*pos) != Some(*pos),
                Event::Key { pressed, .. } => *pressed,
                Event::Ime(ImeEvent::Preedit { text, .. } | ImeEvent::Commit(text)) => {
                    !text.is_empty()
                }
                Event::PointerButton { .. }
                | Event::MouseWheel { .. }
                | Event::Zoom(_)
                | Event::Touch { .. }
                | Event::Text(_)
                | Event::Copy
                | Event::Cut
                | Event::Paste(_)
                | Event::PasteImage(_)
                | Event::MiddleClickPaste { .. }
                | Event::AccessKitActionRequest(_) => true,
                _ => false,
            };
        }
        let focused = |event: &Event| matches!(event, Event::WindowFocused(true));
        if used || input.events.iter().any(focused) {
            self.input = (Instant::now(), SystemTime::now());
        }
        used
    }

    /// Whether somebody has just been at this window. The reference takes the
    /// same half a minute (`offlineIdleTimeout`).
    pub(super) fn attended(&self) -> bool {
        self.beyond(self.input) < Duration::from_secs(30)
    }

    /// Nobody has been here for a while.
    #[cfg(all(test, feature = "lab"))]
    pub(super) fn leave(&mut self) {
        let minute = Duration::from_secs(60);
        self.input = (Instant::now() - minute, SystemTime::now() - minute);
    }
}

pub(super) fn controls(ui: &mut Ui, seconds: &mut u32) -> bool {
    let before = *seconds;
    ui.horizontal_wrapped(|ui| {
        ui.label("Блокировать автоматически");
        for (value, label) in CHOICES {
            ui.selectable_value(seconds, value, label);
        }
    });
    ui.weak("Если в этом окне нет нажатий, движений указателя и касаний. Музыка не считается.");
    ui.weak("Пока Oblique заблокирован, он не подключён к Telegram. Сообщения и уведомления придут только после разблокировки.");
    *seconds != before
}

impl App {
    /// Runs before the frame hands its input to anything else. The first key
    /// after a long pause must neither act nor put the lock off.
    pub(super) fn lock_when_idle(&mut self, ctx: &egui::Context) {
        let used = ctx.input(|i| self.idle.used(i));
        let seconds = self.settings.auto_lock;
        // Nobody leaves in the middle of signing in, and a code or a scanned
        // picture may take its time. Without a session nothing locks there.
        let signing_in = matches!(
            self.model.auth,
            Auth::Login | Auth::Code | Auth::Password | Auth::Qr
        );
        if self.local.is_none() || seconds == 0 || signing_in {
            self.idle.touch();
            return;
        }
        let limit = Duration::from_secs(seconds.max(60).into());
        let time = self.idle.time();
        if time < limit {
            if used {
                self.idle.touch();
            }
            ctx.request_repaint_after((limit - time).min(CHECK));
            return;
        }
        if self.protection.is_some() || self.shield.is_some() || self.joining {
            return;
        }
        // Whatever is being written ends first. The lock follows at once,
        // even if the person has come back meanwhile.
        if self.pending.is_some()
            || self.job.is_some()
            || self.wizard.busy()
            || self.updates.busy()
            // Only a drawn window notices that a file is complete.
            || (time < limit + attachment::PATIENCE && attachment::writing(&self.model))
        {
            ctx.request_repaint_after(Duration::from_secs(1));
            return;
        }
        self.lock(ctx);
    }
}
