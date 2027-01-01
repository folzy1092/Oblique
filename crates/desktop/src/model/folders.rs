// SPDX-License-Identifier: GPL-3.0-or-later
//! When the Telegram folders are read, and which chats the list or an open
//! folder still lacks. As in MawGram, nobody has to ask for either.
use super::*;
use crate::folder_view::Action;
use oblique_telegram::dialog_mute::UnixTime;
use oblique_telegram::folder_projection::{
    self, DialogMetadata, FolderSet, Invalid, TabId, Ticket,
};
use oblique_telegram::{FOLDER_CHATS, Failure, GroupInfo};
use std::collections::HashSet;

/// Facts which a live update left unknown or out of date are read again after
/// this time, and after twice as long whenever nothing came of it.
const REVISIT: Duration = Duration::from_secs(5);
const RAREST_REVISIT: Duration = Duration::from_secs(300);
/// The pause after a failure. For a page, or a chat which Telegram does not
/// show, it is twice as long each time.
const PAUSE: Duration = Duration::from_secs(60);
const LONGEST_PAUSE: Duration = Duration::from_secs(3600);
/// Chats from before a break wait for an answer, so their questions go on after
/// the last attempt, but only so often.
const SELDOM: Duration = Duration::from_secs(600);
/// Commands of the user wait for each request, so there is a pause after so
/// many of them which look for the closed chats.
const SEARCHES: u8 = 20;

#[derive(Default)]
pub(crate) struct Plan {
    asked: bool,
    /// The next attempt to read the folders, and the one to read chats.
    retry: Attempts,
    chats: Attempts,
    /// When the questions go on after the last attempt.
    seldom: Option<Instant>,
    /// The chats of the request under way, and what the list says about them.
    sent: Vec<PeerId>,
    /// It is for the only chat which a person has chosen among found messages.
    chosen: bool,
    before: HashMap<PeerId, Asked>,
    search: Option<Search>,
    /// Chats which Telegram does not show to this account.
    settled: HashSet<PeerId>,
    /// Single chats about which it did not answer.
    skipped: HashSet<PeerId>,
    /// Chats with news which are not in the list.
    pub(super) wanted: HashMap<PeerId, Want>,
    /// Every chat which the open folder names is loaded or settled.
    complete: bool,
    revisit: Option<Revisit>,
    /// The list of which a page is being read for a folder.
    reading: Option<bool>,
    /// When the next such page may follow a failure, and the pause before it.
    page: Option<(Instant, Duration)>,
}

/// When the next attempt may follow a refusal, and how many there have been.
#[derive(Default)]
struct Attempts(Option<Instant>, u8);

/// How long Telegram has to be left alone after a refusal.
fn demanded(error: Failure) -> Duration {
    match error {
        Failure::FloodWait(seconds) => Duration::from_secs(u64::from(seconds) + 1),
        _ => PAUSE,
    }
}

impl Attempts {
    fn refused(&self) -> bool {
        self.1 >= 3
    }

    fn refuse(&mut self, error: Failure, now: Instant) {
        self.1 = (self.1 + 1).min(3);
        let next = now.checked_add(demanded(error).max(PAUSE));
        self.0 = next.filter(|_| self.1 < 3);
    }

    fn ready(&self, now: Instant) -> bool {
        self.0.map_or(!self.refused(), |at| at <= now)
    }
}

/// A chat of the list at the time of the question.
struct Asked {
    row: Dialog,
    facts: Option<DialogMetadata>,
}

/// A single closed chat can have a request for a hundred refused.
#[derive(Default)]
struct Search {
    /// The chats of the refused request. Half of them are asked about at a time
    /// until the closed one is found.
    suspects: Vec<PeerId>,
    /// How many chats are clear, and how many of them are closed. The next
    /// request is so small that it probably meets no further one.
    clear: usize,
    closed: usize,
    /// More of them took too long.
    most: Option<usize>,
    /// Requests since the last pause.
    requests: u8,
}

impl Search {
    fn size(&self) -> usize {
        let size = self.clear.checked_div(2 * self.closed);
        let size = size.unwrap_or(FOLDER_CHATS).min(FOLDER_CHATS);
        size.min(self.most.unwrap_or(size)).max(1)
    }
}

