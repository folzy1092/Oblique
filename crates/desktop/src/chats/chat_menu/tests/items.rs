// SPDX-License-Identifier: GPL-3.0-or-later
//! What the menu offers for which chat, and the unread mark.
use super::*;

/// The labels of the two items, with whether they can be chosen.
fn offered(x: &Screen) -> [Option<(&str, bool)>; 2] {
    let of = |labels: &[&'static str]| {
        let mut found = labels
            .iter()
            .filter_map(|label| Some((*label, x.enabled(label)?)));
        let first = found.next();
        assert!(found.next().is_none());
        first
    };
    [
        of(&[READ, UNREAD, "Меняем отметку…"]),
        of(&[DELETE, LEAVE, LEAVE_CHANNEL, OWNER]),
    ]
}

#[test]
fn every_kind_of_chat_offers_only_what_is_certain() {
    use GroupKind::*;
    let mark = Some((UNREAD, true));
    let leave = Some((LEAVE, true));
    let owner = Some((OWNER, false));
    for (group, expected) in [
        (None, [mark, Some((DELETE, true))]),
        (Some(member(Group)), [mark, leave]),
        (Some(member(Supergroup)), [mark, leave]),
        (Some(member(Gigagroup)), [mark, leave]),
        (Some(member(Broadcast)), [mark, Some((LEAVE_CHANNEL, true))]),
        (
            Some(active(Supergroup, Some(GroupRole::Admin))),
            [mark, leave],
        ),
        // Topics have marks of their own, but the forum is left as a whole.
        (Some(member(Forum)), [None, leave]),
        (Some(member(Community)), [None, None]),
        (Some(active(Group, Some(GroupRole::Owner))), [mark, owner]),
        (
            Some(active(Broadcast, Some(GroupRole::Owner))),
            [mark, owner],
        ),
        (Some(active(Group, None)), [mark, None]),
        (Some(GroupInfo::Partial), [None, None]),
        (Some(GroupInfo::Left), [None, None]),
        (Some(GroupInfo::Migrated), [None, None]),
        (Some(GroupInfo::Inactive), [None, None]),
        (Some(GroupInfo::Unavailable), [None, None]),
    ] {
        let mut x = Screen::new();
        x.row(PERSON).group = group.map(Into::into);
        x.open(PERSON);
        assert_eq!(offered(&x), expected);
    }
    // Saved Messages, and any private chat while they could still be it.
    for owner in [Some(PERSON), None] {
        let mut x = Screen::new();
        own(&mut x.m, owner);
        x.open(PERSON);
        assert_eq!(offered(&x), [mark, None]);
    }
    // A saved draft could not be mentioned yet.
    let mut x = Screen::new();
    x.m.drafts_ready = false;
    x.open(PERSON);
    assert_eq!(offered(&x), [mark, None]);
}

/// The unread messages and the manual mark are two requests, and only their
/// answers change what the list shows.
#[test]
fn reading_and_marking_follow_the_answers_of_the_server() {
    for (unread, marked, read, mark) in [
        (3, Some(false), true, None),
        (3, None, true, None),
        (3, Some(true), true, Some(false)),
        (0, Some(true), false, Some(false)),
        (0, Some(false), false, Some(true)),
        (0, None, false, Some(true)),
    ] {
        let mut x = Screen::new();
        x.row(PERSON).unread = unread;
        x.row(PERSON).unread_mark = marked;
        x.open(PERSON);
        x.choose(if unread > 0 || marked == Some(true) {
            READ
        } else {
            UNREAD
        });
        // Neither the menu nor a pane was opened by it.
        assert!(x.spot("В архив").is_none() && x.m.primary == Some(PeerId(1)));
        assert_eq!(
            (x.row(PERSON).unread, x.row(PERSON).unread_mark),
            (unread, marked)
        );
        let commands = std::mem::take(&mut x.m.commands);
        assert_eq!(
            commands.len(),
            usize::from(read) + usize::from(mark.is_some())
        );
        x.open(PERSON);
        assert_eq!(offered(&x)[0], Some(("Меняем отметку…", false)));
        x.tap(Key::Escape);
        for command in commands {
            match command {
                Command::Read {
                    peer: PERSON,
                    request,
                    through: MessageId(70),
                } if read => {
                    x.tell(Event::Read {
                        peer: PERSON,
                        request,
                        through: MessageId(70),
                    });
                    assert_eq!(x.row(PERSON).unread, 0);
                    assert_eq!(x.row(PERSON).unread_mark, marked);
                }
                Command::MarkUnread {
                    request,
                    peer: PERSON,
                    unread,
                } => {
                    assert_eq!(Some(unread), mark);
                    let count = x.row(PERSON).unread;
                    x.tell(Event::UnreadMarked {
                        request,
                        peer: PERSON,
                        result: Ok(unread),
                    });
                    assert_eq!(x.row(PERSON).unread_mark, mark);
                    assert_eq!(x.row(PERSON).unread, count);
                }
                _ => panic!("another request"),
            }
        }
        x.open(PERSON);
        let expected = if mark == Some(true) { READ } else { UNREAD };
        assert_eq!(offered(&x)[0], Some((expected, true)));
    }
}

