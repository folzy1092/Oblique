// SPDX-License-Identifier: GPL-3.0-or-later
//! Chats which are read by themselves: those with news which no page has
//! brought, those which only Telegram can describe again, and closed ones.
use super::*;
use oblique_telegram::{Author, Brief, Byline, Message};
use std::cell::Cell;

const CHANNEL: PeerId = PeerId(-1_000_000_000_070);

pub(super) fn text(peer: PeerId, id: i32, date: i32) -> Event {
    Event::Message(Message {
        extra: Default::default(),
        peer,
        id: MessageId(id),
        text: format!("сообщение {id}"),
        date,
        outgoing: false,
        edited: false,
        text_kind: oblique_telegram::TextKind::Plain,
        document: None,
        byline: Default::default(),
    })
}

/// What Telegram says about a chat with so many unread messages.
fn told(peer: PeerId, id: i32, date: i32, unread: u32) -> (Dialog, DialogMetadata) {
    let row = Dialog {
        preview: format!("сообщение {id}"),
        top_message: MessageId(id),
        read_inbox_max_id: MessageId(id - unread as i32),
        unread,
        ..row(peer, false)
    };
    let facts = DialogMetadata {
        activity: Some((id, date)),
        ..fact(peer, date)
    };
    (row, facts)
}

fn state(m: &Model, peer: PeerId) -> (i32, &str, u32) {
    let row = m.dialog(peer).unwrap();
    (row.top_message.0, &row.preview, row.unread)
}

/// The folders are known, and none is open.
pub(super) fn all_chats(m: &mut Model) {
    let ticket = asked(m, Instant::now()).unwrap();
    answer(m, ticket, Ok(folder(PEOPLE)));
    m.commands.clear();
}

#[test]
fn news_in_a_chat_which_no_page_has_brought_bring_that_chat() {
    let peer = PeerId(70);
    // The worker names the chat, whether the message is shown or not.
    let photo = || vec![Event::Unlisted(vec![peer])];
    let message = || vec![text(peer, 500, 950_000), text(peer, 501, 950_001)];
    let pin = || vec![Event::DialogPinned { peer, pinned: true }];
    let pins = || {
        let (archived, peers) = (false, vec![peer, PeerId(2)]);
        vec![Event::PinnedOrder { archived, peers }]
    };
    let archive = || {
        let archived = true;
        vec![Event::Archived { peer, archived }]
    };
    let gap = || vec![Event::HistoryReset { peer: Some(peer) }];
    let news: [&dyn Fn() -> Vec<Event>; 6] = [&photo, &message, &pin, &pins, &archive, &gap];
    for case in 0..news.len() * 3 {
        let mut m = people(4);
        m.pages = [DialogPage::More, DialogPage::End];
        match case % 3 {
            0 => all_chats(&mut m),
            1 => open(&mut m, folder(PEOPLE), 2),
            // The folders could not be read.
            _ => {
                let ticket = asked(&mut m, Instant::now()).unwrap();
                answer(&mut m, ticket, Err(Failure::Server));
            }
        }
        let kind = case / 3;
        for event in news[kind]() {
            m.ingest(SCOPE, event);
        }
        let now = Instant::now();
        let (ticket, peers) = asked_chats(&mut m, now).unwrap();
        assert_eq!(peers, [peer]);
        let (mut row, facts) = told(peer, 501, 950_001, 2);
        (row.pinned, row.archived) = (matches!(kind, 2 | 3), kind == 4);
        answer_chats(&mut m, ticket, Ok((vec![row], vec![facts])));
        let mut expected = vec![70, 1, 2, 3, 4];
        if kind == 3 && case % 3 != 1 {
            expected = vec![70, 2, 1, 3, 4];
        } else if kind == 4 && case % 3 != 1 {
            expected.remove(0);
        }
        assert_eq!(numbers(&mut m), expected, "case {case}");
        assert_eq!(state(&m, peer), (501, "сообщение 501", 2));
        assert!(asked_chats(&mut m, now).is_none());
        // It is an ordinary chat from now on.
        m.ingest(SCOPE, text(peer, 502, 950_002));
        assert_eq!(state(&m, peer), (502, "сообщение 502", 3));
        assert!(asked_chats(&mut m, now).is_none());
    }
}