#[derive(Default)]
pub(super) struct Want {
    /// Something has happened since the last question.
    news: bool,
    /// Telegram did not show the chat, so the next question waits.
    after: Option<(Instant, Duration)>,
    /// The last message since the question. The answer may not know it.
    last: Option<Message>,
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
        self.chats = Default::default();
        self.skipped = Default::default();
    }

    /// The chats of the list are out of date, and the next request may ask.
    pub(super) fn revisit_now(&mut self, now: Instant) {
        self.revisit = Some(Revisit {
            due: now,
            pause: REVISIT,
            unknown: usize::MAX,
            tried: HashSet::new(),
        });
    }

    /// Something has happened in a chat which no list has brought.
    fn want(&mut self, peer: PeerId, message: Option<&Message>, now: Instant) {
        let want = self.wanted.entry(peer).or_default();
        want.news = true;
        if let Some(message) = message
            && self.sent.contains(&peer)
            && want
                .last
                .as_ref()
                .is_none_or(|last| last.id.0 < message.id.0)
        {
            want.last = Some(message.clone());
        }
        self.once_more(now);
    }

    /// News is worth one more attempt after the last one.
    fn once_more(&mut self, now: Instant) {
        if self.gave_up() {
            self.chats.0 = now.checked_add(PAUSE);
        }
    }

    /// The next attempt for the chats which nobody has described since a break.
    fn go_on(&mut self, now: Instant) {
        if self.gave_up() && self.seldom.take_if(|at| *at <= now).is_some() {
            self.skipped = Default::default();
            self.chats.0 = Some(now);
        }
    }

    /// The wanted chats of the next request.
    fn next_wanted(&mut self, size: usize, now: Instant) -> Vec<PeerId> {
        let due = |want: &Want| want.news && want.after.is_none_or(|(at, _)| at <= now);
        let due = self.wanted.iter().filter(|(_, want)| due(want));
        let peers: Vec<_> = due.map(|(peer, _)| *peer).take(size).collect();
        for peer in &peers {
            self.settled.remove(peer);
        }
        peers
    }

    fn postpone(&mut self, peer: PeerId, now: Instant) {
        if let Some(want) = self.wanted.get_mut(&peer) {
            let pause = want.after.map_or(PAUSE, |(_, pause)| pause * 2);
            let pause = pause.min(LONGEST_PAUSE);
            want.after = now.checked_add(pause).map(|at| (at, pause));
        }
    }

    pub(super) fn deleted(&mut self, peer: Option<PeerId>, ids: &[MessageId]) {
        for want in self.wanted.values_mut() {
            want.last.take_if(|last| {
                peer.map_or(last.peer.0 > -1_000_000_000_000, |peer| peer == last.peer)
                    && ids.contains(&last.id)
            });
        }
    }

    /// The chat is not in the list yet. Its line will be made of this message.
    pub(super) fn unsigned(&mut self, channel: PeerId, author: &Author) {
        let want = self.wanted.get_mut(&channel);
        if let Some(last) = want.and_then(|want| want.last.as_mut()) {
            unsigned::hide_author(last, author);
        }
    }

    /// Neither a message which waits for the answer nor a row from the time of
    /// the question may outlive its timer. Returns the date of the next one.
    pub(super) fn expire(&mut self, date: i32) -> Option<i32> {
        let over = |end: Option<i32>| end.is_some_and(|end| end <= date);
        for want in self.wanted.values_mut() {
            want.last.take_if(|last| over(last.extra.expires));
        }
        for Asked { row, .. } in self.before.values_mut() {
            if over(row.head.expires) {
                row.preview.clear();
                row.head = Default::default();
            }
        }
        let waiting = self.wanted.values().filter_map(|want| want.last.as_ref());
        let waiting = waiting.filter_map(|last| last.extra.expires);
        let asked = self.before.values();
        waiting
            .chain(asked.filter_map(|asked| asked.row.head.expires))
            .min()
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

    /// A folder may still name a chat which the account has left or deleted.
    pub(crate) fn forget(&mut self, peer: PeerId) {
        if let Some(search) = &mut self.search {
            search.suspects.retain(|p| *p != peer);
        }
        self.wanted.remove(&peer);
        self.settled.insert(peer);
    }

    /// Telegram does not show this chat, or no attempt to ask for it is left.
    pub(super) fn given_up(&self, peer: PeerId) -> bool {
        self.settled.contains(&peer) || self.gave_up()
    }

    /// No attempt to ask for any chat is left.
    fn gave_up(&self) -> bool {
        self.chats.refused() && self.chats.0.is_none()
    }

    /// No attempt is left. Only the user, a change, a new connection or much
    /// time helps.
    pub(crate) fn refused(&self) -> bool {
        self.retry.refused() || self.chats.refused()
    }

    /// The answer about some chats. Returns those about which there is nothing
    /// more to learn.
    fn answered(&mut self, error: Option<Failure>, now: Instant) -> Vec<PeerId> {
        use Failure::{Denied, Protocol, UnknownPeer};
        let sent = std::mem::take(&mut self.sent);
        let single = sent.len() == 1;
        let closed = single && matches!(error, Some(Denied | UnknownPeer | Protocol));
        // The others need not wait because of what a person has chosen.
        if error.is_none() || !self.chosen {
            self.pace(&sent, error, closed, now);
        }
        if closed {
            self.settled.insert(sent[0]);
            self.postpone(sent[0], now);
        } else if error.is_some() {
            for peer in &sent {
                if let Some(want) = self.wanted.get_mut(peer) {
                    want.news = true;
                }
            }
            return Vec::new();
        }
        if let Some(revisit) = &mut self.revisit {
            revisit.tried.extend(&sent);
        }
        sent
    }

    /// How many chats the next request is about, and when it may follow.
    fn pace(&mut self, sent: &[PeerId], error: Option<Failure>, closed: bool, now: Instant) {
        use Failure::{Denied, Protocol, Server, Timeout, UnknownPeer};
        let single = sent.len() == 1;
        if let Some(error) = error {
            let search = self.search.get_or_insert_default();
            match error {
                _ if closed => {
                    search.suspects.clear();
                    search.closed += 1;
                }
                Denied | UnknownPeer | Protocol | Server if !single => {
                    search.suspects = sent.to_vec();
                }
                Timeout if !single => search.most = Some(sent.len().div_ceil(2)),
                _ => {
                    if matches!(error, Server | Timeout) {
                        // This one was the reason, not the number of them.
                        search.suspects.clear();
                        search.most = None;
                        self.skipped.insert(sent[0]);
                        self.postpone(sent[0], now);
                    }
                    self.chats.refuse(error, now);
                }
            }
        }
        if error.is_none() || closed {
            self.chats = Default::default();
        }
        let wait = error.map_or(SELDOM, |error| demanded(error).max(SELDOM));
        self.seldom = now.checked_add(wait).filter(|_| self.gave_up());
        if let Some(search) = &mut self.search {
            if error.is_none() || closed {
                search.suspects.retain(|peer| !sent.contains(peer));
                search.clear += sent.len();
                // It may have been slow only for a moment.
                let most = search.most.map(|most| most + most.div_ceil(8));
                search.most = most.filter(|most| *most < FOLDER_CHATS);
            }
            search.requests += 1;
            if search.requests >= SEARCHES && !self.chats.refused() {
                search.requests = 0;
                self.chats.0 = self.chats.0.max(now.checked_add(PAUSE));
            }
        }
    }

    /// Whether it is time to read some of these chats again.
    fn revisit(&mut self, unknown: usize, now: Instant) -> bool {
        if unknown == 0 {
            self.revisit = None;
            return false;
        }
        let last = self.revisit.get_or_insert_with(|| Revisit {
            due: now + REVISIT,
            pause: REVISIT,
            unknown,
            tried: HashSet::new(),
        });
        if unknown > last.unknown {
            // Another one does not wait as long as those before it.
            last.due = last.due.min(now + REVISIT);
            last.pause = REVISIT;
            last.unknown = unknown;
        }
        if last.due > now {
            return false;
        }
        last.pause = if unknown < last.unknown {
            REVISIT
        } else {
            RAREST_REVISIT.min(last.pause * 2)
        };
        last.due = now + last.pause;
        last.unknown = unknown;
        true
    }

    /// The chats of the next such request.
    fn turn(&mut self, size: usize, doubtful: impl Iterator<Item = PeerId>) -> Vec<PeerId> {
        let Some(Revisit { tried, .. }) = &mut self.revisit else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let done = |peer: &PeerId| self.settled.contains(peer) || self.skipped.contains(peer);
        let open = doubtful.filter(|peer| !done(peer) && seen.insert(*peer));
        let mut open: Vec<_> = open.collect();
        if open.iter().all(|peer| tried.contains(peer)) {
            tried.clear();
        }
        open.retain(|peer| !tried.contains(peer));
        open.truncate(size);
        open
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
        let pause = self.page.map_or(PAUSE, |(_, pause)| pause * 2);
        let pause = pause.min(LONGEST_PAUSE);
        let wait = match error {
            Failure::FloodWait(seconds) => pause.max(Duration::from_secs(u64::from(seconds) + 1)),
            _ => pause,
        };
        self.page = Instant::now().checked_add(wait).map(|at| (at, pause));
        true
    }
}

