// SPDX-License-Identifier: GPL-3.0-or-later
//! Which messages may leave their chat. They all go to Saved Messages, which
//! take everything, so nothing else can be the reason.
use super::super::every_message::{audio, document, kinds, photo, reason, service, video, with};
use super::*;
use crate::SourceBar::{self, *};
use crate::content::{self, Restriction};
use e::{MessageAction as S, MessageMedia as M};

type Change = fn(&mut t::Message);

/// The person has seen `shown`. By now these reads give the answers.
async fn saved(source: PeerId, shown: &[t::Message], reads: Vec<Answer>) -> Asked {
    let rows = shown.iter().map(seen).collect();
    asked(order(source, rows, ME), reads, usize::MAX).await
}

/// The person has seen `shown`, and now the group has `now`.
async fn changed(shown: t::Message, now: impl Into<e::Message>) -> Result<(), ForwardStop> {
    let reads = vec![found(GROUP, vec![now.into()])];
    saved(GROUP, &[shown], reads).await.passed()
}

fn in_group(mut raw: t::Message) -> t::Message {
    raw.peer_id = peer_of(GROUP);
    raw
}

#[tokio::test]
async fn every_kind_of_message_goes_or_is_itself_the_reason() {
    let mut cases = vec![(own(GROUP, 20), None)];
    for (media, _) in kinds() {
        let unknown = matches!(media, M::Empty | M::Unsupported);
        cases.push((with(media), unknown.then_some(Unknown)));
    }
    for file in [
        document(vec![audio(true, None, None)]),
        document(vec![video(4., true)]),
        document(vec![video(4., false)]),
    ] {
        let mut file = file;
        file.ttl_seconds = Some(10);
        cases.push((with(file.into()), Some(Once)));
    }
    cases.push((with(photo(Some(10))), Some(Once)));
    let paid = t::MessageMediaPaidMedia {
        stars_amount: 5,
        extended_media: vec![],
    };
    cases.push((with(paid.into()), Some(Paid)));
    let story = t::MessageMediaStory {
        via_mention: false,
        peer: peer(),
        id: 1,
        story: None,
    };
    cases.push((with(story.into()), Some(Story)));
    let flags: [(Change, _); 10] = [
        (|m| m.noforwards = true, Some(Protected)),
        (|m| m.ttl_period = Some(60), Some(Timer)),
        // No timer, but still no ordinary message.
        (|m| m.ttl_period = Some(0), Some(Timer)),
        (|m| m.paid_message_stars = Some(1), Some(Paid)),
        (|m| m.paid_suggested_post_stars = true, Some(Paid)),
        (|m| m.paid_suggested_post_ton = true, Some(Paid)),
        (
            |m| m.restriction_reason = Some(vec![reason("all", "terms")]),
            Some(Unavailable),
        ),
        (
            |m| m.restriction_reason = Some(vec![reason("ios", "terms")]),
            None,
        ),
        // An answer, and a message which was forwarded itself.
        (
            |m| {
                let answer = t::MessageReplyHeader::from_bytes(&[0; 4]).unwrap();
                m.reply_to = Some(answer.into());
                let mut origin = vec![0; 4];
                origin.extend_from_slice(&123i32.to_le_bytes());
                let origin = t::MessageFwdHeader::from_bytes(&origin).unwrap();
                m.fwd_from = Some(origin.into());
            },
            None,
        ),
        (|m| m.post = true, None),
    ];
    for (change, bar) in flags {
        let mut raw = own(GROUP, 20);
        change(&mut raw);
        cases.push((raw, bar));
    }
    for (case, (raw, bar)) in cases.into_iter().enumerate() {
        let raw = in_group(raw);
        // The window has the row alone, which knows no price and no odd timer.
        let shown = content::extra(&raw).0.bar();
        let hidden = matches!(bar, Some(Paid)) && raw.media.is_none();
        let silent = hidden || raw.ttl_period == Some(0);
        assert_eq!(shown, bar.filter(|_| !silent), "{case}");
        let expected = bar.map_or(Ok(()), |bar| {
            Err(ForwardStop::Message(MessageId(raw.id), bar))
        });
        assert_eq!(changed(raw.clone(), raw).await, expected, "{case}");
    }
    for action in [S::PinMessage, S::Empty] {
        let line = t::MessageService {
            peer_id: peer_of(GROUP),
            ..service(action)
        };
        let row = chats::project(line.clone().into(), None).unwrap().unwrap();
        assert_eq!(row.extra.bar(), Some(Service));
        let command = order(GROUP, vec![row.seen()], ME);
        let asked = asked(command, vec![found(GROUP, vec![line.into()])], usize::MAX).await;
        let expected = ForwardStop::Message(MessageId(30), Service);
        assert_eq!(asked.passed(), Err(expected));
    }
}

