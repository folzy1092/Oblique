// SPDX-License-Identifier: GPL-3.0-or-later
//! When the Telegram folders are read and which chats an open one still lacks.
//! As in MawGram, nobody has to ask for either.
use super::*;
use crate::folder_view::Action;
use oblique_telegram::Failure;
use oblique_telegram::dialog_mute::UnixTime;
use oblique_telegram::folder_projection::{DialogMetadata, FolderSet, Invalid, Ticket};

/// Facts which a live update left unknown are read again after this time, and
/// after twice as long whenever nothing came of it.
const REVISIT: Duration = Duration::from_secs(5);
const RAREST_REVISIT: Duration = Duration::from_secs(300);

#[derive(Default)]
pub(crate) struct Plan {
    asked: bool,
    /// The next attempt after a refusal, and how many there have been.
    retry: (Option<Instant>, u8),
    revisit: Option<Revisit>,
}

struct Revisit {
    due: Instant,
    pause: Duration,
    unknown: usize,
}

impl Plan {
    /// The server may know other folders than this window.
    pub(crate) fn outdated(&mut self) {
        self.asked = false;
        self.retry = Default::default();
    }

    fn refused(&mut self, error: Failure, now: Instant) {
        let wait = match error {
            Failure::FloodWait(seconds) => u64::from(seconds) + 1,
            _ => 60,
        };
        let refused = self.retry.1 + 1;
        let again = (refused < 3).then(|| now.checked_add(Duration::from_secs(wait.max(60))));
        self.retry = (again.flatten(), refused.min(3));
    }

    fn due(&self, now: Instant) -> bool {
        match self.retry.0 {
            Some(at) => at <= now,
            None => !self.asked,
        }
    }

    /// Only an open folder goes on asking when nothing comes of it.
    fn revisit(&mut self, unknown: usize, folder: bool, now: Instant) -> bool {
        if unknown == 0 {
            self.revisit = None;
            return false;
        }
        let Some(last) = &self.revisit else {
            self.revisit = Some(Revisit {
                due: now + REVISIT,
                pause: REVISIT,
                unknown,
            });
            return false;
        };
        let hopeless = last.pause == RAREST_REVISIT && last.unknown == unknown;
        if last.due > now || hopeless && !folder {
            return false;
        }
        let pause = if unknown < last.unknown {
            REVISIT
        } else {
            RAREST_REVISIT.min(last.pause * 2)
        };
        self.revisit = Some(Revisit {
            due: now + pause,
            pause,
            unknown,
        });
        true
    }
}

impl Model {
    /// After the first chats of a connection, after a change on any device and
    /// while facts are missing. Called for every frame.
    pub(crate) fn request_folders(&mut self) {
        self.request_folders_at(Instant::now());
    }

    pub(super) fn request_folders_at(&mut self, now: Instant) {
        if self.auth != Auth::Authorized
            || self.dialogs.is_empty()
            || self.folders.book.loading(self.scope)
        {
            return;
        }
        // The order of every list depends on the last messages.
        let mut unknown = self.folders.order.outdated.len();
        let folder = self.folders.custom(self.scope);
        if folder {
            unknown += self.folders.unknown;
        }
        // A refusal has its own delay and its own end.
        let plan = &mut self.folders.plan;
        let missing = plan.retry.1 == 0 && plan.revisit(unknown, folder, now);
        if self.folders.plan.due(now) || missing {
            self.folders.plan.asked = true;
            self.folders.plan.retry.0 = None;
            self.ask_folders();
        }
    }

    /// How long a window where nothing else happens may sleep until then.
    pub(crate) fn folders_due(&self) -> Option<Duration> {
        let due = self.folders.plan.revisit.as_ref()?.due;
        let wait = due.saturating_duration_since(Instant::now());
        (!wait.is_zero()).then_some(wait)
    }

