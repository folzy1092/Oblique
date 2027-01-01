//! In-window chat navigation. Only the authorized chat page calls this module.
//! No global hooks or raw key logging. Submission requires a visible, focused composer.
use crate::model::{Find, Model};
use eframe::egui::{self, Context, Event, Id, ImeEvent, Key, Modifiers, Ui};
use oblique_telegram::{PeerId, Scope};

pub mod enter;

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

/// Whether a key which presses buttons is down. A focus given back meanwhile
/// would let its repeats press the button which gets it.
pub fn held(ctx: &Context) -> bool {
    ctx.input(|i| i.key_down(Key::Enter) || i.key_down(Key::Space))
}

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
    Folder { archived: bool },
    Tab { next: bool },
    Pinned(usize),
    Composer,
    Compose(PeerId, Compose),
    Find(PeerId, SearchKey),
    PickSecond,
    Dismiss,
    Previous,
    Next,
    First,
    Last,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Compose {
    Submit,
    Silent,
    TogglePreview,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum SearchKey {
    Start,
    Older,
    Newer,
}

fn command_modifier(mods: Modifiers) -> Modifiers {
    Modifiers::COMMAND
        | if mods.mac_cmd {
            Modifiers::MAC_CMD
        } else {
            Modifiers::CTRL
        }
}

fn search_binding(key: Key, mods: Modifiers) -> Option<SearchKey> {
    let command = command_modifier(mods);
    match key {
        Key::Enter if mods.is_none() => Some(SearchKey::Start),
        Key::G if mods == command => Some(SearchKey::Older),
        Key::G if mods == (command | Modifiers::SHIFT) => Some(SearchKey::Newer),
        _ => None,
    }
}

/// Mod+Enter in a question which sends something: for every press whether it is
/// without a sound. Nothing else hears of the key, because it would also press
/// what has the focus. One which is held does not count.
pub fn sends(ctx: &Context) -> Vec<bool> {
    let mut presses = vec![];
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            let Event::Key {
                key,
                modifiers,
                pressed: true,
                repeat,
                ..
            } = *event
            else {
                return true;
            };
            let silent = match compose_binding(key, modifiers) {
                Some(Compose::Submit) => false,
                Some(Compose::Silent) => true,
                _ => return true,
            };
            presses.extend((!repeat).then_some(silent));
            false
        });
    });
    presses
}

fn compose_binding(key: Key, mods: Modifiers) -> Option<Compose> {
    let command = command_modifier(mods);
    match key {
        Key::Enter if mods == command => Some(Compose::Submit),
        Key::Enter if mods == (command | Modifiers::SHIFT) => Some(Compose::Silent),
        Key::P if mods == (command | Modifiers::SHIFT) => Some(Compose::TogglePreview),
        _ => None,
    }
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
        Key::A if mods.matches_exact(command | Modifiers::SHIFT) => {
            Action::Folder { archived: true }
        }
        Key::M if mods.matches_exact(command | Modifiers::SHIFT) => {
            Action::Folder { archived: false }
        }
        Key::F6 if mods.matches_exact(command) => Action::Composer,
        Key::F6 if mods.matches_exact(command | Modifiers::SHIFT) => Action::PickSecond,
        Key::Escape if mods.is_none() => Action::Dismiss,
        Key::PageUp if mods.matches_exact(command) => Action::Previous,
        Key::PageDown if mods.matches_exact(command) => Action::Next,
        Key::ArrowUp if mods.matches_exact(command | Modifiers::SHIFT) => {
            Action::Tab { next: false }
        }
        Key::ArrowDown if mods.matches_exact(command | Modifiers::SHIFT) => {
            Action::Tab { next: true }
        }
        Key::ArrowUp if mods == Modifiers::ALT => Action::Previous,
        Key::ArrowDown if mods == Modifiers::ALT => Action::Next,
        Key::Home if mods.matches_exact(command | Modifiers::ALT) => Action::First,
        Key::End if mods.matches_exact(command | Modifiers::ALT) => Action::Last,
        // Plain Mod+digit belongs to the opt-in account selector.
        _ if mods == (command_modifier(mods) | Modifiers::ALT) => {
            let slot = [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
                Key::Num7,
                Key::Num8,
            ]
            .iter()
            .position(|&digit| key == digit)?;
            Action::Pinned(slot)
        }
        _ => return None,
    };
    (!repeat || matches!(action, Action::Next | Action::Previous)).then_some(action)
}

