// SPDX-License-Identifier: GPL-3.0-or-later
//! The rows of one group of the offline stand, one for most kinds.
use oblique_telegram::{
    Author, Dialog, Headers,
    Kind::{self, *},
    LoadedPicture, Mark, Marks, Message, MessageId, PeerId, Picture, PictureFile, Reply,
    ServerClock, Style, Target, TextKind, WantedPicture, Who,
};
use std::{sync::Arc, time::Instant};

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

/// There is no network here, so the stand draws the pictures itself: the same
/// hills as in the previews.
pub(in crate::model) fn load(wanted: &WantedPicture) -> Option<LoadedPicture> {
    let (w, h) = (wanted.file.width, wanted.file.height);
    // So that no two chats look the same.
    let turn = match wanted.picture.is_face() {
        true => wanted.peer.0.unsigned_abs() % 3,
        false => 0,
    };
    let image = image::RgbImage::from_fn(w.into(), h.into(), |x, y| {
        let (x, y) = (x as f32 / f32::from(w), y as f32 / f32::from(h));
        let ground = 0.72 + 0.06 * (x * 9.).sin();
        let hills = 0.55 + 0.1 * (x * 5. + 1.).sin();
        let sun = ((x - 0.7).powi(2) + ((y - 0.38) * f32::from(h) / f32::from(w)).powi(2)).sqrt();
        let mut color = if y > ground {
            [26, 56, 56]
        } else if y > hills {
            [52, 70, 88]
        } else if sun < 0.05 {
            [255, 228, 176]
        } else {
            [250, (170. - 40. * y) as u8, (80. + 120. * y) as u8]
        };
        color.rotate_left(turn as usize);
        image::Rgb(color)
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Jpeg).ok()?;
    Some(LoadedPicture::lab(bytes.into_inner()))
}

/// For most chats, and none for the others.
pub(in crate::model) fn face(peer: PeerId) -> Option<Arc<Picture>> {
    let number = peer.0.unsigned_abs() % 1000;
    (number % 4 != 0).then(|| Picture::lab_face(peer, number as i64, WIDE))
}

/// Every look which the author of a text can give it.
fn formatted(row: &mut Message) {
    let hidden = |address: &str| Style::Hidden(address.into());
    let parts = [
        ("План", vec![Style::Bold]),
        (" на субботу: ", vec![]),
        ("https://example.org/маршрут", vec![Style::Address]),
        (" и ", vec![]),
        ("карта", vec![hidden("https://example.org/map?day=6")]),
        (", ", vec![]),
        ("старая", vec![hidden("tg://resolve?domain=example")]),
        (".\n", vec![]),
        ("Выходим в девять, берём воду и плащи.", vec![Style::Quote]),
        ("\nПароль от домика ", vec![]),
        ("северный ветер", vec![Style::Spoiler]),
        (", ", vec![]),
        ("не", vec![Style::Underline, Style::Bold]),
        (" ", vec![]),
        ("теряйте", vec![Style::Italic]),
        (" ", vec![]),
        ("ключ", vec![Style::Strike]),
        (" карту. Команда ", vec![]),
        ("track --save", vec![Style::Code]),
        (":\n", vec![]),
        ("km = 14\nup = 620", vec![Style::Block]),
        ("\nПишите на ", vec![]),
        ("trip@example.org", vec![Style::Email]),
    ];
    let mut marks = Vec::new();
    for (text, styles) in parts {
        let start = row.text.len();
        row.text.push_str(text);
        marks.extend(
            styles
                .into_iter()
                .map(|s| Mark::lab(start..row.text.len(), s)),
        );
    }
    row.extra.marks = Marks::lab(marks);
    row.text_kind = TextKind::Formatted;
}

/// Beyond the numbers of the loaded rows and those which the stand sends.
const UNLOADED: i32 = 901;
const DELETED: i32 = 950;

fn author(name: &str, color: u8) -> Option<Author> {
    let name = name.into();
    Some(Author { name, color })
}

/// Messages of the group which are not in its loaded history.
pub(in crate::model) fn unloaded() -> Vec<Message> {
    let rows = [
        ("Борис", 5, "Кто берёт палатку?"),
        ("Анна", 2, "Палатку берёт Вера, а котелок и горелку несу я."),
        ("Вера", 6, "Да, палатка у меня."),
    ];
    let row = |((name, color, text), id): ((&str, u8, &str), i32)| Message {
        peer: PeerId(-3),
        id: MessageId(id),
        text: text.into(),
        text_kind: TextKind::Plain,
        outgoing: false,
        date: 1_799_900_000 + id * 60,
        edited: false,
        document: None,
        byline: oblique_telegram::Byline {
            author: author(name, color),
            speaker: author(name, color),
            ..Default::default()
        },
        extra: Default::default(),
    };
    rows.into_iter().zip(UNLOADED - 1..).map(row).collect()
}

fn answer(row: &mut Message, id: MessageId, quote: Option<&str>) {
    let reply = Reply {
        to: Target::Here(id),
        quote: quote.map(Into::into),
        spare: false,
    };
    row.extra.above = Some(Arc::new(Headers {
        reply: Some(reply),
        ..Default::default()
    }));
}

fn forward(row: &mut Message, name: &str, color: u8) {
    row.extra.above = Some(Arc::new(Headers {
        reply: None,
        forward: author(name, color),
        copied: true,
    }));
    row.text_kind = TextKind::Other;
}

/// Rows which answer others or come from somewhere else.
fn headed(rows: &mut [Message]) {
    let [.., anna, loaded, unloaded, deleted, quoted, person, post] = rows else {
        return;
    };
    named(anna, "Анна", 2);
    anna.text = "Беру термос, верёвку и карту. Кто возьмёт палатку?".into();
    answer(loaded, anna.id, None);
    answer(unloaded, MessageId(UNLOADED), None);
    answer(deleted, MessageId(DELETED), None);
    answer(quoted, anna.id, Some("Кто возьмёт палатку?"));
    forward(person, "Пётр Ильин", 0);
    forward(post, "Новости гор (Мария)", 4);
}

/// When and by whom the last message of a chat was written.
pub(in crate::model) fn written(row: &mut Dialog, clock: &ServerClock) {
    let now = clock.now().map_or(0, |now| now.as_secs() as i32);
    let hours = [1, 3, 14, 26, 49, 75, 170, 400, 2, 9000];
    row.head.date = now - 3600 * hours[(row.peer.0 as usize - 1) % hours.len()];
    let person = |name: &str, first: &str| Who::Person(name.into(), first.len() as u16);
    row.head.who = match row.peer.0 {
        5 => person("Анна Мария Ильина", "Анна Мария"),
        9 => Who::You,
        _ => Who::Nobody,
    };
    // Nobody has read the first of these two.
    if let ahead @ 0..=1 = 9 - row.peer.0 {
        row.head.outgoing = true;
        row.head.id = Some(MessageId(row.top_message.0 - 3 + ahead as i32));
    }
}

fn named(row: &mut Message, name: &str, color: u8) {
    row.byline = oblique_telegram::Byline {
        brief: oblique_telegram::Brief::Speaker(name.len() as u16),
        author: author(name, color),
        speaker: author(name, color),
        group: 10 + u64::from(color),
        // Some of them have a photograph.
        portrait: oblique_telegram::Portrait::Of(PeerId(1000 + i64::from(color))),
        ..Default::default()
    };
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
        Text,
        Audio {
            name: "Хор – Лето".into(),
        },
    ];
    let picture = |id, (w, h): (u16, u16), preview, spoiler| {
        let file = PictureFile::lab(b'x', w, h, 1);
        Picture::lab_with_files(id, (w, h), preview, spoiler, &[file])
    };
    let mut pictures = [
        picture(1, (1280, 960), WIDE, false),
        picture(2, (720, 1200), HIGH, false),
        picture(3, (300, 225), WIDE, true),
    ]
    .into_iter();
    let start = rows.len() - kinds.len();
    headed(&mut rows[..start]);
    if let [_, _, photo, _, _, voice, ..] = &mut rows[start..] {
        named(photo, "Борис", 5);
        answer(voice, photo.id, None);
    }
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
    let [.., rich, closed, timed, last] = rows else {
        return;
    };
    named(last, "Вера", 6);
    formatted(rich);
    closed
        .text
        .push_str("Защищённое сообщение нельзя скопировать.");
    closed.extra.protected = true;
    timed.text.push_str("Это сообщение исчезнет через минуту.");
    timed.extra.expires = clock.now().map(|now| now.as_secs() as i32 + 60);
}
