// SPDX-License-Identifier: GPL-3.0-or-later
//! When the Telegram folders are read and which chats an open one still lacks.
//! As in MawGram, nobody has to ask for either.
use super::*;
use crate::folder_view::Action;
use oblique_telegram::dialog_mute::UnixTime;
use oblique_telegram::folder_projection::{
    self, DialogMetadata, FolderSet, Invalid, TabId, Ticket,
};
use oblique_telegram::{FOLDER_CHATS, Failure};
use std::collections::HashSet;

/// Facts which a live update left unknown or out of date are read again after
/// this time, and after twice as long whenever nothing came of it.
const REVISIT: Duration = Duration::from_secs(5);
const RAREST_REVISIT: Duration = Duration::from_secs(300);
/// The pause after a page for a folder has failed, twice as long each time.
const PAGE_PAUSE: Duration = Duration::from_secs(60);
const LONGEST_PAGE_PAUSE: Duration = Duration::from_secs(3600);

#[derive(Default)]
pub(crate) struct Plan {
    asked: bool,
    /// The next attempt after a refusal, and how many there have been.
    retry: (Option<Instant>, u8),
    /// The chats of the request under way.
    sent: Vec<PeerId>,
    /// The chats of a refused request. A single closed one is enough for that,
    /// so half of them are asked about at a time until it is found.
    suspects: Vec<PeerId>,
    /// Chats which Telegram did not show. The next definitions try them again.
    settled: HashSet<PeerId>,
    /// Every chat which the open folder names is loaded or settled.
    complete: bool,
    revisit: Option<Revisit>,
    /// The list of which a page is being read for a folder.
    reading: Option<bool>,
    /// When the next such page may follow a failure, and the pause before it.
    page: Option<(Instant, Duration)>,
}

struct Revisit {
    due: Instant,
    pause: Duration,
    unknown: usize,
    /// The others come first.
    tried: HashSet<PeerId>,
}

impl Plan {
    /// The server may know other folders than this window.
    pub(crate) fn outdated(&mut self) {
        self.asked = false;
        self.retry = Default::default();
    }

    /// A page which was under way starts the list over, so it counts as failed.
    pub(crate) fn disconnected(&mut self) {
        if let Some(archived) = self.reading {
            self.page_failed(archived, Failure::Offline);
        }
        *self = Self {
            page: self.page,
            ..Self::default()
        };
    }

    /// No attempt is left. Only the user, a change or a new connection helps.
    pub(crate) fn refused(&self) -> bool {
        matches!(self.retry, (None, 3..))
    }

    fn refuse(&mut self, error: Failure, now: Instant) {
        let wait = match error {
            Failure::FloodWait(seconds) => u64::from(seconds) + 1,
            _ => 60,
        };
        let refused = self.retry.1 + 1;
        let again = (refused < 3).then(|| now.checked_add(Duration::from_secs(wait.max(60))));
        self.retry = (again.flatten(), refused.min(3));
    }

    fn ready(&self, now: Instant) -> bool {
        !self.refused() && self.retry.0.is_none_or(|at| at <= now)
    }

    /// The answer about some chats.
    fn answered(&mut self, error: Option<Failure>, now: Instant) {
        let sent = std::mem::take(&mut self.sent);
        match error {
            None => self.suspects.retain(|peer| !sent.contains(peer)),
            Some(Failure::Denied | Failure::UnknownPeer) if sent.len() > 1 => {
                self.suspects = sent;
                return;
            }
            Some(Failure::Denied | Failure::UnknownPeer) => {
                self.suspects.clear();
                self.settled.extend(&sent);
            }
            Some(error) => return self.refuse(error, now),
        }
        self.retry = Default::default();
        if let Some(revisit) = &mut self.revisit {
            revisit.tried.extend(sent);
        }
    }

    /// Something else has become doubtful, which is worth a request soon.
    pub(crate) fn hurry(&mut self) {
        if let Some(revisit) = &mut self.revisit {
            revisit.due = revisit.due.min(Instant::now() + REVISIT);
            revisit.pause = REVISIT;
        }
    }

    /// The next of these chats to read again, if it is time.
    fn revisit(&mut self, doubtful: &[PeerId], now: Instant) -> Vec<PeerId> {
        if doubtful.is_empty() {
            self.revisit = None;
            return Vec::new();
        }
        let unknown = doubtful.len();
        let last = self.revisit.get_or_insert_with(|| Revisit {
            due: now + REVISIT,
            pause: REVISIT,
            unknown,
            tried: HashSet::new(),
        });
        if last.due > now {
            return Vec::new();
        }
        last.pause = if unknown < last.unknown {
            REVISIT
        } else {
            RAREST_REVISIT.min(last.pause * 2)
        };
        last.due = now + last.pause;
        last.unknown = unknown;
        let open = |peer: &&PeerId| !self.settled.contains(*peer);
        if doubtful
            .iter()
            .filter(open)
            .all(|peer| last.tried.contains(peer))
        {
            last.tried.clear();
        }
        let next = doubtful.iter().filter(open);
        next.filter(|peer| !last.tried.contains(peer))
            .take(FOLDER_CHATS)
            .copied()
            .collect()
    }