/// One of the people, the owner of the chat or the author has decided it after
/// the person has seen the message.
#[tokio::test]
async fn a_protection_between_the_click_and_the_check_stops_the_forward() {
    let changes: [(Change, _); 3] = [
        (|m| m.noforwards = true, Protected),
        (|m| m.ttl_period = Some(60), Timer),
        (|m| m.restriction_reason = Some(vec![]), Unavailable),
    ];
    for (change, bar) in changes {
        let mut now = own(GROUP, 20);
        change(&mut now);
        let expected = ForwardStop::Message(MessageId(20), bar);
        assert_eq!(changed(own(GROUP, 20), now).await, Err(expected));
    }
    for (peer, chat, bar) in [
        (GROUP, group(|c| c.noforwards = true), Protected),
        (CHANNEL, channel(|c| c.noforwards = true), Protected),
        (GROUP, group(|c| c.left = true), Unavailable),
        (
            CHANNEL,
            channel(|c| c.restriction_reason = Some(vec![])),
            Unavailable,
        ),
    ] {
        let shown = own(peer, 20);
        let now = described(peer, vec![shown.clone().into()], vec![], vec![chat]);
        let asked = saved(peer, &[shown], vec![now]).await;
        assert_eq!(asked.passed(), Err(ForwardStop::Source(bar)));
    }
    let people: [(About, _); 4] = [
        (|full, _| full.noforwards_my_enabled = true, Protected),
        (|full, _| full.noforwards_peer_enabled = true, Protected),
        (|full, _| full.ttl_period = Some(60), Timer),
        (
            |_, user| user.restriction_reason = Some(vec![]),
            Unavailable,
        ),
    ];
    for (change, bar) in people {
        let asked = saved(PERSON, &[own(PERSON, 20)], vec![person(6, change)]).await;
        assert_eq!(asked.passed(), Err(ForwardStop::Source(bar)));
    }
    // Nobody may guess from half a record or from another person's.
    for answer in [person(6, |_, user| user.min = true), person(7, |_, _| ())] {
        let asked = saved(PERSON, &[own(PERSON, 20)], vec![answer]).await;
        assert_eq!(asked.passed(), Err(Failure::Unsupported.into()));
    }
    // The same without any change, and the own notes as the source.
    let reads = vec![
        person(6, |_, _| ()),
        found(PERSON, vec![own(PERSON, 20).into()]),
    ];
    let asked = saved(PERSON, &[own(PERSON, 20)], reads).await;
    assert_eq!(asked.passed(), Ok(()));
    let reads = vec![found(ME, vec![own(ME, 20).into()])];
    let asked = saved(ME, &[own(ME, 20)], reads).await;
    assert!(matches!(
        asked.written.unwrap().from_peer,
        e::InputPeer::PeerSelf
    ));
}