/// The answer about one value of a chat. What has changed since the question
/// stays. If it is something else, the chat has to be asked about again.
fn take<T: PartialEq>(now: &mut T, before: &T, told: T) -> bool {
    if now == before {
        *now = told;
        return false;
    }
    *now != told
}

/// Whether the list shows this chat, which no page has brought. As in MawGram
/// (History::shouldBeInChatList), a channel which the account has left and a
/// chat whose history is deleted are not there, however old the folder is.
fn listed(dialog: &Dialog) -> bool {
    let channel = dialog.peer.0 < -1_000_000_000_000;
    let empty = dialog.top_message.0 == 0;
    match dialog.group.as_deref() {
        Some(GroupInfo::Migrated) => false,
        _ if dialog.pinned => true,
        Some(GroupInfo::Active(_) | GroupInfo::Partial) => true,
        Some(_) => !channel && !empty,
        None => !empty,
    }
}

impl Model {
    /// The messages from before a group became a supergroup are found as well,
    /// and the old group is the only way to them. As in MawGram it is no part
    /// of the list otherwise.
    fn reads_moved(&self, dialog: &Dialog) -> bool {
        self.global_search.awaits() == Some(dialog.peer)
            && matches!(dialog.group.as_deref(), Some(GroupInfo::Migrated))
    }

