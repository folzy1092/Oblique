// SPDX-License-Identifier: GPL-3.0-or-later
//! The update about an edit can be late, while the question already reads the
//! new words. The window has to hear them before it hears the offer.
use super::reaction_counts::{current, history, incoming, load, summary};
use super::*;
use crate::Message;

fn arrives(message: t::Message, pts: i32) -> Input {
    let channel = message.peer_id == peer_of(CHANNEL);
    let message = message.into();
    let pts_count = 1;
    let update = if channel {
        t::UpdateNewChannelMessage {
            message,
            pts,
            pts_count,
        }
        .into()
    } else {
        t::UpdateNewMessage {
            message,
            pts,
            pts_count,
        }
        .into()
    };
    incoming(6, vec![update])
}

fn rows(told: Vec<Event>) -> Vec<Message> {
    let rows = told.into_iter().map(|event| match event {
        Event::Message(row) => row,
        _ => panic!("expected a message"),
    });
    rows.collect()
}

/// The date of the edit is there even if Telegram does not want it marked.
#[tokio::test]
async fn the_window_hears_the_words_which_were_read_before_the_offer() {
    for peer in [PERSON, GROUP, CHANNEL] {
        for (out, hidden) in [(true, false), (true, true), (false, false), (false, true)] {
            let (a, mut events) = account(Arc::new(TestVault::default()));
            let mut old = own(peer, 43);
            (old.out, old.message) = (out, "Старый текст".into());
            if !out && peer != PERSON {
                old.from_id = Some(peer_of(PERSON));
            }
            let mut new = old.clone();
            new.message = "Новый текст".into();
            (new.edit_date, new.edit_hide) = (Some(SERVER - 60), hidden);
            let script = vec![config(), found(peer, vec![new.into()])];
            let (script, _, ticket) = recorded(script, usize::MAX);
            let mut c = connected(&a, script).await;
            c.boxes.try_set_channel_state(99, 10);
            c.process(arrives(old, 11)).await.unwrap();
            assert_eq!(rows(drain(&mut events))[0].text, "Старый текст");

            c.command(check(peer, &[43], &ticket)).await.unwrap();
            let mut told = drain(&mut events);
            offered(&mut told, peer);
            let now = rows(told);
            assert_eq!(now.len(), 1, "{peer:?} {out} {hidden}");
            assert_eq!((now[0].peer, now[0].id), (peer, MessageId(43)));
            assert_eq!((&*now[0].text, now[0].edited), ("Новый текст", !hidden));
            assert_eq!(now[0].outgoing, out);
            // The answer has named the author, whom the update had left out.
            let author = now[0].byline.speaker.as_ref().map(|author| &*author.name);
            assert!(out || peer != GROUP || author == Some("Local fixture"));
        }
    }
}

fn edited() -> t::Message {
    let mut message = own(PERSON, 43);
    message.edit_date = Some(SERVER - 120);
    message
}

/// The strictest copy counts, also one which still waits for its turn.
#[tokio::test]
async fn a_message_which_is_told_again_keeps_its_limits() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = vec![config(), found(PERSON, vec![edited().into()])];
    let (script, _, ticket) = recorded(script, usize::MAX);
    let mut c = connected(&a, script).await;
    // Position 11 is missing.
    let mut strict = edited();
    strict.noforwards = true;
    let waiting = t::UpdateEditMessage {
        message: strict.into(),
        pts: 12,
        pts_count: 1,
    };
    c.process(incoming(6, vec![waiting.into()])).await.unwrap();
    assert!(drain(&mut events).is_empty());
    c.command(check(PERSON, &[43], &ticket)).await.unwrap();
    let mut told = drain(&mut events);
    offered(&mut told, PERSON);
    assert!(rows(told)[0].extra.protected);
}

