// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use oblique_telegram::{AccountId, Extra, Headers, Kind, TextKind};

const CHANNEL: PeerId = PeerId(2);
const NEIGHBOUR: PeerId = PeerId(3);

fn author(name: &str, color: u8) -> Author {
    Author {
        name: name.into(),
        color,
    }
}

/// A post of a channel which shows that Anna has written it.
fn post(peer: PeerId, id: i32) -> Message {
    let anna = author("Анна", 2);
    Message {
        peer,
        id: MessageId(id),
        text: format!("Публикация {id}"),
        text_kind: TextKind::Plain,
        outgoing: false,
        edited: false,
        date: 1_800_000_000 + id,
        document: None,
        byline: Byline {
            group: 7,
            author: Some(anna.clone()),
            speaker: Some(anna),
            portrait: Portrait::Of(PeerId(501)),
            brief: Brief::Speaker(8),
            ..Default::default()
        },
        extra: Extra::default(),
    }
}

fn model() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 3, 0);
    for peer in [CHANNEL, NEIGHBOUR] {
        let mut copy = post(peer, 2);
        let above = Headers {
            forward: Some(author("Анна", 2)),
            copied: true,
            ..Headers::default()
        };
        copy.extra.above = Some(above.into());
        let mut service = post(peer, 3);
        service.byline = Byline::default();
        service.extra.kind = Kind::Service("Анна закрепила публикацию".into());
        let rows = vec![post(peer, 1), copy, service];
        let t = m.timelines.entry(peer).or_default();
        *t = Timeline::default();
        t.page(peer, rows);
        t.results = vec![post(peer, 1)];
        t.note_answered(MessageId(90), Ok(post(peer, 90).answered()));
        let index = m.indices[&peer];
        m.dialogs[index].head.who = Who::of(&post(peer, 1).byline);
    }
    m
}

/// Whatever still names somebody in this chat.
fn named(m: &Model, peer: PeerId) -> Vec<String> {
    let t = &m.timelines[&peer];
    let mut names = vec![];
    for row in t.rows.iter().chain(&t.results) {
        let line = &row.byline;
        if line.portrait != Portrait::None {
            names.push(format!("portrait {}", row.id.0));
        }
        for author in [&line.author, &line.speaker].into_iter().flatten() {
            names.push(format!("{} {}", author.name, row.id.0));
        }
    }
    let answered::Original::Found(answered) = t.original(MessageId(90)) else {
        panic!("the answered post is known")
    };
    names.push(format!("{} 90", answered.author.unwrap().name));
    names.extend(m.dialog(peer).unwrap().head.who.name().map(str::to_owned));
    names
}

#[test]
fn a_channel_which_hides_its_authors_takes_them_from_the_loaded_posts() {
    let mut m = model();
    let before = named(&m, NEIGHBOUR);
    assert_eq!(named(&m, CHANNEL), before);
    let news = vec![(CHANNEL, author("Канал", 4)), (PeerId(99), author("", 0))];
    m.ingest(m.scope, Event::Unsigned(news.clone()));
    // The copy still says whose words it repeats, as the header above it does.
    let expected = [
        "Канал 1",
        "Канал 1",
        "Анна 2",
        "Анна 2",
        "Канал 1",
        "Канал 1",
        "Канал 90",
    ];
    assert_eq!(named(&m, CHANNEL), expected);
    assert_eq!(named(&m, NEIGHBOUR), before);
    // Posts which are described like this from the beginning do not change, so
    // nothing is measured again.
    let revision = m.timelines[&CHANNEL].shared_revision;
    m.ingest(m.scope, Event::Unsigned(news));
    assert_eq!(m.timelines[&CHANNEL].shared_revision, revision);
    assert_eq!(named(&m, CHANNEL), expected);
}