/// A stricter copy waits until an earlier update has come.
#[tokio::test]
async fn a_limit_which_only_waits_counts_already() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let raw = own(PERSON, 20);
    let reads = vec![
        person(6, |_, _| ()),
        found(PERSON, vec![raw.clone().into()]),
    ];
    let mut c = connected(&a, scripted(reads)).await;
    let mut strict = raw.clone();
    strict.noforwards = true;
    let limits = Restriction::of(&strict);
    c.restrictions.insert((6, 20), (12, limits));
    let ticket = Arc::new(());
    let command = order(PERSON, vec![seen(&raw)], ME)(Arc::downgrade(&ticket));
    assert_eq!(c.command(command).await, Err(Failure::Denied));
    let stop = ForwardStop::Message(MessageId(20), Protected);
    assert_eq!(outcome(&mut events), ForwardOutcome::NotSent(stop));
}

#[tokio::test]
async fn one_bad_message_among_a_hundred_stops_them_all() {
    let shown: Vec<_> = (1..=100).map(|id| own(CHANNEL, id)).collect();
    let mut now = shown.clone();
    now[56].noforwards = true;
    for (now, expected) in [
        (shown.clone(), Ok(())),
        (now, Err(ForwardStop::Message(MessageId(57), Protected))),
    ] {
        let reads = vec![found(CHANNEL, now.into_iter().map(Into::into).collect())];
        let asked = saved(CHANNEL, &shown, reads).await;
        assert_eq!(asked.passed(), expected);
    }
}

/// Outside of channels the numbers belong to the account, not to the chat.
#[tokio::test]
async fn every_message_has_to_come_back_once_and_from_its_chat() {
    let here = |id| e::Message::from(own(GROUP, id));
    let mut elsewhere = own(GROUP, 21);
    elsewhere.peer_id = peer_of(PERSON);
    for now in [
        vec![here(20)],
        vec![here(20), here(20)],
        vec![here(20), here(21), here(21)],
        vec![here(20), here(22)],
        vec![here(20), elsewhere.into()],
    ] {
        let reads = vec![found(GROUP, now)];
        let asked = saved(GROUP, &[own(GROUP, 20), own(GROUP, 21)], reads).await;
        assert_eq!(asked.passed(), Err(Failure::Changed.into()));
    }
    let deleted = t::MessageEmpty {
        id: 20,
        peer_id: None,
    };
    let gone = ForwardStop::Message(MessageId(20), Changed);
    assert_eq!(changed(own(GROUP, 20), deleted).await, Err(gone));
    // The order of the answer does not matter.
    let reads = vec![found(GROUP, vec![here(21), here(20)])];
    let asked = saved(GROUP, &[own(GROUP, 20), own(GROUP, 21)], reads).await;
    assert_eq!(asked.written.unwrap().id, [20, 21]);
}

/// An unknown flag could be a new protection.
#[tokio::test]
async fn a_flag_of_a_later_layer_in_a_check_stops_the_forward() {
    let raw = own(GROUP, 20);
    let (method, body) = found(GROUP, vec![raw.clone().into()]);
    let mut body = body.unwrap();
    let message = e::Message::from(raw.clone()).to_bytes();
    let at = body.windows(message.len()).position(|part| part == message);
    body[at.unwrap() + 11] |= 0x40;
    let asked = saved(GROUP, &[raw], vec![(method, Ok(body))]).await;
    assert_eq!(asked.passed(), Err(Failure::Unsupported.into()));
}

#[tokio::test]
async fn an_answer_which_does_not_describe_the_chat_is_not_enough() {
    let min = |c: &mut t::Channel| c.min = true;
    let shut = |c: &mut t::Channel| c.noforwards = true;
    for (now, expected) in [
        (channel(|_| {}), Ok(())),
        (channel(shut), Err(ForwardStop::Source(Protected))),
        (channel(min), Err(ForwardStop::Source(Unknown))),
    ] {
        for first in [vec![], vec![channel(min)]] {
            let raw = own(CHANNEL, 20);
            let reads = vec![
                described(CHANNEL, vec![raw.clone().into()], vec![], first),
                super::super::chat_removal::found(CHANNEL, now.clone()),
            ];
            assert_eq!(saved(CHANNEL, &[raw], reads).await.passed(), expected);
        }
    }
}

