// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use grammers_client::tl::{Deserializable, Serializable};

pub(crate) const OWNER: i64 = 42;

pub(crate) fn user(id: i64) -> e::Peer {
    t::PeerUser { user_id: id }.into()
}

pub(crate) fn supergroup(id: i64) -> e::Peer {
    t::PeerChannel { channel_id: id }.into()
}

/// A message with no optional fields.
pub(crate) fn text(peer: e::Peer) -> t::Message {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&7i32.to_le_bytes());
    bare.extend_from_slice(&peer.to_bytes());
    bare.extend_from_slice(&123i32.to_le_bytes());
    bare.extend_from_slice(&"test".to_owned().to_bytes());
    t::Message::from_bytes(&bare).unwrap()
}

pub(crate) fn header() -> t::MessageFwdHeader {
    let mut bare = vec![0; 4];
    bare.extend_from_slice(&5i32.to_le_bytes());
    t::MessageFwdHeader::from_bytes(&bare).unwrap()
}

pub(crate) fn person(id: i64, first: &str, last: &str) -> e::User {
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
    // The administrator stays hidden until the channel is known to show
    // profiles, even if the server sent the account.
    post.from_id = Some(user(6));
    assert_eq!(row(&names, &post), shown);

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
    // Without any source the original falls back to the message's sender.
    assert_eq!(saved(&|_| ()), own);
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
    // The title of an anonymous importer says nothing about the old author.
    m.from_id = None;
    let imported = row(&names, &m);
    m.post_author = Some("Редактор".into());
    assert_eq!(row(&names, &m), imported);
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
        assert!(names.known.len() <= LIMIT);
        assert_eq!(&*names.author(PeerId(start)).name, "x");
    }
    // At the limit, news about known people drops nobody.
    let mut names = Names::default();
    let all: Vec<_> = (0..LIMIT as i64)
        .map(|id| person(id + 1, "x", ""))
        .collect();
    names.learn(&all, &[]);
    names.learn(&[person(1, "Новое имя", "")], &[]);
    assert_eq!(names.known.len(), LIMIT);
    assert_eq!(&*names.author(PeerId(1)).name, "Новое имя");
    names.learn(&[person(LIMIT as i64 + 1, "x", "")], &[]);
    assert_eq!(names.known.len(), 1);
}

#[test]
fn a_malformed_user_never_replaces_a_chat_and_keeps_a_confirmed_send() {
    let mut names = Names::default();
    let group = PeerId(-34);
    let chat: e::Chat = t::ChatForbidden {
        id: 34,
        title: "Группа".into(),
    }
    .into();
    names.learn(&[], &[chat]);
    let bad: Vec<_> = [-34, 0, i64::MIN, i64::MAX, -CHANNELS - 9]
        .map(|id| person(id, "Подмена", ""))
        .into();
    names.learn(&bad, &[]);
    assert_eq!(names.known.len(), 1);
    assert_eq!(&*names.author(group).name, "Группа");

    let mut m = text(user(6));
    m.out = true;
    let reply = t::Updates {
        updates: vec![
            t::UpdateNewMessage {
                message: m.into(),
                pts: 1,
                pts_count: 1,
            }
            .into(),
        ],
        users: bad,
        chats: vec![],
        date: 123,
        seq: 0,
    }
    .into();
    let sent = names.sent(&reply, PeerId(6), MessageId(7), OWNER);
    assert_eq!(sent.unwrap().0, 123);
    assert_eq!(names.known.len(), 1);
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

    // Two copies of one message must agree before they date the row.
    let copies = |dates: [i32; 2]| {
        let message = |date| {
            let mut m = m.clone();
            m.date = date;
            e::Update::from(t::UpdateNewMessage {
                message: m.into(),
                pts: 1,
                pts_count: 1,
            })
        };
        let e::Updates::Updates(mut u) = reply(m.clone()) else {
            unreachable!()
        };
        u.updates = dates.map(message).into();
        e::Updates::from(u)
    };
    assert_eq!(names.sent(&copies([123, 124]), peer, id, OWNER), None);
    assert_eq!(names.sent(&copies([0, 123]), peer, id, OWNER), None);
    assert_eq!(names.sent(&copies([123, 0]), peer, id, OWNER), None);
    let same = names.sent(&copies([123, 123]), peer, id, OWNER).unwrap();
    assert_eq!(same, (123, byline.clone()));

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

pub(crate) fn channel(id: i64, title: &str, profiles: bool) -> t::Channel {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&id.to_le_bytes());
    bare.extend_from_slice(&title.to_owned().to_bytes());
    bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
    bare.extend_from_slice(&1i32.to_le_bytes());
    let mut channel = t::Channel::from_bytes(&bare).unwrap();
    channel.broadcast = true;
    channel.signature_profiles = profiles;
    channel
}