    /// A line which waits for the person can only be reached in its chat.
    fn shows(&self, dialog: &Dialog) -> bool {
        listed(dialog) || self.unsent(dialog.peer) || self.reads_moved(dialog)
    }

    /// After the first chats of a connection, after a change on any device and
    /// while chats or facts are missing. Called for every frame.
    pub(crate) fn request_folders(&mut self) {
        self.request_folders_at(Instant::now());
    }

    pub(super) fn request_folders_at(&mut self, now: Instant) {
        // One request at a time. A change in the meantime needs one more.
        if self.auth != Auth::Authorized
            || (self.dialogs.is_empty() && !self.global_search.opens())
                && self.pages[0] != DialogPage::End
            || self.folders.book.loading(self.scope)
        {
            return;
        }
        let missing = self.missing_folder_chats();
        let plan = &mut self.folders.plan;
        if !plan.asked && plan.retry.ready(now) {
            if let Some(ticket) = self.folders.book.begin(self.scope) {
                plan.asked = true;
                self.commands.push(Command::Folders { ticket });
            }
            return;
        }
        // A person waits for the chat of a found message, so it goes alone and
        // no earlier refusal of another one stands in its way.
        let found = self.global_search.awaits();
        if !self.untold.is_empty() {
            plan.go_on(now);
        }
        // The list needs its chats even if the folders cannot be read.
        if found.is_none() && !plan.chats.ready(now) {
            return;
        }
        let peers = if let Some(peer) = found {
            plan.settled.remove(&peer);
            vec![peer]
        } else {
            self.next_chats(missing, now)
        };
        if peers.is_empty() {
            return;
        }
        let Some(ticket) = self.folders.book.begin_chats(self.scope) else {
            return;
        };
        let known = peers.iter().filter_map(|peer| self.dialog(*peer));
        let known = known.map(|row| {
            let facts = self.folders.facts(row.peer);
            let row = row.clone();
            (row.peer, Asked { row, facts })
        });
        self.folders.plan.before = known.collect();
        let plan = &mut self.folders.plan;
        for peer in &peers {
            if let Some(want) = plan.wanted.get_mut(peer) {
                (want.news, want.last) = (false, None);
            }
        }
        plan.sent.clone_from(&peers);
        plan.chosen = found.is_some();
        self.commands.push(Command::FolderChats { ticket, peers });
    }

