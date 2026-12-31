// SPDX-License-Identifier: GPL-3.0-or-later
//! What a message takes in the history, before anything of it is painted.
use super::{
    Palette, above, bubbles, content, inline_buttons, links, markers, message_clock, photo,
    portraits, reaction_counts, rich_text, ticks,
};
use crate::{heights, model::Timeline};
use eframe::egui::{FontId, Galley, Rect, Ui, Vec2, vec2};
use oblique_telegram::{MessageId, PeerId};
use std::sync::Arc;

/// Everything besides the message itself that decides about its size.
pub(super) struct Rows<'a> {
    pub peer: PeerId,
    /// Reaction counts are shown in this chat.
    pub reactions: bool,
    /// Current authorized chat may present passive inline markup.
    pub inline_allowed: bool,
    pub hide_text: bool,
    /// The other person of a direct chat, or empty.
    pub title: &'a str,
    pub width: f32,
    pub bubble_width: f32,
    /// `Model::reached`.
    pub reached: MessageId,
    pub markers: markers::Markers<'a>,
    pub palette: Palette,
    pub links: &'a links::Links,
}

/// What of the above can change while nothing moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    unread: Option<MessageId>,
    hidden: bool,
    inline_allowed: bool,
    scale: f32,
}

pub(super) struct Row {
    /// A service line stands in the middle, without a bubble or a time.
    pub service: bool,
    pub veiled: bool,
    pub heading: Option<Arc<Galley>>,
    pub name: Option<Arc<Galley>>,
    /// Below the name.
    pub above: Option<above::Above>,
    pub text: rich_text::Text,
    /// Its spoilers are open.
    pub open: bool,
    /// From the upper edge of the bubble.
    pub text_top: f32,
    /// From its upper left corner.
    pub picture: Option<Rect>,
    pub stamp: Arc<Galley>,
    /// `ticks::of`.
    pub ticks: Option<bool>,
    /// The bubble or the line, below the heading and the gap.
    pub size: Vec2,
    pub inset: f32,
    pub reactions: Option<reaction_counts::Strip>,
    pub inline: Option<inline_buttons::Strip>,
    pub height: f32,
}

