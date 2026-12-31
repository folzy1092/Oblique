// SPDX-License-Identifier: GPL-3.0-or-later
//! The links of an own message come after its text, and their size counts.
use super::*;
use oblique_telegram::{Mark, Marks, Style};

const SITE: &str = "https://example.com";

fn sizes(m: &Model) -> (usize, usize) {
    let t = &m.timelines[&PEER];
    (t.text_bytes, t.rows.iter().map(row_bytes).sum())
}

fn send(m: &mut Model, id: i32) {
    let (scope, random_id) = (m.scope, i64::from(id));
    let marks = vec![Mark::lab(0..SITE.len(), Style::Address)];
    for event in [
        Event::Pending {
            reply_to: None,
            options: Default::default(),
            request: None,
            peer: PEER,
            random_id,
            text: SITE.into(),
        },
        Event::Sent {
            peer: PEER,
            random_id,
            id: MessageId(id),
        },
        Event::SentAt {
            peer: PEER,
            id: MessageId(id),
            date: 100,
            byline: Default::default(),
            marks: Marks::lab(marks),
        },
    ] {
        m.ingest(scope, event);
    }
}

#[test]
fn the_links_of_a_sent_message_are_counted_and_go_with_it() {
    let mut m = setup();
    send(&mut m, 6);
    let row = &m.timelines[&PEER].rows[5];
    assert!(row.text == SITE && !row.extra.marks.is_empty());
    let (counted, real) = sizes(&m);
    assert_eq!(counted, real);
    let scope = m.scope;
    let gone = Event::Deleted {
        peer: Some(PEER),
        ids: (1..=6).map(MessageId).collect(),
    };
    m.ingest(scope, gone);
    assert_eq!(sizes(&m), (0, 0));
}