/// The window forgets the reactions together with the old row.
#[tokio::test]
async fn a_message_which_is_told_again_keeps_its_reactions() {
    let liked = |count| {
        let reaction = t::ReactionEmoji {
            emoticon: "🔥".into(),
        };
        let one = t::ReactionCount {
            chosen_order: None,
            reaction: reaction.into(),
            count,
        };
        let mut message = edited();
        message.reactions = Some(summary(vec![one.into()]).into());
        message
    };
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = vec![
        history(vec![liked(1)]),
        config(),
        found(PERSON, vec![liked(2).into()]),
    ];
    let (script, _, ticket) = recorded(script, usize::MAX);
    let mut c = connected(&a, script).await;
    load(&mut c).await;
    let start = current();
    drain(&mut events);
    // Two answers of the same second are not told apart.
    while current() == start {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    c.command(check(PERSON, &[43], &ticket)).await.unwrap();
    let mut told = drain(&mut events);
    offered(&mut told, PERSON);
    let [
        Event::Message(row),
        Event::ReactionCounts {
            peer: PERSON,
            id,
            counts,
        },
    ] = &told[..]
    else {
        panic!("{} events", told.len())
    };
    assert_eq!((row.id, *id), (MessageId(43), MessageId(43)));
    assert_eq!(counts[..], [("🔥", 2)]);
}

/// The window keeps its question if nothing differs, and closes it for another
/// file with the same name.
#[tokio::test]
async fn an_unchanged_file_is_told_as_the_same_one() {
    use super::pictures::slow::note;
    let file = |size| {
        let mut message = edited();
        message.media = Some(note(size).into());
        message
    };
    for size in [1000, 2000] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let script = vec![
            history(vec![file(1000)]),
            config(),
            found(PERSON, vec![file(size).into()]),
        ];
        let (script, _, ticket) = recorded(script, usize::MAX);
        let mut c = connected(&a, script).await;
        load(&mut c).await;
        let told = drain(&mut events);
        let Event::History { messages, .. } = &told[0] else {
            panic!()
        };
        assert!(messages[0].document.is_some());
        c.command(check(PERSON, &[43], &ticket)).await.unwrap();
        let mut told = drain(&mut events);
        offered(&mut told, PERSON);
        assert_eq!(rows(told) == messages[..], size == 1000);
    }
}

/// A reaction can give the message a hidden date of an edit, and its update
/// names none. Files which were read long ago are forgotten. The file is another
/// revision then, but the same one for the person.
#[tokio::test]
async fn another_revision_can_still_be_the_same_file() {
    use super::pictures::slow::note;
    let first = (42, 1000, "note.txt");
    let file = |(number, size, name): (i64, usize, &str), date: Option<i32>| {
        let mut message = own(PERSON, 43);
        let mut media = note(size);
        if let Some(e::Document::Document(file)) = &mut media.document {
            let file_name = name.into();
            file.id = number;
            file.attributes = vec![t::DocumentAttributeFilename { file_name }.into()];
        }
        message.media = Some(media.into());
        (message.edit_date, message.edit_hide) = (date, date.is_some());
        message
    };
    let date = Some(SERVER - 60);
    for (before, now, others, same) in [
        (None, first, 0, true),
        (date, first, 2048, true),
        (None, (43, 1000, "note.txt"), 0, false),
        (None, (42, 1001, "note.txt"), 0, false),
        (None, (42, 1000, "other.txt"), 0, false),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let script = vec![
            history(vec![file(first, before)]),
            config(),
            found(PERSON, vec![file(now, date).into()]),
        ];
        let (script, _, ticket) = recorded(script, usize::MAX);
        let mut c = connected(&a, script).await;
        load(&mut c).await;
        let told = drain(&mut events);
        let Event::History { messages, .. } = &told[0] else {
            panic!()
        };
        let owner = c.wire.session.owner().unwrap().unwrap();
        for id in 1000..1000 + others {
            let other = own(PERSON, id);
            let media = Some(note(1000).into());
            let other = t::Message { media, ..other }.into();
            c.targets.observe(&other, owner).unwrap();
        }
        c.command(check(PERSON, &[43], &ticket)).await.unwrap();
        let mut told = drain(&mut events);
        offered(&mut told, PERSON);
        let (now, then) = (&rows(told)[0], &messages[0]);
        assert_eq!((&now.text, now.edited), (&then.text, then.edited));
        assert!(!same || now.extra.kind == then.extra.kind);
        let (now, then) = (now.document.as_ref(), then.document.as_ref());
        // Nothing but the same revision may be loaded.
        assert!(now != then);
        assert_eq!(now.unwrap().same_file(then.unwrap()), same);
    }
}

