// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::authors::tests::{OWNER, channel, header, person, supergroup, text, user};
use e::MessageMedia as M;
use grammers_client::tl::Deserializable;

fn names() -> Names {
    let mut names = Names::default();
    let people = [
        person(6, "Анна", ""),
        person(7, "Пётр", "Ильин"),
        person(OWNER, "Мария", ""),
    ];
    let chats = [
        channel(9, "Клуб", false).into(),
        channel(11, "Новости", false).into(),
    ];
    names.learn(&people, &chats);
    names
}

fn row(m: &t::Message) -> Message {
    let row = content::row(m.clone().into(), None, &names(), OWNER);
    row.unwrap().unwrap()
}

/// A message of Anna in a direct chat or in the group.
fn answer(peer: e::Peer, change: impl FnOnce(&mut t::MessageReplyHeader)) -> t::Message {
    let mut header = t::MessageReplyHeader::from_bytes(&[0; 4]).unwrap();
    header.reply_to_msg_id = Some(3);
    change(&mut header);
    let mut m = text(peer);
    m.from_id = Some(user(6));
    m.reply_to = Some(header.into());
    m
}

fn reply(m: &t::Message) -> Option<Reply> {
    row(m).extra.above.as_ref().and_then(|a| a.reply.clone())
}

fn quote(m: &t::Message) -> Option<String> {
    reply(m).unwrap().quote.map(String::from)
}

fn elsewhere(m: &t::Message) -> Answered {
    match reply(m).unwrap().to {
        Target::Elsewhere(answered) => answered,
        Target::Here(_) => panic!("in the same chat"),
    }
}

fn name(answered: &Answered) -> Option<&str> {
    answered.author.as_ref().map(|author| &*author.name)
}

fn from(change: impl FnOnce(&mut t::MessageFwdHeader)) -> Option<e::MessageFwdHeader> {
    let mut f = header();
    change(&mut f);
    Some(f.into())
}

fn spoiler(offset: i32, length: i32) -> e::MessageEntity {
    t::MessageEntitySpoiler { offset, length }.into()
}

#[test]
fn an_answer_in_the_same_chat_names_the_message_and_nothing_else() {
    let plain = row(&text(user(6)));
    assert!(plain.extra.above.is_none() && plain.extra.answers().is_none());
    let m = answer(user(6), |_| ());
    assert_eq!(row(&m).extra.answers(), Some(MessageId(3)));
    assert!(quote(&m).is_none());
    // The server can name the same chat once more.
    let m = answer(supergroup(9), |r| r.reply_to_peer_id = Some(supergroup(9)));
    assert_eq!(row(&m).extra.answers(), Some(MessageId(3)));
    // Without a number there is nothing to show.
    for id in [None, Some(0), Some(-4)] {
        assert!(reply(&answer(user(6), |r| r.reply_to_msg_id = id)).is_none());
    }
}

#[test]
fn only_a_quote_which_the_sender_has_chosen_is_shown() {
    let m = answer(user(6), |r| r.quote_text = Some("часть".into()));
    assert!(quote(&m).is_none());
    let m = answer(user(6), |r| {
        r.quote = true;
        r.quote_text = Some("код 1234\nи\u{202e} ещё".into());
        r.quote_entities = Some(vec![spoiler(4, 4)]);
    });
    assert_eq!(quote(&m).unwrap(), "код ••• и ещё");
    assert_eq!(row(&m).extra.answers(), Some(MessageId(3)));
    let m = answer(user(6), |r| {
        r.quote = true;
        r.quote_text = Some("я".repeat(5000));
    });
    assert_eq!(quote(&m).unwrap().chars().count(), LINE);
    let m = answer(user(6), |r| {
        r.quote = true;
        r.quote_text = Some(" \n\u{200b}".into());
    });
    assert!(quote(&m).is_none());
}

#[test]
fn a_withheld_message_does_not_show_its_quote() {
    let mut m = answer(user(6), |r| {
        r.quote = true;
        r.quote_text = Some("часть".into());
    });
    assert_eq!(quote(&m).as_deref(), Some("часть"));
    m.noforwards = true;
    assert_eq!(quote(&m).as_deref(), Some("часть"));
    m.restriction_reason = Some(vec![]);
    assert!(quote(&m).is_none());
    assert_eq!(row(&m).extra.answers(), Some(MessageId(3)));
}

