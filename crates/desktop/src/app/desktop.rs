// SPDX-License-Identifier: GPL-3.0-or-later
//! The program while nobody looks at its window (OB-NOTIFY-01).
//!
//! eframe calls only `logic` for a minimised window. A window which is not
//! shown at all still gets whole frames, so being in the tray is a state of
//! our own.
use super::{App, Command};
use eframe::egui;

#[derive(Default)]
pub(super) struct Desk {
    /// The window has been put away into the tray.
    pub(super) hidden: bool,
}

impl App {
    /// `focused` and the time of a skipped frame are old, the viewport is not.
    fn unseen(&self, ctx: &egui::Context) -> bool {
        self.desk.hidden || ctx.input(|i| i.viewport().visible() == Some(false))
    }

    /// Nothing leaves behind the cover of a lock or of closing.
    fn covered(&self) -> bool {
        self.pending.is_some() || self.protection.is_some() || self.shield.is_some() || self.joining
    }

    /// A drawn frame sends its commands at the end. Without a picture the
    /// account must go on as well: lists after a reconnect, drafts, and people
    /// who were confirmed for a group are not left until the window returns.
    pub(super) fn work_unseen(&mut self, ctx: &egui::Context) {
        if self.covered() {
            return;
        }
        let unseen = self.unseen(ctx);
        if unseen {
            // Nobody is on the screen, so no visit has to wake the window.
            if std::mem::take(&mut self.model.drawn) != [None; 2] {
                self.tell_drawn();
            }
            self.model.request_notify_defaults();
            self.model
                .commands
                .retain(|command| !matches!(command, Command::Typing(_)));
        }
        let ready = |command: &mut Command| match command {
            Command::InviteToGroup { .. } => true,
            // A receipt says that the person has seen the chat.
            Command::Read { .. } | Command::Typing(_) => false,
            _ => unseen,
        };
        let next: Vec<_> = self.model.commands.extract_if(.., ready).collect();
        for command in next {
            self.submit(command);
        }
        if unseen && !self.save_error && self.model.draft_changed && self.save_at.is_none() {
            self.dirty(ctx);
        }
    }

    /// A hidden window has no picture. True if there is nothing to draw.
    pub(super) fn skip_picture(&mut self, ctx: &egui::Context) -> bool {
        if !self.desk.hidden {
            return false;
        }
        self.tell_drawn();
        if self.job.is_some() || self.wizard.busy() {
            // A panicking worker may not get to issue a repaint.
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
        true
    }
}
