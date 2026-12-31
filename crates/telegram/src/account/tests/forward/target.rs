// SPDX-License-Identifier: GPL-3.0-or-later
//! Which chats take which messages. The group at the other end lets them go.
use super::super::every_message::{audio, document, file_name, photo, sticker, video, with};
use super::super::profile::{about_channel, about_group, channel_reply, group_reply, members};
use super::*;
use crate::GroupAction::{self, *};
use crate::GroupInfo;
use crate::TargetBar::{self, *};
use crate::forward::source::{Fresh, Known};
use crate::forward::target::{Target, room};
use e::{DocumentAttribute as A, MessageMedia as M};

/// Forward these messages of the group. The first answer describes the target.
async fn sent(destination: PeerId, target: Answer, rows: Vec<t::Message>) -> Asked {
    let command = order(GROUP, rows.iter().map(seen).collect(), destination);
    let now = found(GROUP, rows.into_iter().map(Into::into).collect());
    asked(command, vec![target, now], usize::MAX).await
}

fn words() -> Vec<t::Message> {
    vec![own(GROUP, 20)]
}

fn only(media: M) -> Vec<t::Message> {
    let mut raw = with(media);
    raw.peer_id = peer_of(GROUP);
    vec![raw]
}

fn refused(bar: TargetBar) -> Result<(), ForwardStop> {
    Err(ForwardStop::Target(bar))
}

fn rights(change: impl FnOnce(&mut t::ChatBannedRights)) -> Option<e::ChatBannedRights> {
    let mut rights = t::ChatBannedRights::from_bytes(&[0; 8]).unwrap();
    change(&mut rights);
    Some(rights.into())
}

fn admin(change: impl FnOnce(&mut t::ChatAdminRights)) -> Option<e::ChatAdminRights> {
    let mut rights = t::ChatAdminRights::from_bytes(&[0; 4]).unwrap();
    change(&mut rights);
    Some(rights.into())
}

fn supergroup(
    chat: impl FnOnce(&mut t::Channel),
    full: impl FnOnce(&mut t::ChannelFull),
) -> Answer {
    let mut info = about_channel(99);
    full(&mut info);
    channel_reply(info.into(), vec![channel(chat)])
}

fn broadcast(c: &mut t::Channel) {
    (c.megagroup, c.broadcast) = (false, true);
}

#[tokio::test]
async fn a_person_takes_a_message_unless_telegram_would_refuse_or_ask_for_money() {
    let voice = || only(document(vec![audio(true, None, None)]).into());
    let round = || only(document(vec![video(4., true)]).into());
    let clip = || only(document(vec![video(4., false)]).into());
    let deaf = |full: &mut t::UserFull, _: &mut t::User| full.voice_messages_forbidden = true;
    let nothing = |_: &mut t::UserFull, _: &mut t::User| ();
    let cases: [(About, Vec<t::Message>, Result<(), ForwardStop>); 17] = [
        (nothing, words(), Ok(())),
        (nothing, voice(), Ok(())),
        (|full, _| full.blocked = true, words(), refused(Blocked)),
        (
            |full, _| full.contact_require_premium = true,
            words(),
            refused(Premium),
        ),
        (
            |full, _| full.send_paid_messages_stars = Some(2),
            words(),
            refused(Paid),
        ),
        // Others pay, this account does not.
        (
            |full, _| full.send_paid_messages_stars = Some(0),
            words(),
            Ok(()),
        ),
        (|_, user| user.deleted = true, words(), refused(Closed)),
        (
            |_, user| user.restriction_reason = Some(vec![]),
            words(),
            refused(Closed),
        ),
        (deaf, voice(), refused(Voice)),
        (deaf, round(), refused(Voice)),
        (deaf, clip(), Ok(())),
        (deaf, words(), Ok(())),
        // Protection is about what leaves a chat, and the timer of this chat
        // is set by Telegram.
        (|full, _| full.noforwards_my_enabled = true, words(), Ok(())),
        (
            |full, _| full.noforwards_peer_enabled = true,
            words(),
            Ok(()),
        ),
        (|full, _| full.ttl_period = Some(60), words(), Ok(())),
        (
            |_, user| (user.bot, user.bot_info_version) = (true, Some(1)),
            words(),
            Ok(()),
        ),
        // Nobody has chosen the topic.
        (
            |_, user| {
                (user.bot, user.bot_info_version) = (true, Some(1));
                user.bot_forum_view = true;
            },
            words(),
            refused(Topics),
        ),
    ];
    for (case, (change, rows, expected)) in cases.into_iter().enumerate() {
        let asked = sent(PeerId(7), person(7, change), rows).await;
        assert_eq!(asked.passed(), expected, "{case}");
    }
    // Half a record or the wrong one says nothing.
    for answer in [person(7, |_, user| user.min = true), person(6, nothing)] {
        let asked = sent(PeerId(7), answer, words()).await;
        assert_eq!(asked.passed(), Err(Failure::Unsupported.into()));
    }
}

