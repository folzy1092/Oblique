// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use grammers_client::tl::{Deserializable, Serializable};

const OWNER: i64 = 42;

fn user(id: i64) -> e::Peer {
    t::PeerUser { user_id: id }.into()
}

fn supergroup(id: i64) -> e::Peer {
    t::PeerChannel { channel_id: id }.into()
}

/// A message with no optional fields.
fn text(peer: e::Peer) -> t::Message {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&7i32.to_le_bytes());
    bare.extend_from_slice(&peer.to_bytes());
    bare.extend_from_slice(&123i32.to_le_bytes());
    bare.extend_from_slice(&"test".to_owned().to_bytes());
    t::Message::from_bytes(&bare).unwrap()
}

fn header() -> t::MessageFwdHeader {
    let mut bare = vec![0; 4];
    bare.extend_from_slice(&5i32.to_le_bytes());
    t::MessageFwdHeader::from_bytes(&bare).unwrap()
}

fn person(id: i64, first: &str, last: &str) -> e::User {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&id.to_le_bytes());
    let mut user = t::User::from_bytes(&bare).unwrap();
    user.first_name = Some(first.to_owned());
    user.last_name = Some(last.to_owned());
    user.into()
}

fn row(names: &Names, m: &t::Message) -> Byline {
    names.byline(&m.clone().into(), OWNER)
}

#[test]
fn a_direct_chat_groups_by_side_without_names() {
    let names = Names::default();
    let theirs = row(&names, &text(user(6)));
    let mut m = text(user(6));
    m.out = true;
    let mine = row(&names, &m);
    assert!(theirs.author.is_none() && mine.author.is_none());
    assert!(theirs.group != 0 && mine.group != 0 && theirs.group != mine.group);
    m.from_id = Some(user(OWNER));
    assert_eq!(row(&names, &m), mine);
}

#[test]
fn a_group_names_each_sender_but_not_the_owner() {
    let mut names = Names::default();
    names.learn(&[person(6, " Анна ", ""), person(7, "Пётр", "Ильин")], &[]);
    let from = |id| {
        let mut m = text(supergroup(9));
        m.from_id = Some(user(id));
        m
    };
    let (a, b) = (row(&names, &from(6)), row(&names, &from(7)));
    assert_eq!(&*a.author.as_ref().unwrap().name, "Анна");
    assert_eq!(&*b.author.as_ref().unwrap().name, "Пётр Ильин");
    assert_eq!((a.author.unwrap().color, b.author.unwrap().color), (6, 0));
    assert_ne!(a.group, b.group);
    // An unknown sender still has a group and a color, only no name.
    let unknown = row(&names, &from(8));
    assert!(unknown.group != 0 && unknown.author.unwrap().name.is_empty());
    let mut own = from(OWNER);
    own.out = true;
    assert!(row(&names, &own).author.is_none());
}

#[test]
fn posts_channel_senders_and_guest_bots_never_join() {
    let mut names = Names::default();
    names.learn(&[person(6, "Анна", "")], &[]);
    let mut post = text(supergroup(9));
    post.post = true;
    let shown = row(&names, &post);
    assert!(shown.group == 0 && shown.author.is_some());
    post.from_id = Some(user(6));
    assert_ne!(row(&names, &post).group, 0);

    let mut channel = text(supergroup(9));
    channel.from_id = Some(supergroup(11));
    assert_ne!(row(&names, &channel).group, 0);
    channel.out = true;
    let sent = row(&names, &channel);
    assert!(sent.group == 0 && sent.author.is_some());

    let mut guest = text(supergroup(9));
    guest.from_id = Some(user(6));
    guest.guestchat_via_from = Some(user(12));
    assert_eq!(row(&names, &guest).group, 0);
}

#[test]
fn anonymous_administrators_differ_by_title() {
    let names = Names::default();
    let admin = |title: Option<&str>| {
        let mut m = text(supergroup(9));
        m.post_author = title.map(str::to_owned);
        row(&names, &m).group
    };
    assert_eq!(admin(Some("Куратор")), admin(Some("Куратор")));
    assert_ne!(admin(Some("Куратор")), admin(Some("Редактор")));
    assert_ne!(admin(Some("Куратор")), admin(None));
    // A signature of an ordinary sender does not split a group.
    let signed = |title: &str| {
        let mut m = text(supergroup(9));
        m.from_id = Some(user(6));
        m.post_author = Some(title.to_owned());
        row(&names, &m).group
    };
    assert_eq!(signed("a"), signed("b"));
}

#[test]
fn saved_messages_group_by_the_source_of_a_forward() {
    let mut names = Names::default();
    names.learn(&[person(6, "Анна", "")], &[]);
    let saved = |change: &dyn Fn(&mut t::MessageFwdHeader)| {
        let mut m = text(user(OWNER));
        m.out = true;
        let mut forward = header();
        change(&mut forward);
        m.fwd_from = Some(forward.into());
        row(&names, &m)
    };
    let known = saved(&|f| f.from_id = Some(user(6)));
    assert_eq!(&*known.author.as_ref().unwrap().name, "Анна");
    let hidden = |name: &'static str| saved(&move |f| f.from_name = Some(name.to_owned()));
    assert_eq!(&*hidden("Скрыт").author.unwrap().name, "Скрыт");
    assert_eq!(hidden("Скрыт").group, hidden("Скрыт").group);
    assert_ne!(hidden("Скрыт").group, hidden("Другой").group);
    // The saved source replaces the original author.
    let both = saved(&|f| {
        f.from_id = Some(user(7));
        f.saved_from_id = Some(user(6));
    });
    assert_eq!(both.group, known.group);
    // A note of the owner never joins a forward, even of an own message.
    let mut note = text(user(OWNER));
    note.out = true;
    let note = row(&names, &note);
    let own = saved(&|f| f.from_id = Some(user(OWNER)));
    assert!(own.author.is_none() && note.author.is_none());
    assert_ne!(own.group, note.group);
    // Without any source there is nothing to compare.
    assert_eq!(saved(&|_| ()).group, 0);
}

