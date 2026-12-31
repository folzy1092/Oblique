// SPDX-License-Identifier: GPL-3.0-or-later
//! Reads the chat list to its end without being asked (OB-NOTIFY-01). The
//! number of unread messages must not depend on how far somebody has scrolled,
//! and without a first page no message can call. MawGram reads the whole list
//! right after the connection. Here it goes slowly, one page at a time.
use super::{DialogPage, Model};
use oblique_telegram::folder_projection::MAX_DIALOGS;
use oblique_telegram::{Auth, Command, FOLDER_CHATS, Failure};
use std::time::{Duration, Instant};

/// Between an answer and the next question.
const BETWEEN: Duration = Duration::from_secs(2);
/// Until the next look if something else goes first.
const BEHIND: Duration = Duration::from_secs(1);
/// After a refusal. Each further one doubles it.
const FIRST_PAUSE: Duration = Duration::from_secs(10);
const LONGEST_PAUSE: Duration = Duration::from_secs(60 * 60);

#[derive(Default)]
pub(super) struct Reader {
    /// This page is being read for nobody in particular.
    reading: bool,
    /// The next one may not start earlier.
    at: Option<Instant>,
    pause: Option<Duration>,
}

impl Reader {
    fn pause(&mut self, least: Duration) {
        let pause = self.pause.map_or(FIRST_PAUSE, |pause| pause * 2);
        let pause = pause.min(LONGEST_PAUSE);
        self.pause = Some(pause);
        self.at = Instant::now().checked_add(pause.max(least));
    }

    /// Whoever has asked for it. True if that was not the person.
    pub(super) fn failed(&mut self, archived: bool, error: Failure) -> bool {
        if archived {
            return false;
        }
        self.pause(match error {
            Failure::FloodWait(seconds) => Duration::from_secs(u64::from(seconds) + 1),
            _ => Duration::ZERO,
        });
        std::mem::take(&mut self.reading)
    }

    pub(super) fn read(&mut self, archived: bool, page: DialogPage) {
        if archived {
            return;
        }
        self.reading = false;
        if page == DialogPage::Manual {
            // Nothing new on this page, so the next may bring nothing either.
            self.pause(Duration::ZERO);
        } else {
            self.pause = None;
            self.at = Instant::now().checked_add(BETWEEN);
        }
    }
}

impl Model {
    /// A larger list would take the folders their last places. Whoever has so
    /// many chats finds the newest of them counted.
    fn list_limited(&self) -> bool {
        self.dialogs.len() + FOLDER_CHATS > MAX_DIALOGS
    }

    /// The number of unread messages is complete.
    pub(crate) fn list_read(&self) -> bool {
        self.auth == Auth::Authorized && (self.pages[0] == DialogPage::End || self.list_limited())
    }

    /// When the next page is due. Absent if there is none, or one on its way.
    fn list_due(&self) -> Option<Instant> {
        let open = self.auth == Auth::Authorized
            && !matches!(self.pages[0], DialogPage::Loading | DialogPage::End)
            && !self.list_limited();
        open.then(|| self.reader.at.unwrap_or_else(Instant::now))
    }

    /// Called for every frame. Whatever the person asks for goes first. Returns
    /// how long a window where nothing happens may sleep until the next call.
    pub(crate) fn read_list(&mut self) -> Option<Duration> {
        let wait = self.list_due()?.saturating_duration_since(Instant::now());
        if !wait.is_zero() || !self.commands.is_empty() {
            return Some(wait.max(BEHIND));
        }
        self.pages[0] = DialogPage::Loading;
        self.reader.reading = true;
        self.commands.push(Command::FolderPage { archived: false });
        None
    }
}

#[cfg(test)]
mod tests;
