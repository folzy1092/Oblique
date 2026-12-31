// SPDX-License-Identifier: GPL-3.0-or-later
//! The photograph of the author beside the messages of a group. A row of
//! messages of one author has one, which stays in the view while the row does.
//! MawGram 005e8da8, HistoryInner::enumerateUserpics and ui/chat/chat.style.
use super::faces::Album;
use crate::{heights, streamer::Hide};
use eframe::egui::{Rect, Ui, pos2};
use oblique_telegram::{Message, PeerId, Portrait};

/// Between the edge of the history and a bubble.
pub(super) const LEFT: f32 = 7.;
pub(super) const RIGHT: f32 = 8.;
const SIZE: f32 = 33.;
/// What a bubble gives way to it.
const SKIP: f32 = 40.;

/// Where the bubble of an incoming message begins.
pub(super) fn left(row: &Message) -> f32 {
    match row.byline.portrait {
        Portrait::None => LEFT,
        _ => LEFT + SKIP,
    }
}

/// Whether the bubble stands at the right in the colors of own messages.
/// Message::hasOutLayout.
pub(super) fn own(row: &Message) -> bool {
    row.byline.own.unwrap_or(row.outgoing)
}

#[derive(Default)]
pub(super) struct Portraits {
    /// The upper edge of the first visible bubble of this author.
    top: Option<f32>,
}

impl Portraits {
    /// The rows come from the top to the bottom. `next` is the upper edge of
    /// the next row, and `joined` says that it has the same author.
    pub fn row(
        &mut self,
        ui: &Ui,
        row: &Message,
        (bubble, visible, next): (Rect, Rect, f32),
        joined: bool,
        album: &mut Album,
    ) {
        if row.byline.portrait == Portrait::None {
            self.top = None;
            return;
        }
        let top = *self.top.get_or_insert(bubble.top());
        if !joined {
            self.top = None;
        }
        let last = !joined || next >= visible.bottom();
        if !last || bubble.top() >= visible.bottom() {
            return;
        }
        let bottom = bubble.bottom().min(visible.bottom() - heights::BOTTOM);
        let bottom = bottom.max(top + SIZE);
        let left = bubble.left() - SKIP;
        let center = pos2(left + SIZE / 2., bottom - SIZE / 2.);
        let author = row.byline.speaker.as_ref();
        let name = author.map_or("", |author| &*author.name);
        let streamer = album.p.streamer;
        let hide = Hide {
            avatar: streamer.portraits(),
            name: streamer.authors(),
            text: false,
        };
        match row.byline.portrait {
            Portrait::Of(peer) => album.avatar(ui, (center, SIZE / 2.), (peer, name), hide),
            _ if hide.avatar => crate::streamer::avatar(ui, center, SIZE / 2., album.p),
            _ => {
                let title = if hide.name { "" } else { name };
                // The number only chooses the color.
                let color = PeerId(author.map_or(0, |author| i64::from(author.color)));
                super::avatar(ui, center, SIZE / 2., color, title, album.p);
            }
        }
    }
}

#[cfg(all(test, feature = "lab"))]
mod tests;
