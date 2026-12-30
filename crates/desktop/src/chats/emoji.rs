// SPDX-License-Identifier: GPL-3.0-or-later
//! Local Unicode picker for a single visible composer. The picker never submits a message.
mod catalog;
#[cfg(test)]
mod tests;

use super::{Glyph, Model, Palette, PeerId, active_window, chat_keys, icon, indicators};
use eframe::egui::{
    self, Button, Context, Event, Id, ImeEvent, Key, Popup, PopupCloseBehavior, RectAlign,
    RichText, ScrollArea, TextEdit, Ui, Vec2,
    text::{CCursor, CCursorRange},
    vec2,
};
use oblique_telegram::Auth;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
use zeroize::Zeroizing;

const COLUMNS: usize = 6;
const SPACING: f32 = 4.;

#[derive(Clone, Default)]
struct Picker {
    query: Zeroizing<String>,
    group: usize,
    highlight: usize,
    composing: bool,
    at_limit: bool,
}

// egui's offsets count Unicode scalars. Round a caret within a cluster to
// its end, and a non-empty selection outwards, including reversed selections.
fn replacement(text: &str, range: CCursorRange) -> Range<usize> {
    let range = range.as_sorted_char_range();
    let mut from = 0;
    let mut count = 0;
    for (byte, cluster) in text.grapheme_indices(true) {
        if count <= range.start.0 {
            from = byte;
        }
        if count >= range.end.0 {
            return if range.is_empty() {
                byte..byte
            } else {
                from..byte
            };
        }
        count += cluster.chars().count();
    }
    if range.is_empty() || range.start.0 >= count {
        from = text.len();
    }
    from..text.len()
}

fn insert(
    ctx: &Context,
    m: &mut Model,
    peer: PeerId,
    selection: CCursorRange,
    symbol: &str,
) -> bool {
    let value = m.composer(peer);
    let bytes = replacement(value, selection);
    let index = value[..bytes.start].chars().count() + symbol.chars().count();
    let mut draft = value.to_owned();
    draft.replace_range(bytes, symbol);
    if indicators::excess(&draft) != 0 {
        return false;
    }

    let id = chat_keys::composer_id(m.scope, peer);
    let mut state = TextEdit::load_state(ctx, id).unwrap_or_default();
    let transient = m.guard.transient(peer);
    if !transient {
        let mut history = state.undoer();
        history.add_undo(&(selection, value.to_owned()));
        state.set_undoer(history);
    }
    m.update_composer(ctx, peer, draft);
    if transient || m.guard.transient(peer) {
        state.clear_undoer();
    }
    if !m.guard.transient(peer) {
        m.draft_changed |= m.resume.view.set_cursor(peer, Some(index));
    }
    state
        .cursor
        .set_char_range(Some(CCursorRange::one(CCursor::new(index))));
    state.store(ctx, id);
    ctx.request_repaint();
    true
}

impl Picker {
    // Editors reserve horizontal navigation for moving through a query.
    // IME confirmation, modified Return and held keys must never pick a result.
    fn key(&mut self, ui: &Ui, search: Id) -> Option<Key> {
        if !ui.memory(|m| m.has_focus(search)) {
            self.composing = false;
            return None;
        }
        let mut blocked = self.composing;
        let mut key = None;
        ui.input(|input| {
            for event in &input.events {
                match event {
                    Event::Ime(ime) => {
                        blocked = true;
                        match ime {
                            ImeEvent::Preedit { text, .. } => self.composing = !text.is_empty(),
                            ImeEvent::Commit(_) => self.composing = false,
                            _ => (),
                        }
                    }
                    Event::Text(_)
                    | Event::Paste(_)
                    | Event::Cut
                    | Event::MiddleClickPaste { .. } => blocked = true,
                    Event::Key {
                        key: k,
                        pressed: true,
                        modifiers,
                        repeat,
                        ..
                    } => {
                        blocked |=
                            key.is_some() || !modifiers.is_none() || (*repeat && *k == Key::Enter);
                        key = Some(*k);
                    }
                    _ => (),
                }
            }
        });
        if blocked { None } else { key }
    }

