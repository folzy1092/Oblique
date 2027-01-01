// SPDX-License-Identifier: GPL-3.0-or-later
//! While the window is busy, clicks and keys pile up for one frame. None of
//! them may count for a button which it was not meant for.
use super::*;
use eframe::egui::{accesskit::Action, pos2};

fn part(pos: Pos2, pressed: bool) -> Input {
    Input::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn click(pos: Pos2) -> Vec<Input> {
    vec![Input::PointerMoved(pos), part(pos, true), part(pos, false)]
}

fn keys(keys: &[(Key, Modifiers)]) -> Vec<Input> {
    let both = |&(key, modifiers)| {
        [true, false].map(|pressed| Input::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        })
    };
    keys.iter().flat_map(both).collect()
}

/// What a screen reader asks for.
fn reader(action: Action, target: Id) -> Input {
    Input::AccessKitActionRequest(accesskit::ActionRequest {
        action,
        target_tree: accesskit::TreeId::ROOT,
        target_node: target.accesskit_id(),
        data: None,
    })
}

fn asked() -> Screen {
    let mut x = Screen::new(PERSON);
    x.question(OWN, both(1));
    x
}

impl Screen {
    fn on(&self) -> bool {
        self.spot(ALSO).unwrap().on
    }

    /// The two buttons and the box, in the order of the Tab key.
    fn controls(&mut self) -> [Id; 3] {
        let ids = [CANCEL, DELETE, ALSO].map(|label| {
            assert_eq!(self.focus(), Some(self.area(label).center()));
            let id = self.ctx.memory(|m| m.focused()).unwrap();
            self.tap(Key::Tab);
            id
        });
        assert_eq!(self.focus(), Some(self.area(CANCEL).center()));
        ids
    }

    fn untick(&mut self) {
        self.choose(ALSO);
        self.wait();
        assert!(!self.on());
    }

    /// The question is still there and waits as if it had just appeared.
    fn waits_anew(&mut self, name: &str) {
        assert!(self.asking() && self.m.commands.is_empty(), "{name}");
        // It can have another height now.
        self.settle();
        assert_eq!(self.enabled(DELETE), Some(false), "{name}");
        assert_eq!(self.focus(), Some(self.area(CANCEL).center()), "{name}");
        // The next click of somebody who has not noticed anything.
        let danger = self.area(DELETE).center();
        self.click(danger, PointerButton::Primary);
        self.settle();
        assert!(self.asking() && self.m.commands.is_empty(), "{name}");
        self.wait();
        assert_eq!(self.enabled(DELETE), Some(true), "{name}");
    }

    /// What a deliberate answer asks for in the end.
    fn others(&mut self) -> bool {
        self.choose(DELETE);
        self.sent().1
    }
}

#[test]
fn a_click_never_counts_for_the_button_where_the_pointer_ends() {
    let x = asked();
    let (cancel, danger) = (x.area(CANCEL).center(), x.area(DELETE).center());
    let outside = pos2(5., 690.);
    for (name, pos, end, on) in [
        ("box", x.area(ALSO).center(), danger, false),
        ("outside", outside, danger, true),
        ("outside to cancel", outside, cancel, true),
        ("delete to cancel", danger, cancel, true),
    ] {
        let mut x = asked();
        let mut events = click(pos);
        events.push(Input::PointerMoved(end));
        x.draw(events);
        x.waits_anew(name);
        assert_eq!(x.on(), on, "{name}");
        assert_eq!(x.others(), on, "{name}");
    }
    // In frames of their own they do what they always do.
    for (pos, asking) in [(x.area(ALSO).center(), true), (outside, false)] {
        let mut x = asked();
        x.draw(click(pos));
        x.draw(vec![Input::PointerMoved(danger)]);
        assert!(x.m.commands.is_empty());
        assert_eq!(x.asking(), asking);
    }
    // Neither does one which is let go in the next frame.
    let mut x = asked();
    let edge = pos2(x.area(CANCEL).right() - 0.5, danger.y);
    let near = edge + vec2(5.5, 0.);
    x.draw(vec![Input::PointerMoved(edge)]);
    x.draw(vec![part(edge, true), Input::PointerMoved(near)]);
    x.draw(vec![part(near, false)]);
    x.settle();
    assert!(x.asking() && x.m.commands.is_empty());
}

