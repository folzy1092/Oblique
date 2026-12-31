// SPDX-License-Identifier: GPL-3.0-or-later
//! Messages, deletions, pins, gaps, pages, folders and requests in any order.
//! After a quiet moment the window has to show what Telegram has.
use super::reading::text;
use super::*;
use std::cmp::Reverse;
use std::collections::{BTreeMap, VecDeque};

/// A small generator, so that a failure can be repeated.
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % end as u64) as usize
    }

    fn once_in(&mut self, times: usize) -> bool {
        self.below(times) == 0
    }
}

struct Chat {
    /// The number, the date and whether it is an own one.
    messages: Vec<(i32, i32, bool)>,
    read: i32,
    archived: bool,
}

/// What the worker has not told the window yet.
enum Update {
    Message(usize, i32, i32),
    Deleted(usize, i32),
    Read(usize, i32, u32),
    Pinned(usize, bool),
    Order(bool, Vec<usize>),
    Archived(usize, bool),
}

/// Telegram, the facts which the worker keeps, and what is on its way.
struct World {
    random: Random,
    chats: Vec<Chat>,
    pins: [Vec<usize>; 2],
    known: BTreeMap<usize, Option<(i32, i32)>>,
    asked: bool,
    updates: VecDeque<Update>,
    commands: VecDeque<Command>,
    /// The date with which the pages of both lists continue.
    cursors: [Option<i32>; 2],
    rules: Rules,
    id: i32,
    now: Instant,
}

const CHATS: usize = 60;
const NAMED: [usize; 2] = [5, 43];

fn peer(chat: usize) -> PeerId {
    PeerId(chat as i64 + 1)
}

fn chat(peer: PeerId) -> usize {
    peer.0 as usize - 1
}

impl World {
    fn new(seed: u64) -> Self {
        let chats = (0..CHATS as i32).map(|chat| Chat {
            // Numbers are never shared, and a deletion names nothing else.
            messages: [(200, 800_000), (300, 899_999)]
                .map(|(id, date)| (id - chat, date - chat, false))
                .into(),
            read: 300 - chat,
            archived: chat % 9 == 8,
        });
        let exclude = |kind| seed % 3 == kind;
        Self {
            random: Random(seed * 104_729),
            chats: chats.collect(),
            pins: [vec![6, 39, 1], vec![17]],
            known: BTreeMap::new(),
            asked: false,
            updates: VecDeque::new(),
            commands: VecDeque::new(),
            cursors: [Some(i32::MAX); 2],
            rules: Rules {
                exclude_archived: exclude(1),
                exclude_read: exclude(2),
                ..PEOPLE
            },
            id: 300,
            now: Instant::now(),
        }
    }

    fn last(&self, chat: usize) -> (i32, i32) {
        let (id, date, _) = *self.chats[chat].messages.last().unwrap();
        (id, date)
    }

    fn unread(&self, chat: usize) -> u32 {
        let Chat { messages, read, .. } = &self.chats[chat];
        messages
            .iter()
            .filter(|(id, _, own)| id > read && !own)
            .count() as u32
    }

    fn row(&self, chat: usize) -> Dialog {
        let (id, _) = self.last(chat);
        Dialog {
            preview: format!("сообщение {id}"),
            top_message: MessageId(id),
            read_inbox_max_id: MessageId(self.chats[chat].read),
            unread: self.unread(chat),
            pinned: self.pins.iter().any(|pins| pins.contains(&chat)),
            ..row(peer(chat), self.chats[chat].archived)
        }
    }

    fn told(&mut self, chat: usize) -> (Dialog, DialogMetadata) {
        self.known.insert(chat, Some(self.last(chat)));
        (self.row(chat), self.facts(chat))
    }

    fn facts(&self, chat: usize) -> DialogMetadata {
        DialogMetadata {
            activity: self.known[&chat],
            ..fact(peer(chat), 0)
        }
    }

    /// The chats of one list from top to bottom.
    fn list(&self, archived: bool) -> Vec<usize> {
        let pins = &self.pins[usize::from(archived)];
        let rest = (0..CHATS).filter(|c| self.chats[*c].archived == archived && !pins.contains(c));
        let mut rest: Vec<_> = rest.collect();
        rest.sort_by_key(|chat| Reverse(self.last(*chat).1));
        pins.iter().copied().chain(rest).collect()
    }