fn page(id: i64, address: &str, title: Option<&str>) -> e::WebPage {
    // Flags, number, address, short address and hash.
    let mut bare = vec![0; 12];
    bare.extend_from_slice(&address.to_owned().to_bytes());
    bare.extend_from_slice(&"example.org".to_owned().to_bytes());
    bare.extend_from_slice(&[0; 4]);
    let mut page = t::WebPage::from_bytes(&bare).unwrap();
    (page.id, page.title) = (id, title.map(Into::into));
    page.into()
}

fn linked(webpage: e::WebPage, manual: bool) -> M {
    let empty = e::WebPage::Empty(t::WebPageEmpty { id: 1, url: None });
    let bare = [&[0; 4][..], &empty.to_bytes()].concat();
    let mut media = t::MessageMediaWebPage::from_bytes(&bare).unwrap();
    media.webpage = webpage;
    media.manual = manual;
    media.into()
}

#[test]
fn a_mark_follows_what_the_row_shows_and_nothing_else() {
    let mut picture = own(GROUP, 20);
    picture.media = Some(photo(None));
    picture.edit_date = Some(200);
    picture.entities = Some(vec![]);
    let bold = t::MessageEntityBold {
        offset: 0,
        length: 2,
    };
    let look: [(&str, Change); 3] = [
        ("text", |m| m.message.push('!')),
        ("second edit", |m| m.edit_date = Some(300)),
        ("album", |m| m.grouped_id = Some(4)),
    ];
    for (what, change) in look {
        let mut now = picture.clone();
        change(&mut now);
        assert_ne!(seen(&now), seen(&picture), "{what}");
    }
    let mut now = picture.clone();
    now.entities = Some(vec![bold.into()]);
    assert_ne!(seen(&now), seen(&picture));
    // Another picture or file below the same words.
    let e::MessageMedia::Photo(mut other) = photo(None) else {
        panic!()
    };
    other.photo = Some(t::PhotoEmpty { id: 2 }.into());
    now = picture.clone();
    now.media = Some(other.into());
    assert_ne!(seen(&now), seen(&picture));
    let mut file = picture.clone();
    let mut media = document(vec![]);
    file.media = Some(media.clone().into());
    let Some(e::Document::Document(document)) = &mut media.document else {
        panic!()
    };
    document.id = 2;
    now = file.clone();
    now.media = Some(media.clone().into());
    assert_ne!(seen(&now), seen(&file));
    // Buttons, or a page which nobody can see here.
    let mut words = own(GROUP, 20);
    words.message = "https://example.org/a".into();
    let entity = t::MessageEntityUrl {
        offset: 0,
        length: 21,
    };
    words.entities = Some(vec![entity.into()]);
    let mut card = words.clone();
    card.media = Some(linked(page(1, "https://example.org/a", None), true));
    now = card.clone();
    now.media = Some(linked(page(1, "https://elsewhere.org/", None), true));
    assert_ne!(seen(&now), seen(&card));
    let more = |m: &t::Message| content::extra(m).0.more;
    assert!(!more(&words) && !more(&card) && more(&now));
    let buttons = t::ReplyInlineMarkup {
        force_reply: false,
        rows: vec![],
    };
    now = words.clone();
    now.reply_markup = Some(buttons.into());
    assert!(seen(&now) != seen(&words) && more(&now));
    // Where a button leads counts, and the number of comments on it does not.
    let button = |label: &str, kind: e::InlineButtonType| {
        let button = t::KeyboardInlineButton {
            style: None,
            text: label.into(),
            r#type: kind,
        };
        let buttons = vec![button.into()];
        let markup = t::ReplyInlineMarkup {
            force_reply: false,
            rows: vec![t::KeyboardInlineButtonRow { buttons }.into()],
        };
        let mut raw = words.clone();
        raw.reply_markup = Some(markup.into());
        (raw.edit_date, raw.edit_hide) = (Some(500), true);
        seen(&raw)
    };
    let url = |url: &str| t::InlineButtonTypeUrl { url: url.into() }.into();
    let page = |url: &str| t::InlineButtonTypeWebView { url: url.into() }.into();
    let copy = |text: &str| {
        let copy_text = text.into();
        t::InlineButtonTypeCopy { copy_text }.into()
    };
    let login = |url: &str| {
        t::InlineButtonTypeUrlAuth {
            fwd_text: None,
            url: url.into(),
            button_id: 1,
        }
        .into()
    };
    let kinds: [&dyn Fn(&str) -> e::InlineButtonType; 4] = [&url, &page, &copy, &login];
    for kind in kinds {
        let old = button("Comments (1)", kind("https://example.org/a"));
        assert_eq!(button("Comments (2)", kind("https://example.org/a")), old);
        assert_ne!(button("Comments (1)", kind("https://elsewhere.org/")), old);
    }

    let same: [(&str, Change); 5] = [
        ("views", |m| (m.views, m.forwards) = (Some(5), Some(6))),
        ("reactions", |m| {
            let reactions = t::MessageReactions::from_bytes(
                &[&[0; 4][..], &Vec::<e::ReactionCount>::new().to_bytes()].concat(),
            );
            m.reactions = Some(reactions.unwrap().into());
            (m.edit_date, m.edit_hide) = (Some(400), true);
        }),
        ("a pin", |m| m.pinned = true),
        ("reading", |m| m.media_unread = true),
        ("no marks", |m| m.entities = None),
    ];
    for (what, change) in same {
        let mut plain = own(GROUP, 20);
        plain.entities = Some(vec![]);
        let mut now = plain.clone();
        change(&mut now);
        assert_eq!(seen(&now), seen(&plain), "{what}");
    }
    // A file has a new reference every few hours.
    now = file.clone();
    let Some(e::MessageMedia::Document(media)) = &mut now.media else {
        panic!()
    };
    let Some(e::Document::Document(document)) = &mut media.document else {
        panic!()
    };
    document.file_reference = vec![9];
    assert_eq!(seen(&now), seen(&file));
    // The votes.
    let mut poll = own(GROUP, 20);
    poll.media = Some(every_message::poll("Where?", false));
    now = poll.clone();
    let Some(e::MessageMedia::Poll(media)) = &mut now.media else {
        panic!()
    };
    let e::PollResults::Results(results) = &mut media.results;
    results.total_voters = Some(9);
    assert_eq!(seen(&now), seen(&poll));
}