#[test]
fn an_account_without_chats_gets_its_first_one() {
    let mut m = Model::new(SCOPE);
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    let peer = PeerId(70);
    let page = |dialogs| Event::Dialogs {
        archived: false,
        dialogs,
        more: false,
    };
    // The first page, which is still on its way, will show this one.
    m.ingest(SCOPE, text(PeerId(5), 499, 940_000));
    assert!(asked_chats(&mut m, Instant::now()).is_none());
    m.ingest(SCOPE, page(vec![]));
    all_chats(&mut m);
    assert!(asked_chats(&mut m, Instant::now()).is_none());
    m.ingest(SCOPE, text(peer, 500, 950_000));
    let (ticket, peers) = asked_chats(&mut m, Instant::now()).unwrap();
    assert_eq!(peers, [peer]);
    let (row, facts) = told(peer, 500, 950_000, 1);
    answer_chats(&mut m, ticket, Ok((vec![row], vec![facts])));
    assert_eq!(numbers(&mut m), [70]);
}

#[test]
fn a_thousand_chats_with_news_need_ten_requests() {
    let mut m = people(1);
    all_chats(&mut m);
    for id in 0..5_000 {
        m.ingest(
            SCOPE,
            text(PeerId(1_000 + id % 1_000), 500 + id as i32, 950_000),
        );
    }
    let now = Instant::now();
    let mut requests = 0;
    while let Some((ticket, peers)) = asked_chats(&mut m, now) {
        requests += 1;
        assert_eq!(peers.len(), FOLDER_CHATS);
        let rows = peers.iter().map(|peer| told(*peer, 9_000, 950_000, 5));
        let rows = rows.unzip();
        answer_chats(&mut m, ticket, Ok(rows));
    }
    assert_eq!((requests, m.dialogs.len()), (10, 1_001));
}

#[test]
fn a_chat_which_does_not_come_back_is_asked_about_less_and_less() {
    for refused in [false, true] {
        let mut m = people(2);
        all_chats(&mut m);
        let peer = PeerId(70);
        let start = Instant::now();
        let mut times = vec![];
        for second in 0..8_000 {
            // Somebody writes there all the time, and then nobody.
            if second < 7_000 {
                m.ingest(SCOPE, text(peer, 500 + second as i32, 950_000));
            }
            let now = start + Duration::from_secs(second);
            if let Some((ticket, peers)) = asked_chats(&mut m, now) {
                assert_eq!(peers, [peer]);
                times.push(second);
                let nothing = if refused {
                    Err(Failure::Denied)
                } else {
                    Ok(Default::default())
                };
                let before = Instant::now();
                answer_chats(&mut m, ticket, nothing);
                // The clock of the plan does not follow this one.
                let (at, _) = m
                    .folders
                    .plan
                    .wanted
                    .get_mut(&peer)
                    .unwrap()
                    .after
                    .as_mut()
                    .unwrap();
                *at += now - before;
            }
        }
        assert_eq!(times.len(), 8, "{times:?}");
        let pauses = times.windows(2).map(|pair| pair[1] - pair[0]);
        for (pause, least) in pauses.zip([60, 120, 240, 480, 960, 1_920, 3_600]) {
            assert!((least..least + 3).contains(&pause), "{times:?}");
        }
        // Without news it is not worth a question.
        assert!(asked_chats(&mut m, start + Duration::from_secs(99_999)).is_none());
        assert_eq!(numbers(&mut m), [1, 2]);
    }
}

#[test]
fn news_after_three_failures_are_worth_another_attempt() {
    let mut m = people(2);
    all_chats(&mut m);
    m.ingest(SCOPE, text(PeerId(70), 500, 950_000));
    let mut now = Instant::now();
    for _ in 0..3 {
        let (ticket, peers) = asked_chats(&mut m, now).unwrap();
        assert_eq!(peers, [PeerId(70)]);
        answer_chats(&mut m, ticket, Err(Failure::Proxy));
        now += PAUSE * 2;
    }
    assert!(m.folders.plan.refused());
    assert!(asked_chats(&mut m, now + LONGEST_PAUSE * 9).is_none());
    m.ingest(SCOPE, Event::Unlisted(vec![PeerId(71)]));
    assert!(asked_chats(&mut m, Instant::now()).is_none(), "not at once");
    assert!(m.folders_due().is_some_and(|wait| wait <= PAUSE));
    let (ticket, mut peers) = asked_chats(&mut m, Instant::now() + PAUSE).unwrap();
    peers.sort_unstable_by_key(|peer| peer.0);
    assert_eq!(peers, [70, 71].map(PeerId));
    let rows = peers
        .iter()
        .map(|peer| told(*peer, 500, 950_000, 1))
        .unzip();
    answer_chats(&mut m, ticket, Ok(rows));
    assert!(!m.folders.plan.refused());
    assert_eq!(m.dialogs.len(), 4);
}

