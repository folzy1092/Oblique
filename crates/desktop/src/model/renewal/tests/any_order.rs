// SPDX-License-Identifier: GPL-3.0-or-later
//! Everything which can happen around a break, in an order nobody has thought
//! of. The numbers are fixed, so a failure can be repeated.
use super::*;

/// Small and good enough to mix the steps.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}

/// What must be true after every step.
fn check(s: &mut Stand, what: &str) {
    let m = &s.m;
    for (i, dialog) in m.dialogs.iter().enumerate() {
        assert_eq!(m.indices.get(&dialog.peer), Some(&i), "{what}");
    }
    assert_eq!(m.indices.len(), m.dialogs.len(), "{what}");
    for t in m.timelines.values() {
        let ids: Vec<_> = t.rows.iter().map(|row| row.id.0).collect();
        assert!(ids.is_sorted_by(|a, b| a < b), "{what}: {ids:?}");
    }
    if m.held.is_some() {
        assert!(m.auth == Auth::Offline && m.shows_chats(), "{what}");
        assert!(m.commands.is_empty() && m.send_requested.is_empty());
    }
    for command in &m.commands {
        match command {
            Command::History { peer, .. } => assert!(!m.untold.contains(peer), "{what}"),
            Command::Read { peer, .. } => {
                let t = &m.timelines[peer];
                assert!(!m.untold.contains(peer) && t.renewal.is_none(), "{what}");
            }
            _ => (),
        }
    }
}

fn newest(s: &Stand) -> i32 {
    *s.server.last_key_value().unwrap().0
}

/// Answers whatever was asked. A message is stored or refused.
fn answer(s: &mut Stand, stores: bool, left: &mut usize) {
    s.serve();
    for command in std::mem::take(&mut s.m.commands) {
        let event = match &command {
            Command::Read {
                request,
                peer,
                through,
            } => Reply::Read {
                peer: *peer,
                request: *request,
                through: *through,
            },
            Command::Send {
                request,
                peer,
                text,
                options,
                ..
            } if stores => {
                *left += 1;
                Reply::Pending {
                    options: *options,
                    request: Some(*request),
                    peer: *peer,
                    random_id: *left as i64,
                    text: text.clone(),
                    reply_to: None,
                }
            }
            Command::Send { .. } => command.failure_scope().failed(Failure::Denied),
            // The next page is asked for with the last one, and comes later.
            Command::History { .. } => {
                s.m.commands.push(command);
                continue;
            }
            _ => continue,
        };
        s.m.ingest(s.m.scope, event);
    }
}

fn run(seed: u64) {
    let mut dice = Dice(seed);
    let mut s = stand(260);
    let (mut written, mut left) = (0, 0);
    for step in 0..160 {
        let online = s.m.online();
        let kind = dice.roll(12);
        match kind {
            0 if online => s.cut(),
            0..=2 if !online => {
                let missed = [0, 3, 70, 200][dice.roll(4) as usize];
                s.back(missed);
            }
            1..=3 => answer(&mut s, dice.roll(2) == 0, &mut left),
            4 if online => {
                let row = message(newest(&s) + 1);
                s.server.insert(row.id.0, row.clone());
                s.m.ingest(s.m.scope, Reply::Message(row));
            }
            // Without a connection only Telegram knows about it.
            5 | 6 => {
                let id = newest(&s) - dice.roll(120) as i32;
                if id < newest(&s) && s.server.remove(&id).is_some() && online {
                    let ids = vec![MessageId(id)];
                    let peer = Some(PEER);
                    s.m.ingest(s.m.scope, Reply::Deleted { peer, ids });
                }
            }
            7 => s.wheel(400.),
            8 => s.wheel(-900.),
            9 => {
                s.m.open(OTHER);
                s.frame(vec![]);
                check(&mut s, "another chat");
                if dice.roll(2) == 0 && online {
                    s.cut();
                }
                s.m.open(PEER);
            }
            10 => {
                if s.m.composer(PEER).is_empty() && s.m.send_requested.is_empty() {
                    written += 1;
                    let text = format!("Моё {written}");
                    s.m.update_composer(&Default::default(), PEER, text);
                }
                s.m.request_send(PEER);
            }
            _ => (0..10).for_each(|_| s.frame(vec![])),
        }
        s.frame(vec![]);
        check(&mut s, &format!("seed {seed}, step {step}, kind {kind}"));
        // A text is on its way, with the worker, or still in the editor.
        let kept = !s.m.composer(PEER).is_empty() || s.m.send_requested.contains_key(&PEER);
        assert_eq!(
            written,
            left + usize::from(kept),
            "seed {seed}, step {step}"
        );
    }
    // In the end the window shows what Telegram has.
    if !s.m.online() {
        s.back(0);
    }
    s.serve_all();
    for _ in 0..3 {
        // After too many pages, or beside a hole, the person goes on.
        s.m.renew_more(PEER);
        s.serve_all();
    }
    assert!(s.t().renewal.is_none(), "seed {seed}");
    let ids = s.ids();
    let server: Vec<_> = s.server.range(ids[0]..).map(|(id, _)| *id).collect();
    assert_eq!(ids, server, "seed {seed}");
    assert!(ids.iter().all(|id| s.m.confirmed(PEER, MessageId(*id))));
}

#[test]
fn breaks_and_everything_around_them_can_come_in_any_order() {
    for seed in [1, 2, 0x5eed] {
        run(seed);
    }
}
