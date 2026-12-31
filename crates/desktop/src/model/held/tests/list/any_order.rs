// SPDX-License-Identifier: GPL-3.0-or-later
//! Pages, answers, news and breaks can come in any order. Each row has to stay
//! the one of its chat, because a text goes to the chat of the row. The numbers
//! are fixed, so a failure can be repeated.
use super::*;
use crate::model::fixture::Dice;
use std::collections::{BTreeMap, VecDeque};

fn title(peer: i64) -> String {
    format!("Чат {peer}")
}

/// What Telegram has.
struct Server {
    rows: BTreeMap<i64, Dialog>,
    /// This connection has had them on a page.
    given: HashSet<i64>,
}

impl Server {
    fn facts(&self, peers: &[i64]) -> Vec<DialogMetadata> {
        let date = |peer: &i64| self.rows[peer].top_message.0;
        peers.iter().map(|p| fact(*p, date(p), date(p))).collect()
    }

    fn rows(&self, peers: &[i64]) -> Vec<Dialog> {
        peers.iter().map(|peer| self.rows[peer].clone()).collect()
    }

    fn answer(&mut self, m: &mut Model, command: Command) {
        match command {
            Command::Folders { ticket } => folders(m, ticket),
            Command::Dialogs { archived } | Command::FolderPage { archived } => {
                let left = self.rows.values().filter(|row| row.archived == archived);
                let mut left: Vec<_> = left.filter(|r| !self.given.contains(&r.peer.0)).collect();
                left.sort_by_key(|row| (!row.pinned, std::cmp::Reverse(row.top_message.0)));
                let more = left.len() > 4;
                let page: Vec<_> = left.iter().take(4).map(|row| row.peer.0).collect();
                self.given.extend(&page);
                tell(m, Event::FolderMetadata(self.facts(&page)));
                let page = Event::Dialogs {
                    archived,
                    dialogs: self.rows(&page),
                    more,
                };
                tell(m, page);
            }
            Command::FolderChats { ticket, ref peers } => {
                let peers = peers.iter().map(|peer| peer.0);
                let peers: Vec<_> = peers.filter(|p| self.rows.contains_key(p)).collect();
                let result = Ok((self.rows(&peers), self.facts(&peers)));
                tell(m, Event::FolderChats { ticket, result });
            }
            _ => (),
        }
    }

    /// Something changes, and only a connection tells of it.
    fn change(&mut self, m: &mut Model, peer: i64, dice: &mut Dice, next: &mut i32) {
        match dice.roll(4) {
            0 => {
                *next += 1;
                let row = self.rows.entry(peer).or_insert_with(|| {
                    let mut row = fixture::contact_dialog(PeerId(900_001));
                    (row.peer, row.title) = (PeerId(peer), title(peer));
                    (row.archived, row.pinned) = (dice.roll(2) == 0, dice.roll(2) == 0);
                    row
                });
                row.top_message = MessageId(*next);
                if m.online() {
                    let news = super::super::freeze::message(PeerId(peer), *next);
                    tell(m, Event::Message(news));
                }
            }
            _ if m.online() => (),
            1 => _ = self.rows.remove(&peer),
            what => {
                if let Some(row) = self.rows.get_mut(&peer) {
                    if what == 2 {
                        row.archived = !row.archived;
                    }
                    row.pinned = what == 3 && !row.pinned;
                }
            }
        }
    }
}

fn run(seed: u64) {
    let mut m = listed();
    fixture::load(&mut m, 24, 20);
    m.offline_fixture = false;
    m.timelines.clear();
    m.primary = None;
    for row in &mut m.dialogs {
        (row.title, row.pinned) = (title(row.peer.0), false);
        row.top_message = MessageId(1_000 - row.peer.0 as i32);
        (row.read_inbox_max_id, row.unread) = (row.top_message, 0);
    }
    let rows = m.dialogs.iter().map(|row| (row.peer.0, row.clone()));
    let mut server = Server {
        rows: rows.collect(),
        given: HashSet::new(),
    };
    let peers: Vec<_> = server.rows.keys().copied().collect();
    tell(&mut m, Event::FolderMetadata(server.facts(&peers)));
    let mut dice = Dice(seed * 0x9E37_79B9 + 1);
    let mut asked = VecDeque::new();
    let start = Instant::now();
    let (mut next, mut second) = (20_000, 0);
    for step in 0..350 {
        // At the end everything is answered.
        let over = step >= 150;
        let online = m.online();
        match dice.roll(16) {
            _ if over && online => {
                second += 5;
                m.select_folder(step % 2 == 0);
                m.request_dialogs();
                m.request_folders_at(start + Duration::from_secs(second));
                asked.extend(std::mem::take(&mut m.commands));
                while let Some(command) = asked.pop_front() {
                    server.answer(&mut m, command);
                }
            }
            4 if online && dice.roll(3) == 0 => {
                asked.clear();
                m.hold();
            }
            what if !online && (over || what == 4) => {
                server.given.clear();
                tell(&mut m, Event::Auth(Auth::Authorized));
            }
            0..=3 => {
                let peer = 1 + dice.roll(30) as i64;
                server.change(&mut m, peer, &mut dice, &mut next);
            }
            5 | 6 if online => m.select_folder(dice.roll(2) == 0),
            7 | 8 if online => m.request_dialogs(),
            9..=11 => {
                if let Some(command) = asked.pop_front() {
                    server.answer(&mut m, command);
                }
            }
            12 => second += dice.roll(8),
            13 => m.apply_dialog_order(),
            _ => m.request_folders_at(start + Duration::from_secs(second)),
        }
        asked.extend(std::mem::take(&mut m.commands));
        order(&mut m);
        for row in &m.dialogs {
            assert_eq!(row.title, title(row.peer.0), "{seed}, step {step}");
        }
    }
    let facts = |row: &Dialog| (row.peer.0, row.archived, row.pinned, row.top_message.0);
    let mut shown: Vec<_> = m.dialogs.iter().map(facts).collect();
    shown.sort();
    let real: Vec<_> = server.rows.values().map(facts).collect();
    assert_eq!(shown, real, "{seed}");
}

#[test]
fn every_row_stays_the_one_of_its_chat_in_any_order() {
    for seed in 1..=300 {
        run(seed);
    }
}
