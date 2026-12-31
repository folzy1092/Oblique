// SPDX-License-Identifier: GPL-3.0-or-later
//! Rows which are more than a text: a line that names the attachment above its
//! caption, and a service line in the middle of the chat. MawGram 005e8da8,
//! history/view/history_view_service_message.cpp.
use super::{photo, rich_text::Text};
use crate::{
    streamer,
    theme::{Bubble, Palette},
};
use eframe::egui::{FontId, Galley, Rect, Stroke, StrokeKind, Ui, Vec2, vec2};
use oblique_telegram::{DocumentKind, Kind, Message, TextKind};
use std::{borrow::Cow, sync::Arc};

/// The space around a service line, as around a date.
pub(super) const PILL: Vec2 = vec2(18., 8.);

/// Everything that takes a text out of the window asks this for each row. A
/// chat can allow copying while one of its messages does not.
pub(crate) fn free(row: &Message) -> bool {
    !row.extra.protected
}

pub(super) fn service(row: &Message) -> bool {
    matches!(row.extra.kind, Kind::Service(_))
}

/// Whether the mode for streamers hides the row. `text` is its choice for the
/// texts of this chat.
pub(super) fn veiled(row: &Message, text: bool, p: &Palette) -> bool {
    text || row.extra.kind.names_people() && p.streamer.authors()
}

/// What Oblique itself says about the message. It stands above the text.
fn line(row: &Message) -> Cow<'_, str> {
    match &row.document {
        Some(file) => format!(
            "{} · {} Б · {}",
            file.name(),
            file.size(),
            if file.kind() == DocumentKind::Text {
                "Сохранить…"
            } else {
                "Посмотреть изображение"
            }
        )
        .into(),
        // The text of a poll row already says what it is.
        None if row.text_kind == TextKind::Poll => "".into(),
        None => row.extra.kind.line(),
    }
}

/// A result of a search, where nothing can be opened.
pub(super) fn found(row: &Message) -> String {
    let line = match &row.document {
        Some(file) => format!("{} · {} Б", file.name(), file.size()),
        None => line(row).into_owned(),
    };
    join(line, row)
}

/// The whole row in words. `open` shows its spoilers too.
pub(super) fn label(row: &Message, open: bool) -> String {
    let line = line(row).into_owned();
    if open && !row.text.is_empty() {
        let gap = if line.is_empty() { "" } else { "\n" };
        return line + gap + &row.text;
    }
    join(line, row)
}

/// With a spoiler still covered.
fn join(mut label: String, row: &Message) -> String {
    if !label.is_empty() && !row.text.is_empty() {
        label.push('\n');
    }
    label.push_str(&row.uncovered());
    label
}

pub(super) fn layout(
    ui: &Ui,
    row: &Message,
    colors: Bubble,
    p: &Palette,
    width: f32,
    open: bool,
) -> Text {
    if service(row) {
        let font = FontId::proportional(12.);
        let width = (width - 34.).max(80.);
        let galley = ui.painter().layout(label(row, open), font, p.text, width);
        return Text::plain(galley);
    }
    // The ink of the time keeps these words apart from the same words written
    // by a person. A file which can be opened looks like its button.
    let own = if row.document.is_some() {
        colors.text
    } else {
        colors.stamp
    };
    // A picture speaks for itself, only its caption is a text.
    let line = match photo::of(row) {
        Some(_) => "".into(),
        None => line(row),
    };
    let text = (row.text.as_str(), &row.extra.marks, open);
    Text::lay(ui, (&line, own), text, colors, width)
}

/// The same look as a date. `found` marks the target of a search.
pub(super) fn pill(
    ui: &Ui,
    rect: Rect,
    galley: Arc<Galley>,
    veiled: bool,
    found: bool,
    p: &Palette,
) {
    let painter = ui.painter();
    painter.rect_filled(rect, 12., p.panel);
    if found {
        painter.rect_stroke(rect, 12., Stroke::new(2., p.primary), StrokeKind::Inside);
    }
    let origin = rect.min + PILL * 0.5;
    if veiled {
        streamer::lines(painter, origin, &galley, p.text);
    } else {
        painter.galley(origin, galley, p.text);
    }
}

#[cfg(test)]
mod tests;