    fn ask_folders(&mut self) {
        if let Some(ticket) = self.folders.book.begin(self.scope) {
            self.commands.push(Command::Folders { ticket });
        }
    }

    pub(super) fn receive_folders(
        &mut self,
        ticket: Ticket,
        result: Result<FolderSet, Failure>,
        metadata: Vec<DialogMetadata>,
    ) {
        let error = result.as_ref().err().copied();
        let before = self.folders.book.selected(self.scope);
        let result = result.map_err(|_| Invalid::Malformed);
        if !self.folders.book.complete(ticket, result) {
            return;
        }
        match error {
            Some(error) => self.folders.plan.refused(error, Instant::now()),
            None => self.folders.plan.retry = Default::default(),
        }
        self.folders.update(metadata);
        if self.folders.book.selected(self.scope) != before {
            self.dialog_anchor = None;
            self.refilter();
        } else if self.folders.custom(self.scope) {
            self.folders.dirty = true;
        }
    }

    pub(super) fn folders_changed_elsewhere(&mut self) {
        self.folders.book.outdated(self.scope);
        self.folders.plan.outdated();
    }

    pub(crate) fn folder_action(&mut self, action: Action) {
        if self.auth != Auth::Authorized {
            return;
        }
        match action {
            Action::Refresh(scope) if scope == self.scope => self.ask_folders(),
            Action::Choose(scope, id) if scope == self.scope => {
                if self.folders.book.choose(scope, id) {
                    self.folders.plan.revisit = None;
                    self.archived = false;
                    self.dialog_anchor = None;
                    self.refilter();
                }
            }
            _ => {}
        }
    }

    /// The pages which can still bring chats of the open folder.
    pub(crate) fn folder_page(&self) -> DialogPage {
        match self.pages[0] {
            DialogPage::End if self.folders.book.needs_archive(self.scope) => self.pages[1],
            page => page,
        }
    }

    /// A folder is only a view of the whole list. Read one page after another
    /// until it fills the window, as MawGram reads the complete list.
    pub(super) fn prefetch_folder(&mut self, visible_end: usize) {
        if self.dialog_filter == DialogFilter::All
            && self.filter.trim().is_empty()
            && !self.folders.limited
            && visible_end >= self.filtered.len().saturating_sub(5)
            && matches!(self.folder_page(), DialogPage::Initial | DialogPage::More)
        {
            self.request_folder_page();
        }
    }

    pub(crate) fn request_folder_page(&mut self) {
        if self.auth != Auth::Authorized || !self.folders.custom(self.scope) {
            return;
        }
        let archived = self.pages[0] == DialogPage::End;
        if !matches!(self.folder_page(), DialogPage::Loading | DialogPage::End) {
            self.pages[usize::from(archived)] = DialogPage::Loading;
            self.commands.push(Command::Dialogs { archived });
        }
    }

    pub(crate) fn custom_folder_pinned(&self, peer: PeerId) -> bool {
        if self.folders.custom(self.scope) {
            self.folders.book.is_pinned(self.scope, peer)
        } else {
            self.dialog(peer).is_some_and(|d| d.pinned)
        }
    }

    pub(crate) fn folder_time(&self) -> Option<UnixTime> {
        let now = i64::try_from(self.clock.now()?.as_secs()).ok()?;
        UnixTime::new(now).ok()
    }

    /// Network events can arrive in a large batch. Only a visible custom
    /// folder rebuilds once before navigation/rendering; explicit user actions
    /// still call refilter synchronously.
    pub(crate) fn prepare_folder_frame(&mut self) {
        if self.folders.custom(self.scope)
            && (self.folders.dirty || self.folders.time_changes(self.folder_time()))
        {
            self.refilter();
        }
    }

    pub(super) fn refilter_after_event(&mut self) {
        if self.folders.custom(self.scope) {
            self.folders.dirty = true;
        } else {
            self.refilter();
        }
    }
}

#[cfg(test)]
mod tests;
