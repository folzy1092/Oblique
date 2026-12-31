// SPDX-License-Identifier: GPL-3.0-or-later
//! Day boundaries and confirmed read positions on the visible slice.
use crate::theme::Palette;
use eframe::egui::{FontId, Pos2, Rect, Ui, pos2, vec2};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use oblique_telegram::{GroupInfo, Message, MessageId, PeerId};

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

fn boundary(
    row: &Message,
    previous: Option<&Message>,
    complete: bool,
    read: Option<MessageId>,
    zone: &TimeZone,
) -> Option<String> {
    let date = day(row.date, zone)
        .filter(|date| previous.map_or(complete, |before| day(before.date, zone) != Some(*date)));
    // Do not invent a boundary when the preceding page has not loaded.
    let unread = row.counts()
        && read.is_some_and(|id| {
            id.0 >= 0 && row.id.0 > id.0 && previous.map_or(complete, |prev| prev.id.0 <= id.0)
        });
    match (date.map(day_label), unread) {
        (Some(title), true) => Some(format!("{title} · Непрочитанные")),
        (Some(title), false) => Some(title),
        (None, true) => Some("Непрочитанные".into()),
        _ => None,
    }
}

pub struct Markers<'a> {
    pub complete: bool,
    pub read: Option<MessageId>,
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
        let title = boundary(row, previous, self.complete, self.read, self.zone);
        let joined =
            title.is_none() && previous.is_some_and(|prev| super::bubbles::can_join(prev, row));
        Boundary { title, joined }
    }

    pub(super) fn show(&self, ui: &Ui, top: Pos2, title: Option<String>) -> f32 {
        let Some(title) = title else {
            return 0.;
        };
        let width = ui.available_width();
        let galley = ui.painter().layout(
            title,
            FontId::proportional(12.),
            self.palette.text,
            (width - 34.).max(80.),
        );
        let size = galley.size() + vec2(18., 8.);
        let rect =
            Rect::from_center_size(pos2(top.x + width * 0.5, top.y + size.y * 0.5 + 4.), size);
        ui.painter().rect_filled(rect, 12., self.palette.panel);
        ui.painter()
            .galley(rect.min + vec2(9., 4.), galley, self.palette.text);
        size.y + 8.
    }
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
        let read = Some(MessageId(5));
        assert_eq!(boundary(&later, None, false, read, &utc), None);
        assert_eq!(
            boundary(&later, Some(&earlier), false, read, &utc).as_deref(),
            Some("2 января 1970 · Непрочитанные")
        );
        let shifted = TimeZone::fixed(jiff::tz::offset(3));
        assert_eq!(
            boundary(&later, Some(&earlier), false, read, &shifted).as_deref(),
            Some("Непрочитанные")
        );
        later.outgoing = true;
        assert_eq!(
            boundary(&later, Some(&earlier), false, read, &shifted),
            None
        );
        // An own message which the server has sent at a chosen time is news.
        later.extra.scheduled = true;
        assert_eq!(
            boundary(&later, Some(&earlier), false, read, &shifted).as_deref(),
            Some("Непрочитанные")
        );
        later.extra.scheduled = false;
        assert_eq!(
            boundary(&later, None, true, read, &utc).as_deref(),
            Some("2 января 1970")
        );
        assert_eq!(boundary(&row(1, 0), None, true, None, &utc), None);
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
