// SPDX-License-Identifier: GPL-3.0-or-later
//! The rows of one group of the offline stand, one for most kinds.
use oblique_telegram::{
    Kind::{self, *},
    Message, ServerClock, TextKind,
};
use std::time::Instant;

/// No server names its time here, and a timer needs one.
pub(in crate::model) fn start(clock: &ServerClock) {
    let now = jiff::Timestamp::now().as_second();
    clock.set(now.try_into().unwrap_or(i32::MAX), Instant::now());
}

/// Replaces the last rows. One of them stays only for a minute.
pub(in crate::model) fn mix(rows: &mut [Message], clock: &ServerClock) {
    let service = |line: &str| Service(line.into());
    let kinds = [
        service("Анна создаёт группу «Поход выходного дня»"),
        service("Анна добавляет в группу: Борис, Вера"),
        Photo,
        Voice { seconds: 12 },
        Sticker {
            emoji: "😀".into()
        },
        File {
            name: "маршрут.gpx".into(),
        },
        Video { seconds: 61 },
        Round { seconds: 7 },
        Venue {
            title: "Северный вход".into(),
        },
        Kind::Once {
            of: oblique_telegram::Once::Photo,
            gone: false,
        },
        service("Анна закрепляет сообщение"),
        Unsupported,
        Text,
        Text,
        Audio {
            name: "Хор – Лето".into(),
        },
    ];
    let start = rows.len() - kinds.len();
    for (row, kind) in rows[start..].iter_mut().zip(kinds) {
        row.edited = false;
        row.text_kind = TextKind::Other;
        row.text.clear();
        match kind {
            Service(_) => row.byline = Default::default(),
            Photo => row.text.push_str("Встречаемся здесь"),
            _ => (),
        }
        row.extra.kind = kind;
    }
    let [.., closed, timed, _] = rows else { return };
    closed
        .text
        .push_str("Защищённое сообщение нельзя скопировать.");
    closed.extra.protected = true;
    timed.text.push_str("Это сообщение исчезнет через минуту.");
    timed.extra.expires = clock.now().map(|now| now.as_secs() as i32 + 60);
}
