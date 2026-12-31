// SPDX-License-Identifier: GPL-3.0-or-later
//! The tables of MawGram's rules, one line for each case.
use grammers_client::tl::{Deserializable, Serializable, types as t};

use super::*;

/// Telegram's clock.
const NOW: i32 = 1_000_000;
const HOUR: i32 = 3600;
const LIMITS: Revocation = Revocation {
    private: 48 * HOUR,
    group: 24 * HOUR,
    inbox: true,
};
const PERSON: Place = Place::Private {
    bot: false,
    deleted: false,
};
const ADMIN: Place = Place::Channel {
    moderator: true,
    author: false,
};
const AUTHOR: Place = Place::Channel {
    moderator: false,
    author: true,
};
const MEMBER: Place = Place::Channel {
    moderator: false,
    author: false,
};

/// One hour old, from somebody else.
fn message(change: impl FnOnce(&mut t::Message)) -> e::Message {
    let mut bare = vec![0; 8];
    bare.extend(43i32.to_bytes());
    bare.extend(e::Peer::User(t::PeerUser { user_id: 6 }).to_bytes());
    bare.extend((NOW - HOUR).to_bytes());
    bare.extend("test".to_owned().to_bytes());
    let mut message = t::Message::from_bytes(&bare).unwrap();
    change(&mut message);
    message.into()
}

fn service(out: bool, action: e::MessageAction) -> e::Message {
    let mut bare = 0u32.to_bytes();
    bare.extend(43i32.to_bytes());
    bare.extend(e::Peer::User(t::PeerUser { user_id: 6 }).to_bytes());
    bare.extend((NOW - HOUR).to_bytes());
    bare.extend(e::MessageAction::ScreenshotTaken.to_bytes());
    let mut line = t::MessageService::from_bytes(&bare).unwrap();
    line.out = out;
    line.action = action;
    line.into()
}

fn own(change: impl FnOnce(&mut t::Message)) -> e::Message {
    message(|m| {
        m.out = true;
        change(m);
    })
}

fn dice(out: bool, age: i32) -> e::Message {
    message(|m| {
        m.out = out;
        m.date = NOW - age;
        let dice = t::MessageMediaDice {
            value: 1,
            emoticon: String::new(),
            game_outcome: None,
        };
        m.media = Some(dice.into());
    })
}

fn person(change: impl FnOnce(&mut t::User)) -> e::User {
    let mut bare = vec![0; 8];
    bare.extend(6i64.to_bytes());
    let mut user = t::User::from_bytes(&bare).unwrap();
    change(&mut user);
    user.into()
}

fn reach(row: e::Message, place: Place) -> Reach {
    offer(&[row], place, LIMITS, NOW).reach
}

/// Whether the message can also go at the other side.
fn both(row: e::Message, place: Place) -> bool {
    match reach(row, place) {
        Reach::Choice { others, bot: false } => others == 1,
        _ => panic!("no choice"),
    }
}

#[test]
fn everything_can_go_except_what_holds_the_chat_together() {
    let created = || {
        let action = t::MessageActionTopicCreate {
            title_missing: false,
            title: "Synthetic".into(),
            icon_color: 0,
            icon_emoji_id: None,
        };
        service(true, action.into())
    };
    let migrated = || service(true, t::MessageActionChatMigrateTo { channel_id: 9 }.into());
    let group = Place::Group { moderator: false };
    for place in [Place::Saved, PERSON, group, ADMIN] {
        let refused = |row| reach(row, place) == Reach::Refused;
        assert!(!refused(own(|_| {})));
        assert!(!refused(message(|_| {})));
        for out in [true, false] {
            assert!(!refused(service(out, e::MessageAction::ScreenshotTaken)));
        }
        assert!(refused(own(|m| m.id = 1)));
        assert!(refused(created()));
    }
    assert_eq!(reach(migrated(), group), Reach::Refused);
}

#[test]
fn a_member_of_a_supergroup_or_a_channel_deletes_only_own_messages() {
    let line = || service(true, e::MessageAction::ScreenshotTaken);
    let post = || own(|m| m.post = true);
    let foreign = || message(|m| m.post = true);
    for (row, place, expected) in [
        (own(|_| {}), MEMBER, Reach::Everyone),
        (message(|_| {}), MEMBER, Reach::Refused),
        (line(), MEMBER, Reach::Refused),
        // Own posts belong to those who may post.
        (post(), MEMBER, Reach::Refused),
        (post(), AUTHOR, Reach::Everyone),
        (foreign(), AUTHOR, Reach::Refused),
        (line(), AUTHOR, Reach::Refused),
        (foreign(), ADMIN, Reach::Everyone),
        (line(), ADMIN, Reach::Everyone),
    ] {
        assert_eq!(reach(row, place), expected);
    }
}