    fn show(&mut self, ui: &mut Ui, p: Palette, search: Id, opening: bool) -> Option<&'static str> {
        let screen = ui.ctx().content_rect();
        // Keep a dismissal click off the send button and the history beneath.
        let mut backdrop = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(screen)
                .sense(egui::Sense::CLICK | egui::Sense::DRAG),
        );
        backdrop.set_min_size(screen.size());

        let width = (screen.width() - 44.).clamp(204., 254.);
        ui.set_width(width);
        ui.spacing_mut().item_spacing = Vec2::splat(SPACING);
        ui.spacing_mut().button_padding = Vec2::splat(1.);
        let key = self.key(ui, search);
        let mut field = TextEdit::singleline(&mut *self.query)
            .id(search)
            .hint_text("Поиск эмодзи")
            .char_limit(64)
            .event_filter(chat_keys::EDIT_KEYS)
            .return_key(None)
            .desired_width(width - 10.)
            .show(ui);
        field.state.clear_undoer();
        if opening {
            field.response.request_focus();
        }
        let mut reset = opening || field.response.changed();
        let size = (width + SPACING) / COLUMNS as f32 - SPACING;
        ui.horizontal(|ui| {
            for (i, &(title, entries)) in catalog::GROUPS.iter().enumerate() {
                let current = self.group == i && self.query.trim().is_empty();
                let category = ui
                    .add_sized(
                        [size, 31.],
                        Button::new(RichText::new(entries[0].0).size(18.).color(p.text))
                            .corner_radius(p.round.min(12))
                            .selected(current),
                    )
                    .on_hover_text(title);
                ui.ctx().accesskit_node_builder(category.id, |node| {
                    node.set_label(title);
                    node.set_selected(current);
                });
                if category.clicked() {
                    self.group = i;
                    self.query.clear();
                    reset = true;
                    field.response.request_focus();
                }
            }
        });
        let entries = catalog::matches(self.group, &self.query);
        if reset {
            self.at_limit = false;
            self.highlight = 0;
        }
        let last = entries.len().saturating_sub(1);
        let mut pick = None;
        match key {
            Some(Key::ArrowUp) => self.highlight = self.highlight.saturating_sub(COLUMNS),
            Some(Key::ArrowDown) => self.highlight = (self.highlight + COLUMNS).min(last),
            Some(Key::ArrowLeft) if self.query.is_empty() => {
                self.highlight = self.highlight.saturating_sub(1)
            }
            Some(Key::ArrowRight) if self.query.is_empty() => {
                self.highlight = (self.highlight + 1).min(last)
            }
            Some(Key::Enter) => pick = entries.get(self.highlight).map(|e| e.0),
            _ => (),
        }
        let mut area = ScrollArea::vertical()
            .id_salt(search)
            .max_height((3. * (size + SPACING) - SPACING).min((screen.height() - 190.).max(size)))
            .min_scrolled_height(size)
            .auto_shrink([false, false]);
        if reset {
            area = area.vertical_scroll_offset(0.);
        }
        area.show(ui, |ui| {
            if entries.is_empty() {
                ui.colored_label(p.muted, "Эмодзи не найдены");
            }
            for (row, entries) in entries.chunks(COLUMNS).enumerate() {
                ui.horizontal(|ui| {
                    for (column, &(symbol, title, _)) in entries.iter().enumerate() {
                        let selected = row * COLUMNS + column == self.highlight;
                        let button = ui
                            .add_sized(
                                [size, size],
                                Button::new(RichText::new(symbol).size(23.).color(p.text))
                                    .corner_radius(p.round.min(12))
                                    .selected(selected),
                            )
                            .on_hover_text(title);
                        ui.ctx()
                            .accesskit_node_builder(button.id, |node| node.set_label(title));
                        if selected && key.is_some() {
                            button.scroll_to_me(None);
                        }
                        if button.clicked() {
                            pick = Some(symbol);
                        }
                    }
                });
            }
        });
        pick
    }
}