/// The question would be gone, and nobody could say whether it has deleted.
#[test]
fn a_pointer_which_has_left_after_a_click_does_not_close_the_question() {
    let outside = pos2(5., 690.);
    for (label, on) in [(DELETE, true), (ALSO, false)] {
        for gone in [false, true] {
            let mut x = asked();
            let mut events = click(x.area(label).center());
            events.push(Input::PointerMoved(outside));
            if gone {
                events.push(Input::PointerGone);
            }
            x.draw(events.clone());
            x.waits_anew(label);
            assert_eq!(x.others(), on, "{label}");
            // Escape is always meant.
            let mut x = asked();
            events.extend(keys(&[(Key::Escape, Modifiers::NONE)]));
            x.draw(events);
            x.settle();
            assert!(!x.asking() && x.m.commands.is_empty(), "{label}");
        }
    }
}

/// Nothing can be lost by it, whatever else waits for the same frame.
#[test]
fn a_click_on_cancel_always_closes_the_question() {
    let x = asked();
    let [cancel, delete, also] = [CANCEL, DELETE, ALSO].map(|label| x.area(label).center());
    let empty = pos2(x.area(ALSO).right() + 40., also.y);
    let slip = pos2(cancel.x, x.area(CANCEL).top() + 1.);
    let goes = Input::PointerMoved;
    let whole = [
        [click(cancel), vec![goes(delete)]].concat(),
        [click(cancel), vec![goes(also)]].concat(),
        [click(cancel), vec![goes(empty)]].concat(),
        [click(cancel), click(delete)].concat(),
        [click(delete), click(cancel)].concat(),
        [click(also), click(cancel)].concat(),
        [click(cancel), keys(&[(Key::Enter, Modifiers::NONE)])].concat(),
    ];
    let mut cases: Vec<_> = whole.map(|events| (vec![], 0.02, events)).into();
    // egui calls it a click only for 0.8 seconds.
    let begun = |pos| vec![goes(pos), part(pos, true)];
    for stall in [0.1, 0.9, 2.] {
        cases.push((begun(cancel), stall, vec![part(cancel, false)]));
    }
    // The hand moves a little, and the button is not there any more.
    let beside = slip - vec2(0., 3.);
    cases.push((begun(slip), 0.1, vec![goes(beside), part(beside, false)]));
    for (number, (before, stall, events)) in cases.into_iter().enumerate() {
        let mut x = asked();
        x.draw(before);
        x.at(x.time + stall, events);
        x.settle();
        assert!(!x.asking() && x.m.deletion.is_none(), "{number}");
        assert!(x.m.commands.is_empty(), "{number}");
    }
}

/// The question gets longer with the answer of Telegram, so its buttons are
/// somewhere else.
#[test]
fn cancel_still_counts_when_the_offer_comes_in_between() {
    let enter = keys(&[(Key::Enter, Modifiers::NONE)]);
    // How much of it the window has drawn before the offer, and how many
    // frames come between the offer and the rest.
    for (key, drawn, frames) in [
        (false, 0, 0),
        (false, 2, 0),
        (false, 2, 3),
        (true, 0, 0),
        (true, 0, 3),
    ] {
        let name = format!("{key} {drawn} {frames}");
        let mut x = Screen::new(PERSON);
        let request = x.ask(OWN);
        let old = x.area(CANCEL);
        let mut events = if key {
            enter.clone()
        } else {
            click(old.center())
        };
        x.draw(events.drain(..drawn).collect());
        let answer = Event::DeletionOffer {
            request,
            peer: PERSON,
            result: Ok(offer(both(1))),
        };
        x.m.ingest(x.m.scope, answer);
        for _ in 0..frames {
            x.draw(vec![]);
            assert!(x.text.contains(ALSO) && x.area(CANCEL) != old, "{name}");
        }
        x.draw(events);
        x.settle();
        assert!(!x.asking() && x.m.deletion.is_none(), "{name}");
        assert!(x.m.commands.is_empty(), "{name}");
    }
}

