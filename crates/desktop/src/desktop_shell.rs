// SPDX-License-Identifier: GPL-3.0-or-later
//! The desktop around the window: notifications, the tray and the taskbar
//! (OB-NOTIFY-01). Only Windows has them in this version. Elsewhere there is
//! no `Shell`, and the program works as before.
use crate::notices::Notice;

pub trait Shell {
    fn show(&mut self, notice: Notice);
    fn remove(&mut self, key: u64);
    /// Also what an earlier run has left behind.
    fn clear(&mut self);
}