fn name(byline: &Byline) -> Option<&str> {
    byline.author.as_ref().map(|author| &*author.name)
}

#[test]
fn a_channel_decides_whether_its_posts_show_the_administrator() {
    let mut names = Names::default();
    let people = [person(6, "Анна", ""), person(OWNER, "Мария", "")];
    let post = |from: Option<i64>| {
        let mut m = text(supergroup(9));
        m.post = true;
        m.out = from == Some(OWNER);
        m.from_id = from.map(user);
        m
    };
    names.learn(&people, &[channel(9, "Канал", false).into()]);
    let hidden = row(&names, &post(Some(6)));
    assert_eq!((name(&hidden), hidden.group), (Some("Канал"), 0));

    names.learn(&people, &[channel(9, "Канал", true).into()]);
    // The owner's own post is named too: a post has no outgoing side.
    for (from, shown) in [(6, "Анна"), (OWNER, "Мария")] {
        let row = row(&names, &post(Some(from)));
        assert_eq!(name(&row), Some(shown));
        assert_ne!(row.group, 0);
    }
    // Posts of the channel itself join, whatever signature they carry.
    let mut signed = post(None);
    let plain = row(&names, &signed);
    signed.post_author = Some("Редактор".into());
    assert_eq!(name(&plain), Some("Канал"));
    assert!(plain.group != 0 && row(&names, &signed) == plain);

    // The original reads this setting from reduced records as well.
    for (id, profiles, shown) in [
        (9, false, "Канал"),
        (9, true, "Анна"),
        (10, true, "Анна"),
        (10, false, "Канал"),
    ] {
        let mut reduced = channel(id, "Канал", profiles);
        reduced.min = true;
        names.learn(&[], &[reduced.into()]);
        let mut m = post(Some(6));
        m.peer_id = supergroup(id);
        assert_eq!(name(&row(&names, &m)), Some(shown), "{id} {profiles}");
    }
}

#[test]
fn an_own_message_without_a_sender_belongs_to_the_owner_outside_channels() {
    let names = Names::default();
    for (peer, named) in [
        (user(6), false),
        (t::PeerChat { chat_id: 34 }.into(), false),
        // Only here can the owner write as an anonymous administrator.
        (supergroup(9), true),
    ] {
        let mut m = text(peer);
        m.out = true;
        let short = row(&names, &m);
        m.from_id = Some(user(OWNER));
        let full = row(&names, &m);
        assert!(full.author.is_none() && full.group != 0);
        assert_eq!(short.author.is_some(), named);
        assert_eq!(short == full, !named);
    }
}

#[test]
fn guests_importers_and_saved_channels_are_named_like_in_the_original() {
    let mut names = Names::default();
    names.learn(
        &[
            person(6, "Анна", ""),
            person(77, "Бот", ""),
            person(OWNER, "Мария", ""),
        ],
        &[channel(11, "Мой канал", false).into()],
    );
    // A bot answers in a direct chat between two people.
    let mut guest = text(user(6));
    guest.from_id = Some(user(77));
    guest.guestchat_via_from = Some(user(6));
    let guest = row(&names, &guest);
    assert_eq!((name(&guest), guest.group), (Some("Бот"), 0));

    // Someone else imported the owner's old message, so it is not outgoing.
    let mut old = text(supergroup(9));
    old.from_id = Some(user(6));
    let mut forward = header();
    forward.imported = true;
    forward.from_id = Some(user(OWNER));
    old.fwd_from = Some(forward.into());
    assert_eq!(name(&row(&names, &old)), Some("Мария"));
    old.out = true;
    assert_eq!(name(&row(&names, &old)), None);

    // The owner saved an own message that was sent as a channel.
    let mut saved = text(user(OWNER));
    let mut forward = header();
    forward.from_id = Some(supergroup(11));
    forward.saved_from_id = Some(supergroup(11));
    forward.saved_out = true;
    saved.fwd_from = Some(forward.into());
    assert_eq!(name(&row(&names, &saved)), Some("Мой канал"));
}