/// The window stands still while the button is down. egui does not call that a
/// click any more after 0.8 seconds, and says nothing.
#[test]
fn a_click_which_ends_too_late_is_not_forgotten() {
    let x = asked();
    let [delete, also] = [DELETE, ALSO].map(|label| x.area(label).center());
    let goes = Input::PointerMoved;
    for on in [true, false] {
        for (pos, rest) in [
            (also, vec![]),
            (also, vec![goes(delete)]),
            (also, click(delete)),
            (delete, vec![]),
        ] {
            for stall in [0.9, 2.] {
                let name = format!("{on} {pos} {} {stall}", rest.len());
                let mut x = asked();
                if !on {
                    x.untick();
                }
                x.draw(vec![goes(pos), part(pos, true)]);
                x.at(
                    x.time + stall,
                    [vec![part(pos, false)], rest.clone()].concat(),
                );
                x.waits_anew(&name);
                let stays = on && pos == delete;
                assert_eq!(x.on(), stays, "{name}");
                assert_eq!(x.others(), stays, "{name}");
            }
        }
    }
    // A click on the button which is not ready yet does not make it wait longer.
    let mut x = Screen::new(PERSON);
    let request = x.ask(OWN);
    x.offer(request, Ok(offer(both(1))));
    let start = x.time;
    while x.time < start + 0.4 {
        assert_eq!(x.enabled(DELETE), Some(false));
        x.click(delete, PointerButton::Primary);
    }
    x.at(start + 0.6, vec![]);
    x.draw(vec![]);
    assert_eq!(x.enabled(DELETE), Some(true));
}

/// Another window had the focus for a moment.
#[test]
fn a_focus_which_comes_back_in_the_same_frame_closes_the_question() {
    let mut x = asked();
    x.draw([false, true].map(Input::WindowFocused).to_vec());
    x.settle();
    assert!(!x.asking() && x.m.deletion.is_none());
}

/// Whoever took the tick off and did not see it fail must not delete the
/// message for the other side with the next click.
#[test]
fn a_lost_click_on_the_box_takes_it_off() {
    let x = asked();
    let (tick, danger) = (x.area(ALSO).center(), x.area(DELETE).center());
    let empty = pos2(x.area(ALSO).right() + 40., tick.y);
    for (name, end) in [
        (DELETE, danger),
        (CANCEL, x.area(CANCEL).center()),
        ("empty", empty),
    ] {
        let mut x = asked();
        let mut events = click(tick);
        events.push(Input::PointerMoved(end));
        x.draw(events);
        assert!(x.text.contains("У собеседника останется."), "{name}");
        x.draw(vec![]);
        assert!(!x.on(), "{name}");
        x.waits_anew(name);
        assert!(!x.others(), "{name}");
    }
    // Both clicks have waited for the same frame.
    let mut x = asked();
    let mut events = click(tick);
    events.extend(click(danger));
    x.draw(events);
    x.waits_anew("both");
    assert!(!x.others());
}

#[test]
fn a_click_on_something_else_never_turns_the_box_on() {
    for on in [true, false] {
        let mut x = asked();
        if !on {
            x.choose(ALSO);
            x.wait();
        }
        assert_eq!(x.on(), on);
        let tick = x.area(ALSO).center();
        let mut events = click(pos2(5., 690.));
        events.push(Input::PointerMoved(tick));
        x.draw(events);
        x.waits_anew("box");
        assert!(!x.on(), "{on}");
        assert!(!x.others(), "{on}");
    }
}

#[test]
fn a_key_never_counts_for_the_button_which_gets_the_focus() {
    const TAB: (Key, Modifiers) = (Key::Tab, Modifiers::NONE);
    const BACK: (Key, Modifiers) = (Key::Tab, Modifiers::SHIFT);
    for answer in [Key::Enter, Key::Space] {
        let answer = (answer, Modifiers::NONE);
        // The question begins at the harmless button, the box comes two later.
        for steps in 0..3 {
            for pressed in [[answer, TAB], [TAB, answer], [answer, BACK], [BACK, answer]] {
                let name = format!("{steps} {pressed:?}");
                let mut x = asked();
                for _ in 0..steps {
                    x.tap(Key::Tab);
                }
                let place = [CANCEL, DELETE, ALSO][steps];
                assert_eq!(x.focus(), Some(x.area(place).center()));
                x.draw(keys(&pressed));
                x.waits_anew(&name);
                assert!(!x.on(), "{name}");
                assert!(!x.others(), "{name}");
            }
        }
    }
    // A key and a click for different things.
    for key in [Key::Space, Key::Tab] {
        let mut x = asked();
        let mut events = keys(&[(key, Modifiers::NONE)]);
        events.extend(click(x.area(DELETE).center()));
        x.draw(events);
        x.waits_anew(&format!("{key:?} and a click"));
    }
}

