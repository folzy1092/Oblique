// SPDX-License-Identifier: GPL-3.0-or-later
//! Links and formatting on the way of a message: rows, edits, deletions,
//! forwards and own messages.
use super::*;
use crate::{Marks, Message, Style, TextKind};
use mutations::{ID, PEER};

const GET: u32 = f::messages::GetMessages::CONSTRUCTOR_ID;
const EDIT: u32 = f::messages::EditMessage::CONSTRUCTOR_ID;
const USER: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;

fn bold() -> e::MessageEntity {
    t::MessageEntityBold {
        offset: 0,
        length: 4,
    }
    .into()
}

fn link(offset: i32, length: i32) -> e::MessageEntity {
    t::MessageEntityUrl { offset, length }.into()
}

fn page() -> e::MessageMedia {
    card("https://example.org/", |_| {})
}

fn card(url: &str, change: impl FnOnce(&mut t::MessageMediaWebPage)) -> e::MessageMedia {
    let mut card = t::MessageMediaWebPage {
        force_large_media: false,
        force_small_media: false,
        manual: false,
        safe: false,
        webpage: t::WebPagePending {
            id: 1,
            url: Some(url.into()),
            date: 1,
        }
        .into(),
    };
    change(&mut card);
    card.into()
}

fn row(m: t::Message) -> Message {
    chats::project(m.into(), None).unwrap().unwrap()
}

fn styles(marks: &Marks, text: &str) -> Vec<(String, Style)> {
    let part = |mark: &crate::Mark| (text[mark.range()].to_owned(), mark.style.clone());
    marks.iter().map(part).collect()
}

#[tokio::test]
async fn an_own_message_with_a_link_can_be_edited_and_keeps_its_page() {
    let empty = |card: &mut t::MessageMediaWebPage| {
        card.webpage = t::WebPageEmpty { id: 1, url: None }.into();
    };
    // Without a link and a card, one can appear for a link of the new text.
    for (linked, media, without) in [
        (true, Some(page()), false),
        (true, Some(card("", empty)), true),
        (true, None, true),
        (false, None, false),
    ] {
        let mut old = mutations::own();
        old.entities = linked.then(|| vec![link(0, 4)]);
        old.invert_media = linked;
        old.media = media;
        assert!(row(old.clone()).text_kind == TextKind::Plain);
        let mut new = old.clone();
        new.message = "changed".into();
        new.edit_date = Some(124);
        new.entities = None;
        let (rpc, calls) = mutations::trace(vec![
            (GET, Ok(mutations::rows(vec![old.clone()]))),
            (EDIT, Ok(mutations::edited(new))),
        ]);
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, rpc).await;
        c.targets.observe(&old.into(), 5).unwrap();
        let mut command = mutations::edit(PEER);
        if let Command::Edit { text, .. } = &mut command {
            // Telegram keeps a text without its outer space.
            *text = " changed\n".into();
        }
        c.command(command).await.unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Message(m)) if m.text == "changed"));
        let sent = f::messages::EditMessage::from_boxed_bytes(&calls.borrow()[1]).unwrap();
        assert_eq!((sent.no_webpage, sent.invert_media), (without, linked));
        assert_eq!(sent.message.as_deref(), Some("changed"));
        assert!(sent.media.is_none() && sent.entities.is_none());
    }
}

/// The window does not show the card, and an edit cannot repeat its choice.
#[test]
fn a_card_which_the_author_has_chosen_limits_what_can_be_done() {
    let kind = |entities: Vec<e::MessageEntity>, media: e::MessageMedia| {
        let mut m = text(11);
        m.message = "см. Example.org/a и слово".into();
        m.entities = Some(entities);
        m.media = Some(media);
        row(m).text_kind
    };
    let manual = |card: &mut t::MessageMediaWebPage| card.manual = true;
    let large = |card: &mut t::MessageMediaWebPage| card.force_large_media = true;
    let small = |card: &mut t::MessageMediaWebPage| card.force_small_media = true;
    let known = "https://www.example.org/b?c";
    let named = || vec![link(4, 13)];
    assert!(kind(named(), card(known, |_| {})) == TextKind::Plain);
    assert!(kind(named(), card(known, manual)) == TextKind::Formatted);
    assert!(kind(named(), card(known, large)) == TextKind::Formatted);
    assert!(kind(named(), card(known, small)) == TextKind::Formatted);
    // Nobody has seen this site here, so nothing may carry it on.
    for other in ["https://example.org.evil.test/", "https://org/", ""] {
        assert!(kind(named(), card(other, manual)) == TextKind::Other);
    }
    assert!(kind(vec![], card(known, manual)) == TextKind::Other);
    let hidden = |url: &str| {
        let (offset, length, url) = (20, 5, url.to_owned());
        vec![
            t::MessageEntityTextUrl {
                offset,
                length,
                url,
            }
            .into(),
        ]
    };
    assert!(kind(hidden(known), card(known, manual)) == TextKind::Formatted);
    assert!(kind(hidden("https://a.test/"), card(known, manual)) == TextKind::Other);
}

#[tokio::test]
async fn an_edit_never_takes_the_look_from_a_message() {
    let mut formatted = mutations::own();
    formatted.entities = Some(vec![bold()]);
    assert!(row(formatted.clone()).text_kind == TextKind::Formatted);
    // Known here: not even a request. It can still be deleted.
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let (rpc, calls) = mutations::trace(vec![
        (GET, Ok(mutations::rows(vec![formatted.clone()]))),
        (
            f::messages::DeleteMessages::CONSTRUCTOR_ID,
            Ok(mutations::affected(1)),
        ),
    ]);
    let mut c = authorized_fixture(&a, rpc).await;
    c.targets.observe(&formatted.clone().into(), 5).unwrap();
    assert_eq!(
        c.command(mutations::edit(PEER)).await,
        Err(Failure::Changed)
    );
    assert!(calls.borrow().is_empty());
    c.command(mutations::delete(PEER, "test")).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Deleted { ids, .. }) if ids == [ID]));
    // Another device has made it bold since then.
    let reply = Ok(mutations::rows(vec![formatted]));
    let mut c = authorized_fixture(&a, scripted(vec![(GET, reply)])).await;
    c.targets.observe(&mutations::own().into(), 5).unwrap();
    assert_eq!(
        c.command(mutations::edit(PEER)).await,
        Err(Failure::Changed)
    );
}

