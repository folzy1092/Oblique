// SPDX-License-Identifier: GPL-3.0-or-later
//! Day boundaries and confirmed read positions on the visible slice.
use crate::theme::Palette;
use eframe::egui::{FontId, Galley, Pos2, Rect, Ui, pos2, vec2};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use oblique_telegram::{GroupInfo, Message, MessageId, PeerId};
use std::collections::VecDeque;
use std::sync::Arc;

pub fn may_copy(peer: PeerId, group: Option<&GroupInfo>) -> bool {
    // Whether the chat allows it. A single message can forbid it by itself,
    // so everything that takes a text also asks `content::free`.
    match group {
        None => peer.0 > 0,
        Some(info) => info.may_copy(),
    }
}

pub(super) fn day(seconds: i32, zone: &TimeZone) -> Option<Date> {
    if seconds <= 0 {
        return None;
    }
    Some(
        zone.to_datetime(Timestamp::from_second(seconds.into()).ok()?)
            .date(),
    )
}

pub(super) fn day_label(date: Date) -> String {
    let months = [
        "января",
        "февраля",
        "марта",
        "апреля",
        "мая",
        "июня",
        "июля",
        "августа",
        "сентября",
        "октября",
        "ноября",
        "декабря",
    ];
    format!(
        "{} {} {}",
        date.day(),
        months[date.month() as usize - 1],
        date.year()
    )
}

/// The row with the mark above it. An own message can stand between it and the
/// read position. MawGram 005e8da8, History::calculateFirstUnreadMessage.
pub(super) fn first_unread(
    rows: &VecDeque<Message>,
    read: MessageId,
    complete: bool,
) -> Option<MessageId> {
    let start = rows.partition_point(|row| row.id.0 <= read.0);
    // Do not invent a boundary when the preceding page has not loaded.
    if read.0 < 0 || start == 0 && !complete {
        return None;
    }
    let mut later = rows.range(start..);
    later.find(|row| row.counts()).map(|row| row.id)
}

fn boundary(
    row: &Message,
    previous: Option<&Message>,
    complete: bool,
    unread: Option<MessageId>,
    zone: &TimeZone,
) -> Option<String> {
    let date = day(row.date, zone)
        .filter(|date| previous.map_or(complete, |before| day(before.date, zone) != Some(*date)));
    let unread = unread == Some(row.id);
    match (date.map(day_label), unread) {
        (Some(title), true) => Some(format!("{title} · Непрочитанные")),
        (Some(title), false) => Some(title),
        (None, true) => Some("Непрочитанные".into()),
        _ => None,
    }
}

pub struct Markers<'a> {
    pub complete: bool,
    /// From `first_unread`.
    pub unread: Option<MessageId>,
    /// From `Timeline::missed`.
    pub missed: Option<(MessageId, &'static str)>,
    pub zone: &'a TimeZone,
    pub palette: Palette,
}

#[derive(Default)]
pub(super) struct Boundary {
    pub title: Option<String>,
    pub joined: bool,
}

impl Markers<'_> {
    pub(super) fn before(&self, row: Option<&Message>, previous: Option<&Message>) -> Boundary {
        let Some(row) = row else {
            return Boundary::default();
        };
        let title = boundary(row, previous, self.complete, self.unread, self.zone);
        // The hole is between the last old row and the first new one.
        let missed = self.missed.filter(|(kept, _)| {
            row.id.0 > kept.0 && previous.is_some_and(|before| before.id.0 <= kept.0)
        });
        let title = match (missed, title) {
            (Some((_, missed)), Some(title)) => Some(format!("{missed} · {title}")),
            (Some((_, missed)), None) => Some(missed.into()),
            (None, title) => title,
        };
        let joined =
            title.is_none() && previous.is_some_and(|prev| super::bubbles::can_join(prev, row));
        Boundary { title, joined }
    }

    pub(super) fn heading(&self, ui: &Ui, width: f32, title: String) -> Arc<Galley> {
        let font = FontId::proportional(12.);
        ui.painter()
            .layout(title, font, self.palette.text, (width - 34.).max(80.))
    }

    pub(super) fn paint(&self, ui: &Ui, top: Pos2, width: f32, heading: Arc<Galley>) {
        let size = heading.size() + vec2(18., 8.);
        let rect =
            Rect::from_center_size(pos2(top.x + width * 0.5, top.y + size.y * 0.5 + 4.), size);
        ui.painter().rect_filled(rect, 12., self.palette.panel);
        ui.painter()
            .galley(rect.min + vec2(9., 4.), heading, self.palette.text);
    }
}