#[tokio::test]
async fn an_account_with_premium_writes_to_everyone_who_asks_for_it() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let reads = vec![
        person(7, |full, _| full.contact_require_premium = true),
        found(GROUP, vec![own(GROUP, 20).into()]),
    ];
    let mut c = connected(&a, answering(reads)).await;
    c.premium = true;
    let ticket = Arc::new(());
    let command = order(GROUP, vec![seen(&own(GROUP, 20))], PeerId(7));
    let result = c.command(command(Arc::downgrade(&ticket))).await;
    assert_eq!(
        (result, outcome(&mut events)),
        (Ok(()), ForwardOutcome::Sent)
    );
}

/// They only talk to the person, and one of them has another place for answers.
#[tokio::test]
async fn the_service_chats_are_refused_without_a_question() {
    for peer in crate::notify_defaults::SERVICE_CHATS {
        let command = order(GROUP, vec![SEEN], peer);
        let asked = asked(command, vec![], usize::MAX).await;
        assert_eq!(asked.passed(), refused(Closed));
    }
}

#[tokio::test]
async fn a_group_or_channel_takes_a_message_only_from_somebody_who_may_write() {
    let plain = |_: &mut t::ChannelFull| ();
    let ordinary = |chat| {
        let full = about_group(34, members(34, 4)).into();
        group_reply(full, vec![chat])
    };
    for (destination, target, expected) in [
        // The chat itself, as in MawGram.
        (GROUP, ordinary(group(|_| {})), Ok(())),
        (GROUP, ordinary(group(|c| c.left = true)), refused(Closed)),
        (
            GROUP,
            ordinary(group(|c| c.deactivated = true)),
            refused(Closed),
        ),
        (
            GROUP,
            ordinary(group(|c| {
                c.default_banned_rights = rights(|r| r.send_plain = true)
            })),
            refused(Right(SendPlain)),
        ),
        (CHANNEL, supergroup(|_| {}, plain), Ok(())),
        // The protection of the target is no obstacle.
        (CHANNEL, supergroup(|c| c.noforwards = true, plain), Ok(())),
        (
            CHANNEL,
            supergroup(|c| c.left = true, plain),
            refused(Closed),
        ),
        (
            CHANNEL,
            supergroup(|c| c.restriction_reason = Some(vec![]), plain),
            refused(Closed),
        ),
        (
            CHANNEL,
            supergroup(|c| c.min = true, plain),
            refused(Unknown),
        ),
        (
            CHANNEL,
            supergroup(|c| c.monoforum = true, plain),
            refused(Unknown),
        ),
        (
            CHANNEL,
            supergroup(|c| c.forum = true, plain),
            refused(Topics),
        ),
        (
            CHANNEL,
            supergroup(broadcast, plain),
            refused(Right(PostMessages)),
        ),
        (
            CHANNEL,
            supergroup(
                |c| {
                    broadcast(c);
                    c.admin_rights = admin(|r| r.edit_messages = true);
                },
                plain,
            ),
            refused(Right(PostMessages)),
        ),
        (
            CHANNEL,
            supergroup(
                |c| {
                    broadcast(c);
                    c.admin_rights = admin(|r| r.post_messages = true);
                },
                plain,
            ),
            Ok(()),
        ),
        (
            CHANNEL,
            supergroup(
                |c| {
                    broadcast(c);
                    c.creator = true;
                },
                plain,
            ),
            Ok(()),
        ),
        // The price stands in either record.
        (
            CHANNEL,
            supergroup(|c| c.send_paid_messages_stars = Some(3), plain),
            refused(Paid),
        ),
        (
            CHANNEL,
            supergroup(|_| {}, |full| full.send_paid_messages_stars = Some(3)),
            refused(Paid),
        ),
        // The full record is about this account.
        (
            CHANNEL,
            supergroup(
                |c| c.send_paid_messages_stars = Some(3),
                |full| full.send_paid_messages_stars = Some(0),
            ),
            Ok(()),
        ),
        (
            CHANNEL,
            supergroup(
                |c| {
                    c.send_paid_messages_stars = Some(3);
                    c.admin_rights = admin(|r| r.other = true);
                },
                plain,
            ),
            Ok(()),
        ),
    ] {
        let asked = sent(destination, target, words()).await;
        assert_eq!(asked.passed(), expected);
    }
    // The answer describes somebody else.
    for target in [
        channel_reply(about_channel(98).into(), vec![channel(|_| {})]),
        channel_reply(about_channel(99).into(), vec![channel(|c| c.id = 98)]),
        channel_reply(
            about_channel(99).into(),
            vec![channel(|_| {}), channel(|c| c.creator = true)],
        ),
    ] {
        let asked = sent(CHANNEL, target, words()).await;
        assert!(asked.passed().is_err());
    }
}