    /// Those with news come first, then the ones which the open folder names.
    fn next_chats(&mut self, missing: Vec<PeerId>, now: Instant) -> Vec<PeerId> {
        let plan = &mut self.folders.plan;
        let size = plan.search.as_ref().map_or(FOLDER_CHATS, Search::size);
        if let Some(search) = &plan.search
            && !search.suspects.is_empty()
        {
            let half = search.suspects.len().div_ceil(2);
            return search.suspects[..half.min(search.most.unwrap_or(half))].to_vec();
        }
        let mut peers = plan.next_wanted(size, now);
        if peers.is_empty() {
            let missing = missing.into_iter();
            let missing = missing.filter(|peer| !plan.skipped.contains(peer));
            peers = missing.take(size).collect();
        }
        if peers.is_empty() {
            peers = self.doubtful_chats(size, now);
        }
        let plan = &mut self.folders.plan;
        if peers.is_empty() && plan.revisit.is_none() {
            plan.search = None;
        }
        peers
    }

    /// Something has happened in this chat. If no page has brought it yet, it
    /// is read by itself, because its row belongs above the others now.
    pub(super) fn want_chat(&mut self, peer: PeerId, message: Option<&Message>) {
        let plan = &mut self.folders.plan;
        if self.untold.contains(&peer) {
            // The chat exists, whatever an answer since the return has said.
            if message.is_some() && !plan.sent.contains(&peer) {
                plan.settled.remove(&peer);
                plan.skipped.remove(&peer);
                self.folders.order.outdated.insert(peer);
                plan.once_more(Instant::now());
            }
        } else if !self.indices.contains_key(&peer)
            && self.dialogs.len() + plan.wanted.len() < MAX_DIALOGS
        {
            plan.want(peer, message, Instant::now());
        }
    }

    /// How long a window where nothing else happens may sleep until then.
    pub(crate) fn folders_due(&self) -> Option<Duration> {
        let now = Instant::now();
        let plan = &self.folders.plan;
        let revisit = plan.revisit.as_ref().map(|revisit| revisit.due);
        let page = plan.page.filter(|_| self.folders.custom(self.scope));
        let page = page.map(|(at, _)| at);
        let wanted = plan.wanted.values().filter(|want| want.news);
        let wanted = wanted.filter_map(|want| want.after.map(|(at, _)| at));
        let seldom = plan.seldom.filter(|_| !self.untold.is_empty());
        let times = [plan.retry.0, plan.chats.0, seldom, revisit, page];
        let waits = times.into_iter().flatten().chain(wanted);
        let waits = waits.map(|at| at.saturating_duration_since(now));
        waits.filter(|wait| !wait.is_zero()).min()
    }