#[test]
fn deleted_and_unreadable_names_never_leave_a_strange_line() {
    let mut names = Names::default();
    let e::User::User(mut gone) = person(6, "", "") else {
        unreachable!()
    };
    gone.deleted = true;
    let hostile = "\u{202e}Анна\r\n\u{2028}\u{7}Ильина\u{2066}";
    let blank = "\u{200b}\u{200d}\u{feff} \u{3164}";
    names.learn(
        &[
            gone.into(),
            person(7, hostile, ""),
            person(8, blank, blank),
            person(9, "👩‍👩‍👧", ""),
        ],
        &[],
    );
    let shown = |id| names.author(PeerId(id)).name.to_string();
    assert_eq!(shown(6), DELETED);
    assert_eq!(shown(7), "Анна    Ильина");
    assert_eq!(shown(8), "");
    assert_eq!(shown(9), "👩‍👩‍👧");
}

#[test]
fn hidden_senders_take_their_color_from_the_checksum_of_the_name() {
    // Computed with zlib from the UTF-16LE bytes, 777 for an empty name.
    for (name, color) in [
        ("", 1),
        ("Скрыт", 6),
        ("Анна", 6),
        ("Hidden User", 4),
        ("👋", 5),
    ] {
        assert_eq!(hidden_color(name), color, "{name}");
        let mut forward = header();
        forward.from_name = Some(name.to_owned());
        forward.imported = true;
        let mut m = text(supergroup(9));
        m.from_id = Some(user(6));
        m.fwd_from = Some(forward.into());
        if !name.is_empty() {
            assert_eq!(row(&Names::default(), &m).author.unwrap().color, color);
        }
    }
}

#[test]
fn a_waiting_service_line_has_the_names_of_its_packet_only() {
    let packet = |id: i32, users: Vec<e::User>| {
        let line = t::MessageService {
            out: false,
            mentioned: false,
            media_unread: false,
            reactions_are_possible: false,
            silent: false,
            post: false,
            legacy: false,
            id,
            from_id: None,
            peer_id: user(6),
            saved_peer_id: None,
            reply_to: None,
            date: 1,
            action: e::MessageAction::PinMessage,
            reactions: None,
            ttl_period: None,
        };
        let new = t::UpdateNewMessage {
            message: line.into(),
            pts: 1,
            pts_count: 1,
        };
        UpdatesLike::Updates(
            t::Updates {
                updates: vec![new.into()],
                users,
                chats: vec![],
                date: 1,
                seq: 0,
            }
            .into(),
        )
    };
    let mut names = Names::default();
    names.learn(&[person(6, "Анна", "")], &[]);
    let reduced = |id, first: &str| {
        let e::User::User(mut user) = person(id, first, "") else {
            unreachable!()
        };
        user.min = true;
        user.into()
    };
    names.arrived(&packet(
        1,
        vec![reduced(6, "Неполная"), reduced(7, "Борис")],
    ));
    let line = |id| (PeerId(6), id);
    // A reduced record can lack the name which this account sees.
    assert_eq!(names.waited(line(1), 6), Some("Анна"));
    assert_eq!(names.waited(line(1), 7), Some("Борис"));
    assert_eq!(names.waited(line(2), 7), None);
    for id in 2..2 + 2 * WAITING as i32 {
        names.arrived(&packet(id, vec![]));
        assert!(names.packets.len() <= WAITING);
    }
}