    fn folder(&self) -> Vec<usize> {
        let mut rest: Vec<_> = (0..CHATS)
            .filter(|c| !NAMED.contains(c))
            .filter(|c| !(self.rules.exclude_archived && self.chats[*c].archived))
            .filter(|c| !self.rules.exclude_read || self.unread(*c) > 0)
            .collect();
        rest.sort_by_key(|chat| Reverse(self.last(*chat).1));
        NAMED.into_iter().chain(rest).collect()
    }

    fn write(&mut self, chat: usize, own: bool) -> (i32, i32) {
        self.id += 1;
        let date = 900_000 + self.id;
        self.chats[chat].messages.push((self.id, date, own));
        (self.id, date)
    }

    /// Something happens in Telegram.
    fn happen(&mut self, m: &mut Model) {
        let chat = self.random.below(CHATS);
        let archived = self.chats[chat].archived;
        let list = usize::from(archived);
        let update = match self.random.below(12) {
            0..=4 => {
                let (id, date) = self.write(chat, false);
                Update::Message(chat, id, date)
            }
            5 if self.chats[chat].messages.len() > 1 => {
                let (id, ..) = self.chats[chat].messages.pop().unwrap();
                self.chats[chat].read = self.chats[chat].read.min(self.last(chat).0);
                Update::Deleted(chat, id)
            }
            6 => {
                let messages = &self.chats[chat].messages;
                let (id, ..) = messages[self.random.below(messages.len())];
                self.chats[chat].read = self.chats[chat].read.max(id);
                Update::Read(chat, self.chats[chat].read, self.unread(chat))
            }
            7 => {
                let pinned = !self.pins[list].contains(&chat);
                self.pins[list].retain(|other| *other != chat);
                if pinned {
                    self.pins[list].insert(0, chat);
                }
                Update::Pinned(chat, pinned)
            }
            8 if !self.pins[list].is_empty() => {
                let turn = self.random.below(self.pins[list].len());
                self.pins[list].rotate_left(turn);
                if self.random.once_in(2) && !self.pins[list].contains(&chat) {
                    self.pins[list].push(chat);
                }
                Update::Order(archived, self.pins[list].clone())
            }
            9 => {
                self.pins[list].retain(|other| *other != chat);
                self.chats[chat].archived ^= true;
                Update::Archived(chat, !archived)
            }
            10 if m.dialog(peer(chat)).is_some() => return self.send(m, chat),
            11 if self.random.once_in(4) => return self.gap(m, chat),
            _ => return,
        };
        self.updates.push_back(update);
    }

    /// The user writes here, or takes the message back before it has gone.
    fn send(&mut self, m: &mut Model, chat: usize) {
        while self.tell(m) {}
        let peer = peer(chat);
        let random_id = i64::from(self.id);
        let words = format!("сообщение {}", self.id + 1);
        m.clock.set(900_000 + self.id, Instant::now());
        m.pending.push(crate::model::Pending {
            reply_to: None,
            options: Default::default(),
            request: None,
            peer,
            id: random_id,
            text: words,
            forward: None,
        });
        m.sending(peer);
        self.maybe_frame(m);
        if self.random.once_in(3) {
            return m.ingest(SCOPE, Event::Aborted(random_id));
        }
        // The worker reads nothing else in the meantime.
        while self.tell(m) {}
        if m.pending[0].text != format!("сообщение {}", self.id + 1) {
            return m.ingest(SCOPE, Event::Aborted(random_id));
        }
        let (id, date) = self.write(chat, true);
        let (number, byline) = (MessageId(id), Default::default());
        m.ingest(
            SCOPE,
            Event::Sent {
                peer,
                random_id,
                id: number,
            },
        );
        m.ingest(
            SCOPE,
            Event::SentAt {
                peer,
                id: number,
                date,
                byline,
                marks: Default::default(),
            },
        );
        self.raise(m, chat, (id, date));
    }

    /// The worker has lost the thread in one chat or everywhere. What has
    /// happened there in the meantime nobody will tell.
    fn gap(&mut self, m: &mut Model, chat: usize) {
        while self.tell(m) {}
        let all = self.random.once_in(2);
        let lost = if all { 5 } else { 1 };
        for _ in 0..lost {
            let chat = if all { self.random.below(CHATS) } else { chat };
            // Below the pages which are read only the chat itself says so.
            if all && m.dialog(peer(chat)).is_none() {
                continue;
            }
            for _ in 0..self.random.below(4) {
                self.write(chat, false);
            }
            if self.random.once_in(3) && self.chats[chat].messages.len() > 1 {
                self.chats[chat].messages.pop();
                self.chats[chat].read = self.chats[chat].read.min(self.last(chat).0);
            }
            if self.random.once_in(3) {
                self.chats[chat].read = self.last(chat).0;
            }
        }
        for (known, last) in &mut self.known {
            if all || *known == chat {
                *last = None;
            }
        }
        let peer = (!all).then_some(peer(chat));
        m.ingest(SCOPE, Event::HistoryReset { peer });
    }

