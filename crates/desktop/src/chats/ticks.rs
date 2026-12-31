// SPDX-License-Identifier: GPL-3.0-or-later
//! One tick beside an own message which Telegram has, and two when others have
//! read it. MawGram 005e8da8, BottomInfo::paint and dialogs_layout.cpp.
use super::{content, portraits};
use crate::model::Model;
use eframe::egui::{Color32, Painter, Pos2, Stroke, vec2};
use oblique_telegram::{Dialog, GroupInfo, GroupKind, Message, MessageId, PeerId};

/// What they take beside the time.
pub(super) const ROOM: f32 = 20.;
const WIDTH: f32 = 14.;

/// Paints them with their right end and their middle at this place.
pub(super) fn paint(painter: &Painter, end: Pos2, read: bool, ink: Color32) {
    let stroke = Stroke::new(1.4, ink);
    let start = end - vec2(WIDTH, 0.);
    let tick = |x: f32, from: f32| {
        let points = [(from, 0.5 + from - 1.), (4., 3.5), (10., -3.5)];
        let points = points.map(|(dx, dy)| start + vec2(x + dx, dy));
        painter.line(points.to_vec(), stroke);
    };
    if read {
        tick(0., 1.);
        // The other one hides the beginning of the second.
        tick(4., 2.5);
    } else {
        tick(3., 1.);
    }
}

impl Model {
    /// The last own message of a chat which others have read.
    pub(super) fn reached(&self, peer: PeerId) -> MessageId {
        let known = self.reached.get(&peer).copied();
        match self.dialog(peer).and_then(|chat| chat.group.as_deref()) {
            Some(group) if always(group) => MessageId(i32::MAX),
            _ => known.unwrap_or(MessageId(0)),
        }
    }
}

/// Everything counts as read in a channel, and in a group which goes on as
/// another one.
fn always(group: &GroupInfo) -> bool {
    match group {
        GroupInfo::Active(group) => group.kind == GroupKind::Broadcast,
        group => matches!(group, GroupInfo::Migrated),
    }
}

/// Whether others have read this row of a chat. None for one without ticks:
/// they belong to the messages at the right, and so to no post of a channel.
pub(super) fn of(row: &Message, chat: PeerId, reached: MessageId) -> Option<bool> {
    // Everything in the group from before a move counts as read.
    let read = || row.peer != chat || row.id.0 <= reached.0;
    (portraits::own(row) && !content::service(row)).then(read)
}

/// The same for the last message of a chat in the list.
pub(super) fn last(m: &Model, chat: &Dialog) -> Option<bool> {
    let id = chat.head.id.filter(|_| chat.head.outgoing)?;
    Some(id.0 <= m.reached(chat.peer).0)
}

#[cfg(test)]
mod tests;