    /// Whether this was a page for a folder, which nobody has asked for.
    pub(crate) fn page_failed(&mut self, archived: bool, error: Failure) -> bool {
        if self
            .reading
            .take_if(|reading| *reading == archived)
            .is_none()
        {
            return false;
        }
        let pause = self.page.map_or(PAGE_PAUSE, |(_, pause)| pause * 2);
        let pause = pause.min(LONGEST_PAGE_PAUSE);
        let wait = match error {
            Failure::FloodWait(seconds) => pause.max(Duration::from_secs(u64::from(seconds) + 1)),
            _ => pause,
        };
        self.page = Instant::now().checked_add(wait).map(|at| (at, pause));
        true
    }

    /// The next time at which something becomes due by itself.
    fn wake(&self, now: Instant) -> Option<Duration> {
        let revisit = self.revisit.as_ref().map(|revisit| revisit.due);
        let page = self.page.map(|(at, _)| at);
        let times = [self.retry.0, revisit, page].into_iter().flatten();
        times.filter_map(|at| at.checked_duration_since(now)).min()
    }
}

impl Model {
    /// After the first chats of a connection, after a change on any device and
    /// while chats or facts are missing. Called for every frame.
    pub(crate) fn request_folders(&mut self, ctx: &eframe::egui::Context) {
        let now = Instant::now();
        self.request_folders_at(now);
        if self.folders.custom(self.scope)
            && let Some(wait) = self.folders.plan.wake(now)
        {
            ctx.request_repaint_after(wait);
        }
    }

    pub(super) fn request_folders_at(&mut self, now: Instant) {
        // One request at a time. A change in the meantime needs one more.
        if self.auth != Auth::Authorized
            || self.dialogs.is_empty()
            || self.folders.book.loading(self.scope)
            || !self.folders.plan.ready(now)
        {
            return;
        }
        // Nobody in particular means the folders themselves.
        let mut peers = Vec::new();
        if self.folders.plan.asked {
            if !self.folders.custom(self.scope) {
                return;
            }
            let suspects = &self.folders.plan.suspects;
            peers.extend(&suspects[..suspects.len().div_ceil(2)]);
            if peers.is_empty() {
                peers = self.missing_folder_chats();
            }
            if peers.is_empty() {
                peers = self.folders.plan.revisit(&self.folders.doubtful, now);
            }
            if peers.is_empty() {
                return;
            }
        }
        let Some(ticket) = self.folders.book.begin(self.scope) else {
            return;
        };
        self.folders.plan.asked = true;
        self.folders.plan.sent = peers.clone();
        self.commands.push(if peers.is_empty() {
            Command::Folders { ticket }
        } else {
            Command::FolderChats { ticket, peers }
        });
    }

    /// Chats which the open folder names and no page has brought yet. MawGram
    /// reads them by themselves too.
    fn missing_folder_chats(&mut self) -> Vec<PeerId> {
        let plan = &mut self.folders.plan;
        if plan.complete {
            return Vec::new();
        }
        let named = self.folders.book.named(self.scope);
        let missing: Vec<_> = named
            .filter(|peer| !self.indices.contains_key(peer) && !plan.settled.contains(peer))
            .take(FOLDER_CHATS)
            .collect();
        plan.complete = missing.is_empty();
        missing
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
        let plan = &mut self.folders.plan;
        if let Some(error) = error {
            plan.asked = false;
            plan.refuse(error, Instant::now());
        } else {
            plan.retry = Default::default();
            plan.suspects = Vec::new();
            plan.settled = HashSet::new();
            plan.complete = false;
        }
        self.learn_folder_facts(metadata);
        if self.folders.book.selected(self.scope) != before {
            self.dialog_anchor = None;
            self.refilter();
        }
    }

    pub(super) fn receive_folder_chats(
        &mut self,
        ticket: Ticket,
        result: Result<(Vec<Dialog>, Vec<DialogMetadata>), Failure>,
    ) {
        if !self.folders.book.finish(ticket) {
            return;
        }
        let error = result.as_ref().err().copied();
        if let Ok((dialogs, metadata)) = result {
            self.insert_found(dialogs);
            // Telegram's own answer, even if it names an older message.
            self.folders.update(metadata);
            self.folders.dirty |= self.folders.custom(self.scope);
            let plan = &mut self.folders.plan;
            let missing = plan.sent.iter().filter(|p| !self.indices.contains_key(p));
            plan.settled.extend(missing);
        }
        self.folders.plan.answered(error, Instant::now());
    }