/// The server keeps the row, its messages and its mark after leaving.
#[test]
fn a_left_ordinary_group_can_still_be_marked_as_read() {
    for (unread, marked) in [(4, false), (0, true), (4, true)] {
        let mut x = Screen::new();
        x.row(GROUP).unread = unread;
        x.row(GROUP).unread_mark = Some(marked);
        x.tell(Event::Groups(vec![(GROUP, GroupInfo::Left.into())]));
        x.open(GROUP);
        assert_eq!(offered(&x), [Some((READ, true)), None]);
        x.choose(READ);
        let read = x.m.commands.iter().any(
            |c| matches!(c, Command::Read { peer, through: MessageId(70), .. } if *peer == GROUP),
        );
        let mark = x.m.commands.iter().any(
            |c| matches!(c, Command::MarkUnread { peer, unread: false, .. } if *peer == GROUP),
        );
        assert_eq!((read, mark), (unread > 0, marked));
    }
    // Nothing can be marked as unread there, not even from an older menu.
    let mut x = Screen::new();
    x.open(GROUP);
    x.row(GROUP).unread = 1;
    x.tell(Event::Groups(vec![(GROUP, GroupInfo::Left.into())]));
    assert_eq!(x.enabled(UNREAD), Some(false));
    x.tap(Key::Escape);
    x.row(GROUP).unread = 0;
    x.open(GROUP);
    assert_eq!(offered(&x), [None, None]);
    // A left channel has no row of its own any more.
    x.tap(Key::Escape);
    x.row(CHANNEL).unread = 4;
    x.tell(Event::Groups(vec![(CHANNEL, GroupInfo::Left.into())]));
    x.open(CHANNEL);
    assert_eq!(offered(&x), [None, None]);
}

/// Every unread message is read already, only the count was left behind.
#[test]
fn a_stale_count_is_cleared_by_its_item() {
    let mut x = Screen::new();
    x.row(PERSON).unread = 3;
    x.row(PERSON).read_inbox_max_id = MessageId(70);
    x.open(PERSON);
    x.choose(READ);
    assert!(x.row(PERSON).unread == 0 && x.m.commands.is_empty());
    // After a gap newer messages may exist, so the item could do nothing.
    x.row(PERSON).unread = 3;
    x.tell(Event::HistoryReset { peer: Some(PERSON) });
    x.open(PERSON);
    assert_eq!(offered(&x)[0], Some((READ, false)));
}

/// A pin or a mark would reach the chat after its end.
#[test]
fn a_chat_which_is_being_removed_offers_nothing_else() {
    const ITEMS: [&str; 4] = ["Закрепить", "В архив", "Отключить уведомления", UNREAD];
    let mut x = Screen::new();
    x.open(PERSON);
    let places = ITEMS.map(|label| x.area(label).left_center());
    assert!(ITEMS.iter().all(|label| x.enabled(label) == Some(true)));
    x.tap(Key::Escape);
    x.ask(PERSON, DELETE);
    x.choose(ERASE);
    let sent = x.sent();
    x.choose("Закрыть");
    // The first menu was already open when the removal began.
    let removal = x.m.removal.take();
    x.open(PERSON);
    x.m.removal = removal;
    x.settle();
    for place in places {
        assert_eq!(ITEMS.map(|label| x.area(label).left_center()), places);
        assert!(ITEMS.iter().all(|label| x.enabled(label) == Some(false)));
        x.click(place + vec2(20., 0.), PointerButton::Primary);
        x.settle();
        assert!(x.m.commands.is_empty());
        x.open(PERSON);
    }
    // Other chats are not concerned.
    x.tap(Key::Escape);
    x.open(GROUP);
    assert!(ITEMS.iter().all(|label| x.enabled(label) == Some(true)));
    x.tap(Key::Escape);
    x.answer(&sent, Err(Failure::Denied));
    x.open(PERSON);
    assert!(ITEMS.iter().all(|label| x.enabled(label) == Some(true)));
}