/// It moves the focus without a key, and egui does that first of all.
#[test]
fn a_key_never_counts_for_the_button_where_a_screen_reader_goes() {
    for answer in [Key::Enter, Key::Space] {
        let answer = keys(&[(answer, Modifiers::NONE)]);
        for from in 0..3 {
            for to in 0..3 {
                let name = format!("{answer:?} {from} {to}");
                let mut x = asked();
                let ids = x.controls();
                x.draw(vec![reader(Action::Focus, ids[from])]);
                x.draw([answer.clone(), vec![reader(Action::Focus, ids[to])]].concat());
                x.waits_anew(&name);
                assert!(!x.on(), "{name}");
                assert!(!x.others(), "{name}");
            }
        }
        // In frames of their own they do what they always do.
        let mut x = asked();
        let ids = x.controls();
        x.draw(vec![reader(Action::Focus, ids[1])]);
        x.draw(answer);
        assert!(x.sent().1);
    }
}

/// It says itself which button it means, also when it goes there at once.
#[test]
fn a_click_of_a_screen_reader_answers_its_own_button() {
    for goes in [false, true] {
        let act = |x: &mut Screen, id: Id| {
            let mut events = vec![reader(Action::Click, id)];
            if goes {
                events.insert(0, reader(Action::Focus, id));
            }
            x.draw(events);
            x.settle();
        };
        let mut x = asked();
        let [_, delete, also] = x.controls();
        act(&mut x, also);
        assert!(!x.on());
        act(&mut x, delete);
        assert!(!x.sent().1);

        let mut x = asked();
        let [cancel, ..] = x.controls();
        act(&mut x, cancel);
        assert!(!x.asking() && x.m.deletion.is_none() && x.m.commands.is_empty());
    }
}

/// egui tells one click however many there were, and the box would stay as the
/// first one has left it.
#[test]
fn several_answers_to_the_box_in_one_frame_take_it_off() {
    for on in [true, false] {
        for how in 0..5 {
            let name = format!("{on} {how}");
            let mut x = asked();
            let ids = x.controls();
            if !on {
                x.untick();
            }
            let pos = x.area(ALSO).center();
            x.draw(vec![reader(Action::Focus, ids[2])]);
            let click = click(pos);
            let key = keys(&[(Key::Space, Modifiers::NONE)]);
            let asks = vec![reader(Action::Click, ids[2])];
            let events = match how {
                0 => [click.clone(), click].concat(),
                1 => [key.clone(), key].concat(),
                2 => [asks.clone(), asks].concat(),
                3 => [key, asks].concat(),
                _ => {
                    // The first one has begun in an earlier frame.
                    x.draw(click[..2].to_vec());
                    [&click[2..], &click[1..]].concat()
                }
            };
            x.draw(events);
            x.draw(vec![]);
            assert!(!x.on(), "{name}");
            x.waits_anew(&name);
            assert!(!x.others(), "{name}");
        }
    }
}

/// Nobody can say which of the two came first.
#[test]
fn the_box_and_the_answer_in_one_frame_count_for_none() {
    for on in [true, false] {
        for how in 0..4 {
            let name = format!("{on} {how}");
            let mut x = asked();
            let [_, delete, also] = x.controls();
            if !on {
                x.untick();
            }
            let pos = x.area(ALSO).center();
            x.draw(vec![reader(Action::Focus, also)]);
            let answer = reader(Action::Click, delete);
            let events = match how {
                0 => vec![reader(Action::Click, also), answer],
                1 => vec![answer, reader(Action::Click, also)],
                2 => [keys(&[(Key::Space, Modifiers::NONE)]), vec![answer]].concat(),
                _ => [click(pos), vec![answer]].concat(),
            };
            x.draw(events);
            x.draw(vec![]);
            assert!(!x.on(), "{name}");
            x.waits_anew(&name);
            assert!(!x.others(), "{name}");
        }
    }
}

