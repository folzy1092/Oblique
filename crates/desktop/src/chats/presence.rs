// SPDX-License-Identifier: GPL-3.0-or-later
//! The line under a chat title: typing, a person's last visit or a group's
//! size. Wording and rounding follow OnlineText in MawGram's
//! data_peer_values.cpp.
use super::{Model, Palette, PeerId, egui};
use egui::{Align, Id, Label, Layout, RichText, Sense, Ui, vec2};
use jiff::{Timestamp, ToSpan, tz::TimeZone};
use oblique_telegram::profile::Presence;
use oblique_telegram::{GroupDetails, GroupInfo, GroupKind};
use std::time::Duration;

#[cfg(test)]
mod tests;

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// As tall as the buttons beside the title, with or without a second line.
const HEIGHT: f32 = 36.;

/// Where the text is shown. Details always name the exact time.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
    Header,
    Details,
}

/// Russian forms for 1, 2 and 5.
pub(crate) fn plural(n: u32, forms: [&'static str; 3]) -> &'static str {
    match (n % 100, n % 10) {
        (11..=14, _) => forms[2],
        (_, 1) => forms[0],
        (_, 2..=4) => forms[1],
        _ => forms[2],
    }
}

pub(super) fn messages(n: u32) -> String {
    let forms = ["сообщение", "сообщения", "сообщений"];
    format!("{n} {}", plural(n, forms))
}

pub(super) fn members(broadcast: bool, n: u32) -> String {
    let forms = if broadcast {
        ["подписчик", "подписчика", "подписчиков"]
    } else {
        ["участник", "участника", "участников"]
    };
    format!("{n} {}", plural(n, forms))
}

/// The text now, and the whole seconds until it changes by itself.
fn describe(
    presence: Presence,
    now: i64,
    form: Form,
    seconds: bool,
    zone: &TimeZone,
) -> (String, Option<i64>) {
    let fixed = |text: &str| (text.to_owned(), None);
    let at = match presence {
        Presence::Online { expires } if i64::from(expires) > now => {
            return ("в сети".into(), Some(i64::from(expires) - now));
        }
        // Nobody said that the person left, but the promise has run out.
        Presence::Online { expires } => i64::from(expires),
        Presence::LastSeen { at } => i64::from(at),
        Presence::Recently => return fixed("был(а) недавно"),
        Presence::LastWeek => return fixed("был(а) на этой неделе"),
        Presence::LastMonth => return fixed("был(а) в этом месяце"),
        Presence::LongAgo => return fixed("был(а) давно"),
        Presence::Support => return fixed("поддержка"),
        Presence::Service => return fixed("служебные уведомления"),
        Presence::Bot { users: None } => return fixed("бот"),
        Presence::Bot { users: Some(n) } => {
            let users = plural(n, ["пользователь", "пользователя", "пользователей"]);
            return (format!("{n} {users} в месяц"), None);
        }
    };
    let passed = (now - at).max(0);
    if form == Form::Header {
        let (minutes, hours) = (passed / MINUTE, passed / HOUR);
        if minutes == 0 {
            return ("был(а) только что".into(), Some(at + MINUTE - now));
        }
        if minutes < 60 {
            let word = plural(minutes as u32, ["минуту", "минуты", "минут"]);
            let next = (minutes + 1) * MINUTE - passed;
            return (format!("был(а) {minutes} {word} назад"), Some(next));
        }
        if hours < 12 {
            let word = plural(hours as u32, ["час", "часа", "часов"]);
            let next = (hours + 1) * HOUR - passed;
            return (format!("был(а) {hours} {word} назад"), Some(next));
        }
    }
    let local = |second| {
        Timestamp::from_second(second)
            .ok()
            .map(|time| time.to_zoned(zone.clone()))
    };
    let (Some(seen), Some(today)) = (local(at), local(now)) else {
        return fixed("был(а) давно");
    };
    let time = seen.strftime(if seconds { "%H:%M:%S" } else { "%H:%M" });
    let midnight = || {
        let midnight = today.tomorrow().ok()?.start_of_day().ok()?;
        Some(midnight.timestamp().as_second() - now)
    };
    if seen.date() == today.date() {
        (format!("был(а) сегодня в {time}"), midnight())
    } else if seen.date().checked_add(1.day()).ok() == Some(today.date()) {
        (format!("был(а) вчера в {time}"), midnight())
    } else if form == Form::Header {
        fixed(&format!("был(а) {}", seen.strftime("%d.%m.%Y")))
    } else {
        fixed(&format!("был(а) {} в {time}", seen.strftime("%d.%m.%Y")))
    }
}

/// The current text. Wakes the window only for the moment it changes.
pub(super) fn person(
    ctx: &egui::Context,
    m: &Model,
    p: Palette,
    peer: PeerId,
    form: Form,
) -> Option<String> {
    let presence = m.profile.presence(peer)?;
    // The only place where visits meet the current time. The computer's clock
    // may be wrong, so it only serves until Telegram has named the time.
    let now = m.clock.now().map_or_else(
        || Timestamp::now().as_second(),
        |time| time.as_secs() as i64,
    );
    let (text, change) = describe(presence, now, form, p.seconds, &TimeZone::system());
    if let Some(change) = change {
        ctx.request_repaint_after(Duration::from_secs(change.clamp(1, DAY) as u64));
    }
    Some(text)
}

fn group(info: &GroupDetails) -> String {
    let broadcast = info.kind == GroupKind::Broadcast;
    match info.members {
        Some(n) => members(broadcast, n),
        None if broadcast => "канал".into(),
        None if info.kind == GroupKind::Community => "сообщество".into(),
        None => "группа".into(),
    }
}

/// The title and the line under it. Returns the title if it was activated.
pub(super) fn heading(
    ui: &mut Ui,
    m: &mut Model,
    p: Palette,
    peer: PeerId,
    title: &str,
    width: f32,
) -> Option<Id> {
    let typing = m.typing.remaining(peer, std::time::Instant::now());
    let status = if let Some(ttl) = typing {
        ui.ctx().request_repaint_after(ttl);
        Some(RichText::new("печатает…").color(p.primary))
    } else {
        let text = match m.dialog(peer).and_then(|d| d.group.clone()).as_deref() {
            None => person(ui.ctx(), m, p, peer, Form::Header),
            Some(GroupInfo::Active(info)) => Some(group(info)),
            Some(_) => None,
        };
        text.map(|text| RichText::new(text).color(p.muted))
    };
    let title = Label::new(RichText::new(title).size(16.).strong().color(p.chat_name))
        .truncate()
        .sense(Sense::click());
    let size = vec2(width, HEIGHT);
    let Some(status) = status else {
        let title = ui.add_sized(size, title);
        return title.clicked().then_some(title.id);
    };
    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.y = 0.;
        let title = ui.add(title);
        let status = ui.add(
            Label::new(status.size(12.))
                .truncate()
                .selectable(false)
                // A larger target for the pointer, not another stop for Tab.
                .sense(Sense::CLICK),
        );
        (title.clicked() || status.clicked()).then_some(title.id)
    })
    .inner
}
