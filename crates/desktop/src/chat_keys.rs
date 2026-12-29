//! In-window chat navigation. Only the authorized chat page calls this module.
//! No global hooks, raw key logging, or message actions.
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
    if m.auth != Auth::Authorized
        || m.change.is_some()
        || ctx.memory(|mem| mem.top_modal_layer().is_some())
        || egui::Popup::is_any_open(ctx)
    {
        return None;
    }
    // The platform may deliver preedit, a key and commit in separate frames.
    // Remember the composing widget only, never its text.
    let ime = Id::unique(("chat-ime", m.scope));
    let focus = ctx.memory(|mem| mem.focused());
    let mut owner = ctx.data(|data| data.get_temp::<Id>(ime));
    let before = owner;
    if owner != focus {
        owner = None;
    }
    let pressed = ctx.input(|input| {
        let mut blocked = !input.focused || owner.is_some();
        let mut pressed = None;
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
                Event::Text(_)
                | Event::Paste(_)
                | Event::Cut
                | Event::PointerButton { .. }
                | Event::MouseWheel { .. } => blocked = true,
                Event::Key {
                    key,
                    modifiers,
                    repeat,
                    pressed: true,
                    ..
                } => {
                    blocked |= pressed.is_some();
                    pressed = Some((i, *key, *modifiers, *repeat));
                }
                _ => (),
            }
        }
        if blocked {
            return None;
        }
        let (i, key, mods, repeat) = pressed?;
        Some((i, binding(key, mods, repeat)?))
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
    cycle: bool,
}

impl Navigation {
    // The split threshold depends on the actual width of the resizable list.
    pub fn focus_composer(&self, ctx: &Context, m: &Model, split: bool) {
        if self.cycle
            && m.drafts_ready
            && let Some(primary) = m.primary
        {
            ctx.memory_mut(|mem| {
                let first = composer_id(m.scope, primary);
                if let Some(other) = m.secondary.filter(|_| split && mem.has_focus(first)) {
                    mem.request_focus(composer_id(m.scope, other));
                } else {
                    mem.request_focus(first);
                }
            });
        }
    }
}

pub fn handle(ctx: &Context, m: &mut Model, compact: bool) -> Navigation {
    let mut nav = Navigation::default();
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
                show_search(ctx, scope, peer, true);
            } else {
                ctx.memory_mut(|mem| mem.request_focus(list));
            }
        }
        Action::List => {
            if !compact || m.primary.is_none() {
                ctx.memory_mut(|mem| mem.request_focus(list));
            }
        }
        Action::Composer => nav.cycle = true,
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