#[test]
fn a_message_which_the_answer_does_not_know_wins_unless_it_is_gone() {
    for deleted in [None, Some(None), Some(Some(PeerId(70)))] {
        let mut m = people(2);
        all_chats(&mut m);
        let peer = PeerId(70);
        m.ingest(SCOPE, text(peer, 500, 950_000));
        let now = Instant::now();
        let (ticket, _) = asked_chats(&mut m, now).unwrap();
        for id in [502, 501] {
            m.ingest(SCOPE, text(peer, id, 950_000 + id));
        }
        if let Some(peer) = deleted {
            let ids = vec![MessageId(502)];
            m.ingest(SCOPE, Event::Deleted { peer, ids });
        }
        let (row, facts) = told(peer, 500, 950_000, 1);
        answer_chats(&mut m, ticket, Ok((vec![row], vec![facts])));
        let expected = if deleted.is_some() {
            (500, "сообщение 500", 1)
        } else {
            (502, "сообщение 502", 2)
        };
        assert_eq!(state(&m, peer), expected);
        // There may have been others in between, so the chat is read again.
        let (_, peers) = asked_chats(&mut m, now + REVISIT)
            .or_else(|| asked_chats(&mut m, now + REVISIT * 2))
            .unzip();
        assert_eq!(peers, deleted.is_none().then(|| vec![peer]));
    }
}

/// The channel stops to show who writes while the answer is on its way.
#[test]
fn a_message_which_waits_for_its_chat_loses_the_hidden_author() {
    let named = |name: &str| Author {
        name: name.into(),
        color: 1,
    };
    for hidden in [false, true] {
        let mut m = people(2);
        all_chats(&mut m);
        m.ingest(SCOPE, text(CHANNEL, 500, 950_000));
        let (ticket, _) = asked_chats(&mut m, Instant::now()).unwrap();
        let mut news = text(CHANNEL, 501, 950_001);
        let Event::Message(post) = &mut news else {
            panic!()
        };
        post.byline = Byline {
            speaker: Some(named("Анна")),
            author: Some(named("Анна")),
            brief: Brief::Speaker(8),
            ..Default::default()
        };
        m.ingest(SCOPE, news);
        if hidden {
            let news = vec![(CHANNEL, named("Канал"))];
            m.ingest(SCOPE, Event::Unsigned(news));
        }
        let (row, facts) = told(CHANNEL, 500, 950_000, 1);
        answer_chats(&mut m, ticket, Ok((vec![row], vec![facts])));
        assert_eq!(state(&m, CHANNEL), (501, "сообщение 501", 2));
        let who = m.dialog(CHANNEL).unwrap().head.who.name();
        assert_eq!(who, (!hidden).then_some("Анна"));
    }
}

/// The page was asked for before the chat, so its row is the older one.
#[test]
fn a_page_which_comes_in_between_does_not_end_the_question() {
    let mut m = people(2);
    m.pages = [DialogPage::More, DialogPage::End];
    all_chats(&mut m);
    let peer = PeerId(70);
    m.ingest(SCOPE, text(peer, 501, 950_000));
    let (ticket, _) = asked_chats(&mut m, Instant::now()).unwrap();
    let (row, facts) = told(peer, 500, 940_000, 1);
    let (archived, dialogs, more) = (false, vec![row], false);
    m.ingest(SCOPE, Event::FolderMetadata(vec![facts]));
    m.ingest(
        SCOPE,
        Event::Dialogs {
            archived,
            dialogs,
            more,
        },
    );
    let newer = || {
        let (row, facts) = told(peer, 502, 950_001, 3);
        Ok((vec![row], vec![facts]))
    };
    answer_chats(&mut m, ticket, newer());
    let (ticket, peers) = next(&mut m).unwrap();
    assert_eq!(peers, [peer]);
    answer_chats(&mut m, ticket, newer());
    assert_eq!(state(&m, peer), (502, "сообщение 502", 3));
    assert!(next(&mut m).is_none());
}

/// A chat which the list has, and whose number of messages is in doubt.
fn doubted() -> (Model, Ticket) {
    let mut m = people(4);
    all_chats(&mut m);
    m.ingest(
        SCOPE,
        Event::HistoryReset {
            peer: Some(PeerId(3)),
        },
    );
    let now = Instant::now();
    assert!(asked_chats(&mut m, now).is_none());
    let (ticket, peers) = asked_chats(&mut m, now + REVISIT).unwrap();
    assert_eq!(peers, [PeerId(3)]);
    (m, ticket)
}

