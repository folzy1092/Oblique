// SPDX-License-Identifier: GPL-3.0-or-later
//! «Кому переслать?» MawGram 005e8da8, window/window_peer_menu.cpp,
//! ShowForwardMessagesBox: Saved Messages first, then every loaded chat. The
//! messages can also go into their own chat again.
use super::{Recipient, target_bar};
use crate::chats::question::meant;
use crate::model::{Model, dialog_search};
use crate::streamer::Streamer;
use eframe::egui::{self, Event, ImeEvent, Key, Modifiers};
use oblique_telegram::{Dialog, Message, PeerId};
use std::collections::HashSet;
use zeroize::Zeroizing;

pub(super) const SAVED: &str = "Избранное";
/// So many rows at once. A name leads to the others.
const SHOWN: usize = 50;

#[derive(Default)]
pub(super) struct Targets {
    query: Zeroizing<String>,
    /// The chats as they stood when the window opened. Messages change the
    /// order of the list, but nobody may move under the pointer here.
    order: Vec<PeerId>,
    known: HashSet<PeerId>,
    /// The row which Enter takes.
    at: Option<PeerId>,
    /// The search has got the cursor already.
    focused: bool,
    composing: bool,
}

pub(super) struct Row<'a> {
    peer: PeerId,
    title: &'a str,
    /// Why nobody can choose it.
    bar: Option<String>,
}

/// Replies and codes are read only. A message would open a chat again right
/// after its deletion.
fn listed(m: &Model, d: &Dialog) -> bool {
    !d.title.trim().is_empty() && !m.notify_defaults.without_badge(d.peer) && !m.removing(d.peer)
}

fn bar(d: &Dialog, rows: &[Message]) -> Option<String> {
    let kinds = rows.iter().map(|row| &row.extra.kind);
    d.group.as_deref()?.refuses(kinds).map(target_bar)
}

#[cfg(test)]
impl Row<'_> {
    /// Why this chat is grey, if it is in the list.
    pub(super) fn of(m: &Model, peer: PeerId, rows: &[Message]) -> Option<Option<String>> {
        let d = m.dialog(peer).filter(|d| listed(m, d))?;
        Some(bar(d, rows))
    }
}

/// Saved Messages have no name to hide.
pub(super) fn hidden(m: &Model, peer: PeerId, streamer: Streamer) -> bool {
    let group = m.dialog(peer).and_then(|d| d.group.as_deref());
    m.saved_messages(peer) != Some(true) && streamer.elsewhere(peer, group).name
}

/// Why the chosen chat is no longer the one whose name was confirmed.
pub(super) fn ended(m: &Model, r: &Recipient, rows: &[Message]) -> Option<String> {
    let known = if m.saved_messages(r.peer) == Some(true) {
        *r.title == SAVED
    } else {
        let d = m.dialog(r.peer).filter(|d| listed(m, d));
        if let Some(bar) = d.and_then(|d| bar(d, rows)) {
            return Some(bar);
        }
        d.is_some_and(|d| d.title == *r.title)
    };
    (!known).then(|| "Чат получателя изменился.".into())
}

/// What the keys have asked for while no button has the focus.
#[derive(Default)]
struct Keys {
    down: usize,
    up: usize,
    choose: bool,
}

impl Keys {
    fn take(ctx: &egui::Context, composes: bool) -> Self {
        ctx.input_mut(|input| {
            let mut choose = false;
            // The search would give up the cursor for it, even below an input
            // method. One which is held since the last window chooses nobody.
            input.events.retain(|event| match event {
                Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    repeat,
                    modifiers,
                    ..
                } if modifiers.is_none() => {
                    choose |= !repeat;
                    false
                }
                // Enter was meant for the row which was marked then.
                Event::Key {
                    key: Key::ArrowDown | Key::ArrowUp,
                    ..
                } => !choose,
                _ => true,
            });
            if composes {
                return Self::default();
            }
            Self {
                down: input.count_and_consume_key(Modifiers::NONE, Key::ArrowDown),
                up: input.count_and_consume_key(Modifiers::NONE, Key::ArrowUp),
                choose,
            }
        })
    }
}

impl Targets {
    /// As in MawGram, a chat which comes later goes below the others.
    fn complete_order(&mut self, m: &Model) {
        for archived in [false, true] {
            for d in m.dialogs.iter().filter(|d| d.archived == archived) {
                if self.known.insert(d.peer) {
                    self.order.push(d.peer);
                }
            }
        }
    }

    /// Keys belong to an input method while it composes, and in the frame in
    /// which it ends.
    pub(super) fn composes(&mut self, ctx: &egui::Context) -> bool {
        let mut busy = self.composing;
        ctx.input(|input| {
            for event in &input.events {
                if let Event::Ime(event) = event {
                    busy = true;
                    self.composing =
                        matches!(event, ImeEvent::Preedit { text, .. } if !text.is_empty());
                }
            }
        });
        busy
    }