#[test]
fn the_beginning_of_a_topic_is_not_an_answered_message() {
    let within = |top, id, quoted| {
        answer(supergroup(9), |r| {
            r.forum_topic = true;
            r.reply_to_top_id = top;
            r.reply_to_msg_id = id;
            r.quote = quoted;
        })
    };
    assert!(reply(&within(None, Some(3), false)).is_none());
    assert!(reply(&within(Some(3), Some(3), false)).is_none());
    for m in [
        within(Some(3), Some(20), false),
        within(None, Some(3), true),
        within(Some(3), Some(3), true),
    ] {
        assert!(reply(&m).is_some());
    }
}

#[test]
fn an_answer_in_another_chat_shows_what_its_header_brings() {
    let m = answer(user(6), |r| {
        r.reply_to_peer_id = Some(supergroup(9));
        r.reply_from = from(|f| f.from_id = Some(user(7)));
        r.quote_text = Some("дословно".into());
    });
    // The server fills in this quote by itself.
    assert_eq!(quote(&m).as_deref(), Some("дословно"));
    assert!(row(&m).extra.answers().is_none());
    let shown = elsewhere(&m);
    assert_eq!(
        (name(&shown), &*shown.line),
        (Some("Пётр Ильин"), ELSEWHERE)
    );

    let media = t::MessageMediaPhoto::from_bytes(&[0; 4]).unwrap();
    let m = answer(user(6), |r| {
        r.reply_to_msg_id = None;
        r.reply_from = from(|f| f.from_name = Some("Скрыт\u{202e}\nый".into()));
        r.reply_media = Some(media.into());
    });
    let shown = elsewhere(&m);
    assert_eq!(
        (name(&shown), &*shown.line),
        (Some("Скрыт ый"), "Фотография")
    );
    assert!(!shown.people && shown.expires.is_none());

    let person = M::Contact(t::MessageMediaContact {
        phone_number: "+7".into(),
        first_name: "Олег".into(),
        last_name: "".into(),
        vcard: "".into(),
        user_id: 0,
    });
    let m = answer(user(6), |r| {
        r.reply_to_peer_id = Some(user(7));
        r.reply_media = Some(person);
    });
    let shown = elsewhere(&m);
    assert_eq!((name(&shown), &*shown.line), (None, "Контакт Олег"));
    assert!(shown.people);
}

#[test]
fn numbers_of_other_lists_are_not_asked_for() {
    for change in [
        (|r| r.reply_to_scheduled = true) as fn(&mut t::MessageReplyHeader),
        |r| r.reply_to_ephemeral = true,
    ] {
        let m = answer(user(6), change);
        assert!(row(&m).extra.answers().is_none());
        assert_eq!(&*elsewhere(&m).line, "Сообщение недоступно");
    }
}

#[test]
fn an_answer_to_a_story_says_so() {
    let mut m = text(user(6));
    m.reply_to = Some(
        t::MessageReplyStoryHeader {
            peer: user(7),
            story_id: 5,
        }
        .into(),
    );
    let shown = elsewhere(&m);
    assert_eq!(
        (name(&shown), &*shown.line),
        (Some("Пётр Ильин"), "История")
    );
}

fn forwarded(peer: e::Peer, change: impl FnOnce(&mut t::MessageFwdHeader)) -> t::Message {
    let mut m = text(peer);
    m.from_id = Some(user(6));
    m.fwd_from = from(change);
    m
}

fn origin(m: &t::Message) -> Option<Author> {
    row(m).extra.above.as_ref().and_then(|a| a.forward.clone())
}

fn origin_name(m: &t::Message) -> Option<String> {
    origin(m).map(|author| author.name.to_string())
}