#[test]
fn the_other_side_can_lose_what_mawgram_would_take_from_it() {
    let line = |out| service(out, e::MessageAction::ScreenshotTaken);
    let group = |moderator| Place::Group { moderator };
    let deleted = Place::Private {
        bot: false,
        deleted: true,
    };
    for (row, place, expected) in [
        (own(|_| {}), PERSON, true),
        (message(|_| {}), PERSON, true),
        (line(true), PERSON, true),
        (own(|_| {}), deleted, false),
        (own(|_| {}), group(false), true),
        (line(true), group(false), true),
        (message(|_| {}), group(false), false),
        (line(false), group(false), false),
        (message(|_| {}), group(true), true),
        // A day is the limit of a group here, and two days that of a person.
        (own(|m| m.date = NOW - 30 * HOUR), group(true), false),
        (own(|m| m.date = NOW - 30 * HOUR), PERSON, true),
    ] {
        assert_eq!(both(row, place), expected);
    }
    // Without the permission of Telegram only own messages.
    let limits = Revocation {
        inbox: false,
        ..LIMITS
    };
    for (row, others) in [(own(|_| {}), 1), (message(|_| {}), 0)] {
        let expected = Reach::Choice { others, bot: false };
        assert_eq!(offer(&[row], PERSON, limits, NOW).reach, expected);
    }
    // A bot has read the message, whatever the limits say.
    let bot = Place::Private {
        bot: true,
        deleted: false,
    };
    let expected = Reach::Choice {
        others: 0,
        bot: true,
    };
    assert_eq!(reach(own(|_| {}), bot), expected);
    assert_eq!(reach(own(|_| {}), Place::Saved), Reach::Saved);
}

#[test]
fn the_age_ends_the_choice_in_the_second_of_the_limit() {
    let aged = |age: i32| own(|m| m.date = NOW - age);
    let choice = |private, row: e::Message| {
        let limits = Revocation { private, ..LIMITS };
        let Reach::Choice { others, .. } = offer(&[row], PERSON, limits, NOW).reach else {
            panic!("no choice")
        };
        others == 1
    };
    assert!(choice(100, aged(99)));
    assert!(!choice(100, aged(100)));
    // The date of the message plus this limit does not fit into 32 bits.
    assert!(choice(i32::MAX, aged(0)));
    assert!(choice(i32::MAX, aged(NOW)));
    for limit in [0, -1, i32::MIN] {
        assert!(!choice(limit, aged(0)));
        // The clocks of two servers can differ by a second.
        assert!(!choice(limit, aged(-1)));
    }
}

#[test]
fn dice_stay_with_a_person_for_a_day() {
    let day = 24 * HOUR;
    for out in [true, false] {
        assert!(!both(dice(out, day - 1), PERSON));
        assert!(both(dice(out, day), PERSON));
        assert!(both(dice(out, 1), Place::Group { moderator: true }));
    }
}

#[test]
fn a_paid_post_cannot_go_before_it_is_a_day_old() {
    let day = 24 * HOUR;
    for paid in [
        (|m| m.paid_suggested_post_stars = true) as fn(&mut t::Message),
        |m| m.paid_suggested_post_ton = true,
    ] {
        let aged = |age: i32| {
            message(|m| {
                paid(m);
                m.date = NOW - age;
            })
        };
        assert_eq!(reach(aged(day - 1), ADMIN), Reach::Unpaid);
        assert_eq!(reach(aged(day), ADMIN), Reach::Unpaid);
        assert_eq!(reach(aged(day + 1), ADMIN), Reach::Everyone);
        // Who may not delete it does not have to hear about the payment.
        assert_eq!(reach(aged(1), AUTHOR), Reach::Refused);
    }
}

#[test]
fn several_messages_are_counted_and_refused_together() {
    let group = Place::Group { moderator: false };
    let rows = [own(|_| {}), own(|_| {}), own(|_| {})];
    let expected = DeletionOffer {
        total: 3,
        album: false,
        reach: Reach::Choice {
            others: 3,
            bot: false,
        },
    };
    assert_eq!(offer(&rows, group, LIMITS, NOW), expected);
    let rows = [own(|_| {}), message(|_| {}), own(|_| {})];
    assert_eq!(offer(&rows, MEMBER, LIMITS, NOW).reach, Reach::Refused);
    let paid = message(|m| m.paid_suggested_post_ton = true);
    let rows = [own(|_| {}), paid];
    assert_eq!(offer(&rows, ADMIN, LIMITS, NOW).reach, Reach::Unpaid);
}

