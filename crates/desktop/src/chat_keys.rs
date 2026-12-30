//! In-window chat navigation. Only the authorized chat page calls this module.
//! No global hooks or raw key logging. Submission requires a visible, focused composer.
use crate::model::Model;
use eframe::egui::{self, Context, Event, Id, ImeEvent, Key, Modifiers};
use oblique_telegram::{Auth, PeerId, Scope};

pub fn list_id(scope: Scope) -> Id {
    Id::unique(("search", scope))
}

pub fn search_id(scope: Scope, peer: PeerId) -> Id {
    Id::unique(("find", scope, peer))
}

pub fn composer_id(scope: Scope, peer: PeerId) -> Id {
    Id::unique(("compose", scope, peer))
}

pub fn row_id(scope: Scope, peer: PeerId) -> Id {
    Id::unique(("dialog", scope, peer))
}

// Keep Escape directed at an active IME. Otherwise egui would blur the
// field before the composing widget could see its cancellation.
pub const EDIT_KEYS: egui::EventFilter = egui::EventFilter {
    horizontal_arrows: true,
    vertical_arrows: true,
    tab: false,
    escape: true,
};

pub fn search_open(ctx: &Context, scope: Scope, peer: PeerId) -> bool {
    ctx.data(|d| {
        d.get_temp(search_id(scope, peer).with("open"))
            .unwrap_or(false)
    })
}