#[cfg(test)]
thread_local! {
    static LAID: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Rows<'_> {
    pub fn look(&self, ui: &Ui) -> Look {
        Look {
            unread: self.markers.unread,
            hidden: self.hide_text,
            inline_allowed: self.inline_allowed,
            scale: ui.pixels_per_point(),
        }
    }

    pub fn lay(&self, ui: &Ui, t: &Timeline, index: usize, upper: markers::Boundary) -> Row {
        #[cfg(test)]
        LAID.set(LAID.get() + 1);
        let (message, p) = (&t.rows[index], self.palette);
        let colors = if portraits::own(message) {
            p.outgoing
        } else {
            p.incoming
        };
        let suffix = message_clock(message.date, message.edited, p.seconds, self.markers.zone);
        let stamp = ui
            .painter()
            .layout_no_wrap(suffix, FontId::proportional(11.5), colors.stamp);
        let ticks = ticks::of(message, self.peer, self.reached);
        let clock = stamp.size().x + ticks.map_or(0., |_| ticks::ROOM);
        let space = clock + 39.;
        let room = self.width - portraits::left(message) - portraits::RIGHT;
        let bubble_width = self.bubble_width.min(room.max(150.));
        let service = content::service(message);
        let limit = if service {
            self.width
        } else {
            bubble_width - space
        };
        let open = self.links.uncovered(message);
        let text = content::layout(ui, message, colors, &p, limit, open);
        let text_size = text.galley.size();
        let named = |width| bubbles::name(ui, message, upper.joined, width - 26., &p);
        let mut name = named(bubble_width);
        let name_size = name.as_ref().map_or(Vec2::ZERO, |n| n.size());
        let view = above::View {
            title: self.title,
            hide_text: self.hide_text,
            palette: &p,
        };
        let above = |width| above::lay(ui, t, message, colors, width - 26., view);
        let below = |above: &Option<above::Above>| {
            name_size.y + above.as_ref().map_or(0., |above| above.size.y)
        };
        let mut text_top = 9.;
        let mut picture = None;
        let mut header = None;
        let size = if service {
            text_size + content::PILL
        } else if let Some(shown) = photo::of(message) {
            // As in MawGram, only the caption makes the picture wider, with
            // more than one line up to the whole room. A name is cut instead.
            let (caption, wide) = match (message.text.is_empty(), text.galley.rows.len()) {
                (true, _) => (0., 0.),
                (false, 1) => (text_size.y, text_size.x + space),
                (false, _) => (text_size.y, bubble_width),
            };
            let headed = name.is_some() || message.extra.above.is_some();
            let bubble = (caption > 0. || headed).then_some(wide);
            let area = photo::area(shown.size(), bubble_width, clock, bubble);
            header = above(area.x);
            let place = photo::place(message, area, below(&header), caption);
            (text_top, picture) = (place.text, Some(place.picture));
            if name_size.x > area.x - 26. {
                name = named(area.x);
            }
            place.size
        } else {
            header = above(bubble_width);
            let top = below(&header);
            text_top += top;
            let wide = header.as_ref().map_or(0., |above| above.size.x);
            vec2(
                (text_size.x + space)
                    .max(name_size.x.max(wide) + 26.)
                    .min(bubble_width),
                (top + text_size.y + 18.).max(heights::BODY).ceil(),
            )
        };
        // MawGram 005e8da8, Message::marginTop/marginBottom and chat.style.
        // The same inset positions the paint, hit rectangle and scroll row.
        let heading = upper.title.map(|t| self.markers.heading(ui, self.width, t));
        let heading_height = heading.as_ref().map_or(0., |h| markers::height(h));
        let inset = heading_height.ceil() + if upper.joined { 0. } else { heights::TOP };
        let reactions = (self.reactions && message.peer == self.peer)
            .then(|| {
                let counts = t.reaction_counts(message.id);
                reaction_counts::Strip::layout(ui, message, counts, bubble_width, p)
            })
            .flatten();
        let inline = inline_buttons::current_keyboard(
            message,
            self.peer,
            self.inline_allowed && !self.hide_text && t.waits_for(None, message.id).is_none(),
        )
        .and_then(|keyboard| inline_buttons::Strip::layout(ui, keyboard, size.x, p));
        let height = inset
            + size.y
            + reactions.as_ref().map_or(0., |r| r.height)
            + inline.as_ref().map_or(0., |r| r.height)
            + heights::BOTTOM;
        Row {
            service,
            veiled: content::veiled(message, self.hide_text, &p),
            heading,
            name,
            above: header,
            text,
            open,
            text_top,
            picture,
            stamp,
            ticks,
            size,
            inset,
            reactions,
            inline,
            height,
        }
    }

    /// How far below the top of this row its text begins. A heading, a name and
    /// an answered message stand above it.
    pub fn text_top(&self, ui: &Ui, t: &Timeline, index: usize) -> f32 {
        let previous = index.checked_sub(1).and_then(|i| t.rows.get(i));
        let upper = self.markers.before(t.rows.get(index), previous);
        let row = self.lay(ui, t, index, upper);
        row.inset + row.text_top
    }

    /// Measures the row `index` and those above it which can come into view
    /// in one frame. Until then a row counts as a single line, and its growth
    /// on the screen would push away the text which is being read.
    pub fn measure_above(&self, ui: &Ui, t: &mut Timeline, index: usize, room: f32) {
        let mut left = room;
        for i in (0..=index).rev() {
            let previous = i.checked_sub(1).and_then(|i| t.rows.get(i));
            let upper = self.markers.before(t.rows.get(i), previous);
            let height = self.lay(ui, t, i, upper).height;
            t.heights.measure(i, height);
            if i != index {
                left -= height;
            }
            if left <= 0. {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests;