/// Somebody can hold a key for another program all the time.
#[test]
fn a_letter_which_is_held_hinders_no_answer() {
    let held = |key| Input::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: true,
        modifiers: Modifiers::NONE,
    };
    for (key, harmless) in [(Key::V, true), (Key::F5, true), (Key::ArrowUp, false)] {
        for label in [CANCEL, DELETE] {
            let mut x = asked();
            let mut events = click(x.area(label).center());
            events.insert(0, held(key));
            events.push(held(key));
            x.draw(events);
            x.settle();
            // An arrow moves the focus, but whoever cancels gets out.
            let answers = harmless || label == CANCEL;
            assert_eq!(!x.asking(), answers, "{key:?} {label}");
            assert_eq!(x.m.commands.len(), usize::from(answers && label == DELETE));
        }
    }
}

#[test]
fn a_whole_click_in_one_frame_answers_its_own_button() {
    let away = pos2(5., 690.);
    // The pointer may go on once the click has begun in an earlier frame.
    for moves in [false, true] {
        let act = |x: &mut Screen, label: &str| {
            let pos = x.area(label).center();
            if moves {
                x.draw(vec![Input::PointerMoved(pos), part(pos, true)]);
                x.draw(vec![part(pos, false), Input::PointerMoved(away)]);
            } else {
                x.draw(click(pos));
            }
            x.settle();
        };
        let mut x = asked();
        act(&mut x, ALSO);
        assert!(!x.on());
        x.wait();
        act(&mut x, ALSO);
        assert!(x.on());
        x.wait();
        act(&mut x, DELETE);
        assert!(x.sent().1);

        let mut x = asked();
        act(&mut x, CANCEL);
        assert!(!x.asking() && x.m.deletion.is_none() && x.m.commands.is_empty());
    }
}

/// A key which stays down on the box changes it once.
#[test]
fn a_held_key_does_not_play_with_the_box() {
    let mut x = asked();
    x.tap(Key::Tab);
    x.tap(Key::Tab);
    x.key(Key::Space, true, false);
    for _ in 0..41 {
        x.key(Key::Space, true, true);
        x.draw(vec![]);
        assert!(!x.on());
    }
    x.key(Key::Space, false, false);
    x.wait();
    assert!(!x.others());
}

/// For egui it is a click on the button which has the focus.
#[test]
fn a_shortcut_is_no_answer() {
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    for key in [Key::Enter, Key::Space] {
        for held in [
            ctrl,
            Modifiers::ALT,
            Modifiers::MAC_CMD | Modifiers::COMMAND,
        ] {
            for (steps, label) in [CANCEL, DELETE, ALSO].into_iter().enumerate() {
                let mut x = asked();
                for _ in 0..steps {
                    x.tap(Key::Tab);
                }
                assert_eq!(x.focus(), Some(x.area(label).center()));
                x.draw(keys(&[(key, held)]));
                x.settle();
                let name = format!("{key:?} {held:?} {label}");
                assert!(x.asking() && x.m.commands.is_empty(), "{name}");
                assert!(x.on(), "{name}");
                // The key alone answers at once.
                x.draw(keys(&[(key, Modifiers::NONE)]));
                x.settle();
                match label {
                    CANCEL => assert!(!x.asking() && x.m.commands.is_empty(), "{name}"),
                    DELETE => assert!(x.sent().1, "{name}"),
                    _ => assert!(x.asking() && !x.on(), "{name}"),
                }
            }
        }
    }
}

/// The window stands still from the first look at the question.
#[test]
fn a_click_from_before_the_button_was_ready_answers_nothing() {
    let danger = asked().area(DELETE).center();
    let appeared = || {
        let mut x = Screen::new(PERSON);
        let request = x.ask(OWN);
        x.offer(request, Ok(offer(both(1))));
        assert_eq!(x.enabled(DELETE), Some(false));
        x
    };
    let mut x = appeared();
    x.at(x.time + 0.7, click(danger));
    // It does not have to wait once more. In a slow window the next click could
    // meet the same again and again.
    x.draw(vec![]);
    assert!(x.asking() && x.m.commands.is_empty());
    assert_eq!(x.enabled(DELETE), Some(true));
    x.at(x.time + 0.7, click(danger));
    assert!(x.sent().1);

    let mut x = appeared();
    x.at(x.time + 0.3, vec![]);
    x.draw(vec![Input::PointerMoved(danger), part(danger, true)]);
    x.at(x.time + 0.3, vec![part(danger, false)]);
    x.settle();
    assert!(x.asking() && x.m.commands.is_empty());
}