fn take(ctx: &Context, m: &Model) -> Option<Action> {
    if !m.shows_chats() {
        return None;
    }
    let overlay = m.forward.is_some()
        || m.shot.is_some()
        || m.change.is_some()
        || m.guard.pending.is_some()
        || m.removal.as_ref().is_some_and(|r| r.visible())
        || m.deletion.as_ref().is_some_and(|d| d.visible())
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
    let free = !overlay && owner.is_none() && ctx.input(crate::chats::active_window);
    if let Some(peer) = enter::take(ctx, m, free) {
        return Some(Action::Compose(peer, Compose::Submit));
    }
    let mac = ctx.os().is_mac();
    let asks = m.forward.as_ref().is_some_and(|f| f.asks());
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
            // The question before a forward takes its own one with `sends`.
            if pressed.is_some() && !asks {
                input.events.retain(|event| {
                    !matches!(event,
                    Event::Key { key, modifiers, pressed: true, .. }
                        if *key == Key::Enter && compose_binding(*key, *modifiers).is_some())
                });
            }
            return None;
        }
        let (i, key, mods, repeat) = pressed?;
        // Keep Enter in the editor. Even a command chord is a send request
        // only in the exact composer which received it. Re-check visibility
        // after the resizable list has determined this frame's split geometry.
        if let Some(search) = search_binding(key, mods)
            && let Some(peer) = [m.primary, m.secondary]
                .into_iter()
                .flatten()
                .find(|&peer| focus == Some(search_id(m.scope, peer)))
        {
            return Some((i, (!repeat).then_some(Action::Find(peer, search))));
        }
        if let Some(action) = compose_binding(key, mods) {
            let peer = [m.primary, m.secondary]
                .into_iter()
                .flatten()
                .find(|&peer| focus == Some(composer_id(m.scope, peer)));
            if peer.is_none() && action == Compose::TogglePreview {
                return None;
            }
            return Some((
                i,
                peer.filter(|_| !repeat).map(|p| Action::Compose(p, action)),
            ));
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
        // Consume repeated or unfocused composer chords without activating any widget.
        ctx.input_mut(|input| input.events.remove(i));
        return None;
    };
    // In particular, Option+Up/Down moves by paragraph on macOS. Keep
    // folder navigation and selection chords out of every text editor,
    // including the dialog filter and the message search. An empty filter has
    // no text to select, and the keys which open the list put the focus there.
    let idle = matches!(action, Action::Tab { .. })
        && focus == Some(list_id(m.scope))
        && m.filter.is_empty();
    if matches!(
        action,
        Action::Previous
            | Action::Next
            | Action::First
            | Action::Last
            | Action::Folder { .. }
            | Action::Tab { .. }
            | Action::Pinned(_)
    ) && focus.is_some_and(|id| egui::TextEdit::load_state(ctx, id).is_some())
        && m.lent_focus.is_none()
        && !idle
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

/// Whoever opens a chat with the mouse goes on writing at once. A finger may
/// only want to read, and a keyboard on the screen would cover the text.
pub fn open_by_pointer(ctx: &Context, m: &mut Model, peer: PeerId) {
    m.open(peer);
    let touch = ctx.input(|i| i.events.iter().any(|e| matches!(e, Event::Touch { .. })));
    m.take_focus = (!touch).then_some(peer);
}