/// Telegram finds the page of a link in the text by itself, and nobody hears
/// when. A page which is the message, or which no link names, is another matter.
#[tokio::test]
async fn a_page_counts_if_it_is_the_message_or_if_nobody_sees_it() {
    let address = "https://example.org/a";
    let raw = |text: &str, media: Option<M>| {
        let mut raw = own(GROUP, 20);
        (raw.message, raw.media) = (text.into(), media);
        raw
    };
    // The text, whether its author has chosen the page, and whether it counts.
    for (text, manual, counts) in [
        (address, false, false),
        ("", false, true),
        ("Without a link", true, true),
    ] {
        let of = |page| raw(text, Some(linked(page, manual)));
        let url = Some(address.to_owned());
        let pending = t::WebPagePending {
            id: 1,
            url,
            date: 1,
        };
        let early = of(pending.into());
        assert_eq!(content::extra(&early).0.more, manual);
        assert_eq!(seen(&of(page(1, address, Some("News")))), seen(&early));
        let mut other = of(page(2, address, Some("News")));
        (other.edit_date, other.edit_hide) = (Some(500), true);
        assert_eq!(seen(&other) != seen(&early), counts, "{text}");
        let changed = changed(early.clone(), other).await;
        let stop = ForwardStop::Message(MessageId(20), Changed);
        assert_eq!(changed, if counts { Err(stop) } else { Ok(()) }, "{text}");
        if !manual {
            let none = t::WebPageEmpty { id: 1, url: None };
            assert_eq!(seen(&of(none.into())), seen(&early), "{text}");
        }
        if !counts {
            for media in [None, Some(M::Empty)] {
                assert_eq!(seen(&raw(text, media)), seen(&early));
            }
        }
    }
}