#[test]
fn a_forward_names_its_origin_and_the_signature_of_a_post() {
    let m = forwarded(user(6), |f| f.from_id = Some(user(7)));
    assert_eq!(origin_name(&m).as_deref(), Some("Пётр Ильин"));
    let m = forwarded(user(6), |f| {
        f.from_id = Some(supergroup(11));
        f.post_author = Some("Ред\nактор ".into());
    });
    assert_eq!(origin_name(&m).as_deref(), Some("Новости (Ред актор)"));
    // Nothing is looked up for somebody who hides the account.
    let m = forwarded(user(6), |f| f.from_name = Some("Скрытый\u{202e}".into()));
    let hidden = origin(&m).unwrap();
    assert_eq!(&*hidden.name, "Скрытый");
    assert_eq!(
        hidden.color,
        names().who(None, Some("Скрытый\u{202e}")).color
    );
    // An origin which the server has not described stays without a name.
    let m = forwarded(user(6), |f| {
        f.from_id = Some(supergroup(77));
        f.post_author = Some("Редактор".into());
    });
    assert_eq!(origin_name(&m).as_deref(), Some(""));
    // A header without anybody leaves the message to its sender.
    let m = forwarded(user(6), |_| ());
    assert_eq!(origin_name(&m).as_deref(), Some("Анна"));
    let m = forwarded(user(6), |f| {
        f.from_id = Some(supergroup(11));
        f.post_author = Some("я".repeat(5000));
    });
    assert!(origin_name(&m).unwrap().chars().count() < 300);
}

#[test]
fn the_origin_is_not_said_twice() {
    for peer in [OWNER, 1_271_266_957, 489_000] {
        let m = forwarded(user(peer), |f| f.from_id = Some(user(7)));
        assert!(origin(&m).is_none(), "{peer}");
        // The same source is not a second one.
        let m = forwarded(user(peer), |f| {
            f.from_id = Some(user(7));
            f.saved_from_id = Some(user(7));
        });
        assert!(origin(&m).is_none(), "{peer}");
        // The byline names who has forwarded it before.
        let m = forwarded(user(peer), |f| {
            f.from_id = Some(user(7));
            f.saved_from_id = Some(user(6));
        });
        assert_eq!(origin_name(&m).as_deref(), Some("Пётр Ильин"));
        let m = forwarded(user(peer), |f| {
            f.from_name = Some("Скрытый".into());
            f.saved_from_name = Some("Другой".into());
        });
        assert_eq!(origin_name(&m).as_deref(), Some("Скрытый"));
        let m = forwarded(user(peer), |f| f.saved_from_id = Some(user(6)));
        assert!(origin(&m).is_none(), "{peer}");
    }
    let m = forwarded(supergroup(9), |f| {
        f.imported = true;
        f.from_name = Some("Старое имя".into());
    });
    assert!(origin(&m).is_none());
    let shown = row(&m).byline.author.unwrap();
    assert_eq!(&*shown.name, "Старое имя");
}

#[test]
fn a_post_in_its_own_discussion_group_and_a_game_have_no_origin() {
    let post = |from: e::Peer, saved: e::Peer| {
        forwarded(supergroup(9), |f| {
            f.from_id = Some(from);
            f.saved_from_peer = Some(saved);
            f.saved_from_msg_id = Some(4);
        })
    };
    assert!(origin(&post(supergroup(11), supergroup(11))).is_none());
    assert!(origin(&post(supergroup(12), supergroup(11))).is_some());
    assert!(origin(&post(user(7), user(7))).is_some());
    let mut m = post(supergroup(11), supergroup(11));
    m.post = true;
    assert!(origin(&m).is_some());

    let mut m = forwarded(user(6), |f| f.from_id = Some(user(7)));
    m.media = Some(M::Unsupported);
    assert!(origin(&m).is_some());
    let story = t::MessageMediaStory {
        via_mention: false,
        peer: user(7),
        id: 1,
        story: None,
    };
    let game = t::Game {
        id: 1,
        access_hash: 1,
        short_name: "game".into(),
        title: "Игра".into(),
        description: "".into(),
        photo: t::PhotoEmpty { id: 1 }.into(),
        document: None,
    };
    let game = t::MessageMediaGame { game: game.into() };
    for media in [M::Story(Box::new(story)), M::Game(game)] {
        m.media = Some(media);
        assert!(origin(&m).is_none());
    }
}

