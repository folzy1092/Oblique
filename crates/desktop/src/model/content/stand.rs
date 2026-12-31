// SPDX-License-Identifier: GPL-3.0-or-later
//! The rows of one group of the offline stand, one for most kinds.
use oblique_telegram::{
    Kind::{self, *},
    Message, Picture, ServerClock, TextKind,
};
use std::time::Instant;

/// Previews of drawn hills under a low sun, 40x30 and 24x40.
const WIDE: &[u8] = &[
    1, 30, 40, 181, 69, 35, 186, 198, 187, 152, 224, 84, 17, 93, 171, 201, 180, 141, 160, 244, 53,
    151, 33, 191, 58, 69, 138, 93, 141, 183, 118, 56, 162, 159, 230, 29, 155, 113, 237, 154, 92,
    160, 228, 71, 69, 45, 20, 114, 143, 152, 202, 146, 70, 145, 183, 57, 201, 166, 211, 50, 104,
    201, 173, 238, 114, 151, 98, 188, 219, 25, 14, 11, 17, 208, 250, 212, 70, 230, 83, 38, 253,
    216, 246, 237, 85, 242, 104, 201, 163, 65, 243, 51, 74, 27, 180, 126, 31, 229, 111, 210, 138,
    205, 201, 162, 149, 144, 249, 217,
];
const HIGH: &[u8] = &[
    1, 40, 24, 181, 69, 0, 134, 25, 4, 17, 237, 69, 97, 99, 162, 225, 69, 75, 6, 55, 28, 245, 237,
    69, 22, 19, 157, 140, 155, 121, 204, 45, 234, 167, 168, 173, 21, 33, 148, 50, 156, 131, 222,
    178, 106, 104, 46, 26, 18, 70, 50, 167, 181, 110, 227, 115, 8, 202, 198, 131, 16, 170, 75, 16,
    0, 238, 104, 172, 201, 102, 121, 91, 44, 120, 236, 7, 65, 69, 28, 163, 115, 33, 220, 104, 220,
    104, 162, 139, 153, 134, 227, 69, 20, 81, 112, 63,
];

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
        Photo,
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
    let mut pictures = [
        Picture::lab(1280, 960, WIDE, false),
        Picture::lab(720, 1200, HIGH, false),
        Picture::lab(300, 225, WIDE, true),
    ]
    .into_iter();
    let start = rows.len() - kinds.len();
    for (row, kind) in rows[start..].iter_mut().zip(kinds) {
        row.edited = false;
        row.text_kind = TextKind::Other;
        row.text.clear();
        match kind {
            Service(_) => row.byline = Default::default(),
            Photo => {
                row.extra.picture = pictures.next();
                if pictures.len() == 2 {
                    row.text.push_str("Встречаемся здесь");
                }
            }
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