#[tokio::test]
async fn a_poll_tells_of_its_pictures_and_stays_if_they_have_changed() {
    let picture = |id| {
        let M::Photo(mut media) = photo(None) else {
            panic!()
        };
        media.photo = Some(t::PhotoEmpty { id }.into());
        M::from(media)
    };
    let poll = |above: Option<M>, beside: Option<M>| {
        let M::Poll(mut media) = every_message::poll("Where?", false) else {
            panic!()
        };
        media.attached_media = above;
        let e::Poll::Poll(poll) = &mut media.poll;
        let answer = |media| t::PollAnswer {
            text: every_message::words("Here"),
            option: vec![1],
            media,
            added_by: None,
            date: None,
        };
        poll.answers = vec![answer(None).into(), answer(beside).into()];
        in_group(with(M::Poll(media)))
    };
    let more = |raw: &t::Message| content::extra(raw).0.more;
    let plain = poll(None, None);
    assert!(!more(&plain));
    for (shown, other) in [
        (poll(Some(picture(1)), None), poll(Some(picture(2)), None)),
        (poll(None, Some(picture(1))), poll(None, Some(picture(2)))),
        (poll(Some(picture(1)), None), plain),
    ] {
        assert!(more(&shown));
        assert_eq!(changed(shown.clone(), shown.clone()).await, Ok(()));
        let mut now = other;
        (now.edit_date, now.edit_hide) = (Some(500), true);
        let stop = ForwardStop::Message(MessageId(shown.id), Changed);
        assert_eq!(changed(shown, now).await, Err(stop));
    }
}

#[tokio::test]
async fn a_message_which_has_changed_meanwhile_stays() {
    let mut now = own(GROUP, 20);
    now.message.push('!');
    let gone = ForwardStop::Message(MessageId(20), Changed);
    assert_eq!(changed(own(GROUP, 20), now).await, Err(gone));
}

#[tokio::test]
async fn an_own_text_goes_as_soon_as_telegram_has_confirmed_it() {
    // Nothing has described the row yet, so it has no mark.
    let row = Seen {
        id: MessageId(20),
        mark: 0,
    };
    type Change = fn(&mut t::Message);
    // The second answer is for a text of which nobody here knows the words.
    let cases: [(Change, [Option<SourceBar>; 2]); 6] = [
        (|_| (), [None; 2]),
        // The link in it has got its page.
        (
            |m| m.media = Some(linked(page(1, "https://example.org", None), false)),
            [None; 2],
        ),
        // Somebody has reacted to it.
        (
            |m| (m.edit_date, m.edit_hide) = (Some(5), true),
            [None, Some(Changed)],
        ),
        (
            |m| (m.edit_date, m.edit_hide, m.message) = (Some(5), true, "other".into()),
            [Some(Changed); 2],
        ),
        // Another device has edited it, and nobody has seen that here.
        (|m| m.edit_date = Some(5), [Some(Changed); 2]),
        (|m| m.noforwards = true, [Some(Protected); 2]),
    ];
    for (case, (change, bars)) in cases.into_iter().enumerate() {
        for (known, bar) in [true, false].into_iter().zip(bars) {
            let mut now = own(GROUP, 20);
            let sent = now.message.clone();
            change(&mut now);
            let (a, _events) = account(Arc::new(TestVault::default()));
            let script = answering(vec![found(GROUP, vec![now.into()])]);
            let mut c = connected(&a, script).await;
            if known {
                c.targets.remember((GROUP, row.id), &sent);
            }
            let ticket = Arc::new(());
            let options = ForwardOptions::default();
            let command = Command::Forward {
                request: 91,
                source: GROUP,
                rows: vec![row],
                destination: ME,
                options,
                ticket: Arc::downgrade(&ticket),
            };
            let expected = bar.map_or(Ok(()), |bar| Err(ForwardStop::Message(row.id, bar).into()));
            assert_eq!(c.command(command).await, expected, "{case} {known}");
        }
    }
}
