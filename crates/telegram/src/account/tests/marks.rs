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
    t::MessageMediaWebPage {
        force_large_media: false,
        force_small_media: false,
        manual: false,
        safe: false,
        webpage: t::WebPagePending {
            id: 1,
            url: Some("https://example.org/".into()),
            date: 1,
        }
        .into(),
    }
    .into()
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
    for with_page in [true, false] {
        let mut old = mutations::own();
        old.entities = Some(vec![link(0, 4)]);
        old.invert_media = with_page;
        old.media = with_page.then(page);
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
        c.command(mutations::edit(PEER)).await.unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Message(m)) if m.text == "changed"));
        let sent = f::messages::EditMessage::from_boxed_bytes(&calls.borrow()[1]).unwrap();
        assert_eq!(
            (sent.no_webpage, sent.invert_media),
            (!with_page, with_page)
        );
        assert!(sent.media.is_none() && sent.entities.is_none());
    }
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
        let (a, _) = account(Arc::new(TestVault::default()));
        let mut c = forward::live(&a, scripted(script)).await;
        let ticket = Arc::new(());
        let command = Command::Forward {
            request: 91,
            source: row(seen.clone()),
            destination: PeerId(7),
            silent: false,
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
        let mut c = authorized_fixture(&a, scripted(vec![(send, Ok(reply))])).await;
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
        // The reply counts from the first letter which Telegram has kept.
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
}