/// HistoryItem::toPreview, the name before the line in the chat list.
#[test]
fn the_list_names_whoever_wrote_the_last_message_of_a_group() {
    let mut names = Names::default();
    let people = [
        person(6, " Анна Мария ", "Ильина"),
        person(7, "", "Ильин"),
        person(OWNER, "Я", "Сам"),
    ];
    names.learn(&people, &[]);
    let brief = |m: &t::Message| {
        let row = row(&names, m);
        let who = match (row.brief, row.speaker) {
            (Brief::Nobody, _) => crate::Who::Nobody,
            (Brief::You, _) => crate::Who::You,
            (Brief::Speaker(first), author) => crate::Who::Person(author.unwrap().name, first),
        };
        who.name().map(str::to_owned)
    };
    let mut m = text(supergroup(9));
    for (id, wanted) in [
        (6, Some("Анна Мария")),
        (7, Some("Ильин")),
        (8, None),
        (OWNER, Some("Вы")),
    ] {
        m.from_id = Some(user(id));
        m.out = id == OWNER;
        assert_eq!(brief(&m).as_deref(), wanted, "{id}");
    }
    // A post, and a chat with one person.
    m.post = true;
    assert_eq!(brief(&m), None);
    let mut m = text(user(6));
    assert_eq!(brief(&m), None);
    m.out = true;
    assert_eq!(brief(&m), None);
    // Saved Messages name the origin of a forward.
    let mut m = text(user(OWNER));
    assert_eq!(brief(&m), None);
    let mut origin = header();
    origin.from_id = Some(user(6));
    m.fwd_from = Some(origin.into());
    assert_eq!(brief(&m).as_deref(), Some("Анна Мария"));
    let mut hidden = header();
    hidden.from_name = Some("Пётр Ильин".into());
    m.fwd_from = Some(hidden.into());
    assert_eq!(brief(&m).as_deref(), Some("Пётр Ильин"));
}

#[test]
fn a_new_first_name_counts_even_if_the_whole_name_stays() {
    let mut names = Names::default();
    let mut m = text(supergroup(9));
    m.from_id = Some(user(6));
    for (first, last, bytes) in [("Ann Mary", "Lee", 8), ("Ann", "Mary Lee", 3)] {
        names.learn(&[person(6, first, last)], &[]);
        assert_eq!(row(&names, &m).brief, Brief::Speaker(bytes));
    }
}

#[test]
fn the_photograph_beside_a_message_is_that_of_whoever_it_belongs_to() {
    let mut names = Names::default();
    let of = |id| Portrait::Of(peer_id(&id).unwrap());
    let group = || -> e::Peer { t::PeerChat { chat_id: 34 }.into() };
    let mut from = |peer: e::Peer, sender, change: &dyn Fn(&mut t::Message)| {
        names.learn(&[], &[channel(12, "Канал", true).into()]);
        let mut m = text(peer);
        m.from_id = sender;
        change(&mut m);
        row(&names, &m).portrait
    };
    let forward = |change: &dyn Fn(&mut t::MessageFwdHeader)| {
        let mut forward = header();
        change(&mut forward);
        Some(forward.into())
    };
    for chat in [group(), supergroup(9)] {
        let theirs = from(chat.clone(), Some(user(6)), &|_| ());
        assert_eq!(theirs, of(user(6)));
        // Also if this account writes as the group.
        for sender in [Some(user(OWNER)), Some(supergroup(9))] {
            let own = from(chat.clone(), sender, &|m| m.out = true);
            assert_eq!(own, Portrait::None);
        }
        // Whoever forwards it, and not who wrote it first.
        let shared = from(chat, Some(user(6)), &|m| {
            m.fwd_from = forward(&|f| f.from_id = Some(user(7)));
        });
        assert_eq!(shared, of(user(6)));
    }
    let anonymous = from(supergroup(9), None, &|_| ());
    assert_eq!(anonymous, of(supergroup(9)));
    let imported = |name: Option<&'static str>, id: Option<e::Peer>| {
        move |m: &mut t::Message| {
            let mut forward = header();
            forward.imported = true;
            forward.from_name = name.map(str::to_owned);
            forward.from_id = id.clone();
            m.fwd_from = Some(forward.into());
        }
    };
    let old = from(supergroup(9), Some(user(6)), &imported(None, Some(user(7))));
    assert_eq!(old, of(user(7)));
    let old = from(supergroup(9), Some(user(6)), &imported(Some("Скрыт"), None));
    assert_eq!(old, Portrait::Hidden);

    // A chat with one person needs none, only a bot which was called there.
    assert_eq!(from(user(6), Some(user(6)), &|_| ()), Portrait::None);
    let guest = from(user(6), Some(user(77)), &|m| {
        m.guestchat_via_from = Some(user(6));
    });
    assert_eq!(guest, of(user(77)));

    // A post, if its channel shows who wrote it.
    let post = |m: &mut t::Message| m.post = true;
    assert_eq!(from(supergroup(9), Some(user(6)), &post), Portrait::None);
    assert_eq!(from(supergroup(12), Some(user(6)), &post), of(user(6)));

    // Among the saved ones only what others have written.
    let note = |m: &mut t::Message| m.out = true;
    assert_eq!(from(user(OWNER), None, &note), Portrait::None);
    for (id, name, portrait) in [
        (Some(user(6)), None, of(user(6))),
        (None, Some("Скрыт"), Portrait::Hidden),
        (Some(user(OWNER)), None, Portrait::None),
    ] {
        let saved = from(user(OWNER), None, &|m| {
            m.out = true;
            m.fwd_from = forward(&|f| {
                f.from_id = id.clone();
                f.from_name = name.map(str::to_owned);
            });
        });
        assert_eq!(saved, portrait);
    }
    for chat in [REPLIES, VERIFY_CODES] {
        let answer = from(user(chat), Some(user(chat)), &|m| {
            m.fwd_from = forward(&|f| f.from_id = Some(user(6)));
        });
        assert_eq!(answer, of(user(6)));
    }
    let code = from(user(VERIFY_CODES), Some(user(VERIFY_CODES)), &|_| ());
    assert_eq!(code, of(user(VERIFY_CODES)));
}

