// SPDX-License-Identifier: GPL-3.0-or-later
//! While the window is busy, clicks and keys pile up for one frame. None of
//! them may count for a button which it was not meant for.
use super::*;
use eframe::egui::pos2;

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

fn asked() -> Screen {
    let mut x = Screen::new(PERSON);
    x.question(OWN, both(1));
    x
}

impl Screen {
    fn on(&self) -> bool {
        self.spot(ALSO).unwrap().on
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
    let danger = x.area(DELETE).center();
    let from = [
        (CANCEL, x.area(CANCEL).center(), true),
        ("box", x.area(ALSO).center(), false),
        ("outside", pos2(5., 690.), true),
    ];
    for (name, pos, on) in from {
        let mut x = asked();
        let mut events = click(pos);
        events.push(Input::PointerMoved(danger));
        x.draw(events);
        x.waits_anew(name);
        assert_eq!(x.on(), on, "{name}");
        assert_eq!(x.others(), on, "{name}");

        // In frames of their own they do what they always do.
        let mut x = asked();
        x.draw(click(pos));
        x.draw(vec![Input::PointerMoved(danger)]);
        assert!(x.m.commands.is_empty(), "{name}");
        assert_eq!(x.asking(), !on, "{name}");
    }
    // Nor is it forgotten when the pointer ends on nothing at all.
    let mut x = asked();
    let mut events = click(x.area(CANCEL).center());
    events.push(Input::PointerMoved(pos2(
        x.area(ALSO).right() + 40.,
        danger.y,
    )));
    x.draw(events);
    x.waits_anew("nothing");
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
    x.settle();
    assert!(x.asking() && x.m.commands.is_empty());

    let mut x = appeared();
    x.at(x.time + 0.3, vec![]);
    x.draw(vec![Input::PointerMoved(danger), part(danger, true)]);
    x.at(x.time + 0.3, vec![part(danger, false)]);
    x.settle();
    assert!(x.asking() && x.m.commands.is_empty());
}