    /// The question follows. After a step back the search gets the cursor again,
    /// and nobody can tell what an input method has done since.
    pub(super) fn left(&mut self) {
        (self.focused, self.composing) = (false, false);
    }

    fn rows<'a>(
        &'a self,
        m: &'a Model,
        rows: &'a [Message],
        streamer: Streamer,
    ) -> impl Iterator<Item = Row<'a>> {
        let query = Zeroizing::new(self.query.trim().to_lowercase());
        let found = move |title: &str| query.is_empty() || dialog_search::contains(title, &query);
        // The own chat is there even if it is not among the loaded ones, and
        // `listed` keeps it out below.
        let own = m.notify_defaults.owner.filter(|_| found(SAVED));
        let own = own.map(|peer| Row {
            peer,
            title: SAVED,
            bar: None,
        });
        let row = move |&peer: &PeerId| {
            let d = m.dialog(peer).filter(|d| listed(m, d))?;
            if hidden(m, peer, streamer) || !found(&d.title) {
                return None;
            }
            Some(Row {
                peer,
                title: &d.title,
                bar: bar(d, rows),
            })
        };
        own.into_iter().chain(self.order.iter().filter_map(row))
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        m: &Model,
        rows: &[Message],
        streamer: Streamer,
        composes: bool,
        ready: bool,
    ) -> Option<Recipient> {
        self.complete_order(m);
        let height = (ui.ctx().content_rect().height() - 295.).clamp(65., 350.);
        let id = egui::Id::unique(("forward-search", m.scope));
        let free = ui.memory(|mem| mem.focused().is_none_or(|focus| focus == id));
        let keys = if free {
            Keys::take(ui.ctx(), composes)
        } else {
            Keys::default()
        };
        let field = ui.add(
            egui::TextEdit::singleline(&mut *self.query)
                .id(id)
                .hint_text("Поиск по имени")
                .char_limit(80)
                .event_filter(crate::chat_keys::EDIT_KEYS)
                .desired_width(f32::INFINITY),
        );
        if !self.focused {
            field.request_focus();
            self.focused = true;
        }
        if field.changed() {
            self.at = None;
        }
        let shown: Vec<_> = self.rows(m, rows, streamer).take(SHOWN + 1).collect();
        let (more, shown) = (shown.len() > SHOWN, &shown[..shown.len().min(SHOWN)]);
        let open: Vec<_> = shown.iter().filter(|r| r.bar.is_none()).collect();
        let at = open.iter().position(|r| Some(r.peer) == self.at);
        let last = open.len().saturating_sub(1);
        let next = (at.unwrap_or(0) + keys.down)
            .min(last)
            .saturating_sub(keys.up);
        let at = open.get(next).map(|r| r.peer);
        // Nobody has seen yet what the last letter has found.
        let mut chosen = at.filter(|_| ready && keys.choose && !field.changed());
        egui::ScrollArea::vertical()
            .max_height(height)
            .show(ui, |ui| {
                for row in shown {
                    let mut text = match m.saved_messages(row.peer) {
                        Some(true) => SAVED.to_owned(),
                        _ => format!("{} · {}", row.peer.0, row.title),
                    };
                    // Also for whoever cannot hover over it.
                    if let Some(bar) = &row.bar {
                        text += " · ";
                        text += bar;
                    }
                    let button = egui::Button::new(text)
                        .truncate()
                        .selected(at == Some(row.peer));
                    let size = egui::vec2(ui.available_width(), 30.);
                    // Neither the focus nor a press goes over to another chat.
                    // `push_id` would count the rows above into the ID.
                    let id = egui::Id::unique(("forward-to", m.scope, row.peer));
                    let own = egui::UiBuilder::new().scope_id(id);
                    let button = ui.scope_builder(own, |ui| {
                        ui.add_enabled(row.bar.is_none(), button.min_size(size))
                    });
                    let button = button.inner;
                    if at == Some(row.peer) && keys.down + keys.up > 0 {
                        button.scroll_to_me(None);
                    }
                    if ready && meant(&button) {
                        chosen = Some(row.peer);
                    }
                    if let Some(bar) = &row.bar {
                        button.on_disabled_hover_text(bar);
                    }
                }
                if more {
                    ui.weak("Уточните имя для поиска остальных чатов.");
                }
                let veiled = |d: &Dialog| listed(m, d) && hidden(m, d.peer, streamer);
                if m.dialogs.iter().any(veiled) {
                    ui.label(
                        "Имена скрыты режимом стримера. Выключите его, чтобы выбрать получателя.",
                    );
                } else if shown.is_empty() {
                    ui.weak("Подходящих чатов нет.");
                }
            });
        let chosen = shown.iter().find(|row| Some(row.peer) == chosen);
        let recipient = chosen.map(|row| Recipient {
            peer: row.peer,
            title: Zeroizing::new(row.title.to_owned()),
        });
        self.at = at;
        recipient
    }
}