/// The server marks these as outgoing too, but `Message::hasOutLayout` is false.
#[test]
fn some_messages_stand_on_the_other_side_than_telegram_says() {
    let mut names = Names::default();
    names.learn(&[], &[channel(12, "Канал", true).into()]);
    let own = |peer: e::Peer, from: Option<e::Peer>, change: &dyn Fn(&mut t::Message)| {
        let mut m = text(peer);
        (m.out, m.from_id) = (true, from);
        change(&mut m);
        row(&names, &m).own
    };
    for chat in [user(6), supergroup(9), user(OWNER)] {
        assert_eq!(own(chat, Some(user(OWNER)), &|_| ()), None);
    }
    // With and without the profiles of the authors.
    for chat in [supergroup(9), supergroup(12)] {
        let post = own(chat, Some(user(OWNER)), &|m| m.post = true);
        assert_eq!(post, Some(false));
    }
    for (writer, expected) in [(user(6), Some(false)), (user(OWNER), None)] {
        let saved = own(user(OWNER), None, &|m| {
            let mut forward = header();
            forward.from_id = Some(writer.clone());
            m.fwd_from = Some(forward.into());
        });
        assert_eq!(saved, expected);
    }
    // One of somebody else is no outgoing one at all.
    let foreign = own(supergroup(9), Some(user(6)), &|m| m.out = false);
    assert_eq!(foreign, None);
    let note = own(user(OWNER), Some(user(OWNER)), &|m| m.out = false);
    assert_eq!(note, Some(true));
}

#[test]
fn a_channel_which_stops_showing_its_authors_is_told_once() {
    let signed = Signed::default();
    let told = |names: &mut Names, records: &[bool]| {
        for profiles in records {
            names.learn(&[], &[channel(12, "Канал", *profiles).into()]);
        }
        let Some(crate::Event::Unsigned(news)) = signed.answer(names) else {
            return false;
        };
        let news: Vec<_> = news.iter().map(|(_, channel)| &*channel.name).collect();
        assert_eq!(news, ["Канал"]);
        true
    };
    let names = &mut Names::default();
    // Nothing of one which has never shown them has to go.
    assert!(!told(names, &[false]));
    assert!(!told(names, &[true]));
    assert!(told(names, &[false]));
    assert!(!told(names, &[false]));
    // Only the last word counts.
    assert!(!told(names, &[true, false, true]));
    // The posts stay in the window while the connection is made again.
    let names = &mut Names::default();
    assert!(told(names, &[false]));
}
