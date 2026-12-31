// SPDX-License-Identifier: GPL-3.0-or-later
//! The menu of a chat during a break and after it.
use super::*;
use crate::model::held::OFFLINE;

const MUTE: &str = "Отключить уведомления";
const ITEMS: [&str; 4] = ["Закрепить", "В архив", MUTE, UNREAD];

#[test]
fn the_menu_waits_for_the_connection_and_for_nothing_else() {
    let mut s = Screen::new();
    s.m.offline_fixture = false;
    s.open(PERSON);
    for item in ITEMS {
        assert_eq!(s.enabled(item), Some(true), "{item}");
    }
    s.tap(Key::Escape);
    s.tell(Event::Repairing);
    // Without an owner nobody knows whether it has notifications, and to leave
    // a chat is not even offered.
    for item in ITEMS.into_iter().filter(|item| *item != MUTE) {
        s.open(PERSON);
        assert!(s.spot(DELETE).is_none() && s.spot(MUTE).is_none());
        assert_eq!(s.enabled(item), Some(false), "{item}");
        s.wait();
        let place = s.area(item).center();
        s.draw(vec![Input::PointerMoved(place)]);
        s.wait();
        assert!(s.text.contains(OFFLINE), "{item}: {}", s.text);
        s.click(place, PointerButton::Primary);
        s.settle();
        assert!(s.m.commands.is_empty(), "{item}");
        s.tap(Key::Escape);
    }
    s.tell(Event::Auth(Auth::Authorized));
    own(&mut s.m, Some(PeerId(900)));
    // Telegram may refuse to describe the chat for a long time.
    assert!(s.m.untold.contains(&PERSON));
    s.open(PERSON);
    for item in ITEMS.into_iter().chain([DELETE]) {
        assert_eq!(s.enabled(item), Some(true), "{item}");
    }
}