fn next(m: &mut Model) -> Option<(Ticket, Vec<PeerId>)> {
    let now = Instant::now();
    asked_chats(m, now).or_else(|| asked_chats(m, now + REVISIT * 4))
}

#[test]
fn the_answer_about_a_doubtful_chat_renews_the_whole_row() {
    let peer = PeerId(3);
    let (mut m, ticket) = doubted();
    let (row, facts) = told(peer, 400, 950_000, 300);
    let row = Dialog {
        title: "Другое имя".into(),
        unread_mark: Some(true),
        mute: DialogMute::Explicit(MuteSetting::Forever),
        pinned: true,
        ..row
    };
    answer_chats(&mut m, ticket, Ok((vec![row.clone()], vec![facts])));
    assert!(m.dialog(peer).unwrap() == &row);
    assert_eq!(numbers(&mut m), [3, 1, 2, 4]);
    assert!(next(&mut m).is_none());
    // The next message counts on from there.
    m.ingest(SCOPE, text(peer, 401, 950_001));
    assert_eq!(state(&m, peer), (401, "сообщение 401", 301));
    // So does one which only the next difference brings.
    let Event::Message(late) = text(peer, 402, 950_002) else {
        unreachable!()
    };
    m.ingest(SCOPE, Event::RecoveredMessage(late));
    assert_eq!(state(&m, peer), (402, "сообщение 402", 302));

    // It has gone to the archive, or its messages are gone.
    for archived in [true, false] {
        let (mut m, ticket) = doubted();
        let (row, mut facts) = told(peer, 0, 950_000, 0);
        facts.activity = None;
        let preview = String::new();
        let row = Dialog {
            archived,
            preview,
            ..row
        };
        answer_chats(&mut m, ticket, Ok((vec![row.clone()], vec![facts])));
        assert!(m.dialog(peer).unwrap() == &row);
        let expected = if archived {
            &[1, 2, 4][..]
        } else {
            &[1, 2, 3, 4]
        };
        assert_eq!(numbers(&mut m), expected);
        assert!(next(&mut m).is_none(), "there is nothing more to learn");
    }
}

/// Somebody has deleted the last message.
#[test]
fn a_deleted_last_message_gives_way_to_the_one_before_it() {
    let mut m = people(3);
    all_chats(&mut m);
    let peer = PeerId(3);
    m.ingest(SCOPE, text(peer, 500, 950_000));
    assert_eq!(numbers(&mut m), [3, 1, 2]);
    let ids = vec![MessageId(500)];
    m.ingest(SCOPE, Event::Deleted { peer: None, ids });
    m.ingest(SCOPE, lost(3));
    let (ticket, _) = next(&mut m).unwrap();
    let (row, facts) = told(peer, 20, 899_997, 0);
    answer_chats(&mut m, ticket, Ok((vec![row], vec![facts])));
    assert_eq!(state(&m, peer), (20, "сообщение 20", 0));
    assert_eq!(numbers(&mut m), [1, 2, 3]);
}

fn write_to(m: &mut Model, peer: PeerId) {
    m.pending.push(crate::model::Pending {
        reply_to: None,
        options: Default::default(),
        request: None,
        peer,
        id: 1,
        text: "ответ".into(),
        forward: None,
    });
    m.sending(peer);
}

/// Telegram does not know that message yet.
#[test]
fn an_answer_does_not_sink_a_chat_with_an_own_message_on_its_way() {
    let peer = PeerId(3);
    let mut m = people(4);
    all_chats(&mut m);
    m.clock.set(970_000, Instant::now());
    write_to(&mut m, peer);
    assert_eq!(numbers(&mut m), [3, 1, 2, 4]);
    m.ingest(SCOPE, Event::HistoryReset { peer: Some(peer) });
    let mut now = Instant::now();
    assert!(asked_chats(&mut m, now).is_none());
    for expected in [[3, 1, 2, 4], [1, 2, 3, 4]] {
        now += REVISIT * 4;
        let (ticket, peers) = asked_chats(&mut m, now).unwrap();
        assert_eq!(peers, [peer]);
        let (row, facts) = told(peer, 20, 899_997, 0);
        answer_chats(&mut m, ticket, Ok((vec![row], vec![facts])));
        assert_eq!(numbers(&mut m), expected);
        // The user takes it back.
        m.pending.clear();
    }
}