    /// What the worker says about a new last message.
    fn raise(&mut self, m: &mut Model, chat: usize, last: (i32, i32)) {
        if self.known.get(&chat).is_none_or(Option::is_none) {
            m.ingest(SCOPE, Event::Unlisted(vec![peer(chat)]));
        }
        if let Some(known) = self.known.get_mut(&chat)
            && *known < Some(last)
        {
            *known = Some(last);
            self.pass(m, vec![self.facts(chat)]);
        }
    }

    /// The worker keeps the facts to itself until somebody asks for folders.
    fn pass(&self, m: &mut Model, facts: Vec<DialogMetadata>) {
        if self.asked {
            m.ingest(SCOPE, Event::FolderMetadata(facts));
        }
    }

    /// The worker passes the next update on.
    fn tell(&mut self, m: &mut Model) -> bool {
        let Some(update) = self.updates.pop_front() else {
            return false;
        };
        match update {
            Update::Message(chat, id, date) => {
                m.ingest(SCOPE, text(peer(chat), id, date));
                self.raise(m, chat, (id, date));
            }
            Update::Deleted(chat, id) => {
                let ids = vec![MessageId(id)];
                m.ingest(SCOPE, Event::Deleted { peer: None, ids });
                if let Some(known) = self.known.get_mut(&chat)
                    && known.take_if(|(last, _)| *last == id).is_some()
                {
                    self.pass(m, vec![self.facts(chat)]);
                }
            }
            Update::Read(chat, through, unread) => {
                let (peer, through) = (peer(chat), MessageId(through));
                m.ingest(
                    SCOPE,
                    Event::Inbox {
                        peer,
                        through,
                        unread,
                    },
                );
            }
            Update::Pinned(chat, pinned) => {
                let peer = peer(chat);
                m.ingest(SCOPE, Event::DialogPinned { peer, pinned });
            }
            Update::Order(archived, chats) => {
                let peers = chats.into_iter().map(peer).collect();
                m.ingest(SCOPE, Event::PinnedOrder { archived, peers });
            }
            Update::Archived(chat, archived) => {
                let peer = peer(chat);
                m.ingest(SCOPE, Event::Archived { peer, archived });
            }
        }
        true
    }

    /// The worker carries out the next command. It passes on afterwards what
    /// comes in the meantime, so the answer can be newer than that.
    fn carry_out(&mut self, m: &mut Model) {
        let Some(command) = self.commands.pop_front() else {
            return;
        };
        // The number of unread messages in such an update has no date.
        let read = |update: &Update| matches!(update, Update::Read(..) | Update::Deleted(..));
        while self.updates.iter().any(read) {
            self.tell(m);
        }
        match command {
            Command::Folders { ticket } => {
                self.asked = true;
                let named = NAMED.map(peer);
                let result = Ok(lab_folders(&[("Папка", &named, self.rules)]));
                let metadata = self.known.keys().map(|chat| self.facts(*chat)).collect();
                m.ingest(
                    SCOPE,
                    Event::Folders {
                        ticket,
                        result,
                        metadata,
                    },
                );
            }
            Command::FolderChats { ticket, ref peers } => {
                let result = match self.random.below(12) {
                    0 if peers.len() > 1 => Err(Failure::Timeout),
                    1 if peers.len() > 1 => Err(Failure::Denied),
                    _ => Ok(peers.iter().map(|peer| self.told(chat(*peer))).unzip()),
                };
                m.ingest(SCOPE, Event::FolderChats { ticket, result });
            }
            Command::FolderPage { archived } => self.page(m, archived, 10),
            Command::Dialogs { archived } => self.page(m, archived, 5),
            _ => {}
        }
    }

    fn page(&mut self, m: &mut Model, archived: bool, size: usize) {
        let list = usize::from(archived);
        let below = self.cursors[list].unwrap();
        let mut rows = self.list(archived);
        if below < i32::MAX {
            rows.retain(|c| !self.pins[list].contains(c) && self.last(*c).1 < below);
        }
        let more = rows.len() > size;
        rows.truncate(size.max(self.pins[list].len() + 1));
        if let Some(last) = rows.last() {
            self.cursors[list] = Some(self.last(*last).1);
        }
        let told = rows.into_iter().map(|chat| self.told(chat));
        let (dialogs, facts): (Vec<_>, Vec<_>) = told.unzip();
        self.pass(m, facts);
        m.ingest(
            SCOPE,
            Event::Dialogs {
                archived,
                dialogs,
                more,
            },
        );
    }