/// A message which arrives while the menu is open has not been seen in it.
#[test]
fn only_messages_known_when_the_menu_opened_are_read() {
    let mut x = Screen::new();
    x.row(PERSON).unread = 3;
    x.open(PERSON);
    let message = oblique_telegram::Message {
        document: None,
        peer: PERSON,
        id: MessageId(71),
        text: "Новое".into(),
        date: 1_800_000_000,
        outgoing: false,
        text_kind: oblique_telegram::TextKind::Plain,
        edited: false,
        byline: Default::default(),
        extra: Default::default(),
    };
    x.tell(Event::Message(message));
    assert_eq!(x.row(PERSON).unread, 4);
    x.choose(READ);
    let Some(Command::Read {
        request,
        through: MessageId(70),
        ..
    }) = x.m.commands.pop()
    else {
        panic!("read too far")
    };
    x.tell(Event::Read {
        peer: PERSON,
        request,
        through: MessageId(70),
    });
    assert_eq!(x.row(PERSON).unread, 1);
}

#[test]
fn only_the_own_answer_ends_the_waiting_for_a_mark() {
    for (result, mark, noticed) in [
        (Ok(true), Some(true), false),
        (Err(Failure::Denied), Some(false), true),
        (Err(Failure::Busy), Some(false), true),
        (Err(Failure::Unconfirmed), None, true),
    ] {
        let mut x = Screen::new();
        x.open(PERSON);
        x.choose(UNREAD);
        let Some(Command::MarkUnread { request, .. }) = x.m.commands.pop() else {
            panic!("expected a mark")
        };
        let answer = |request, result| Event::UnreadMarked {
            request,
            peer: PERSON,
            result,
        };
        // Another device, and an answer from an earlier connection.
        x.tell(Event::DialogUnreadMark {
            peer: PERSON,
            marked: Some(false),
        });
        x.tell(answer(request - 1, Ok(true)));
        x.tell(answer(request - 1, Err(Failure::Unconfirmed)));
        assert!(x.row(PERSON).unread_mark == Some(false) && x.m.notice.is_none());
        x.open(PERSON);
        assert_eq!(offered(&x)[0], Some(("Меняем отметку…", false)));
        x.tap(Key::Escape);

        x.tell(answer(request, result));
        assert_eq!(x.row(PERSON).unread_mark, mark);
        assert_eq!((x.m.notice.is_some(), x.m.error), (noticed, noticed));
        assert!(x.m.commands.is_empty());
        x.open(PERSON);
        assert!(offered(&x)[0].is_some_and(|(_, enabled)| enabled));
    }
    // An answer which never comes, because the connection is gone.
    let mut x = Screen::new();
    x.open(PERSON);
    x.choose(UNREAD);
    x.tell(Event::Auth(Auth::Offline));
    assert!(!x.m.marking(PERSON));
}

/// Another device may change the chat while its menu is open. Nothing moves
/// under the pointer, and an item never does more than it could do now.
#[test]
fn an_open_menu_keeps_its_items_in_place_and_loses_their_actions() {
    let groups = [
        Some(active(GroupKind::Supergroup, Some(GroupRole::Owner))),
        Some(GroupInfo::Left),
        Some(GroupInfo::Partial),
        Some(member(GroupKind::Community)),
        Some(member(GroupKind::Broadcast)),
    ];
    for (case, group) in groups.into_iter().enumerate() {
        let mut x = Screen::new();
        x.open(SUPERGROUP);
        let places = [UNREAD, "Открыть рядом", LEAVE].map(|label| x.area(label));
        x.row(SUPERGROUP).group = group.map(Into::into);
        x.settle();
        let now = [UNREAD, "Открыть рядом", LEAVE].map(|label| x.area(label));
        assert_eq!(now, places, "{case}");
        assert_eq!(x.enabled(LEAVE), Some(false), "{case}");
        // The owner of a group and the reader of a channel can still mark it.
        assert_eq!(x.enabled(UNREAD), Some(matches!(case, 0 | 4)), "{case}");
        x.click(places[2].center(), PointerButton::Primary);
        x.settle();
        assert!(x.m.removal.is_none() && x.m.commands.is_empty());
    }
    // The first menu entry of a private chat which becomes Saved Messages.
    let mut x = Screen::new();
    x.open(PERSON);
    let place = x.area(DELETE);
    own(&mut x.m, Some(PERSON));
    x.settle();
    assert_eq!((x.area(DELETE), x.enabled(DELETE)), (place, Some(false)));
    x.click(place.center(), PointerButton::Primary);
    assert!(x.m.removal.is_none() && x.m.commands.is_empty());
}

#[test]
fn an_item_never_turns_into_its_opposite_or_another_chat() {
    let mut x = Screen::new();
    x.open(PERSON);
    // The mark appears elsewhere, and the row moves to another place.
    x.tell(Event::DialogUnreadMark {
        peer: PERSON,
        marked: Some(true),
    });
    x.tell(Event::DialogPinned {
        peer: CHANNEL,
        pinned: true,
    });
    x.tell(Event::DialogPinned {
        peer: GROUP,
        pinned: true,
    });
    x.choose(UNREAD);
    assert!(matches!(
        x.m.commands[..],
        [Command::MarkUnread {
            peer: PERSON,
            unread: true,
            ..
        }]
    ));
}