#[test]
fn what_has_happened_since_the_question_is_newer_than_the_answer() {
    let peer = PeerId(3);
    let muted = DialogMute::Explicit(MuteSetting::Forever);
    let own = |m: &mut Model| write_to(m, peer);
    let mention = DialogMetadata {
        has_unread_mention: Some(true),
        ..fact(peer, 899_997)
    };
    type News<'a> = (&'a dyn Fn(&mut Model), &'a dyn Fn(&Model) -> bool);
    let news: [News; 8] = [
        (&|m| m.ingest(SCOPE, text(peer, 900, 960_000)), &|m| {
            state(m, peer).0 == 900 && m.folders.date(peer) == Some(960_000)
        }),
        (
            &|m| {
                let (through, unread) = (MessageId(20), 7);
                let read = Event::Inbox {
                    peer,
                    through,
                    unread,
                };
                m.ingest(SCOPE, read);
            },
            // The answer has read less than that.
            &|m| state(m, peer).2 == 7,
        ),
        (
            &|m| m.ingest(SCOPE, Event::DialogPinned { peer, pinned: true }),
            &|m| m.dialog(peer).unwrap().pinned,
        ),
        (
            &|m| {
                m.ingest(
                    SCOPE,
                    Event::Archived {
                        peer,
                        archived: true,
                    },
                )
            },
            &|m| m.dialog(peer).unwrap().archived,
        ),
        (
            &|m| m.ingest(SCOPE, Event::DialogMute { peer, mute: muted }),
            &|m| m.dialog(peer).unwrap().mute == muted,
        ),
        (
            &|m| {
                let marked = Some(true);
                m.ingest(SCOPE, Event::DialogUnreadMark { peer, marked });
            },
            &|m| m.dialog(peer).unwrap().unread_mark == Some(true),
        ),
        (&own, &|m| m.dialogs[0].peer == peer),
        (
            &|m| m.ingest(SCOPE, Event::FolderMetadata(vec![mention])),
            &|m| m.folders.facts(peer).unwrap().has_unread_mention == Some(true),
        ),
    ];
    for (case, (happens, stays)) in news.iter().enumerate() {
        let (mut m, ticket) = doubted();
        m.clock.set(970_000, Instant::now());
        happens(&mut m);
        let (mut row, facts) = told(peer, 20, 899_997, 0);
        row.read_inbox_max_id = MessageId(10);
        (row.mute, row.unread_mark) = (m.dialogs[0].mute, Some(false));
        let old = (row, facts);
        let ok = |(row, facts): (Dialog, _)| Ok((vec![row], vec![facts]));
        answer_chats(&mut m, ticket, ok(old.clone()));
        numbers(&mut m);
        assert!(stays(&m), "case {case}");
        // Only the next answer ends the doubt.
        let (ticket, peers) = next(&mut m).unwrap();
        assert_eq!(peers, [peer], "case {case}");
        m.pending.clear();
        answer_chats(&mut m, ticket, ok(old.clone()));
        numbers(&mut m);
        assert!(!stays(&m), "case {case}");
        assert!(
            m.dialog(peer).unwrap()
                == &Dialog {
                    // A read position does not go back.
                    read_inbox_max_id: m.dialog(peer).unwrap().read_inbox_max_id,
                    ..old.0
                }
        );
        assert!(next(&mut m).is_none());
    }
}

/// Only its kind was unknown. The list knows the rest better.
#[test]
fn an_answer_does_not_touch_a_row_without_a_doubt() {
    let mut m = people(3);
    unsure(&mut m, 4);
    open(&mut m, folder(PEOPLE), 2);
    let (ticket, peers) = next(&mut m).unwrap();
    assert_eq!(peers, [PeerId(4)]);
    let before = m.dialog(PeerId(4)).unwrap().clone();
    let (row, facts) = told(PeerId(4), 3, 1, 9);
    let (mute, unread_mark) = (before.mute, before.unread_mark);
    let row = Dialog {
        mute,
        unread_mark,
        ..row
    };
    answer_chats(&mut m, ticket, Ok((vec![row], vec![facts])));
    assert!(m.dialog(PeerId(4)).unwrap() == &before);
    assert_eq!(numbers(&mut m), [1, 2, 3, 4]);
}