/// The other posts in the window have the names of their authors, too.
#[tokio::test]
async fn a_channel_which_hides_its_authors_now_is_told_with_the_check() {
    let answer = |shows| {
        let mut post = own(CHANNEL, 43);
        (post.out, post.post) = (false, true);
        post.from_id = Some(peer_of(PERSON));
        post.edit_date = Some(SERVER - 60);
        let news = channel(|c| {
            (c.megagroup, c.broadcast, c.creator) = (false, true, true);
            (c.signatures, c.signature_profiles) = (shows, shows);
        });
        described(CHANNEL, vec![post.into()], vec![user(6, false)], vec![news])
    };
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = vec![config(), answer(true), answer(false), answer(false)];
    let (script, _, ticket) = recorded(script, usize::MAX);
    let mut c = connected(&a, script).await;
    for (author, stops) in [
        ("Local fixture", false),
        ("Synthetic channel", true),
        ("Synthetic channel", false),
    ] {
        c.command(check(CHANNEL, &[43], &ticket)).await.unwrap();
        let mut told = drain(&mut events);
        if stops {
            let Some(Event::Unsigned(news)) = told.pop() else {
                panic!("the other posts keep their authors")
            };
            assert_eq!(news.len(), 1);
            assert_eq!((news[0].0, &*news[0].1.name), (CHANNEL, author));
        }
        offered(&mut told, CHANNEL);
        let row = &rows(told)[0];
        assert_eq!(&*row.byline.speaker.as_ref().unwrap().name, author);
    }
}

/// The answer about a message which is gone already is not asked for again.
#[tokio::test]
async fn the_authors_are_hidden_even_if_the_message_is_gone() {
    let answer = |shows, message: Option<e::Message>| {
        let news = channel(|c| {
            (c.megagroup, c.broadcast, c.creator) = (false, true, true);
            (c.signatures, c.signature_profiles) = (shows, shows);
        });
        let gone = t::MessageEmpty {
            id: 43,
            peer_id: Some(peer_of(CHANNEL)),
        };
        let row = message.unwrap_or(gone.into());
        described(CHANNEL, vec![row], vec![], vec![news])
    };
    let mut post = own(CHANNEL, 43);
    (post.out, post.post) = (false, true);
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = vec![
        config(),
        answer(true, Some(post.into())),
        answer(false, None),
    ];
    let (script, _, ticket) = recorded(script, usize::MAX);
    let mut c = connected(&a, script).await;
    let ask = || check(CHANNEL, &[43], &ticket);
    c.command(ask()).await.unwrap();
    offered(&mut drain(&mut events), CHANNEL);
    c.command(ask()).await.unwrap_err();
    let told = drain(&mut events);
    assert!(
        told.iter()
            .any(|event| matches!(event, Event::Deleted { .. }))
    );
    let Some(Event::Unsigned(news)) = told.last() else {
        panic!("the other posts keep their authors")
    };
    assert_eq!((news.len(), news[0].0), (1, CHANNEL));
}

/// Nobody could say what the question would be about.
#[tokio::test]
async fn an_edited_message_without_a_row_is_not_offered() {
    let mut message = edited();
    message.date = -1;
    let script = vec![config(), found(PERSON, vec![message.into()])];
    let asked = ask(script, PERSON, &[43]).await;
    assert_eq!(asked.result, Err(Failure::Server));
    assert!(asked.told.is_empty());
}
