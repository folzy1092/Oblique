// SPDX-License-Identifier: GPL-3.0-or-later
//! A doubt stands until this connection has told the messages around it.
use super::*;

/// The numbers of the messages which came during a break.
const MISSED: [i32; 3] = [100, 101, 102];
const FIRST: MessageId = MessageId(MISSED[0]);

fn missed(like: &Message) -> Vec<Message> {
    let new = MISSED.map(|id| Message {
        id: MessageId(id),
        text: format!("Новое {id}"),
        ..like.clone()
    });
    new.into()
}

/// The connection is back, but the page of the open chat is still to come.
fn back(x: &mut Screen, listed: &Dialog) -> u64 {
    x.m.commands.clear();
    x.tell(Event::Auth(Auth::Authorized));
    x.tell(Event::Dialogs {
        archived: false,
        dialogs: vec![listed.clone()],
        more: false,
    });
    let commands = std::mem::take(&mut x.m.commands);
    let mut asked = commands.iter().filter_map(|command| match command {
        Command::History { request, peer, .. } if *peer == PERSON => Some(*request),
        _ => None,
    });
    asked.next().expect("a page")
}

fn page(x: &mut Screen, request: u64, messages: Vec<Message>, next: Option<MessageId>) {
    x.tell(Event::History {
        peer: PERSON,
        request,
        head: None,
        next,
        messages,
    });
    x.m.commands.clear();
}

/// The second break comes while the first one still leaves a hole.
#[test]
fn a_doubt_outlives_two_breaks_until_the_message_is_told() {
    for hole in [false, true] {
        for deleted in [false, true] {
            let mut x = Screen::new(PERSON);
            let listed = x.m.dialog(PERSON).unwrap().clone();
            let old: Vec<_> = x.m.timelines[&PERSON].rows.iter().cloned().collect();
            let new = missed(&old[2]);
            x.tell(Event::Repairing);
            let request = back(&mut x, &listed);
            let rows = if hole { vec![] } else { old };
            page(
                &mut x,
                request,
                [rows, new.clone()].concat(),
                hole.then_some(FIRST),
            );
            let id = MessageId(MISSED[1]);
            x.delete(id, both(1));
            x.tell(Event::Repairing);
            assert!(x.notice().contains(UNKNOWN), "{hole} {deleted}");
            let request = back(&mut x, &listed);
            assert!(x.notice().contains(UNKNOWN), "{hole} {deleted}");
            let mut rows = new;
            rows.retain(|row| !deleted || row.id != id);
            page(&mut x, request, rows, Some(FIRST));
            assert_eq!(x.notice().contains(UNKNOWN), !deleted, "{hole}");
        }
    }
}

/// The message is not in the chat any more, but only because the chat was to be
/// read anew. The number of it is now in the hole.
#[test]
fn a_hole_says_nothing_about_a_message_in_it() {
    let mut x = Screen::new(PERSON);
    let listed = x.m.dialog(PERSON).unwrap().clone();
    let old: Vec<_> = x.m.timelines[&PERSON].rows.iter().cloned().collect();
    let new = missed(&old[2]);
    let request = x.delete(OWN, both(1));
    x.tell(Event::HistoryReset { peer: Some(PERSON) });
    x.answer(request, Err(Failure::Unconfirmed));
    // An edit of an older message overtakes the page.
    let edited = Message {
        edited: true,
        ..old[1].clone()
    };
    x.tell(Event::Message(edited));
    assert!(x.has(MessageId(2)) && x.notice().contains(UNKNOWN));
    x.tell(Event::Repairing);
    assert!(x.notice().contains(UNKNOWN));
    let request = back(&mut x, &listed);
    assert!(x.notice().contains(UNKNOWN));
    page(&mut x, request, new.clone(), Some(FIRST));
    assert!(x.has(MessageId(2)) && x.has(FIRST) && !x.has(OWN));
    assert!(x.notice().contains(UNKNOWN));
    // Neither does another break before the hole is filled.
    x.tell(Event::Repairing);
    assert!(x.notice().contains(UNKNOWN));
    let request = back(&mut x, &listed);
    assert!(x.notice().contains(UNKNOWN));
    let mut rows = [old, new].concat();
    rows.retain(|row| row.id != OWN);
    page(&mut x, request, rows, None);
    assert!(!x.notice().contains(UNKNOWN));
}