#[tokio::test]
async fn a_forward_carries_only_the_look_that_was_shown() {
    let mut seen = text(11);
    seen.entities = Some(vec![bold()]);
    for same in [true, false] {
        let mut now = seen.clone();
        if !same {
            let url = "https://example.org/".into();
            let (offset, length) = (0, 4);
            now.entities = Some(vec![
                t::MessageEntityTextUrl {
                    offset,
                    length,
                    url,
                }
                .into(),
            ]);
        }
        let mut script = vec![
            (USER, Ok(forward::destination(|_| {}))),
            (USER, Ok(documents::full(false))),
            (GET, Ok(shot::batch(vec![now]))),
        ];
        if same {
            // Without a receipt. The request itself is what counts here.
            let empty = e::Updates::TooLong.to_bytes();
            script.push((f::messages::ForwardMessages::CONSTRUCTOR_ID, Ok(empty)));
        }
        let (a, _events) = account(Arc::new(TestVault::default()));
        let mut c = forward::live(&a, scripted(script)).await;
        let ticket = Arc::new(());
        let command = Command::Forward {
            request: 91,
            source: PeerId(6),
            rows: vec![row(seen.clone()).seen()],
            destination: PeerId(7),
            options: Default::default(),
            ticket: Arc::downgrade(&ticket),
        };
        let expected = if same {
            Failure::Unconfirmed
        } else {
            Failure::Changed
        };
        assert_eq!(c.command(command).await, Err(expected));
    }
    // A picture of messages shows no look, so it does not take them.
    let ticket = Arc::new(());
    let shot = |rows| Command::CheckShot {
        request: 1,
        rows,
        ticket: Arc::downgrade(&ticket),
    };
    assert!(!shot(vec![row(seen)]).validate().is_ok());
    let mut linked = text(11);
    linked.entities = Some(vec![link(0, 4)]);
    assert!(shot(vec![row(linked)]).validate().is_ok());
}

#[tokio::test]
async fn a_sent_link_is_a_link_at_once() {
    let words = "см. example.org";
    for padded in [false, true] {
        let short = t::UpdateShortSentMessage {
            out: true,
            id: 81,
            pts: 11,
            pts_count: 1,
            date: 10,
            media: None,
            entities: Some(vec![link(4, 11)]),
            ttl_period: None,
        };
        let reply = e::Updates::UpdateShortSentMessage(short).to_bytes();
        let send = f::messages::SendMessage::CONSTRUCTOR_ID;
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let (rpc, calls) = mutations::trace(vec![(send, Ok(reply))]);
        let mut c = authorized_fixture(&a, rpc).await;
        let text = if padded {
            format!("  {words}")
        } else {
            words.to_owned()
        };
        c.command(Command::Send {
            request: 1,
            peer: PEER,
            text,
            reply_to: None,
            options: SendOptions::default(),
            draft: None,
        })
        .await
        .unwrap();
        let marks = std::iter::from_fn(|| events.try_recv().ok()).find_map(|event| match event {
            Event::SentAt { marks, .. } => Some(marks),
            _ => None,
        });
        let marks = marks.expect("the reply has a date");
        // The transport repeats the text of the request with the places which
        // the reply counts from the first letter that Telegram has kept.
        let sent = f::messages::SendMessage::from_boxed_bytes(&calls.borrow()[0]).unwrap();
        assert_eq!(sent.message, words);
        let wanted = [("example.org".to_owned(), Style::Address)];
        let found = styles(&marks, words);
        assert!(if padded {
            found.is_empty()
        } else {
            found == wanted
        });
    }
}

#[test]
fn every_shown_text_brings_its_marks_and_a_preview_keeps_a_secret() {
    let spoiler = || {
        let (offset, length) = (0, 4);
        t::MessageEntitySpoiler { offset, length }.into()
    };
    let mut m = text(11);
    m.entities = Some(vec![spoiler()]);
    assert_eq!(row(m.clone()).preview(), "•••");
    assert_eq!(row(m.clone()).text, "test");
    // For reading only, but still with its look.
    m.noforwards = true;
    let closed = row(m.clone());
    assert!(closed.text_kind == TextKind::Other && closed.extra.marks.has_spoiler());
    // A caption.
    m.noforwards = false;
    m.media = Some(e::MessageMedia::Unsupported);
    assert!(row(m.clone()).extra.marks.is_empty());
    m.media = Some(
        t::MessageMediaGeo {
            geo: e::GeoPoint::Empty,
        }
        .into(),
    );
    let place = row(m);
    assert!(place.extra.marks.has_spoiler() && !place.preview().contains("test"));
    // The title of something else than a text.
    let title = t::TextWithEntities {
        text: "Подарок".into(),
        entities: vec![spoiler()],
    };
    let list = t::TodoList {
        others_can_append: false,
        others_can_complete: false,
        title: title.into(),
        list: vec![],
    };
    let mut m = text(12);
    m.message.clear();
    m.media = Some(
        t::MessageMediaToDo {
            todo: list.into(),
            completions: None,
        }
        .into(),
    );
    assert_eq!(row(m).preview(), "Список задач «•••рок»");
}