pub fn show_search(ctx: &Context, scope: Scope, peer: PeerId, open: bool) {
    let id = search_id(scope, peer);
    ctx.data_mut(|d| d.insert_temp(id.with("open"), open));
    if open {
        ctx.memory_mut(|mem| mem.request_focus(id));
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Search,
    List,
    Composer,
    Submit(PeerId),
    Find(PeerId),
    PickSecond,
    Dismiss,
    Previous,
    Next,
    First,
    Last,
}

fn binding(key: Key, mods: Modifiers, repeat: bool) -> Option<Action> {
    // egui's consume_key deliberately accepts extra Shift/Alt modifiers.
    // Here an extra modifier must never redirect an editing chord.
    if mods.mac_cmd && mods.ctrl {
        return None;
    }
    let command = Modifiers::COMMAND;
    let action = match key {
        Key::F if mods.matches_exact(command) => Action::Search,
        Key::F if mods.matches_exact(command | Modifiers::SHIFT) => Action::List,
        Key::F6 if mods.matches_exact(command) => Action::Composer,
        Key::F6 if mods.matches_exact(command | Modifiers::SHIFT) => Action::PickSecond,
        Key::Escape if mods.is_none() => Action::Dismiss,
        Key::PageUp if mods.matches_exact(command) => Action::Previous,
        Key::PageDown if mods.matches_exact(command) => Action::Next,
        Key::ArrowUp if mods == Modifiers::ALT => Action::Previous,
        Key::ArrowDown if mods == Modifiers::ALT => Action::Next,
        Key::Home if mods.matches_exact(command | Modifiers::ALT) => Action::First,
        Key::End if mods.matches_exact(command | Modifiers::ALT) => Action::Last,
        _ => return None,
    };
    (!repeat || matches!(action, Action::Next | Action::Previous)).then_some(action)
}

fn take(ctx: &Context, m: &Model) -> Option<Action> {
    if m.auth != Auth::Authorized {
        return None;
    }
    let overlay = m.change.is_some()
        || m.guard.pending.is_some()
        || ctx.memory(|mem| mem.top_modal_layer().is_some())
        || egui::Popup::is_any_open(ctx);
    // The platform may deliver preedit, a key and commit in separate frames.
    // Remember the composing widget only, never its text.
    let ime = Id::unique(("chat-ime", m.scope));
    let focus = ctx.memory(|mem| mem.focused());
    let mut owner = ctx.data(|data| data.get_temp::<Id>(ime));
    let before = owner;
    if owner != focus {
        owner = None;
    }
    // TextEdit interrupts composition when a fresh press moves the caret
    // inside the focused editor. macOS need not send any subsequent Commit.
    // Keep this pointer frame blocked even if the event ends composition.
    let caret_press = owner
        .and_then(|id| ctx.read_response(id))
        .is_some_and(|response| response.is_pointer_button_down_on());
    let submit_chord = |key: Key, mods: Modifiers| {
        key == Key::Enter
            && (mods == Modifiers::CTRL.plus(Modifiers::COMMAND)
                || mods == Modifiers::MAC_CMD.plus(Modifiers::COMMAND))
    };
    let mac = ctx.os().is_mac();
    let pressed = ctx.input_mut(|input| {
        let mut blocked = overlay || !crate::chats::active_window(input) || owner.is_some();
        let mut pressed = None;
        let mut physical = Modifiers::NONE;
        for (i, event) in input.events.iter().enumerate() {
            match event {
                Event::Ime(event) => {
                    blocked = true;
                    match event {
                        ImeEvent::Preedit { text, .. } if !text.is_empty() => owner = focus,
                        ImeEvent::Preedit { .. } | ImeEvent::Commit(_) => owner = None,
                        _ => (),
                    }
                }
                Event::PointerButton { pressed: true, .. } if caret_press => {
                    owner = None;
                    blocked = true;
                }
                Event::Text(_)
                | Event::Paste(_)
                | Event::PasteImage(_)
                | Event::MiddleClickPaste { .. }
                | Event::Cut
                | Event::PointerButton { .. }
                | Event::MouseWheel { .. } => blocked = true,
                Event::Key {
                    key,
                    modifiers,
                    repeat,
                    pressed: true,
                    ..
                } => match key {
                    // egui-winit can deliver the modifier and shortcut key
                    // in one frame. Keep the shortcut's own modifier snapshot
                    // authoritative even if every key is already released.
                    Key::ControlLeft | Key::ControlRight if !mac => physical |= Modifiers::CTRL,
                    Key::SuperLeft | Key::SuperRight if mac => physical |= Modifiers::MAC_CMD,
                    Key::ShiftLeft | Key::ShiftRight => physical |= Modifiers::SHIFT,
                    Key::AltLeft | Key::AltRight => physical |= Modifiers::ALT,
                    _ => {
                        blocked |= pressed.is_some();
                        pressed = Some((i, *key, *modifiers, *repeat));
                    }
                },
                _ => (),
            }
        }
        // A physical press outside the reported chord is competing input.
        blocked |= pressed.is_some_and(|(_, _, mods, _)| (mods | physical) != mods);
        if blocked {
            // egui treats Enter, including modified Enter, as a click on
            // the focused button. Never turn a rejected chord into a click.
            if pressed.is_some() {
                input.events.retain(|event| {
                    !matches!(event,
                    Event::Key { key, modifiers, pressed: true, .. }
                        if submit_chord(*key, *modifiers))
                });
            }
            return None;
        }
        let (i, key, mods, repeat) = pressed?;
        // Keep Enter in the editor. Even a command chord is a send request
        // only in the exact composer which received it. Re-check visibility
        // after the resizable list has determined this frame's split geometry.
        if key == Key::Enter
            && mods.is_none()
            && let Some(peer) = [m.primary, m.secondary]
                .into_iter()
                .flatten()
                .find(|&peer| focus == Some(search_id(m.scope, peer)))
        {
            return Some((i, (!repeat).then_some(Action::Find(peer))));
        }
        if submit_chord(key, mods) {
            let peer = [m.primary, m.secondary]
                .into_iter()
                .flatten()
                .find(|&peer| focus == Some(composer_id(m.scope, peer)));
            return Some((i, peer.filter(|_| !repeat).map(Action::Submit)));
        }
        Some((i, Some(binding(key, mods, repeat)?)))
    });
    if owner != before {
        ctx.data_mut(|data| match owner {
            Some(id) => {
                data.insert_temp(ime, id);
            }
            None => data.remove::<Id>(ime),
        });
    }
    let (i, action) = pressed?;
    let Some(action) = action else {
        // Consume repeated or unfocused submit chords without activating any widget.
        ctx.input_mut(|input| input.events.remove(i));
        return None;
    };
    // In particular, Option+Up/Down moves by paragraph on macOS. Do not
    // consume these keys in any text editor, including the list filter.
    if matches!(
        action,
        Action::Previous | Action::Next | Action::First | Action::Last
    ) && focus.is_some_and(|id| egui::TextEdit::load_state(ctx, id).is_some())
    {
        return None;
    }
    ctx.input_mut(|input| input.events.remove(i));
    Some(action)
}

pub fn open_passive(m: &mut Model, peer: PeerId) {
    m.open(peer);
    if let Some(timeline) = m.timelines.get_mut(&peer) {
        // Loading a page may finish in a later frame. Keep it passive until
        // direct interaction with the history or editing the draft.
        timeline.passive = true;
    }
}

#[derive(Default)]
pub struct Navigation {
    pub reveal: Option<usize>,
    pane_action: Option<Action>,
}

impl Navigation {
    // The split threshold depends on the actual width of the resizable list.
    pub fn focus_panes(&self, ctx: &Context, m: &mut Model, split: bool) {
        let Some(primary) = m.primary else { return };
        if let Some(Action::Find(peer)) = self.pane_action {
            if (peer == primary || split && Some(peer) == m.secondary)
                && !m.split_pick
                && search_open(ctx, m.scope, peer)
                && ctx.memory(|mem| mem.has_focus(search_id(m.scope, peer)))
            {
                m.find(peer, crate::model::Find::First);
            }
        } else if let Some(Action::Submit(peer)) = self.pane_action {
            if (peer == primary || (split && Some(peer) == m.secondary))
                && !m.split_pick
                && !search_open(ctx, m.scope, peer)
                && m.timelines.contains_key(&peer)
                && m.dialog(peer).is_some()
                && ctx.memory(|mem| mem.has_focus(composer_id(m.scope, peer)))
            {
                m.request_send(peer);
            }
        } else if split && self.pane_action == Some(Action::PickSecond) {
            m.split_pick = !m.split_pick;
            ctx.memory_mut(|mem| mem.request_focus(row_id(m.scope, primary)));
            ctx.request_repaint();
        } else if self.pane_action == Some(Action::Composer) && m.drafts_ready {
            let first_enabled = !m.group_unavailable(primary);
            let second = m
                .secondary
                .filter(|&peer| split && !m.group_unavailable(peer));
            ctx.memory_mut(|mem| {
                let first = composer_id(m.scope, primary);
                if let Some(other) = second.filter(|_| !first_enabled || mem.has_focus(first)) {
                    mem.request_focus(composer_id(m.scope, other));
                } else if first_enabled {
                    mem.request_focus(first);
                }
            });
        }
    }
}

pub fn handle(ctx: &Context, m: &mut Model, compact: bool) -> Navigation {
    let mut nav = Navigation::default();
    // Revocation removes the editor even when it had focus. Do not keep
    // an invisible search layer that consumes the next Escape.
    for peer in [m.primary, m.secondary].into_iter().flatten() {
        if m.group_unavailable(peer) && search_open(ctx, m.scope, peer) {
            show_search(ctx, m.scope, peer, false);
            ctx.memory_mut(|mem| mem.surrender_focus(search_id(m.scope, peer)));
        }
    }
    let Some(action) = take(ctx, m) else {
        return nav;
    };
    let scope = m.scope;
    let focused = |id| {
        ctx.memory(|mem| {
            mem.has_focus(id) || (action == Action::Dismiss && mem.had_focus_last_frame(id))
        })
    };
    let list = list_id(scope);
    let editor = [m.primary, m.secondary]
        .into_iter()
        .flatten()
        .find(|&peer| focused(composer_id(scope, peer)) || focused(search_id(scope, peer)));
    let active = editor
        .or_else(|| m.secondary.filter(|&peer| focused(row_id(scope, peer))))
        .or(m.primary);
    match action {
        Action::Search => {
            if let Some(peer) = active {
                if !m.group_unavailable(peer) {
                    show_search(ctx, scope, peer, true);
                }
            } else {
                ctx.memory_mut(|mem| mem.request_focus(list));
            }
        }
        Action::List => {
            if !compact || m.primary.is_none() {
                ctx.memory_mut(|mem| mem.request_focus(list));
            }
        }
        Action::Composer | Action::PickSecond | Action::Submit(_) | Action::Find(_) => {
            nav.pane_action = Some(action)
        }
        Action::Dismiss => {
            if focused(list) {
                ctx.memory_mut(|mem| mem.surrender_focus(list));
            } else if let Some(peer) = editor
                && focused(composer_id(scope, peer))
            {
                ctx.memory_mut(|mem| mem.surrender_focus(composer_id(scope, peer)));
            } else if let Some(peer) = [active, m.secondary, m.primary]
                .into_iter()
                .flatten()
                .find(|&peer| search_open(ctx, scope, peer))
            {
                if let Some(t) = m.timelines.get_mut(&peer) {
                    if t.search.context.is_some() {
                        t.leave_context();
                        ctx.memory_mut(|mem| mem.request_focus(search_id(scope, peer)));
                        return nav;
                    }
                    t.reset_search();
                }
                show_search(ctx, scope, peer, false);
                if m.drafts_ready {
                    ctx.memory_mut(|mem| mem.request_focus(composer_id(scope, peer)));
                }
            } else if m.split_pick {
                m.split_pick = false;
            } else if !m.filter.is_empty() && (!compact || m.primary.is_none()) {
                m.filter.clear();
                m.refilter();
            } else if m.secondary.take().is_none() {
                m.primary = None;
            }
        }
        Action::Previous | Action::Next | Action::First | Action::Last => {
            if let Some(row) = jump(m, action, active) {
                nav.reveal = Some(row);
                if !compact {
                    let peer = m.dialogs[m.filtered[row]].peer;
                    ctx.memory_mut(|mem| mem.request_focus(row_id(scope, peer)));
                }
            }
        }
    }
    nav
}

fn jump(m: &mut Model, action: Action, active: Option<PeerId>) -> Option<usize> {
    let current = active
        .and_then(|peer| m.indices.get(&peer))
        .and_then(|i| m.filtered.binary_search(i).ok());
    let mut row = match action {
        Action::First => 0,
        Action::Last => m.filtered.len().checked_sub(1)?,
        Action::Next => current.map_or(0, |i| i + 1),
        Action::Previous => current?.checked_sub(1)?,
        _ => return None,
    };
    let secondary = m.split_pick || (active.is_some() && active == m.secondary);
    let other = if secondary { m.primary } else { m.secondary };
    if Some(m.dialogs[*m.filtered.get(row)?].peer) == other {
        row = if matches!(action, Action::Last | Action::Previous) {
            row.checked_sub(1)?
        } else {
            row + 1
        };
    }
    let peer = m.dialogs[*m.filtered.get(row)?].peer;
    m.split_pick = secondary;
    open_passive(m, peer);
    Some(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{chats, model::fixture, profile::Settings};
    use oblique_telegram::{AccountId, Command};

    const CTRL: Modifiers = Modifiers::CTRL.plus(Modifiers::COMMAND);
    const CMD: Modifiers = Modifiers::MAC_CMD.plus(Modifiers::COMMAND);

    fn physical(key: Key, modifiers: Modifiers, pressed: bool) -> Event {
        Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        }
    }

    fn batch(key: Key, modifiers: Modifiers, held: &[Key]) -> Vec<Event> {
        let mut events: Vec<_> = held
            .iter()
            .map(|&k| physical(k, Modifiers::NONE, true))
            .collect();
        events.extend([
            Event::ModifiersChanged(modifiers),
            physical(key, modifiers, true),
            physical(key, modifiers, false),
        ]);
        events.extend(held.iter().rev().map(|&k| physical(k, modifiers, false)));
        events.push(Event::ModifiersChanged(Modifiers::NONE));
        events
    }

    fn key(key: Key, modifiers: Modifiers) -> Vec<Event> {
        [true, false]
            .map(|pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            })
            .into()
    }

    fn model() -> Model {
        let mut m = Model::new(Scope {
            account: AccountId(3),
            generation: 4,
        });
        fixture::load(&mut m, 100, 20);
        m.timelines.get_mut(&PeerId(1)).unwrap().passive = true;
        m
    }

    fn draw(ctx: &Context, m: &mut Model, events: Vec<Event>) {
        let input = egui::RawInput {
            focused: true,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1440., 840.),
            )),
            events,
            ..Default::default()
        };
        let mut settings = Settings::default();
        let mut wallpaper = Default::default();
        ctx.run_ui(input, |ui| {
            let palette = settings.theme.palette(false);
            chats::render(ui, m, &mut settings, palette, &mut wallpaper);
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn physical_modifiers_in_the_same_frame_preserve_exact_chat_bindings() {
        use egui::os::OperatingSystem::{Mac, Windows};
        for (os, command, left, right) in [
            (Windows, CTRL, Key::ControlLeft, Key::ControlRight),
            (Mac, CMD, Key::SuperLeft, Key::SuperRight),
        ] {
            let ctx = Context::default();
            ctx.set_os(os);
            let mut m = model();
            let shift = command | Modifiers::SHIFT;
            let alt = command | Modifiers::ALT;
            for (key, mods, held, expected) in [
                (Key::F, command, &[left][..], Action::Search),
                (Key::F, shift, &[Key::ShiftLeft, right], Action::List),
                (Key::F6, shift, &[left, Key::ShiftRight], Action::PickSecond),
                (Key::PageUp, command, &[right], Action::Previous),
                (Key::PageDown, command, &[left], Action::Next),
                (
                    Key::ArrowUp,
                    Modifiers::ALT,
                    &[Key::AltLeft],
                    Action::Previous,
                ),
                (
                    Key::ArrowDown,
                    Modifiers::ALT,
                    &[Key::AltRight],
                    Action::Next,
                ),
                (Key::Home, alt, &[left, Key::AltRight], Action::First),
                (Key::End, alt, &[Key::AltLeft, right], Action::Last),
            ] {
                ctx.run_ui(
                    egui::RawInput {
                        events: batch(key, mods, held),
                        ..Default::default()
                    },
                    |_| assert_eq!(take(&ctx, &m), Some(expected)),
                )
                .drop_without_applying_deltas();
            }
            m.drafts.insert(1, "Черновик".into());
            draw(&ctx, &mut m, batch(Key::F6, command, &[right]));
            assert!(ctx.memory(|mem| mem.has_focus(composer_id(m.scope, PeerId(1)))));
            draw(&ctx, &mut m, batch(Key::Enter, command, &[left]));
            assert!(matches!(m.commands.as_slice(),
                [Command::Send {peer: PeerId(1), text, ..}] if text == "Черновик"));
        }
    }

    #[test]
    fn competing_physical_input_and_repeats_never_authorize_submit() {
        use egui::os::OperatingSystem::{Mac, Windows};
        for (os, command, primary, foreign) in [
            (Windows, CTRL, Key::ControlRight, Key::SuperLeft),
            (Mac, CMD, Key::SuperRight, Key::ControlLeft),
        ] {
            let ctx = Context::default();
            ctx.set_os(os);
            let m = model();
            let check = |events| {
                ctx.run_ui(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        ui.memory_mut(|mem| mem.request_focus(composer_id(m.scope, PeerId(1))));
                        assert_eq!(take(&ctx, &m), None);
                        assert!(!ui.input(|i| i.key_pressed(Key::Enter)));
                    },
                )
                .drop_without_applying_deltas();
            };
            for other in [
                key(foreign, Modifiers::NONE),
                key(Key::AltRight, Modifiers::NONE),
                key(Key::ShiftLeft, Modifiers::NONE),
                key(Key::F, command),
                vec![Event::Ime(ImeEvent::Commit("字".into()))],
                vec![Event::Paste("текст".into())],
                vec![Event::PointerButton {
                    pos: egui::Pos2::ZERO,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: command,
                }],
            ] {
                check([batch(Key::Enter, command, &[primary]), other].concat());
            }
            // egui derives repeats from keys still held across frames.
            check(vec![physical(Key::Enter, command, true), Event::Cut]);
            check(batch(Key::Enter, command, &[primary]));
        }
    }

    #[test]
    fn command_enter_uses_only_the_visible_focused_composer_and_preserves_other_drafts() {
        for command in [CTRL, CMD] {
            let ctx = Context::default();
            let mut m = model();
            let other = PeerId(2);
            m.split_pick = true;
            m.open(other);
            fixture::populate(&mut m, other, 15);
            m.timelines.get_mut(&other).unwrap().passive = true;
            m.commands.clear();
            m.drafts.insert(1, "Первый".into());
            m.drafts.insert(2, "Второй".into());
            draw(&ctx, &mut m, key(Key::Enter, command));
            assert!(m.commands.is_empty());
            draw(&ctx, &mut m, key(Key::F6, command));
            draw(&ctx, &mut m, key(Key::F6, command));
            assert!(ctx.memory(|mem| mem.has_focus(composer_id(m.scope, other))));
            draw(&ctx, &mut m, key(Key::Enter, command));
            draw(&ctx, &mut m, key(Key::Enter, command));
            assert!(
                matches!(m.commands.as_slice(), [Command::Send {peer, text, ..}] if *peer == other && text == "Второй")
            );
            assert_eq!(m.drafts[&1], "Первый");
            assert_eq!(m.drafts[&2], "Второй");
        }
    }

    #[test]
    fn compose_shortcut_never_sends_an_ime_candidate_or_skips_confirmation() {
        let mut m = model();
        let ctx = Context::default();
        let first = PeerId(1);
        m.drafts.insert(1, "Черновик".into());
        draw(&ctx, &mut m, key(Key::F6, CMD));
        draw(
            &ctx,
            &mut m,
            vec![Event::Ime(ImeEvent::Preedit {
                text: "あ".into(),
                active_range_chars: None,
            })],
        );
        draw(&ctx, &mut m, key(Key::Enter, CMD));
        let mut input = key(Key::Enter, CMD);
        input.push(Event::Ime(ImeEvent::Commit("あ".into())));
        draw(&ctx, &mut m, input);
        draw(&ctx, &mut m, key(Key::Enter, Modifiers::NONE));
        assert!(
            m.commands
                .iter()
                .all(|cmd| !matches!(cmd, Command::Send { .. }))
        );
        m.commands.clear();
        m.update_composer(&ctx, first, "пароль: А3бв".into());
        draw(&ctx, &mut m, key(Key::Enter, CMD));
        assert!(m.commands.is_empty() && m.guard.pending.is_some());
    }

    #[test]
    fn exact_bindings_leave_text_shortcuts_and_mutations_alone() {
        for command in [CTRL, CMD] {
            assert_eq!(binding(Key::F, command, false), Some(Action::Search));
            assert_eq!(
                binding(Key::F, command | Modifiers::SHIFT, false),
                Some(Action::List)
            );
            assert_eq!(binding(Key::PageDown, command, true), Some(Action::Next));
            assert_eq!(
                binding(Key::Home, command | Modifiers::ALT, false),
                Some(Action::First)
            );
            assert_eq!(binding(Key::F, command | Modifiers::ALT, false), None);
            assert_eq!(
                binding(Key::PageUp, command | Modifiers::SHIFT, false),
                None
            );
            for key in [
                Key::Enter,
                Key::Space,
                Key::Tab,
                Key::L,
                Key::R,
                Key::Delete,
                Key::Backspace,
            ] {
                assert_eq!(binding(key, command, false), None);
                assert_eq!(binding(key, Modifiers::NONE, false), None);
            }
        }
        assert_eq!(binding(Key::F, CMD | Modifiers::CTRL, false), None);
        assert_eq!(binding(Key::Escape, Modifiers::NONE, true), None);
        assert_eq!(binding(Key::Escape, Modifiers::SHIFT, false), None);
    }

    #[test]
    fn filtered_navigation_reveals_the_target_and_preserves_passive_history() {
        let ctx = Context::default();
        let mut m = model();
        m.filter = "Группа".into();
        m.refilter();
        let first = m.dialogs[m.filtered[0]].peer;
        let last = m.dialogs[*m.filtered.last().unwrap()].peer;
        draw(&ctx, &mut m, vec![]);
        draw(&ctx, &mut m, key(Key::End, CMD | Modifiers::ALT));
        assert_eq!(m.primary, Some(last));
        assert!(ctx.memory(|mem| mem.has_focus(row_id(m.scope, last))));
        assert!(ctx.read_response(row_id(m.scope, last)).is_some());
        assert!(matches!(m.commands.as_slice(), [Command::History { peer, .. }] if *peer == last));
        m.commands.clear();
        fixture::populate(&mut m, last, 15);
        draw(&ctx, &mut m, key(Key::ArrowDown, Modifiers::ALT));
        assert_eq!(m.primary, Some(last));
        assert!(m.timelines[&last].passive && m.commands.is_empty());
        draw(&ctx, &mut m, key(Key::Home, CTRL | Modifiers::ALT));
        assert_eq!(m.primary, Some(first));
        m.filter = "нет результата".into();
        m.refilter();
        m.commands.clear();
        draw(&ctx, &mut m, key(Key::PageDown, CTRL));
        assert!(m.commands.is_empty());
        assert_eq!(m.primary, Some(first));
    }

    #[test]
    fn split_fields_receive_search_focus_and_escape_one_layer_at_a_time() {
        let ctx = Context::default();
        let mut m = model();
        let one = PeerId(1);
        let two = PeerId(2);
        m.drafts.insert(1, "👋 123".into());
        draw(&ctx, &mut m, key(Key::F6, CTRL | Modifiers::SHIFT));
        assert!(m.split_pick);
        draw(&ctx, &mut m, key(Key::PageDown, CTRL));
        assert_eq!((m.primary, m.secondary), (Some(one), Some(two)));
        assert!(m.timelines[&two].passive);
        fixture::populate(&mut m, two, 15);
        m.commands.clear();
        draw(&ctx, &mut m, key(Key::F6, CTRL));
        assert!(ctx.memory(|mem| mem.has_focus(composer_id(m.scope, one))));
        draw(&ctx, &mut m, key(Key::F6, CTRL));
        assert!(ctx.memory(|mem| mem.has_focus(composer_id(m.scope, two))));
        draw(&ctx, &mut m, key(Key::ArrowDown, Modifiers::ALT));
        draw(&ctx, &mut m, key(Key::PageUp, CTRL));
        assert_eq!((m.primary, m.secondary), (Some(one), Some(two)));
        draw(&ctx, &mut m, key(Key::F, CMD));
        assert!(ctx.memory(|mem| mem.has_focus(search_id(m.scope, two))));
        assert!(!search_open(&ctx, m.scope, one));
        draw(&ctx, &mut m, key(Key::Escape, Modifiers::NONE));
        assert!(!search_open(&ctx, m.scope, two));
        assert!(ctx.memory(|mem| mem.has_focus(composer_id(m.scope, two))));
        draw(&ctx, &mut m, key(Key::Escape, Modifiers::NONE));
        assert!(ctx.memory(|mem| mem.focused().is_none()));
        assert_eq!(m.secondary, Some(two));
        draw(&ctx, &mut m, key(Key::Escape, Modifiers::NONE));
        assert_eq!((m.primary, m.secondary), (Some(one), None));
        draw(&ctx, &mut m, key(Key::F, CMD | Modifiers::SHIFT));
        assert!(ctx.memory(|mem| mem.has_focus(list_id(m.scope))));
        assert!(m.commands.is_empty());
        assert_eq!(m.drafts[&1], "👋 123");
    }

    #[test]
    fn filter_focus_with_no_selection_and_disabled_drafts_stay_scoped() {
        let ctx = Context::default();
        let mut m = model();
        let peer = m.primary.take().unwrap();
        draw(&ctx, &mut m, key(Key::F, CTRL));
        assert!(ctx.memory(|mem| mem.has_focus(list_id(m.scope))));
        draw(&ctx, &mut m, key(Key::Escape, Modifiers::NONE));
        draw(&ctx, &mut m, key(Key::PageDown, CTRL));
        assert_eq!(m.primary, Some(peer));
        m.drafts_ready = false;
        draw(&ctx, &mut m, key(Key::F6, CMD));
        assert!(!ctx.memory(|mem| mem.has_focus(composer_id(m.scope, peer))));
        draw(&ctx, &mut m, key(Key::F, CMD));
        assert!(search_open(&ctx, m.scope, peer));
        m.scope.generation += 1;
        assert!(!search_open(&ctx, m.scope, peer));
        m.auth = Auth::Offline;
        draw(&ctx, &mut m, key(Key::PageDown, CTRL));
        assert_eq!(m.primary, Some(peer));
        assert!(m.commands.is_empty());
    }

    #[test]
    fn modified_enter_cannot_become_a_click_on_a_focused_button() {
        for command in [CTRL, CMD] {
            let ctx = Context::default();
            let m = model();
            let mut clicked = false;
            let mut draw_button = |events| {
                ctx.run_ui(
                    egui::RawInput {
                        focused: true,
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        assert!(take(&ctx, &m).is_none());
                        let button = ui.button("Отправить");
                        button.request_focus();
                        clicked |= button.clicked();
                    },
                )
                .drop_without_applying_deltas();
                clicked
            };
            assert!(!draw_button(Vec::new()));
            assert!(!draw_button(key(Key::Enter, command)));
            let mut mixed = key(Key::Enter, command);
            mixed.push(Event::Ime(ImeEvent::Commit("あ".into())));
            assert!(!draw_button(mixed));
            assert!(draw_button(key(Key::Enter, Modifiers::NONE)));
        }
    }

    #[test]
    fn mac_caret_press_interrupts_preedit_without_an_explicit_commit() {
        let ctx = Context::default();
        ctx.set_os(egui::os::OperatingSystem::Mac);
        let mut m = model();
        let list = list_id(m.scope);
        draw(&ctx, &mut m, key(Key::F, CMD | Modifiers::SHIFT));
        draw(
            &ctx,
            &mut m,
            vec![Event::Ime(ImeEvent::Preedit {
                text: "あ".into(),
                active_range_chars: None,
            })],
        );
        let pos = ctx.read_response(list).unwrap().interact_rect.center();
        draw(&ctx, &mut m, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            draw(
                &ctx,
                &mut m,
                vec![Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
        assert!(ctx.memory(|mem| mem.has_focus(list)));
        draw(&ctx, &mut m, key(Key::F, CMD));
        assert!(search_open(&ctx, m.scope, PeerId(1)));
        assert!(m.commands.is_empty());
    }

    #[test]
    fn never_route_through_an_ime_popup_modal_or_inactive_window() {
        // Native macOS interprets Control-F as cursor-right. Its Command
        // shortcut sets mac_cmd and command, never ctrl and command.
        for (os, command) in [
            (egui::os::OperatingSystem::Mac, CMD),
            (egui::os::OperatingSystem::Windows, CTRL),
        ] {
            check_ime(os, command);
        }
    }

    fn check_ime(os: egui::os::OperatingSystem, command: Modifiers) {
        let ctx = Context::default();
        ctx.set_os(os);
        let mut m = model();
        let list = list_id(m.scope);
        draw(&ctx, &mut m, key(Key::F, command | Modifiers::SHIFT));
        draw(
            &ctx,
            &mut m,
            vec![Event::Ime(ImeEvent::Preedit {
                text: "あ".into(),
                active_range_chars: None,
            })],
        );
        draw(&ctx, &mut m, key(Key::F, command));
        draw(&ctx, &mut m, key(Key::Escape, Modifiers::NONE));
        assert!(ctx.memory(|mem| mem.has_focus(list)));
        let mut commit = key(Key::F6, command);
        commit.push(Event::Ime(ImeEvent::Commit("あ".into())));
        draw(&ctx, &mut m, commit);
        assert!(ctx.memory(|mem| mem.has_focus(list)));
        assert_eq!(m.filter, "あ");
        let row = &m.timelines[&PeerId(1)].rows[1];
        m.change = crate::actions::Change::new(m.scope, row, crate::actions::Operation::Edit);
        draw(&ctx, &mut m, key(Key::F, command));
        assert!(ctx.memory(|mem| mem.has_focus(list)));
        m.change = None;
        let popup = Id::unique("test-popup");
        egui::Popup::open_id(&ctx, popup);
        draw(&ctx, &mut m, key(Key::F, command));
        assert!(!search_open(&ctx, m.scope, PeerId(1)));
        egui::Popup::close_id(&ctx, popup);
        ctx.run_ui(
            egui::RawInput {
                focused: false,
                events: key(Key::F, command),
                ..Default::default()
            },
            |_| assert!(take(&ctx, &m).is_none()),
        )
        .drop_without_applying_deltas();
        assert!(m.commands.is_empty());
    }
}