    /// Chats which only Telegram can describe again, those on the screen first.
    /// The order of every list depends on the last messages.
    fn doubtful_chats(&mut self, size: usize, now: Instant) -> Vec<PeerId> {
        // The first page of a connection tells about most of them by itself.
        if !self.first_page && self.pages.contains(&DialogPage::Loading) {
            return Vec::new();
        }
        let folder = self.folders.custom(self.scope);
        let folders = &mut self.folders;
        let uncertain = if folder { &folders.uncertain[..] } else { &[] };
        let outdated = &mut folders.order.outdated;
        let due = folders.plan.revisit(outdated.len() + uncertain.len(), now);
        // There is nothing to read about the others.
        let readable = |peer: &PeerId| {
            let index = self.indices.get(peer);
            index.is_some_and(|&i| !crate::folder_view::closed(&self.dialogs[i]))
        };
        // An open chat gets its messages only after this answer, so it does not
        // wait for the others.
        let open = [self.primary, self.secondary].into_iter().flatten();
        let open = open.filter(|peer| self.untold.contains(peer) && outdated.contains(peer));
        let open = open.filter(readable);
        let mut peers: Vec<_> = open.take(size).collect();
        if due {
            outdated.retain(readable);
            let shown = self.filtered.iter().map(|&i| self.dialogs[i].peer);
            let all = self.dialogs.iter().map(|d| d.peer);
            let outdated = |peer: &PeerId| outdated.contains(peer);
            let first = shown.filter(outdated).chain(uncertain.iter().copied());
            let rest = first.chain(all.filter(outdated));
            let rest = rest.filter(|peer| !peers.contains(peer));
            let rest = folders.plan.turn(size - peers.len(), rest);
            peers.extend(rest);
        }
        peers
    }

    /// The person wants the messages of a chat which Telegram has not described.
    /// If nobody asks about it by himself any more, this is a new attempt.
    pub(super) fn describe_again(&mut self, peer: PeerId) {
        let plan = &mut self.folders.plan;
        let outdated = &mut self.folders.order.outdated;
        if plan.gave_up() {
            plan.chats = Default::default();
        } else if outdated.contains(&peer) {
            return;
        }
        plan.settled.remove(&peer);
        plan.skipped.remove(&peer);
        outdated.insert(peer);
        if let Some(t) = self.timelines.get_mut(&peer) {
            t.older.failed = false;
        }
    }

    /// Chats which the open folder names and no page has brought yet. MawGram
    /// reads them by themselves too.
    fn missing_folder_chats(&mut self) -> Vec<PeerId> {
        let folder = self.folders.custom(self.scope);
        let plan = &mut self.folders.plan;
        if plan.complete || !folder {
            return Vec::new();
        }
        let named = self.folders.book.named(self.scope);
        let missing: Vec<_> = named
            .filter(|peer| !self.indices.contains_key(peer) && !plan.settled.contains(peer))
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
            plan.retry.refuse(error, Instant::now());
        } else {
            plan.retry = Default::default();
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
        let now = Instant::now();
        let error = result.as_ref().err().copied();
        let asked = self.folders.plan.sent.clone();
        let before = std::mem::take(&mut self.folders.plan.before);
        // Chats in which something else has happened since the question.
        let mut again = Vec::new();
        let mut late = Vec::new();
        let mut known = Vec::new();
        if let Ok((dialogs, mut metadata)) = result {
            let mut found = Vec::new();
            let mut pins = false;
            // Left or deleted while there was no connection.
            let kept = |peer: PeerId| self.untold.contains(&peer) && !self.is_open(peer);
            let gone = dialogs
                .iter()
                .filter(|told| kept(told.peer) && !self.shows(told));
            let gone: HashSet<_> = gone.map(|told| told.peer).collect();
            self.leave_list(&gone);
            for told in dialogs {
                let peer = told.peer;
                if self.indices.contains_key(&peer) {
                    known.push(peer);
                    let facts = metadata.iter_mut().find(|facts| facts.peer == peer);
                    // Or has a page brought it in the meantime?
                    if before
                        .get(&peer)
                        .is_none_or(|asked| self.renew(asked, told, facts, &mut pins))
                    {
                        again.push(peer);
                    }
                } else if !self.folders.plan.settled.contains(&peer) && self.shows(&told) {
                    // It has not been left or deleted since the question.
                    found.push(told);
                }
            }
            metadata.retain(|row| {
                self.indices.contains_key(&row.peer) || found.iter().any(|d| d.peer == row.peer)
            });
            self.learn_folder_facts(metadata);
            self.insert_found(found);
            if pins {
                self.arrange_pins();
            } else if !before.is_empty() {
                self.refilter_after_event();
            }
            let plan = &mut self.folders.plan;
            for peer in plan.sent.clone() {
                if self.indices.contains_key(&peer) {
                    late.extend(plan.wanted.remove(&peer).and_then(|want| want.last));
                } else {
                    plan.settled.insert(peer);
                    plan.postpone(peer, now);
                }
            }
        }
        for peer in self.folders.plan.answered(error, now) {
            self.folders.order.outdated.remove(&peer);
        }
        for message in late {
            let row = self.dialog(message.peer);
            if row.is_some_and(|row| message.id.0 > row.top_message.0) {
                self.count_incoming(&message, false);
                self.arrived(message.peer, message.id, message.date);
                self.update_preview(&message);
                // There may have been others before it.
                again.push(message.peer);
            }
        }
        self.folders.order.outdated.extend(again);
        for peer in known {
            self.told(peer);
        }
        // Nobody tells more about an open chat which was left out or refused,
        // or about any chat after the last attempt.
        let gave_up = self.folders.plan.gave_up();
        for peer in [self.primary, self.secondary].into_iter().flatten() {
            let waits = self.folders.order.outdated.contains(&peer);
            let over = gave_up || asked.contains(&peer) && !waits;
            if !over || !self.untold.contains(&peer) {
                continue;
            }
            if peer.0 > 0 {
                // A person's messages can be read without it.
                self.told(peer);
            } else if let Some(t) = self.timelines.get_mut(&peer) {
                t.older.failed = true;
            }
        }
        self.drop_vanished();
        self.settle_found(&asked, error);
    }