/// Runs right after the composer, which gives the focus up at every click
/// outside of it. A message search which is still open comes first.
pub fn settle_focus(ui: &Ui, m: &mut Model, peer: PeerId) {
    if m.take_focus != Some(peer) {
        return;
    }
    m.take_focus = None;
    if ui.is_enabled() {
        let search = search_open(ui.ctx(), m.scope, peer);
        let id = if search { search_id } else { composer_id }(m.scope, peer);
        ui.memory_mut(|mem| mem.request_focus(id));
        m.lent_focus = (!search).then_some(peer);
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
        if let Some(Action::Find(peer, key)) = self.pane_action {
            if (peer == primary || split && Some(peer) == m.secondary)
                && !m.split_pick
                && m.details.is_none()
                && search_open(ctx, m.scope, peer)
                && ctx.memory(|mem| mem.has_focus(search_id(m.scope, peer)))
                && let Some(t) = m.timelines.get(&peer)
            {
                // Older/newer mirror the visible result-page controls.
                // Never leave a context view or start a search with Mod+G.
                if key != SearchKey::Start && (!t.search.shown || t.search.context.is_some()) {
                    return;
                }
                m.find(
                    peer,
                    match key {
                        SearchKey::Start => Find::First,
                        SearchKey::Older => Find::Older,
                        SearchKey::Newer => Find::Newer,
                    },
                );
            }
        } else if let Some(Action::Compose(peer, action)) = self.pane_action {
            if (peer == primary || (split && Some(peer) == m.secondary))
                && m.drafts_ready
                && !m.group_unavailable(peer)
                && m.details.is_none()
                && !m.split_pick
                && !search_open(ctx, m.scope, peer)
                && m.timelines.contains_key(&peer)
                && m.dialog(peer).is_some()
                && ctx.memory(|mem| mem.has_focus(composer_id(m.scope, peer)))
            {
                match action {
                    Compose::Submit => m.request_send(peer),
                    Compose::Silent => m.send_silently(peer),
                    Compose::TogglePreview => {
                        let mut options = m.send_options(peer);
                        options.no_webpage = !options.no_webpage;
                        m.set_send_options(peer, options);
                    }
                }
            }
        } else if split && self.pane_action == Some(Action::PickSecond) {
            m.split_pick = !m.split_pick;
            if m.global_search.is_open() {
                // The list and its rows are not there.
                focus_search(ctx, m);
            } else {
                ctx.memory_mut(|mem| mem.request_focus(row_id(m.scope, primary)));
            }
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
    if std::mem::take(&mut m.find_chat) {
        focus_search(ctx, m);
    }
    // Revocation removes the editor even when it had focus. Do not keep
    // an invisible search layer that consumes the next Escape.
    for peer in [m.primary, m.secondary].into_iter().flatten() {
        if m.group_unavailable(peer) && search_open(ctx, m.scope, peer) {
            show_search(ctx, m.scope, peer, false);
            ctx.memory_mut(|mem| mem.surrender_focus(search_id(m.scope, peer)));
        }
    }
    // A click on a chat is no wish to move inside of its empty field. The
    // keys of the list go on until somebody writes there or leaves it.
    m.lent_focus = m.lent_focus.filter(|&peer| {
        m.composer(peer).is_empty() && ctx.memory(|mem| mem.has_focus(composer_id(m.scope, peer)))
    });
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
    // A row of the list or a found message can have led to the second chat.
    let found = m.global_search.led;
    let led = |peer: &PeerId| found == Some(*peer) || focused(row_id(scope, *peer));
    let active = editor.or(m.secondary.filter(led)).or(m.primary);
    match action {
        Action::Search => {
            if let Some(peer) = active {
                if !m.group_unavailable(peer) {
                    show_search(ctx, scope, peer, true);
                }
            } else {
                focus_search(ctx, m);
            }
        }
        Action::List => {
            if !compact || m.primary.is_none() {
                focus_search(ctx, m);
            }
        }
        Action::Folder { archived } => {
            if m.details.is_none() {
                m.select_folder(archived);
                ctx.memory_mut(|mem| mem.request_focus(list));
            }
        }
        Action::Tab { next } => {
            // The tabs are on the screen only together with the list.
            let list = !m.global_search.is_open() && (!compact || m.primary.is_none());
            if m.details.is_none() && list {
                m.near_folder(next);
            }
        }
        Action::Composer | Action::PickSecond | Action::Compose(..) | Action::Find(..) => {
            nav.pane_action = Some(action)
        }
        Action::Dismiss => {
            use crate::chats::global_search::{dismiss, query_id, result_id};
            let mut results = m.global_search.rows.iter();
            let inside = focused(query_id()) || results.any(|row| focused(result_id(row.key)));
            if m.global_search.is_open() && (m.primary.is_none() || inside) {
                dismiss(m);
            } else if focused(list) {
                ctx.memory_mut(|mem| mem.surrender_focus(list));
            } else if let Some(peer) = editor
                && focused(composer_id(scope, peer))
            {
                ctx.memory_mut(|mem| mem.surrender_focus(composer_id(scope, peer)));
            } else if let Some(t) = [active, m.secondary, m.primary]
                .into_iter()
                .flatten()
                .find(|peer| m.timelines.get(peer).is_some_and(|t| t.search.answered()))
                .and_then(|peer| m.timelines.get_mut(&peer))
            {
                // It lies above the results of a search, if there are any.
                t.leave_context();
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
        Action::Previous | Action::Next | Action::First | Action::Last | Action::Pinned(_) => {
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

/// The field above the list, or the one of the search which stands in its place.
fn focus_search(ctx: &Context, m: &mut Model) {
    if m.global_search.is_open() {
        m.global_search.open();
    } else {
        ctx.memory_mut(|mem| mem.request_focus(list_id(m.scope)));
    }
}

fn jump(m: &mut Model, action: Action, active: Option<PeerId>) -> Option<usize> {
    let current = active
        .and_then(|peer| m.indices.get(&peer))
        .and_then(|i| m.filtered_position(*i));
    let mut row = match action {
        // Model::reorder keeps pinned dialogs first and filtering preserves
        // that order. Resolve against this frame, including live unpins.
        Action::Pinned(slot)
            if m.details.is_none()
                && m.custom_folder_pinned(m.dialogs[*m.filtered.get(slot)?].peer) =>
        {
            slot
        }
        Action::First => 0,
        Action::Last => m.filtered.len().checked_sub(1)?,
        Action::Next => current.map_or(0, |i| i + 1),
        Action::Previous => current?.checked_sub(1)?,
        _ => return None,
    };
    let secondary = m.split_pick || (active.is_some() && active == m.secondary);
    let other = if secondary { m.primary } else { m.secondary };
    if Some(m.dialogs[*m.filtered.get(row)?].peer) == other {
        // A numbered shortcut must never substitute the adjacent chat.
        if matches!(action, Action::Pinned(_)) {
            return None;
        }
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
    use oblique_telegram::{AccountId, Auth, Command};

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
        // The side panel reads the details of every chat it shows.
        let mut settings = Settings {
            profile: false,
            // The other choice has its own tests next to its code.
            enter_sends: false,
            ..Default::default()
        };
        let mut wallpaper = Default::default();
        ctx.run_ui(input, |ui| {
            let palette = settings.theme.palette(false);
            chats::render(ui, m, &mut settings, palette, &mut wallpaper);
        })
        .drop_without_applying_deltas();
        // The details of a person ask for the contact list by themselves.
        m.commands
            .retain(|c| !matches!(c, Command::Contacts { .. }));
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
                (Key::ArrowDown, shift, &[left], Action::Tab { next: true }),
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
    fn send_options_follow_only_the_focused_split_draft() {
        use egui::os::OperatingSystem::{Mac, Windows};
        for (os, command, primary) in [
            (Windows, CTRL, Key::ControlLeft),
            (Mac, CMD, Key::SuperLeft),
        ] {
            let ctx = Context::default();
            ctx.set_os(os);
            let mut m = model();
            let first = PeerId(1);
            let other = PeerId(2);
            m.split_pick = true;
            m.open(other);
            fixture::populate(&mut m, other, 3);
            m.timelines.get_mut(&other).unwrap().passive = true;
            m.commands.clear();
            m.drafts.insert(first.0, "Первый".into());
            m.drafts.insert(other.0, "https://example.test".into());
            let chord = |k| batch(k, command | Modifiers::SHIFT, &[primary, Key::ShiftRight]);
            draw(&ctx, &mut m, chord(Key::P));
            draw(&ctx, &mut m, chord(Key::Enter));
            assert_eq!(m.send_options(first), Default::default());
            assert!(m.commands.is_empty());

            for _ in 0..2 {
                draw(&ctx, &mut m, key(Key::F6, command));
            }
            for expected in [true, false, true] {
                draw(&ctx, &mut m, chord(Key::P));
                assert_eq!(m.send_options(other).no_webpage, expected);
                assert!(ctx.memory(|mem| mem.has_focus(composer_id(m.scope, other))));
            }
            assert!(m.commands.is_empty());
            draw(&ctx, &mut m, chord(Key::Enter));
            assert!(matches!(m.commands.as_slice(),
                [Command::Send {peer, options, ..}] if *peer == other && options.silent && options.no_webpage));
            assert_eq!(m.send_options(first), Default::default());
            assert_eq!(m.composer(first), "Первый");
        }
    }

    #[test]
    fn silent_send_and_preview_obey_ime_and_confirmation_guards() {
        let ctx = Context::default();
        let mut m = model();
        let peer = PeerId(1);
        let shift = CTRL | Modifiers::SHIFT;
        m.drafts.insert(peer.0, "Черновик".into());
        draw(&ctx, &mut m, key(Key::F6, CTRL));
        for k in [Key::P, Key::Enter] {
            let mut events = key(k, shift);
            events.push(Event::Ime(ImeEvent::Commit("あ".into())));
            draw(&ctx, &mut m, events);
        }
        assert!(m.send_requested.is_empty());
        assert_eq!(m.send_options(peer), Default::default());
        m.commands.clear();
        m.update_composer(&ctx, peer, "пароль: А3бв".into());
        draw(&ctx, &mut m, key(Key::Enter, shift));
        assert!(m.commands.is_empty() && m.guard.pending.is_some());
        draw(&ctx, &mut m, key(Key::P, shift));
        draw(&ctx, &mut m, key(Key::Enter, shift));
        assert!(m.commands.is_empty() && m.guard.pending.is_some());
        assert!(!m.send_options(peer).no_webpage);
        m.confirm_send();
        assert!(matches!(m.commands.as_slice(),
            [Command::Send { options, .. }] if options.silent && !options.no_webpage));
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
    fn pinned_shortcuts_follow_visible_order_and_do_not_shadow_account_keys() {
        use egui::os::OperatingSystem::{Mac, Windows};
        use oblique_telegram::Event as Network;
        for (os, command, primary) in [
            (Windows, CTRL, Key::ControlLeft),
            (Mac, CMD, Key::SuperLeft),
        ] {
            let ctx = Context::default();
            ctx.set_os(os);
            let mut m = model();
            let mods = command | Modifiers::ALT;
            let chord = |digit| batch(digit, mods, &[primary, Key::AltLeft]);
            let pin = |id, pinned| Network::DialogPinned {
                peer: PeerId(id),
                pinned,
            };
            // The newest pin is the first one.
            for id in [17].into_iter().chain((1..=8).rev()) {
                m.ingest(m.scope, pin(id, true));
            }
            m.drafts.insert(1, "Черновик".into());
            for (slot, digit) in [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
                Key::Num7,
                Key::Num8,
            ]
            .into_iter()
            .enumerate()
            {
                assert_eq!(binding(digit, command, false), None);
                assert_eq!(binding(digit, mods | Modifiers::SHIFT, false), None);
                assert_eq!(binding(digit, mods, true), None);
                draw(&ctx, &mut m, chord(digit));
                let expected = PeerId(slot as i64 + 1);
                assert_eq!(m.primary, Some(expected));
                assert!(ctx.memory(|mem| mem.has_focus(row_id(m.scope, expected))));
                if slot != 0 {
                    assert!(
                        matches!(m.commands.as_slice(), [Command::History{peer, ..}] if *peer == expected)
                    );
                    m.commands.clear();
                    fixture::populate(&mut m, expected, 3);
                }
                assert!(m.timelines[&expected].passive);
            }
            assert_eq!(binding(Key::Num9, mods, false), None);
            m.ingest(m.scope, pin(2, false));
            draw(&ctx, &mut m, chord(Key::Num2));
            assert_eq!(m.primary, Some(PeerId(3)));
            // The first non-pinned row cannot become a numbered target.
            draw(&ctx, &mut m, chord(Key::Num8));
            assert_eq!(m.primary, Some(PeerId(3)));
            m.filter = "Кирилл".into();
            m.refilter();
            draw(&ctx, &mut m, chord(Key::Num1));
            assert_eq!(m.primary, Some(PeerId(4)));
            assert_eq!(m.composer(PeerId(1)), "Черновик");
            assert!(m.commands.is_empty());
            m.filter.clear();
            m.select_folder(true);
            draw(&ctx, &mut m, chord(Key::Num1));
            assert_eq!(m.primary, Some(PeerId(17)));
            assert!(matches!(
                m.commands.as_slice(),
                [Command::History {
                    peer: PeerId(17),
                    ..
                }]
            ));
        }
    }

    #[test]
    fn pinned_shortcuts_preserve_the_other_pane_and_ignore_text_input() {
        let ctx = Context::default();
        let mut m = model();
        for peer in [PeerId(3), PeerId(2), PeerId(1)] {
            m.ingest(
                m.scope,
                oblique_telegram::Event::DialogPinned { peer, pinned: true },
            );
        }
        let chord = |digit| key(digit, CTRL | Modifiers::ALT);
        draw(&ctx, &mut m, key(Key::F6, CTRL));
        draw(&ctx, &mut m, chord(Key::Num2));
        assert_eq!(m.primary, Some(PeerId(1)));
        draw(&ctx, &mut m, key(Key::Escape, Modifiers::NONE));
        let mut mixed = chord(Key::Num2);
        mixed.push(Event::Text("@".into()));
        draw(&ctx, &mut m, mixed);
        assert_eq!(m.primary, Some(PeerId(1)));
        draw(&ctx, &mut m, key(Key::F6, CTRL | Modifiers::SHIFT));
        assert!(m.split_pick);
        draw(&ctx, &mut m, chord(Key::Num1));
        assert!(m.split_pick && m.secondary.is_none() && m.commands.is_empty());
        draw(&ctx, &mut m, chord(Key::Num2));
        assert_eq!((m.primary, m.secondary), (Some(PeerId(1)), Some(PeerId(2))));
        m.commands.clear();
        draw(&ctx, &mut m, chord(Key::Num1));
        assert_eq!(m.secondary, Some(PeerId(2)));
        assert!(m.commands.is_empty());
        draw(&ctx, &mut m, chord(Key::Num3));
        assert_eq!((m.primary, m.secondary), (Some(PeerId(1)), Some(PeerId(3))));
        assert!(matches!(
            m.commands.as_slice(),
            [Command::History {
                peer: PeerId(3),
                ..
            }]
        ));
    }

    #[test]
    fn folder_shortcuts_preserve_drafts_and_filters_and_ignore_editors() {
        use egui::os::OperatingSystem::{Mac, Windows};
        for (os, command, primary) in [
            (Windows, CTRL, Key::ControlLeft),
            (Mac, CMD, Key::SuperLeft),
        ] {
            let ctx = Context::default();
            ctx.set_os(os);
            let mut m = model();
            m.filter = "Группа".into();
            m.refilter();
            m.set_dialog_filter(crate::model::DialogFilter::Unread);
            let first = PeerId(1);
            let second = PeerId(2);
            m.split_pick = true;
            open_passive(&mut m, second);
            fixture::populate(&mut m, second, 3);
            m.commands.clear();
            m.drafts.insert(first.0, "Первый".into());
            m.drafts.insert(second.0, "Второй".into());
            let shift = command | Modifiers::SHIFT;
            let chord = |k| batch(k, shift, &[primary, Key::ShiftRight]);
            draw(&ctx, &mut m, key(Key::F6, command));
            draw(&ctx, &mut m, chord(Key::A));
            assert_eq!((m.primary, m.secondary), (Some(first), Some(second)));
            assert!(!m.archived);
            draw(&ctx, &mut m, key(Key::Escape, Modifiers::NONE));
            draw(&ctx, &mut m, chord(Key::A));
            assert!(m.archived && m.primary.is_none() && m.secondary.is_none());
            assert!(ctx.memory(|mem| mem.has_focus(list_id(m.scope))));
            assert!(!m.filtered.is_empty());
            assert!(m.filtered.iter().all(|&i| m.dialogs[i].archived));
            // Leaving the editor is deliberate even when already in the list.
            draw(&ctx, &mut m, chord(Key::M));
            assert!(m.archived);
            draw(&ctx, &mut m, key(Key::Escape, Modifiers::NONE));
            draw(&ctx, &mut m, chord(Key::M));
            assert!(!m.archived && ctx.memory(|mem| mem.has_focus(list_id(m.scope))));
            assert_eq!(m.filter, "Группа");
            assert_eq!(m.dialog_filter(), crate::model::DialogFilter::Unread);
            assert_eq!(m.composer(first), "Первый");
            assert_eq!(m.composer(second), "Второй");
            assert!(m.commands.is_empty());
        }
    }

    #[test]
    fn opening_the_archive_requests_only_its_first_page_and_never_retries_a_denial() {
        use oblique_telegram::{Event as Network, Failure};
        let ctx = Context::default();
        let mut m = Model::new(model().scope);
        m.auth = Auth::Authorized;
        let shift = CTRL | Modifiers::SHIFT;
        assert_eq!(binding(Key::A, shift, true), None);
        assert_eq!(binding(Key::A, CTRL, false), None);
        assert_eq!(binding(Key::M, shift | Modifiers::ALT, false), None);
        draw(&ctx, &mut m, key(Key::A, shift));
        assert!(matches!(
            m.commands.as_slice(),
            [Command::Dialogs { archived: true }]
        ));
        m.commands.clear();
        m.ingest(
            m.scope,
            Network::DialogsFailed {
                archived: true,
                error: Failure::Denied,
            },
        );
        draw(&ctx, &mut m, key(Key::Escape, Modifiers::NONE));
        draw(&ctx, &mut m, key(Key::A, shift));
        assert!(m.archived && m.commands.is_empty());
        assert_eq!(m.page(), crate::model::DialogPage::Retry);
    }

    #[cfg(feature = "lab")]
    #[test]
    fn custom_folder_keyboard_navigation_follows_folder_pin_order() {
        use oblique_telegram::folder_projection::{TabId, lab_ordered_folder};
        let mut m = model();
        let scope = m.scope;
        m.folders.book.activate(scope);
        let ticket = m.folders.book.begin(scope).unwrap();
        let a = m.dialogs[1].peer;
        let b = m.dialogs[0].peer;
        assert!(
            m.folders
                .book
                .complete(ticket, Ok(lab_ordered_folder(&[a, b])))
        );
        m.folder_action(crate::folder_view::Action::Choose(scope, TabId::Folder(2)));
        assert_eq!(
            m.filtered
                .iter()
                .map(|&i| m.dialogs[i].peer)
                .collect::<Vec<_>>(),
            vec![a, b]
        );
        assert_eq!(jump(&mut m, Action::Pinned(0), None), Some(0));
        assert_eq!(m.primary, Some(a));
        assert_eq!(jump(&mut m, Action::Next, Some(a)), Some(1));
        assert_eq!(m.primary, Some(b));
        assert_eq!(jump(&mut m, Action::Previous, Some(b)), Some(0));
        assert_eq!(m.primary, Some(a));
    }

    #[cfg(feature = "lab")]
    #[test]
    fn reading_the_open_chat_of_an_unread_folder_keeps_its_neighbours() {
        use oblique_telegram::Event as Network;
        use oblique_telegram::folder_projection::{
            DialogMetadata, Kind, Rules, TabId, lab_folders,
        };
        let unread = Rules {
            contacts: true,
            exclude_read: true,
            ..Rules::default()
        };
        for (way, expected) in [(Action::Previous, 2), (Action::Next, 4)] {
            let mut m = model();
            let scope = m.scope;
            let mut facts = vec![];
            for d in &mut m.dialogs {
                (d.unread, d.archived, d.group) = (1, false, None);
                facts.push(DialogMetadata {
                    peer: d.peer,
                    kind: Kind::Contact,
                    has_unread_mention: Some(false),
                    activity: Some((d.top_message.0, 900_000 - d.peer.0 as i32)),
                });
            }
            m.folders.update(facts, |_| None);
            m.folders.book.activate(scope);
            let ticket = m.folders.book.begin(scope).unwrap();
            let folders = lab_folders(&[("Новые", &[], unread)]);
            assert!(m.folders.book.complete(ticket, Ok(folders)));
            m.folder_action(crate::folder_view::Action::Choose(scope, TabId::Folder(2)));
            let peer = PeerId(3);
            m.open(peer);
            let through = m.dialog(peer).unwrap().top_message;
            m.ingest(
                scope,
                Network::Inbox {
                    peer,
                    through,
                    unread: 0,
                },
            );
            m.prepare_folder_frame();
            assert!(jump(&mut m, way, Some(peer)).is_some());
            assert_eq!(m.primary, Some(PeerId(expected)));
        }
    }

    #[test]
    fn the_keyboard_and_both_panes_follow_their_chats_and_not_the_rows() {
        let ctx = Context::default();
        let mut m = model();
        let (first, second) = (m.dialogs[1].peer, m.dialogs[2].peer);
        open_passive(&mut m, first);
        m.split_pick = true;
        open_passive(&mut m, second);
        fixture::populate(&mut m, second, 3);
        m.commands.clear();
        ctx.memory_mut(|mem| mem.request_focus(row_id(m.scope, second)));
        draw(&ctx, &mut m, vec![]);
        // Another chat takes the row of the first one, the second one leaves.
        let mut moving = m.timelines[&second].rows[0].clone();
        let below = m.dialogs[5].peer;
        for (peer, date) in [(second, 1), (below, 2)] {
            moving.peer = peer;
            moving.id = oblique_telegram::MessageId(500);
            moving.date = date;
            m.ingest(m.scope, oblique_telegram::Event::Message(moving.clone()));
        }
        draw(&ctx, &mut m, vec![]);
        assert_eq!(m.dialogs[1].peer, below);
        assert_eq!((m.dialogs[2].peer, m.dialogs[3].peer), (second, first));
        assert_eq!((m.primary, m.secondary), (Some(first), Some(second)));
        assert!(ctx.memory(|mem| mem.has_focus(row_id(m.scope, second))));
        // The next chat is the one below the focused chat, where that is now.
        assert_eq!(jump(&mut m, Action::Previous, Some(second)), Some(1));
        assert_eq!((m.primary, m.secondary), (Some(first), Some(below)));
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
    fn search_page_shortcuts_use_the_focused_pane_and_only_available_pages() {
        use oblique_telegram::{Event as Network, MessageId};
        for command in [CTRL, CMD] {
            let ctx = Context::default();
            let mut m = model();
            let peer = PeerId(2);
            m.split_pick = true;
            open_passive(&mut m, peer);
            fixture::populate(&mut m, peer, 3);
            m.commands.clear();
            m.timelines.get_mut(&peer).unwrap().query = "Текст".into();
            let shift = command | Modifiers::SHIFT;
            let response = |m: &mut Model, offset, next| {
                let [
                    Command::Search {
                        peer: target,
                        request,
                        query,
                        before,
                    },
                ] = m.commands.as_slice()
                else {
                    panic!("expected exactly one search request")
                };
                assert_eq!((*target, query.as_str(), *before), (peer, "Текст", offset));
                let request = *request;
                m.commands.clear();
                m.ingest(
                    m.scope,
                    Network::Search {
                        peer,
                        request,
                        next,
                        messages: vec![],
                    },
                );
            };
            show_search(&ctx, m.scope, peer, true);
            draw(&ctx, &mut m, vec![]);
            draw(&ctx, &mut m, key(Key::G, command));
            assert!(m.commands.is_empty());
            draw(&ctx, &mut m, key(Key::Enter, Modifiers::NONE));
            response(&mut m, None, Some(MessageId(17)));
            draw(&ctx, &mut m, key(Key::G, shift));
            draw(&ctx, &mut m, key(Key::G, command | Modifiers::ALT));
            let popup = Id::unique("search-shortcut-blocker");
            egui::Popup::open_id(&ctx, popup);
            draw(&ctx, &mut m, key(Key::G, command));
            egui::Popup::close_id(&ctx, popup);
            assert!(m.commands.is_empty());
            draw(&ctx, &mut m, key(Key::G, command));
            draw(&ctx, &mut m, key(Key::G, command));
            response(&mut m, Some(MessageId(17)), None);
            draw(&ctx, &mut m, key(Key::G, command));
            assert!(m.commands.is_empty());
            m.timelines.get_mut(&peer).unwrap().search.context = Some(MessageId(4));
            draw(&ctx, &mut m, key(Key::G, shift));
            assert!(m.commands.is_empty());
            draw(&ctx, &mut m, key(Key::Escape, Modifiers::NONE));
            draw(&ctx, &mut m, key(Key::G, shift));
            response(&mut m, None, Some(MessageId(17)));
            assert!(m.timelines[&peer].passive);
            draw(&ctx, &mut m, key(Key::F6, command));
            draw(&ctx, &mut m, key(Key::G, command));
            assert!(m.commands.is_empty());
        }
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
            assert!(!draw_button(key(Key::Enter, command | Modifiers::SHIFT)));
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