    /// What the worker has seen so far. The date of an older message than the
    /// top one is no news, but better than none.
    pub(super) fn learn_folder_facts(&mut self, mut metadata: Vec<DialogMetadata>) {
        for row in &mut metadata {
            let head = self.dialog(row.peer).map_or(0, |d| d.top_message.0);
            if row.activity.is_some_and(|(id, _)| id < head) && self.folders.dated(row.peer) {
                row.activity = None;
            }
        }
        self.folders.update(metadata);
        self.folders.dirty |= self.folders.custom(self.scope);
    }

    pub(crate) fn folder_action(&mut self, action: Action) {
        if self.auth != Auth::Authorized {
            return;
        }
        match action {
            Action::Refresh(scope) if scope == self.scope => self.folders.plan.outdated(),
            Action::Choose(scope, id) if scope == self.scope => {
                if self.folders.book.selected(scope) != Some(id) {
                    self.folders.release(&[]);
                }
                if self.folders.book.choose(scope, id) {
                    self.folders.plan.revisit = None;
                    self.folders.plan.complete = false;
                    self.archived = false;
                    self.dialog_anchor = None;
                    self.refilter();
                    if id == TabId::All && self.page() == DialogPage::Initial {
                        self.request_dialogs();
                    }
                }
            }
            _ => {}
        }
    }

    /// The pages which can still bring chats of the open folder.
    pub(crate) fn folder_page(&self) -> DialogPage {
        match self.next_folder_page() {
            // The chats which it names come without a page.
            DialogPage::End
                if self.folders.book.loading(self.scope) && !self.folders.plan.complete =>
            {
                DialogPage::Loading
            }
            _ if self.folder_limited() => DialogPage::End,
            page => page,
        }
    }

    fn next_folder_page(&self) -> DialogPage {
        let needs = |archived| self.folders.book.needs_pages(self.scope, archived);
        match self.pages[0] {
            DialogPage::End if needs(true) => self.pages[1],
            page if needs(false) => page,
            _ => DialogPage::End,
        }
    }

    /// A folder is made of so many chats at most. The pages stop before that.
    pub(crate) fn folder_limited(&self) -> bool {
        const MAX: usize = folder_projection::MAX_DIALOGS;
        self.dialogs.len() > MAX
            || (self.dialogs.len() + FOLDER_CHATS > MAX
                && self.next_folder_page() != DialogPage::End)
    }

    /// Whether the open folder may have chats which are not shown.
    pub(crate) fn folder_incomplete(&self) -> bool {
        self.folder_limited() || self.folders.unknown > 0 || !self.folders.plan.complete
    }

    /// A folder is only a view of the whole list. Read one page after another
    /// until it fills the window, as MawGram reads the complete list.
    pub(super) fn prefetch_folder(&mut self, visible_end: usize) {
        let pause = self.folders.plan.page;
        let next = match self.folder_page() {
            DialogPage::Initial | DialogPage::More => true,
            // Only its own failure ends by itself.
            DialogPage::Retry => pause.is_some(),
            _ => false,
        };
        if next
            && self.dialog_filter == DialogFilter::All
            && self.filter.trim().is_empty()
            && visible_end >= self.filtered.len().saturating_sub(5)
            && pause.is_none_or(|(at, _)| at <= Instant::now())
        {
            let archived = self.start_folder_page();
            self.folders.plan.reading = Some(archived);
            self.commands.push(Command::FolderPage { archived });
        }
    }

    /// The button below the list.
    pub(crate) fn request_folder_page(&mut self) {
        if self.auth == Auth::Authorized
            && self.folders.custom(self.scope)
            && !matches!(self.folder_page(), DialogPage::Loading | DialogPage::End)
        {
            let archived = self.start_folder_page();
            self.commands.push(Command::Dialogs { archived });
        }
    }

    fn start_folder_page(&mut self) -> bool {
        let archived = self.pages[0] == DialogPage::End;
        self.pages[usize::from(archived)] = DialogPage::Loading;
        archived
    }

    /// A long list with many failures keeps its pause until it is complete.
    pub(super) fn folder_page_read(&mut self, archived: bool) {
        self.folders
            .plan
            .reading
            .take_if(|reading| *reading == archived);
        if self.pages[usize::from(archived)] == DialogPage::End {
            self.folders.plan.page = None;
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
        if self.folders.custom(self.scope) {
            self.folders.release(&[self.primary, self.secondary]);
            if self.folders.dirty || self.folders.time_changes(self.folder_time()) {
                self.refilter();
            }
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