/// The request has one choice for all of them, so one which has to stay at the
/// other side keeps the others there as well.
#[test]
fn the_other_side_is_offered_for_all_messages_or_for_none() {
    let group = Place::Group { moderator: false };
    let aged = |hours| own(move |m| m.date = NOW - hours * HOUR);
    let end = |hours: i32, limit: i32| Some(i64::from(NOW - hours * HOUR + limit));
    for (place, rows, expected) in [
        // The oldest one decides how long the choice holds.
        (group, [aged(1), aged(3)], end(3, LIMITS.group)),
        (PERSON, [aged(30), aged(1)], end(30, LIMITS.private)),
        (group, [aged(1), message(|_| {})], None),
        (group, [message(|_| {}), aged(1)], None),
        (group, [aged(1), aged(25)], None),
        (PERSON, [aged(1), aged(49)], None),
        (PERSON, [aged(1), dice(true, 23 * HOUR)], None),
        (group, [message(|_| {}), message(|_| {})], None),
    ] {
        assert_eq!(until(&rows, place, LIMITS, NOW), expected);
        let others = if expected.is_some() { 2 } else { 0 };
        let expected = Reach::Choice { others, bot: false };
        assert_eq!(offer(&rows, place, LIMITS, NOW).reach, expected);
    }
}

#[test]
fn one_message_of_an_album_is_named_as_such() {
    let picture = || own(|m| m.grouped_id = Some(5));
    let album = |rows: &[e::Message]| offer(rows, PERSON, LIMITS, NOW).album;
    assert!(album(&[picture()]));
    assert!(!album(&[own(|_| {})]));
    assert!(!album(&[picture(), picture()]));
}

#[test]
fn a_person_counts_only_when_fully_described() {
    let known = |users: &[e::User]| match Place::private(6, users) {
        Some(Place::Private { bot, deleted }) => Some((bot, deleted)),
        Some(_) => panic!("not a person"),
        None => None,
    };
    let bot = || person(|u| u.bot = true);
    assert_eq!(known(&[person(|_| {})]), Some((false, false)));
    assert_eq!(known(&[bot()]), Some((true, false)));
    assert_eq!(known(&[person(|u| u.deleted = true)]), Some((false, true)));
    let support = person(|u| {
        u.bot = true;
        u.support = true;
    });
    assert_eq!(known(&[support]), Some((false, false)));
    // Nobody, only a part, somebody else, nothing at all, and two answers.
    assert_eq!(known(&[]), None);
    assert_eq!(known(&[person(|u| u.min = true)]), None);
    assert_eq!(known(&[person(|u| u.id = 7)]), None);
    assert_eq!(known(&[t::UserEmpty { id: 6 }.into()]), None);
    assert_eq!(known(&[person(|_| {}), bot()]), None);
}

#[test]
fn the_state_of_a_group_decides_what_is_known_about_the_own_right() {
    let active = |kind, role, admin: &[GroupAction]| {
        GroupInfo::Active(crate::GroupDetails {
            kind,
            members: None,
            role: Some(role),
            protected: true,
            admin: admin.into(),
            personal: None,
            defaults: None,
            community: false,
        })
    };
    use GroupAction::{BanUsers, DeleteMessages, PostMessages};
    use GroupKind::*;
    let group = |info: &GroupInfo| match Place::group(info, false) {
        Ok(Place::Group { moderator }) => Ok(moderator),
        Ok(_) => panic!("not an ordinary group"),
        Err(error) => Err(error),
    };
    let channel = |info: &GroupInfo| match Place::group(info, true) {
        Ok(Place::Channel { moderator, author }) => Ok((moderator, author)),
        Ok(_) => panic!("not a channel"),
        Err(error) => Err(error),
    };
    assert_eq!(group(&active(Group, GroupRole::Owner, &[])), Ok(true));
    assert_eq!(group(&active(Group, GroupRole::Member, &[])), Ok(false));
    for (rights, expected) in [
        (&[DeleteMessages][..], (true, false)),
        (&[PostMessages], (false, true)),
        (&[BanUsers], (false, false)),
    ] {
        let admin = |kind| active(kind, GroupRole::Admin, rights);
        assert_eq!(group(&admin(Group)), Ok(expected.0));
        for kind in [Supergroup, Forum, Gigagroup, Broadcast] {
            assert_eq!(channel(&admin(kind)), Ok(expected));
            assert_eq!(
                channel(&active(kind, GroupRole::Owner, &[])),
                Ok((true, true))
            );
        }
        assert_eq!(channel(&admin(Community)), Err(Failure::Unsupported));
    }
    for info in [GroupInfo::Left, GroupInfo::Inactive, GroupInfo::Migrated] {
        assert_eq!(group(&info), Ok(false));
        assert_eq!(channel(&info), Err(Failure::Unsupported));
    }
    for (info, error) in [
        (GroupInfo::Partial, Failure::Unsupported),
        (GroupInfo::Unavailable, Failure::UnknownPeer),
    ] {
        assert_eq!(group(&info), Err(error));
        assert_eq!(channel(&info), Err(error));
    }
}