#[test]
fn a_message_shows_one_line_of_itself_to_its_answers() {
    let mut m = text(user(6));
    m.message = "первая\nвторая 1234".into();
    m.entities = Some(vec![spoiler(14, 4)]);
    m.ttl_period = Some(60);
    let shown = row(&m).answered();
    assert_eq!(
        (name(&shown), &*shown.line),
        (Some("Анна"), "первая вторая •••")
    );
    assert_eq!((shown.outgoing, shown.people), (false, false));
    assert_eq!(shown.expires, Some(m.date + 60));
    // A direct chat shows no name above such a row.
    assert!(row(&m).byline.author.is_none());
    m.out = true;
    let shown = row(&m).answered();
    assert!(shown.outgoing && name(&shown) == Some("Мария"));
    m.message = "я".repeat(5000);
    assert_eq!(row(&m).answered().line.chars().count(), LINE);

    // Before the server has described it.
    let mut fresh = row(&m);
    fresh.byline = Default::default();
    assert_eq!(name(&fresh.answered()), Some(""));

    let line = t::MessageService {
        out: false,
        mentioned: false,
        media_unread: false,
        reactions_are_possible: false,
        silent: false,
        post: false,
        legacy: false,
        id: 7,
        from_id: Some(user(6)),
        peer_id: supergroup(9),
        saved_peer_id: None,
        reply_to: None,
        date: 5,
        action: e::MessageAction::HistoryClear,
        reactions: None,
        ttl_period: None,
    };
    let line = content::row(line.into(), None, &names(), OWNER);
    let shown = line.unwrap().unwrap().answered();
    assert_eq!((name(&shown), &*shown.line), (None, "История очищена"));
    assert!(shown.people);
}

#[test]
fn a_fresh_answer_points_to_its_message() {
    let above = Headers::answer(MessageId(3));
    let mut row = row(&text(user(6)));
    let size = row.extra.heap_bytes();
    row.extra.above = Some(above);
    assert_eq!(row.extra.answers(), Some(MessageId(3)));
    assert!(row.extra.heap_bytes() > size);
}

/// The answer lies in one topic of a forum and the answered message in another
/// one. The header names the author, but the number belongs to this group.
#[test]
fn an_answer_across_topics_of_one_group_can_be_followed() {
    for same in [None, Some(supergroup(9))] {
        for text in [None, Some("слова ответа")] {
            let m = answer(supergroup(9), |r| {
                r.forum_topic = true;
                r.reply_to_top_id = Some(50);
                r.reply_to_msg_id = Some(3);
                r.reply_to_peer_id = same.clone();
                r.reply_from = from(|f| f.from_id = Some(user(7)));
                r.quote_text = text.map(String::from);
            });
            let reply = reply(&m).unwrap();
            assert!(matches!(reply.to, Target::Here(MessageId(3))));
            // The answered message itself is newer than these words.
            assert_eq!(reply.quote.as_deref(), text);
            assert!(reply.spare);
        }
    }
}

/// MawGram, Reply::sender: above a copied answer stands the first author.
#[test]
fn a_copied_answer_can_name_the_author_of_the_words() {
    for hidden in [false, true] {
        let mut first = forwarded(user(6), |f| {
            if hidden {
                f.from_name = Some("Скрытый".into());
            } else {
                f.from_id = Some(user(7));
            }
        });
        first.message = "слова Петра".into();
        let mut shown = row(&first).answered();
        let forwarder = name(&shown).map(str::to_owned);
        shown.credit_origin();
        let author = if hidden {
            "Скрытый"
        } else {
            "Пётр Ильин"
        };
        assert_eq!(name(&shown), Some(author));
        assert_ne!(forwarder.as_deref(), Some(author));
    }
}

/// In Saved Messages the bubble itself names the first author, so no line
/// above it does.
#[test]
fn a_copy_is_known_without_a_line_about_it() {
    let above = |m: &t::Message| row(m).extra.above.unwrap();
    let mut saved = answer(user(OWNER), |r| r.reply_to_msg_id = Some(7));
    assert!(!above(&saved).copied);
    saved.fwd_from = from(|f| {
        f.from_id = Some(user(7));
        f.saved_from_peer = Some(supergroup(9));
        f.saved_from_msg_id = Some(78);
    });
    let above = above(&saved);
    assert!(above.copied && above.forward.is_none());
}