/// Reading, editing or deleting something says nothing about the mentions, so
/// the worker does not know them any more.
#[test]
fn a_mention_in_doubt_keeps_its_chat_until_telegram_says_otherwise() {
    let rules = Rules {
        exclude_read: true,
        ..PEOPLE
    };
    let mention = |peer: i64, mention| DialogMetadata {
        has_unread_mention: mention,
        ..fact(PeerId(peer), 900_000 - peer as i32)
    };
    let mut m = people(4);
    m.ingest(SCOPE, Event::FolderMetadata(vec![mention(2, Some(true))]));
    // The mention does not matter for this one, which is unread anyway.
    m.dialogs[2].unread = 1;
    open(&mut m, folder(rules), 2);
    assert_eq!(numbers(&mut m), [2, 3]);
    let doubt = (1..=4).map(|peer| mention(peer, None)).collect();
    m.ingest(SCOPE, Event::FolderMetadata(doubt));
    assert_eq!(numbers(&mut m), [2, 3]);
    assert_eq!(m.folders.unknown, 0);
    let (ticket, mut peers) = next(&mut m).unwrap();
    peers.sort_unstable_by_key(|peer| peer.0);
    assert_eq!(peers, [1, 2, 4].map(PeerId));
    assert_eq!(numbers(&mut m), [2, 3]);
    let facts = vec![
        mention(1, Some(false)),
        mention(2, Some(false)),
        mention(4, Some(true)),
    ];
    answer_chats(&mut m, ticket, Ok((vec![], facts)));
    assert_eq!(numbers(&mut m), [3, 4]);
    assert!(next(&mut m).is_none());
    // Nobody asks for the sake of a folder which does not look at them.
    m.folder_action(Action::Choose(SCOPE, TabId::All));
    let doubt = (1..=4).map(|peer| mention(peer, None)).collect();
    m.ingest(SCOPE, Event::FolderMetadata(doubt));
    assert!(next(&mut m).is_none());
}

/// Telegram has not confirmed an own change, or it has crossed another one.
#[test]
fn a_setting_or_a_mark_in_doubt_is_asked_about_and_the_answer_ends_it() {
    let peer = PeerId(2);
    for mark in [false, true] {
        let rules = Rules {
            exclude_muted: !mark,
            exclude_read: mark,
            ..PEOPLE
        };
        let mut m = people(3);
        for d in &mut m.dialogs {
            d.unread_mark = Some(mark);
        }
        open(&mut m, folder(rules), 2);
        assert_eq!(numbers(&mut m), [1, 2, 3]);
        let mut row = m.dialog(peer).unwrap().clone();
        if mark {
            m.ingest(SCOPE, Event::DialogUnreadMark { peer, marked: None });
        } else {
            let mute = DialogMute::Unknown;
            m.ingest(SCOPE, Event::DialogMute { peer, mute });
        }
        assert_eq!(numbers(&mut m), [1, 3]);
        assert_eq!(m.folders.unknown, 1);
        let (ticket, peers) = next(&mut m).unwrap();
        assert_eq!(peers, [peer]);
        // It is somewhere else than the user wanted.
        row.unread_mark = Some(false);
        row.mute = DialogMute::Explicit(MuteSetting::Audible);
        answer_chats(&mut m, ticket, Ok((vec![row], vec![])));
        let expected = if mark { &[1, 3][..] } else { &[1, 2, 3] };
        assert_eq!(numbers(&mut m), expected);
        assert_eq!(m.folders.unknown, 0);
        assert!(next(&mut m).is_none());
    }
}

/// How often Telegram is asked for a hundred named chats, some of which are
/// closed, until nothing is left to ask or there is a pause.
fn search(m: &mut Model, now: Instant, refused: impl Fn(&[PeerId]) -> Option<Failure>) -> usize {
    let mut requests = 0;
    let mut clear = HashSet::new();
    while let Some((ticket, peers)) = asked_chats(m, now) {
        requests += 1;
        let result = match refused(&peers) {
            Some(error) => Err(error),
            None => {
                assert!(
                    peers.iter().all(|peer| clear.insert(*peer)),
                    "once is enough"
                );
                Ok(peers.iter().map(|peer| told(*peer, 20, 1, 0)).unzip())
            }
        };
        let (before, due) = (Instant::now(), m.folders.plan.chats.0);
        answer_chats(m, ticket, result);
        // The clock of the plan does not follow this one.
        if let Some(at) = &mut m.folders.plan.chats.0
            && Some(*at) != due
        {
            *at += now - before;
        }
    }
    requests
}

fn named(range: std::ops::Range<i64>) -> Vec<PeerId> {
    range.map(PeerId).collect()
}

