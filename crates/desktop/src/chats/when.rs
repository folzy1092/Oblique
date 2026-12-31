// SPDX-License-Identifier: GPL-3.0-or-later
//! When a chat of the list has got its last message, and who has written it.
//! MawGram 005e8da8, Ui::FormatDialogsDate and HistoryItem::toPreview.
use crate::theme::Palette;
use eframe::egui::{
    Align2, FontId, Painter, Pos2, pos2,
    text::{LayoutJob, TextWrapping},
};
use jiff::{Timestamp, tz::TimeZone};
use oblique_telegram::Head;

/// A message of the last evening still has its time in the morning.
const RECENT: i64 = 20 * 3600;
/// Between the time and whatever stands before it.
const SKIP: f32 = 5.;
/// Of the line, which the name of a channel or a group can fill by itself.
const NAME: f32 = 0.6;

pub(super) struct Times {
    now: Option<i64>,
    zone: TimeZone,
}

impl Times {
    pub fn new(now: Option<i64>) -> Self {
        let zone = TimeZone::system();
        Self { now, zone }
    }

    /// The chat, the author and the time of a message for a screen reader.
    pub fn read(&self, chat: &str, head: &Head) -> String {
        let time = self.now.and_then(|now| label(head.date, now, &self.zone));
        let parts = [Some(chat), head.who.name(), time.as_deref()];
        parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
    }

    /// Paints the time at the right end of the upper line, whose middle is
    /// `y`. Returns where the rest of the line has to end.
    pub fn paint(&self, painter: &Painter, right: Pos2, head: &Head, p: &Palette) -> f32 {
        let Some(label) = self.now.and_then(|now| label(head.date, now, &self.zone)) else {
            return right.x;
        };
        let font = FontId::proportional(13.);
        let place = painter.text(right, Align2::RIGHT_CENTER, label, font, p.muted);
        place.left() - SKIP
    }
}

fn label(date: i32, now: i64, zone: &TimeZone) -> Option<String> {
    let at = |second| Some(Timestamp::from_second(second).ok()?.to_zoned(zone.clone()));
    let date = (date > 0).then_some(i64::from(date))?;
    let (sent, today) = (at(date)?, at(now)?);
    let days = (today.date() - sent.date()).get_days().abs();
    Some(if days == 0 || (now - date).abs() < RECENT {
        sent.strftime("%H:%M").to_string()
    } else if days < 7 {
        let names = ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"];
        names[sent.weekday().to_monday_zero_offset() as usize].to_owned()
    } else {
        sent.strftime("%d.%m.%Y").to_string()
    })
}

/// Paints the name before the line of the message and returns where the line
/// itself begins.
pub(super) fn paint_name(painter: &Painter, left: Pos2, head: &Head, p: &Palette) -> Pos2 {
    let Some(name) = head.who.name() else {
        return left;
    };
    let font = FontId::proportional(14.);
    let line = format!("{name}: ");
    let mut galley = painter.layout_no_wrap(line, font.clone(), p.list_accent);
    let room = (painter.clip_rect().right() - left.x).max(0.) * NAME;
    let mut width = galley.size().x;
    if width > room {
        let mut job = LayoutJob::simple_singleline(name.to_owned(), font, p.list_accent);
        job.wrap = TextWrapping::truncate_at_width(room - SKIP);
        galley = painter.layout_job(job);
        width = galley.size().x + SKIP;
    }
    let top = left.y - galley.size().y / 2.;
    painter.galley(pos2(left.x, top), galley, p.list_accent);
    pos2(left.x + width, left.y)
}

#[cfg(test)]
mod tests;
