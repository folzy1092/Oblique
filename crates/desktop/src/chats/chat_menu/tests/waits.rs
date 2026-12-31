// SPDX-License-Identifier: GPL-3.0-or-later
//! After a break nothing is done with a chat which is not described yet.
use super::*;
use crate::model::held::Waits;

const MUTE: &str = "Отключить уведомления";
const ITEMS: [&str; 4] = ["Закрепить", "В архив", MUTE, UNREAD];

#[test]
fn a_chat_which_is_not_described_again_offers_nothing_and_says_why() {
    let mut s = Screen::new();
    s.m.offline_fixture = false;
    s.open(PERSON);
    for item in ITEMS {
        assert_eq!(s.enabled(item), Some(true), "{item}");
    }
    s.tap(Key::Escape);
    let rows = s.m.dialogs.clone();
    s.tell(Event::Repairing);
    for (event, why) in [
        (None, Waits::Connection),
        (Some(Event::Auth(Auth::Authorized)), Waits::Chat),
    ] {
        if let Some(event) = event {
            s.tell(event);
        }
        s.m.commands.clear();
        for item in ITEMS {
            s.open(PERSON);
            // To leave a chat is not even offered.
            assert!(s.spot(DELETE).is_none());
            // Without an owner nobody knows whether it has notifications.
            if item == MUTE && why == Waits::Connection {
                assert!(s.spot(MUTE).is_none());
                s.tap(Key::Escape);
                continue;
            }
            assert_eq!(s.enabled(item), Some(false), "{item} {why:?}");
            s.wait();
            let place = s.area(item).center();
            s.draw(vec![Input::PointerMoved(place)]);
            s.wait();
            assert!(s.text.contains(why.words()), "{item} {why:?}: {}", s.text);
            s.click(place, PointerButton::Primary);
            s.settle();
            assert!(s.m.commands.is_empty(), "{item} {why:?}");
            s.tap(Key::Escape);
        }
    }
    s.tell(Event::Dialogs {
        archived: false,
        dialogs: rows,
        more: false,
    });
    own(&mut s.m, Some(PeerId(900)));
    s.open(PERSON);
    for item in ITEMS.into_iter().chain([DELETE]) {
        assert_eq!(s.enabled(item), Some(true), "{item}");
    }
}