#[test]
fn closed_chats_are_found_with_few_requests_and_a_pause() {
    for error in [Failure::Denied, Failure::UnknownPeer, Failure::Protocol] {
        for (closed, most) in [(1, 10), (2, 18), (5, 37), (20, 100), (100, 115)] {
            let mut m = people(1);
            let chats = named(1_000..1_100);
            open(&mut m, lab_ordered_folder(&chats), 2);
            let step = 100 / closed;
            let refused = |peers: &[PeerId]| {
                let any = peers.iter().any(|peer| peer.0 % step == step / 2);
                any.then_some(error)
            };
            let mut now = Instant::now();
            let mut requests = 0;
            loop {
                let row = search(&mut m, now, refused);
                assert!(row <= usize::from(SEARCHES), "{row} without a pause");
                requests += row;
                if row == 0 {
                    break;
                }
                now += PAUSE * 2;
            }
            assert!(requests <= most, "{closed} closed: {requests}");
            assert_eq!(shown(&m).len(), 100 - closed as usize);
            assert!(!m.folder_incomplete() && !m.folders.plan.refused());
            // Any change of any folder does not begin all that again.
            m.ingest(SCOPE, Event::FoldersInvalidated);
            let ticket = asked(&mut m, now).unwrap();
            answer(&mut m, ticket, Ok(lab_ordered_folder(&chats)));
            assert!(asked_chats(&mut m, now).is_none());
        }
    }
}

#[test]
fn a_slow_answer_makes_the_next_requests_smaller() {
    let mut m = people(1);
    open(&mut m, lab_ordered_folder(&named(1_000..1_300)), 2);
    let late = Cell::new(0);
    let slow = |peers: &[PeerId]| {
        let slow = peers.len() > 30;
        late.set(late.get() + usize::from(slow));
        slow.then_some(Failure::Timeout)
    };
    // 100 and 50 take too long, 25 do not. Slightly more is tried again.
    let requests = search(&mut m, Instant::now(), slow);
    assert!(
        requests <= 17 && late.get() <= 4,
        "{requests}, {}",
        late.get()
    );
    assert_eq!(shown(&m).len(), 300);
    assert!(!m.folder_incomplete());
    // The next chats may come faster.
    let chats = named(2_000..2_100);
    m.ingest(SCOPE, Event::Unlisted(chats));
    let (_, peers) = asked_chats(&mut m, Instant::now()).unwrap();
    assert_eq!(peers.len(), FOLDER_CHATS);
}

#[test]
fn a_slow_moment_does_not_leave_small_requests_behind() {
    let mut m = people(1);
    open(&mut m, lab_ordered_folder(&named(1_000..1_100)), 2);
    let late = Cell::new(0);
    let slow = |_: &[PeerId]| {
        late.set(late.get() + 1);
        (late.get() <= 5).then_some(Failure::Timeout)
    };
    // Down to four chats, and then twelve and not twenty-five requests.
    assert!(search(&mut m, Instant::now(), slow) <= 5 + 12);
    assert_eq!(shown(&m).len(), 100);
}

#[test]
fn a_single_chat_without_an_answer_does_not_hold_up_the_others() {
    for error in [Failure::Server, Failure::Timeout] {
        let mut m = people(1);
        let chats = named(1_000..1_100);
        open(&mut m, lab_ordered_folder(&chats), 2);
        let odd = PeerId(1_050);
        let refused = |peers: &[PeerId]| peers.contains(&odd).then_some(error);
        let now = Instant::now();
        let first = search(&mut m, now, refused);
        assert!(first <= 9 && m.folder_incomplete(), "{first}");
        assert!(m.folders_due().is_some_and(|wait| wait <= PAUSE));
        let second = search(&mut m, now + PAUSE * 2, refused);
        assert_eq!(shown(&m).len(), 99);
        // It may answer later, so the folder does not pretend to be whole.
        assert!(second < 9 && m.folder_incomplete() && m.folder_waits());
        assert!(!m.folders.plan.refused());
        assert!(asked_chats(&mut m, now + LONGEST_PAUSE).is_none());
        m.ingest(SCOPE, Event::FoldersInvalidated);
        let ticket = asked(&mut m, now).unwrap();
        answer(&mut m, ticket, Ok(lab_ordered_folder(&chats)));
        assert_eq!(search(&mut m, now, |_| None), 1);
        assert!(shown(&m).len() == 100 && !m.folder_waits());
    }
}