pub(super) fn reset(ctx: &Context, editor: Id) {
    let id = editor.with("emoji");
    Popup::close_id(ctx, id);
    ctx.data_mut(|d| {
        d.remove::<Picker>(id);
        d.remove::<CCursorRange>(id);
        d.remove::<egui::text_edit::TextEditState>(id.with("search"));
    });
}

pub(super) fn button(
    ui: &mut Ui,
    m: &mut Model,
    peer: PeerId,
    p: Palette,
    cursor: Option<CCursorRange>,
) {
    let editor = chat_keys::composer_id(m.scope, peer);
    let id = editor.with("emoji");
    let opened = Popup::is_id_open(ui.ctx(), id);
    let toggle = icon(ui, Glyph::Emoji, "Эмодзи", opened, p);
    let allowed = ui.is_enabled()
        && ui.input(active_window)
        && m.auth == Auth::Authorized
        && m.change.is_none()
        && m.guard.pending.is_none()
        && m.details.is_none()
        && m.dialog(peer).is_some()
        && m.timelines.contains_key(&peer)
        && (m.primary == Some(peer) || m.secondary == Some(peer));
    // TextEdit collapses the selection as soon as the button gets focus.
    // Keep only offsets across that transition, never a copy of the draft.
    if !opened && !toggle.clicked() {
        if let Some(selected) = cursor.filter(|r| !r.is_empty() && allowed) {
            ui.data_mut(|d| d.insert_temp(id, selected));
        } else if !toggle.has_focus() && !toggle.is_pointer_button_down_on() {
            ui.data_mut(|d| d.remove::<CCursorRange>(id));
        }
    }
    let expanded = allowed && (opened || toggle.clicked());
    ui.ctx().accesskit_node_builder(toggle.id, |node| {
        node.set_has_popup(egui::accesskit::HasPopup::Dialog);
        node.set_expanded(expanded);
    });
    if !expanded {
        if opened {
            reset(ui.ctx(), editor);
        }
        return;
    }
    let ctx = ui.ctx();
    let selection = ui
        .data(|d| d.get_temp::<CCursorRange>(id))
        .or(cursor)
        .unwrap_or_else(|| CCursorRange::one(CCursor::end_of_str(m.composer(peer))));
    let mut picker = ui
        .data_mut(|d| d.remove_temp::<Picker>(id))
        .filter(|_| opened)
        .unwrap_or_default();
    let popup = Popup::from_toggle_button_response(&toggle)
        .id(id)
        .align(RectAlign::TOP_END)
        .gap(8.)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .accessible_name("Эмодзи")
        .frame(p.panel_frame(10).corner_radius(p.round))
        .show(|ui| {
            if let Some(symbol) = picker.show(ui, p, id.with("search"), !opened) {
                if insert(ctx, m, peer, selection, symbol) {
                    ui.close();
                    return true;
                }
                picker.at_limit = true;
            }
            if picker.at_limit {
                ui.colored_label(p.danger, "Недостаточно места в сообщении");
            }
            false
        });
    if let Some(popup) = &popup
        && !popup.response.should_close()
    {
        ui.memory_mut(|mem| mem.set_modal_layer(popup.response.layer_id));
        ui.data_mut(|d| d.insert_temp(id, picker));
    } else {
        if !popup.is_some_and(|popup| popup.inner)
            && let Some(mut state) = TextEdit::load_state(ctx, editor)
        {
            state.cursor.set_char_range(Some(selection));
            state.store(ctx, editor);
        }
        reset(ctx, editor);
        ctx.memory_mut(|mem| mem.request_focus(editor));
    }
}