    /// The pages have ended without these chats, and Telegram has left them out
    /// of its answer as well.
    pub(super) fn drop_vanished(&mut self) {
        let gone = self.untold.iter().filter(|&&peer| {
            let row = self.dialog(peer);
            let ended = row.is_some_and(|d| self.pages[usize::from(d.archived)] == DialogPage::End);
            ended && !self.folders.order.outdated.contains(&peer) && !self.is_open(peer)
        });
        let gone = gone.copied().collect();
        if self.dialogs.len() < MAX_DIALOGS {
            self.leave_list(&gone);
        }
    }

    /// A page describes a chat from the last connection. The worker handles no
    /// update while it waits for a page, so this is the latest news. Returns
    /// whether the pins have changed.
    pub(super) fn renew_row(&mut self, told: Dialog) -> bool {
        let peer = told.peer;
        let asked = Asked {
            row: self.dialogs[self.indices[&peer]].clone(),
            facts: self.folders.facts(peer),
        };
        self.folders.order.outdated.insert(peer);
        let mut pins = false;
        if !self.renew(&asked, told, None, &mut pins) {
            self.folders.order.outdated.remove(&peer);
        }
        self.told(peer);
        pins
    }

    /// The answer about a chat which the list has already. Returns whether
    /// something else has happened there since the question.
    fn renew(
        &mut self,
        asked: &Asked,
        mut told: Dialog,
        facts: Option<&mut DialogMetadata>,
        pins: &mut bool,
    ) -> bool {
        let peer = told.peer;
        // First of all what is forbidden there now. When the worker lists a
        // group first in a connection, no other event says it.
        if let Some(info) = told.group.take() {
            self.learn_group(peer, info);
        }
        if self.group_unavailable(peer) {
            return false;
        }
        let known = self.folders.facts(peer);
        let live = known.and_then(|facts| facts.activity);
        let was = asked.facts.and_then(|facts| facts.activity);
        let before = &asked.row;
        let row = &mut self.dialogs[self.indices[&peer]];
        let mut again = take(&mut row.mute, &before.mute, told.mute);
        again |= take(&mut row.unread_mark, &before.unread_mark, told.unread_mark);
        if let Some(facts) = facts {
            // An own message on its way has no number yet.
            let mut unsent = self.pending.iter().filter(|p| p.peer == peer);
            let unsent = unsent.any(|p| p.options.schedule_date.is_none());
            if unsent || live != was && live > facts.activity {
                again |= live != facts.activity;
                facts.activity = live;
            }
            let mention = known.and_then(|facts| facts.has_unread_mention);
            if mention != asked.facts.and_then(|facts| facts.has_unread_mention) {
                again |= mention != facts.has_unread_mention;
                facts.has_unread_mention = mention;
            }
        }
        if !self.folders.order.outdated.contains(&peer) {
            return again;
        }
        let last = |row: &Dialog| (row.top_message, row.head.clone());
        let latest = last(&told);
        again |= take(&mut row.title, &before.title, told.title);
        let newest = live.map_or(0, |(id, _)| id).max(row.top_message.0);
        let news = told.top_message.0 >= newest;
        let count = (row.read_inbox_max_id, row.unread);
        let read = told.read_inbox_max_id.0.max(count.0.0);
        let counted = count == (before.read_inbox_max_id, before.unread)
            || news && told.read_inbox_max_id.0 == read;
        let same = last(row) == last(before) && row.preview == before.preview;
        if same && live == was || news && told.top_message != row.top_message {
            row.top_message = told.top_message;
            let hidden = row.group.as_deref().is_some_and(GroupInfo::hide_preview);
            row.preview = if hidden { String::new() } else { told.preview };
            self.next_expiry = content::sooner(self.next_expiry, told.head.expires);
            row.head = told.head;
            if self.timelines.get(&peer).is_none_or(|t| !t.refreshing_head) {
                self.live_heads.remove(&peer);
            }
        } else {
            again |= last(row) != latest || row.preview != told.preview;
        }
        let place = (row.pinned, row.archived);
        if place != (before.pinned, before.archived) {
            again |= place != (told.pinned, told.archived);
        } else if place != (told.pinned, told.archived) {
            (row.pinned, row.archived) = (told.pinned, told.archived);
            *pins = true;
            self.hold_view(|moving| moving == peer);
            self.folders.order.listed(peer);
        }
        if counted {
            self.inbox(peer, MessageId(read), Some(told.unread));
            self.recent.headed(peer);
        } else {
            again |= count != (told.read_inbox_max_id, told.unread);
        }
        again
    }

