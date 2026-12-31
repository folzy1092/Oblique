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
            forward: Some(author("Борис", 3)),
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
        t.search.neighbors = vec![post(peer, 5)];
        let mut copy = t.rows[1].answered();
        assert!(copy.origin.is_some());
        t.note_answered(MessageId(91), Ok(copy.clone()));
        copy.origin = None;
        t.note_answered(MessageId(90), Ok(copy));
        let index = m.indices[&peer];
        m.dialogs[index].head.who = Who::of(&post(peer, 1).byline);
    }
    m
}

/// Whatever still names somebody in this chat.
fn named(m: &Model, peer: PeerId) -> Vec<String> {
    let t = &m.timelines[&peer];
    let mut names = vec![];
    let copies = t.results.iter().chain(&t.search.neighbors);
    for row in t.rows.iter().chain(copies) {
        let line = &row.byline;
        if line.portrait != Portrait::None {
            names.push(format!("portrait {}", row.id.0));
        }
        for author in [&line.author, &line.speaker].into_iter().flatten() {
            names.push(format!("{} {}", author.name, row.id.0));
        }
    }
    for id in [90, 91] {
        let answered::Original::Found(answered) = t.original(MessageId(id)) else {
            panic!("the answered post is known")
        };
        names.push(format!("{} {id}", answered.author.unwrap().name));
    }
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
    // Anna has posted the copy too. Whose words it repeats says its header.
    let expected = [
        "Канал 1",
        "Канал 1",
        "Канал 2",
        "Канал 2",
        "Канал 1",
        "Канал 1",
        "Канал 5",
        "Канал 5",
        "Канал 90",
        "Канал 91",
    ];
    assert_eq!(named(&m, CHANNEL), expected);
    let copy = &m.timelines[&CHANNEL].rows[1];
    let header = copy.extra.above.as_ref().unwrap();
    assert_eq!(&*header.forward.as_ref().unwrap().name, "Борис");
    assert_eq!(named(&m, NEIGHBOUR), before);
    // Posts which are described like this from the beginning do not change, so
    // nothing is measured again.
    let revision = m.timelines[&CHANNEL].shared_revision;
    m.ingest(m.scope, Event::Unsigned(news));
    assert_eq!(m.timelines[&CHANNEL].shared_revision, revision);
    assert_eq!(named(&m, CHANNEL), expected);
}