/// The room which a heading takes above its row.
pub(super) fn height(heading: &Galley) -> f32 {
    heading.size().y + 16.
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::{GroupDetails, GroupKind};

    fn row(id: i32, seconds: i32) -> Message {
        Message {
            byline: Default::default(),
            peer: PeerId(1),
            id: MessageId(id),
            text: String::new(),
            date: seconds,
            outgoing: false,
            text_kind: oblique_telegram::TextKind::Plain,
            edited: false,
            document: None,
            extra: Default::default(),
        }
    }

    #[test]
    fn date_and_confirmed_read_boundary_follow_local_days_and_history_edges() {
        let utc = TimeZone::UTC;
        let earlier = row(5, 86_399);
        let mut later = row(90, 86_400);
        let shifted = TimeZone::fixed(jiff::tz::offset(3));
        let shown = |later: &Message, zone| {
            let rows = VecDeque::from([earlier.clone(), later.clone()]);
            let unread = first_unread(&rows, MessageId(5), false);
            boundary(later, Some(&earlier), false, unread, zone)
        };
        assert_eq!(boundary(&later, None, false, None, &utc), None);
        assert_eq!(
            shown(&later, &utc).as_deref(),
            Some("2 января 1970 · Непрочитанные")
        );
        assert_eq!(shown(&later, &shifted).as_deref(), Some("Непрочитанные"));
        later.outgoing = true;
        assert_eq!(shown(&later, &shifted), None);
        // An own message which the server has sent at a chosen time is news.
        later.extra.scheduled = true;
        assert_eq!(shown(&later, &shifted).as_deref(), Some("Непрочитанные"));
        later.extra.scheduled = false;
        assert_eq!(
            boundary(&later, None, true, None, &utc).as_deref(),
            Some("2 января 1970")
        );
        assert_eq!(boundary(&row(1, 0), None, true, None, &utc), None);
    }

    #[test]
    fn the_unread_mark_stands_above_the_first_row_that_counts() {
        let mut rows: VecDeque<_> = (3..9).map(|id| row(id, id)).collect();
        let first =
            |rows: &_, read, complete| first_unread(rows, MessageId(read), complete).map(|id| id.0);
        assert_eq!(first(&rows, 4, false), Some(5));
        // Own rows do not count, whatever their kind is.
        rows[2].outgoing = true;
        rows[3].outgoing = true;
        assert_eq!(first(&rows, 4, false), Some(7));
        assert_eq!(first(&rows, 8, true), None);
        // Something earlier can be unread too, but it is not loaded.
        assert_eq!(first(&rows, 2, false), None);
        assert_eq!(first(&rows, 2, true), Some(3));
        assert_eq!(first(&rows, -1, true), None);
    }

    #[test]
    fn unknown_or_protected_group_has_no_copy_action() {
        assert!(may_copy(PeerId(8), None));
        let group = PeerId(-12);
        assert!(!may_copy(group, None));
        assert!(!may_copy(group, Some(&GroupInfo::Partial)));
        assert!(!may_copy(group, Some(&GroupInfo::Unavailable)));
        let mut details = GroupDetails {
            kind: GroupKind::Group,
            members: None,
            role: None,
            protected: true,
            admin: Box::default(),
            personal: None,
            defaults: None,
            community: false,
        };
        assert!(!may_copy(group, Some(&GroupInfo::Active(details.clone()))));
        details.protected = false;
        assert!(may_copy(group, Some(&GroupInfo::Active(details))));
    }
}
