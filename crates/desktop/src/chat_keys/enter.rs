// SPDX-License-Identifier: GPL-3.0-or-later
//! Enter alone as the key for sending, if the person has chosen it. In the
//! composer it then adds no line, not even where nothing may be sent.
use super::composer_id;
use crate::model::Model;
use eframe::egui::{Context, Event, Id, Key, Modifiers, Ui};
use oblique_telegram::PeerId;

#[derive(Debug, PartialEq)]
enum Press {
    /// Everything typed before it has already reached the draft.
    Now,
    /// The rest of the text comes in this very frame.
    Later,
    /// Text on both sides of it has come in one slow frame.
    Between,
    Lost,
}

fn plain(event: &Event) -> bool {
    matches!(
        event,
        Event::Key { key: Key::Enter, pressed: true, modifiers, .. } if modifiers.is_none()
    )
}

/// `waiting` stands for a press which came together with the end of the text.
fn judge(events: &[Event], waiting: bool) -> Press {
    let (mut before, mut after) = (false, false);
    let mut found = waiting;
    let mut held = Modifiers::NONE;
    for event in events {
        match event {
            Event::Key {
                key,
                pressed,
                modifiers,
                repeat,
                ..
            } => {
                let modifier = match key {
                    Key::ControlLeft | Key::ControlRight => Modifiers::CTRL,
                    Key::SuperLeft | Key::SuperRight => Modifiers::MAC_CMD,
                    Key::ShiftLeft | Key::ShiftRight => Modifiers::SHIFT,
                    Key::AltLeft | Key::AltRight => Modifiers::ALT,
                    _ => Modifiers::NONE,
                };
                if modifier.any() {
                    // Its own snapshot may miss a modifier which went down
                    // in the same frame. That was not a plain Enter.
                    held = if *pressed {
                        held | modifier
                    } else {
                        Modifiers::NONE
                    };
                } else if plain(event) {
                    if !found && !repeat {
                        if held.any() {
                            return Press::Lost;
                        }
                        found = true;
                    }
                } else if *pressed {
                    if modifiers.command || modifiers.ctrl || modifiers.alt || modifiers.mac_cmd {
                        return Press::Lost;
                    }
                    *(if found { &mut after } else { &mut before }) = true;
                }
            }
            Event::Text(_) => *(if found { &mut after } else { &mut before }) = true,
            Event::Ime(_)
            | Event::Paste(_)
            | Event::PasteImage(_)
            | Event::MiddleClickPaste { .. }
            | Event::Cut
            | Event::PointerButton { .. } => return Press::Lost,
            _ => (),
        }
    }
    match (found, before, after) {
        (true, false, _) => Press::Now,
        (true, true, false) => Press::Later,
        (true, true, true) => Press::Between,
        _ => Press::Lost,
    }
}

/// Takes every plain Enter away from the composer in focus, and names its
/// chat when the text may go. `free` says that nothing else owns the keys.
pub(super) fn take(ctx: &Context, m: &Model, free: bool) -> Option<PeerId> {
    let later = Id::unique(("chat-enter", m.scope));
    let waiting = ctx.data_mut(|data| {
        let waiting = data.get_temp::<Id>(later);
        data.remove::<Id>(later);
        waiting
    });
    if !m.enter_sends {
        return None;
    }
    let focus = ctx.memory(|mem| mem.focused())?;
    let peer = [m.primary, m.secondary]
        .into_iter()
        .flatten()
        .find(|&peer| focus == composer_id(m.scope, peer))?;
    let press = ctx.input_mut(|input| {
        let press = judge(&input.events, waiting == Some(focus));
        if !free || press != Press::Between {
            input.events.retain(|event| !plain(event));
        }
        press
    });
    match press {
        _ if !free => None,
        Press::Now => Some(peer),
        Press::Later => {
            ctx.data_mut(|data| data.insert_temp(later, focus));
            ctx.request_repaint();
            None
        }
        // Too late to cut the text there. As a new line the key keeps the
        // two parts apart, and the next one sends them.
        Press::Between | Press::Lost => None,
    }
}

/// Command and Enter sends either way. The choice is about Enter alone.
pub fn controls(ui: &mut Ui, enter_sends: &mut bool) -> bool {
    let chord = if ui.ctx().os().is_mac() {
        "Cmd + Enter"
    } else {
        "Ctrl + Enter"
    };
    let first = ui
        .radio_value(enter_sends, true, "Отправлять по Enter")
        .on_hover_text("Shift + Enter начинает новую строку");
    let second = ui
        .radio_value(enter_sends, false, format!("Отправлять по {chord}"))
        .on_hover_text("Enter начинает новую строку");
    ui.weak("В окне правки сообщения Enter всегда начинает новую строку.");
    first.changed() || second.changed()
}

#[cfg(test)]
#[path = "enter/tests.rs"]
mod tests;