/// Channels catch up right after a connection, and the worker forgets their
/// dates before the first question about the folders is answered.
#[test]
fn a_gap_before_the_first_answer_does_not_sink_a_chat() {
    let mut m = Model::new(SCOPE);
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    let rows = (1..=5).map(|peer| {
        let peer = if peer == 1 { CHANNEL } else { PeerId(peer) };
        told(peer, 20, 900_000 - peer.0 as i32, 0)
    });
    let (dialogs, mut metadata): (Vec<_>, Vec<_>) = rows.unzip();
    let (archived, more) = (false, false);
    m.ingest(
        SCOPE,
        Event::Dialogs {
            archived,
            dialogs,
            more,
        },
    );
    let ticket = asked(&mut m, Instant::now()).unwrap();
    m.ingest(
        SCOPE,
        Event::HistoryReset {
            peer: Some(CHANNEL),
        },
    );
    let kind = Kind::Channel;
    metadata[0] = DialogMetadata {
        kind,
        has_unread_mention: None,
        activity: None,
        ..metadata[0]
    };
    // A chat without messages has no date either.
    m.dialogs[4].top_message = MessageId(0);
    metadata[4].activity = None;
    let all = Rules {
        channels: true,
        ..PEOPLE
    };
    let result = Ok(folder(all));
    m.ingest(
        SCOPE,
        Event::Folders {
            ticket,
            result,
            metadata,
        },
    );
    m.folder_action(Action::Choose(SCOPE, TabId::Folder(2)));
    let (ticket, peers) = next(&mut m).unwrap();
    assert_eq!(peers, [CHANNEL]);
    let (row, facts) = told(CHANNEL, 400, 950_000, 300);
    let facts = DialogMetadata { kind, ..facts };
    answer_chats(&mut m, ticket, Ok((vec![row], vec![facts])));
    assert_eq!(numbers(&mut m), [CHANNEL.0, 2, 3, 4, 5]);
    assert!(next(&mut m).is_none());
}

const END: i32 = 1_900_000_010;

fn passing(message: Event) -> Event {
    let Event::Message(mut message) = message else {
        panic!("not a message")
    };
    message.extra.expires = Some(END);
    Event::Message(message)
}

fn at(m: &mut Model, date: i32) -> Option<Duration> {
    m.clock.set(date, Instant::now());
    m.expire()
}

#[test]
fn a_message_which_ends_before_the_answer_does_not_come_back_with_it() {
    let peer = PeerId(70);
    for ended in [false, true] {
        let mut m = people(2);
        all_chats(&mut m);
        m.ingest(SCOPE, text(peer, 500, 950_000));
        let (ticket, _) = asked_chats(&mut m, Instant::now()).unwrap();
        m.ingest(SCOPE, passing(text(peer, 502, 950_002)));
        let wait = at(&mut m, END - 10).unwrap();
        assert!(wait > Duration::from_secs(5) && wait <= Duration::from_secs(10));
        if ended {
            assert_eq!(at(&mut m, END), None);
        }
        let (row, facts) = told(peer, 500, 950_000, 1);
        answer_chats(&mut m, ticket, Ok((vec![row], vec![facts])));
        let (id, line, _) = state(&m, peer);
        let last = if ended { 500 } else { 502 };
        assert_eq!((id, line), (last, format!("сообщение {last}").as_str()));
        at(&mut m, END);
        assert!(!state(&m, peer).1.contains("502"));
    }
}

#[test]
fn the_timer_of_the_last_message_comes_with_the_answer() {
    let peer = PeerId(3);
    for ends in [false, true] {
        let (mut m, ticket) = doubted();
        let (mut row, facts) = told(peer, 400, 950_000, 300);
        row.head = oblique_telegram::Head {
            id: Some(row.top_message),
            expires: ends.then_some(END),
            people: false,
            counts: true,
            outgoing: false,
            ..Default::default()
        };
        answer_chats(&mut m, ticket, Ok((vec![row.clone()], vec![facts])));
        assert!(m.dialog(peer).unwrap() == &row);
        assert_eq!(at(&mut m, END - 10).is_some(), ends);
        assert_eq!(at(&mut m, END), None);
        assert_eq!(state(&m, peer).1.is_empty(), ends);
    }
}

/// The question remembers the row, to see later what has changed since.
#[test]
fn a_question_does_not_keep_a_line_whose_time_is_over() {
    let peer = PeerId(3);
    let (mut m, ticket) = doubted();
    let (mut row, facts) = told(peer, 400, 950_000, 300);
    row.head.expires = Some(END);
    answer_chats(&mut m, ticket, Ok((vec![row], vec![facts])));
    let gap = Event::HistoryReset { peer: Some(peer) };
    m.ingest(SCOPE, gap);
    let (ticket, peers) = next(&mut m).unwrap();
    assert_eq!(peers, [peer]);
    at(&mut m, END);
    let asked = &m.folders.plan.before[&peer].row;
    assert!(asked.preview.is_empty() && asked.head == Default::default());
    let (row, facts) = told(peer, 399, 949_000, 299);
    answer_chats(&mut m, ticket, Ok((vec![row], vec![facts])));
    assert_eq!(state(&m, peer), (399, "сообщение 399", 299));
}