/// Every right to send, for everybody or for this account alone, with its own
/// kind of message and with all the others.
#[test]
fn each_kind_of_message_needs_its_own_right() {
    type Limit = fn(&mut t::ChatBannedRights);
    let gif = document(vec![video(5., false), A::Animated]);
    let game = t::Game {
        id: 1,
        access_hash: 1,
        short_name: "g".into(),
        title: "G".into(),
        description: String::new(),
        photo: t::PhotoEmpty { id: 1 }.into(),
        document: None,
    };
    let game = t::MessageMediaGame { game: game.into() };
    let kinds: [(GroupAction, M, Limit); 10] = [
        (SendPhotos, photo(None), |r| r.send_photos = true),
        (SendVideos, document(vec![video(5., false)]).into(), |r| {
            r.send_videos = true
        }),
        (SendGifs, gif.into(), |r| r.send_gifs = true),
        (
            SendVoices,
            document(vec![audio(true, None, None)]).into(),
            |r| r.send_voices = true,
        ),
        (
            SendRoundVideos,
            document(vec![video(5., true)]).into(),
            |r| r.send_roundvideos = true,
        ),
        (
            SendAudios,
            document(vec![audio(false, None, None)]).into(),
            |r| r.send_audios = true,
        ),
        (SendStickers, document(vec![sticker("")]).into(), |r| {
            r.send_stickers = true
        }),
        (SendDocs, document(vec![file_name("a.pdf")]).into(), |r| {
            r.send_docs = true
        }),
        (SendPolls, every_message::poll("Where?", false), |r| {
            r.send_polls = true
        }),
        (SendGames, game.into(), |r| r.send_games = true),
    ];
    let mut rows: Vec<_> = kinds
        .iter()
        .map(|(action, media, _)| (*action, fresh(only(media.clone()).remove(0))))
        .collect();
    rows.push((SendPlain, fresh(own(GROUP, 20))));
    let geo = t::MessageMediaGeo {
        geo: e::GeoPoint::Empty,
    };
    rows.push((SendPlain, fresh(only(geo.into()).remove(0))));
    let mut limits: Vec<_> = kinds
        .into_iter()
        .map(|(a, _, limit)| (Some(a), limit))
        .collect();
    limits.push((Some(SendPlain), |r| r.send_plain = true));
    // MawGram does not look at these.
    limits.push((None, |r| (r.send_messages, r.send_media) = (true, true)));
    limits.push((None, |r| (r.embed_links, r.pin_messages) = (true, true)));
    let full = about_channel(99).into();
    for (missing, limit) in limits {
        for alone in [false, true] {
            let chat = channel(|c| {
                let place = if alone {
                    &mut c.banned_rights
                } else {
                    &mut c.default_banned_rights
                };
                *place = rights(limit);
            });
            let target = room(&chat, &full, None).unwrap();
            // The chat list tells the same without asking.
            let listed = GroupInfo::project(&chat);
            let kinds = || rows.iter().map(|(_, row)| &row.extra.kind);
            assert_eq!(listed.refuses(kinds()), missing.map(Right));
            for (needed, row) in &rows {
                let expected = if missing == Some(*needed) {
                    Err(Right(*needed))
                } else {
                    Ok(())
                };
                assert_eq!(target.takes(std::slice::from_ref(row)), expected);
            }
        }
        // The owner and the administrators are free.
        let free: [fn(&mut t::Channel); 2] = [
            |c| c.creator = true,
            |c| c.admin_rights = admin(|r| r.pin_messages = true),
        ];
        for free in free {
            let chat = channel(|c| {
                c.default_banned_rights = rights(limit);
                free(c);
            });
            let target = room(&chat, &full, None).unwrap();
            assert!(
                rows.iter()
                    .all(|(_, row)| target.takes(std::slice::from_ref(row)).is_ok())
            );
            let kinds = rows.iter().map(|(_, row)| &row.extra.kind);
            assert_eq!(GroupInfo::project(&chat).refuses(kinds), None);
        }
    }
    // One which came through a bot needs a second right.
    let chat = channel(|c| c.default_banned_rights = rights(|r| r.send_inline = true));
    let target = room(&chat, &full, None).unwrap();
    let mut inline = own(GROUP, 20);
    inline.via_bot_id = Some(8);
    assert_eq!(target.takes(&[fresh(own(GROUP, 20))]), Ok(()));
    let both = [fresh(own(GROUP, 19)), fresh(inline)];
    assert_eq!(target.takes(&both), Err(Right(SendInline)));
}