#[test]
fn an_ordinary_forward_belongs_to_whoever_forwarded_it() {
    let names = Names::default();
    let mut m = text(supergroup(9));
    m.from_id = Some(user(6));
    let plain = row(&names, &m);
    let mut forward = header();
    forward.from_id = Some(user(7));
    m.fwd_from = Some(forward.clone().into());
    assert_eq!(row(&names, &m), plain);
    forward.imported = true;
    m.fwd_from = Some(forward.into());
    assert_ne!(row(&names, &m).group, plain.group);
}

#[test]
fn topics_separate_the_same_sender() {
    let names = Names::default();
    let within = |forum, top, id| {
        let mut bare = t::MessageReplyHeader::from_bytes(&[0; 4]).unwrap();
        bare.forum_topic = forum;
        bare.reply_to_top_id = top;
        bare.reply_to_msg_id = id;
        let mut m = text(supergroup(9));
        m.from_id = Some(user(6));
        m.reply_to = Some(bare.into());
        row(&names, &m).group
    };
    assert_eq!(within(true, Some(3), Some(20)), within(true, None, Some(3)));
    assert_ne!(within(true, Some(3), None), within(true, Some(4), None));
    // A plain reply stays in the general topic.
    assert_eq!(within(false, None, Some(3)), within(false, None, Some(4)));
}

#[test]
fn buttons_and_pictures_below_the_text_end_a_bubble() {
    let names = Names::default();
    let mut m = text(user(6));
    assert_eq!(row(&names, &m).end, RowEnd::Text);
    m.reply_markup = Some(
        t::ReplyInlineMarkup {
            force_reply: false,
            rows: vec![],
        }
        .into(),
    );
    assert_eq!(row(&names, &m).end, RowEnd::Text);
    let rows = vec![t::KeyboardInlineButtonRow { buttons: vec![] }.into()];
    m.reply_markup = Some(
        t::ReplyInlineMarkup {
            force_reply: false,
            rows,
        }
        .into(),
    );
    assert_eq!(row(&names, &m).end, RowEnd::Buttons);
    m.reply_markup = None;
    m.media = Some(t::MessageMediaPhoto::from_bytes(&[0; 4]).unwrap().into());
    assert_eq!(row(&names, &m).end, RowEnd::Text);
    m.invert_media = true;
    assert_eq!(row(&names, &m).end, RowEnd::Media);
}

#[test]
fn names_are_bounded_and_a_reduced_record_keeps_the_known_name() {
    let mut names = Names::default();
    names.learn(
        &[person(6, "Анна", ""), person(7, &"я".repeat(400), "")],
        &[],
    );
    assert_eq!(names.author(PeerId(7)).name.chars().count(), NAME);
    let e::User::User(mut reduced) = person(6, "Чужое имя", "") else {
        unreachable!()
    };
    reduced.min = true;
    names.learn(&[reduced.into()], &[]);
    assert_eq!(&*names.author(PeerId(6)).name, "Анна");
    for start in (100..20_000).step_by(100) {
        let page: Vec<_> = (start..start + 100).map(|id| person(id, "x", "")).collect();
        names.learn(&page, &[]);
        assert!(names.0.len() <= LIMIT);
        assert_eq!(&*names.author(PeerId(start)).name, "x");
    }
}

#[test]
fn only_the_confirmed_message_completes_a_sent_row() {
    let mut names = Names::default();
    let reply = |m: t::Message| -> e::Updates {
        t::Updates {
            updates: vec![
                t::UpdateNewMessage {
                    message: m.into(),
                    pts: 1,
                    pts_count: 1,
                }
                .into(),
            ],
            users: vec![person(6, "Анна", "")],
            chats: vec![],
            date: 900,
            seq: 0,
        }
        .into()
    };
    let mut m = text(user(6));
    m.out = true;
    let (peer, id) = (PeerId(6), MessageId(7));
    let (date, byline) = names.sent(&reply(m.clone()), peer, id, OWNER).unwrap();
    assert_eq!((date, &byline), (123, &row(&names, &m)));
    assert_eq!(&*names.author(peer).name, "Анна");
    assert_eq!(
        names.sent(&reply(m.clone()), peer, MessageId(8), OWNER),
        None
    );
    assert_eq!(names.sent(&reply(m.clone()), PeerId(5), id, OWNER), None);
    m.date = 0;
    assert_eq!(names.sent(&reply(m.clone()), peer, id, OWNER), None);
    assert_eq!(names.sent(&e::Updates::TooLong, peer, id, OWNER), None);

    // The short reply has a date and joins an ordinary outgoing row.
    let mut short = vec![0; 4];
    for value in [7i32, 1, 1, 456] {
        short.extend_from_slice(&value.to_le_bytes());
    }
    let short: e::Updates = t::UpdateShortSentMessage::from_bytes(&short)
        .unwrap()
        .into();
    let (date, quick) = names.sent(&short, peer, id, OWNER).unwrap();
    assert_eq!((date, quick), (456, byline));
}