    fn maybe_frame(&mut self, m: &mut Model) {
        if self.random.once_in(3) {
            self.frame(m);
        }
    }

    fn frame(&mut self, m: &mut Model) {
        m.apply_dialog_order();
        m.prepare_folder_frame();
        for (i, dialog) in m.dialogs.iter().enumerate() {
            assert_eq!(m.indices[&dialog.peer], i);
        }
        assert_eq!(m.indices.len(), m.dialogs.len());
        let rows: HashSet<_> = m.filtered.iter().collect();
        assert_eq!(rows.len(), m.filtered.len(), "no chat twice");
        m.request_folders_at(self.now);
        self.commands.extend(std::mem::take(&mut m.commands));
    }

    /// The differences between Telegram and what the window shows.
    fn faults(&self, m: &mut Model) -> Vec<String> {
        let mut faults = vec![];
        let mut compare = |list: &str, shown: Vec<i64>, chats: Vec<usize>| {
            let expected: Vec<_> = chats.into_iter().map(|chat| peer(chat).0).collect();
            if shown != expected {
                faults.push(format!("{list} {shown:?}, but {expected:?}"));
            }
        };
        m.folder_action(Action::Choose(SCOPE, TabId::Folder(2)));
        compare("folder", numbers(m), self.folder());
        m.folder_action(Action::Choose(SCOPE, TabId::All));
        compare("all", numbers(m), self.list(false));
        m.select_folder(true);
        compare("archive", numbers(m), self.list(true));
        let content = |d: &Dialog| (d.top_message.0, d.preview.clone(), d.unread, d.pinned);
        for chat in 0..CHATS {
            let shown = m.dialog(peer(chat)).map(content);
            let expected = content(&self.row(chat));
            if shown.as_ref() != Some(&expected) {
                faults.push(format!("chat {}: {shown:?}, but {expected:?}", chat + 1));
            }
        }
        faults
    }
}

#[test]
fn any_mixture_of_events_and_requests_ends_as_telegram_has_it() {
    const RUNS: u64 = 300;
    let mut wrong = vec![];
    for seed in 1..=RUNS {
        let mut w = World::new(seed);
        let mut m = Model::new(SCOPE);
        m.ingest(SCOPE, Event::Auth(Auth::Authorized));
        m.clock.set(900_000, Instant::now());
        w.frame(&mut m);
        w.carry_out(&mut m);
        for _ in 0..150 {
            w.now += Duration::from_millis(700);
            match w.random.below(9) {
                0 => m.folder_action(Action::Choose(SCOPE, TabId::Folder(2))),
                1 => m.folder_action(Action::Choose(SCOPE, TabId::All)),
                2 if w.random.once_in(3) => m.select_folder(true),
                // The user scrolls.
                2 | 3 => m.prefetch_dialogs(0..m.filtered.len()),
                4..=6 => w.happen(&mut m),
                _ => {}
            }
            if !w.random.once_in(3) {
                w.tell(&mut m);
            }
            if w.random.once_in(2) {
                w.carry_out(&mut m);
            }
            w.maybe_frame(&mut m);
        }
        // Then nothing happens for a while, and the user looks at everything.
        for step in 0..150 {
            w.now += Duration::from_secs(10);
            match step {
                0 => m.folder_action(Action::Choose(SCOPE, TabId::Folder(2))),
                50 => m.select_folder(true),
                75 => m.folder_action(Action::Choose(SCOPE, TabId::All)),
                _ => {}
            }
            m.prefetch_dialogs(0..m.filtered.len());
            // The button below a page which has brought nothing new.
            if m.page() == DialogPage::Manual && !m.folders.custom(SCOPE) {
                m.request_dialogs();
            }
            while w.tell(&mut m) {}
            w.frame(&mut m);
            w.carry_out(&mut m);
        }
        let mut faults = w.faults(&mut m);
        if m.pages != [DialogPage::End; 2] {
            faults.push("a list has not been read to its end".into());
        }
        if !faults.is_empty() {
            wrong.push(format!("run {seed}: {}", faults.join("\n    ")));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {RUNS} runs\n{}",
        wrong.len(),
        wrong[..wrong.len().min(4)].join("\n")
    );
}