#[test]
fn the_chat_list_greys_out_only_what_is_certain() {
    let words = [crate::Kind::Text];
    let about = |chat: e::Chat| GroupInfo::project(&chat).refuses(&words);
    let post = |c: &mut t::Channel| {
        broadcast(c);
        c.admin_rights = admin(|r| r.post_messages = true);
    };
    for (chat, bar) in [
        (channel(|_| {}), None),
        (channel(broadcast), Some(Right(PostMessages))),
        (channel(post), None),
        (channel(|c| c.forum = true), Some(Topics)),
        (channel(|c| c.left = true), Some(Closed)),
        (group(|c| c.deactivated = true), Some(Closed)),
        (
            channel(|c| c.restriction_reason = Some(vec![])),
            Some(Closed),
        ),
        // The worker finds out.
        (channel(|c| c.monoforum = true), None),
        (channel(|c| c.min = true), None),
        (channel(|c| c.send_paid_messages_stars = Some(3)), None),
        (channel(|c| c.slowmode_enabled = true), None),
    ] {
        assert_eq!(about(chat), bar);
    }
    assert_eq!(GroupInfo::Migrated.refuses(&words), Some(Closed));
}

fn fresh(raw: t::Message) -> Fresh {
    let seen = seen(&raw);
    Fresh::new(raw.into(), seen.id, Known::Mark(seen.mark)).unwrap()
}

#[tokio::test]
async fn a_slow_group_takes_one_message_or_one_album_and_tells_how_long_to_wait() {
    let slow = |change: fn(&mut t::Channel), next: Option<i32>| {
        supergroup(
            move |c| {
                c.slowmode_enabled = true;
                change(c);
            },
            move |full| {
                full.slowmode_seconds = Some(60);
                full.slowmode_next_send_date = next;
            },
        )
    };
    let rows = |albums: &[Option<i64>]| {
        let rows = (20..).zip(albums).map(|(id, album)| {
            let mut raw = own(GROUP, id);
            raw.grouped_id = *album;
            raw
        });
        rows.collect::<Vec<_>>()
    };
    let admin: fn(&mut t::Channel) = |c| c.admin_rights = admin(|r| r.other = true);
    let member: fn(&mut t::Channel) = |_| ();
    for (change, next, albums, expected) in [
        (member, None, &[None][..], Ok(())),
        (member, None, &[Some(4)], Ok(())),
        (member, None, &[Some(4), Some(4), Some(4)], Ok(())),
        (member, None, &[None, None], refused(OneByOne)),
        (member, None, &[Some(4), Some(5)], refused(OneByOne)),
        (member, None, &[Some(4), None], refused(OneByOne)),
        (
            member,
            Some(SERVER + 30),
            &[None],
            refused(TargetBar::Wait(30)),
        ),
        (member, Some(SERVER), &[None], Ok(())),
        (member, Some(SERVER - 30), &[None], Ok(())),
        (admin, Some(SERVER + 30), &[None, None], Ok(())),
    ] {
        let asked = sent(CHANNEL, slow(change, next), rows(albums)).await;
        assert_eq!(asked.passed(), expected);
        // This is a matter of one chat, which no other forward has to wait for.
        assert!(asked.waits.is_none());
    }
    // Nobody trusts the clock of the computer. Telegram decides.
    let chat = channel(|c| c.slowmode_enabled = true);
    let mut full = about_channel(99);
    full.slowmode_next_send_date = Some(i32::MAX);
    assert!(room(&chat, &full.into(), None).is_ok());
}

#[test]
fn a_channel_takes_no_poll_with_visible_votes_and_no_checklist() {
    let poll = |open| {
        let M::Poll(mut media) = every_message::poll("Where?", false) else {
            panic!()
        };
        let e::Poll::Poll(poll) = &mut media.poll;
        poll.public_voters = open;
        fresh(only((*media).into()).remove(0))
    };
    let list = t::MessageMediaToDo {
        todo: t::TodoList {
            others_can_append: false,
            others_can_complete: false,
            title: every_message::words("List"),
            list: vec![],
        }
        .into(),
        completions: None,
    };
    let list = || fresh(only(list.clone().into()).remove(0));
    let channel = Target::Channel;
    assert_eq!(channel.takes(&[poll(false)]), Ok(()));
    assert_eq!(channel.takes(&[poll(false), poll(true)]), Err(Channel));
    assert_eq!(channel.takes(&[list()]), Err(Channel));
    let group = Target::Group {
        barred: vec![],
        slow: false,
    };
    for other in [group, Target::Person { voice: true }, Target::Saved] {
        assert_eq!(other.takes(&[poll(true), list()]), Ok(()));
    }
}