    pub(super) fn learn_folder_facts(&mut self, metadata: Vec<DialogMetadata>) {
        let top = |peer| Some(self.dialogs[*self.indices.get(&peer)?].top_message.0);
        self.folders.update(metadata, top);
        self.folders.dirty |= self.folders.custom(self.scope);
    }

    pub(crate) fn folder_action(&mut self, action: Action) {
        if !self.shows_chats() {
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

    /// Opens the tab beside the open one. As in MawGram it stops at both ends.
    pub(crate) fn near_folder(&mut self, next: bool) {
        let open = self.folders.book.selected(self.scope);
        let hidden = self.folders.hide_all.then_some(TabId::All);
        let mut ids: Vec<_> = self
            .folders
            .book
            .tabs(self.scope)
            .iter()
            .map(|t| t.id())
            .collect();
        if !next {
            ids.reverse();
        }
        // With Premium the tab of all chats can stand between the folders.
        let mut after = ids.into_iter().skip_while(|&id| Some(id) != open).skip(1);
        if let Some(id) = after.find(|&id| Some(id) != hidden) {
            self.folder_action(Action::Choose(self.scope, id));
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

    /// Whether chats which the open folder names are not even on their way.
    pub(crate) fn folder_waits(&self) -> bool {
        let plan = &self.folders.plan;
        let paused = !plan.skipped.is_empty() || !plan.chats.ready(Instant::now());
        self.folders.custom(self.scope) && !plan.complete && paused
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
            && self.online()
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
        if self.folders.hide_all
            && !self.archived
            && self.folders.book.selected(self.scope) == Some(TabId::All)
        {
            let tabs = self.folders.book.tabs(self.scope).iter();
            let folder = tabs.map(|tab| tab.id()).find(|&id| id != TabId::All);
            if let Some(folder) = folder {
                self.folder_action(Action::Choose(self.scope, folder));
            }
        }
        let now = self.folder_time();
        if self.folders.counts_change(now) {
            self.folders
                .count(self.scope, &self.dialogs, self.notify_defaults, now);
        }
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
