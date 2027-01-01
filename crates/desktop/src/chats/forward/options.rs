// SPDX-License-Identifier: GPL-3.0-or-later
//! What goes to the other chat, and what its copies leave out. MawGram
//! 005e8da8, ui/chat/forward_options_box.cpp.
use crate::chats::{
    presence::plural,
    question::{Click, tick},
};
use eframe::egui::Ui;
use oblique_telegram::{Hide, Kind, Message, MessageId};

/// Never a name or another word of the messages.
fn forms(kind: &Kind) -> [&'static str; 3] {
    match kind {
        Kind::Photo => ["фотография", "фотографии", "фотографий"],
        Kind::Video { .. } => ["видео"; 3],
        Kind::Gif => ["GIF"; 3],
        Kind::Voice { .. } => [
            "голосовое сообщение",
            "голосовых сообщения",
            "голосовых сообщений",
        ],
        Kind::Round { .. } => ["видеосообщение", "видеосообщения", "видеосообщений"],
        Kind::Audio { .. } => ["аудиофайл", "аудиофайла", "аудиофайлов"],
        Kind::Sticker { .. } => ["стикер", "стикера", "стикеров"],
        Kind::File { .. } => ["файл", "файла", "файлов"],
        Kind::Contact { .. } => ["контакт", "контакта", "контактов"],
        Kind::Poll { .. } => ["опрос", "опроса", "опросов"],
        Kind::Checklist { .. } => ["список задач", "списка задач", "списков задач"],
        Kind::Dice { .. } => ["бросок", "броска", "бросков"],
        Kind::Game { .. } => ["игра", "игры", "игр"],
        _ => ["сообщение", "сообщения", "сообщений"],
    }
}

/// «2 видео, 1 файл», in the order of the chat.
pub(super) fn what(rows: &[Message]) -> String {
    let mut counts: Vec<([&str; 3], u32)> = vec![];
    for row in rows {
        let forms = forms(&row.extra.kind);
        match counts.iter_mut().find(|(known, _)| *known == forms) {
            Some((_, count)) => *count += 1,
            None => counts.push((forms, 1)),
        }
    }
    let part = |(forms, n)| format!("{n} {}", plural(n, forms));
    let parts: Vec<_> = counts.into_iter().map(part).collect();
    parts.join(", ")
}

/// Which of several messages stands in the way.
pub(super) fn which(rows: &[Message], id: MessageId) -> Option<String> {
    let index = rows.iter().position(|row| row.id == id)?;
    let kind = forms(&rows[index].extra.kind)[0];
    (rows.len() > 1).then(|| format!("Мешает {kind}, {} из {}.", index + 1, rows.len()))
}

/// Words which stand below something else, and which a copy can leave out.
fn captions(rows: &[Message]) -> usize {
    let has = |row: &&Message| {
        let below = matches!(
            row.extra.kind,
            Kind::Photo
                | Kind::Video { .. }
                | Kind::Gif
                | Kind::Voice { .. }
                | Kind::Audio { .. }
                | Kind::File { .. }
        );
        below && !row.text.is_empty()
    };
    rows.iter().filter(has).count()
}

/// Dice have nothing to hide, and a page always says whose it is.
fn offered(rows: &[Message]) -> bool {
    let dice = |row: &Message| matches!(row.extra.kind, Kind::Dice { .. });
    !rows.iter().any(|row| row.extra.rich) && !rows.iter().all(dice)
}

/// Two switches for three choices: a copy without its caption never names the
/// sender, and one with the name always has the caption.
pub(super) fn show(ui: &mut Ui, rows: &[Message], hide: &mut Hide) -> Click {
    if !offered(rows) {
        return Click::No;
    }
    let album = rows[0].extra.album;
    let one = rows.len() == 1 || album.is_some() && rows.iter().all(|r| r.extra.album == album);
    let mut names = *hide == Hide::Nothing;
    let label = if one {
        "Показать имя отправителя"
    } else {
        "Показать имена отправителей"
    };
    let first = tick(ui, &mut names, label);
    if first == Click::Own {
        *hide = if names { Hide::Nothing } else { Hide::Names };
    }
    let label = match captions(rows) {
        0 => return first,
        1 => "Показать подпись",
        _ => "Показать подписи",
    };
    let mut captions = *hide != Hide::Captions;
    let second = tick(ui, &mut captions, label);
    if second == Click::Own {
        *hide = if captions {
            Hide::Names
        } else {
            Hide::Captions
        };
    }
    first.and(second)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::{PeerId, TextKind};

    fn row(kind: Kind, text: &str) -> Message {
        let mut row = Message {
            peer: PeerId(1),
            id: MessageId(1),
            text: text.into(),
            text_kind: TextKind::Other,
            outgoing: false,
            date: 1,
            edited: false,
            document: None,
            byline: Default::default(),
            extra: Default::default(),
        };
        row.extra.kind = kind;
        row
    }

    fn file() -> Kind {
        Kind::File {
            name: "Тайный.pdf".into(),
        }
    }

    #[test]
    fn what_goes_is_counted_without_a_word_of_it() {
        let film = || row(Kind::Video { seconds: 5 }, "Секрет");
        let several = [film(), row(file(), ""), film()];
        assert_eq!(what(&several), "2 видео, 1 файл");
        let letters: Vec<_> = (0..5).map(|_| row(Kind::Text, "а")).collect();
        assert_eq!(what(&letters), "5 сообщений");
        assert_eq!(what(&letters[..1]), "1 сообщение");
        assert_eq!(which(&letters[..1], MessageId(1)), None);
        assert_eq!(which(&several, MessageId(2)), None);
        let mut rows = several;
        rows[1].id = MessageId(2);
        let second = which(&rows, MessageId(2));
        assert_eq!(second.as_deref(), Some("Мешает файл, 2 из 3."));
    }

    #[test]
    fn a_choice_is_offered_only_where_it_does_something() {
        let dice = || {
            let emoji = "🎲".into();
            row(Kind::Dice { emoji, value: 3 }, "")
        };
        assert!(!offered(&[dice(), dice()]));
        assert!(offered(&[dice(), row(Kind::Text, "а")]));
        let mut page = row(Kind::Text, "а");
        page.extra.rich = true;
        assert!(!offered(&[row(Kind::Text, "а"), page]));
        // A sticker has no words below it, and a text is no caption.
        let sticker = Kind::Sticker { emoji: "".into() };
        let rows = [row(sticker, "а"), row(Kind::Text, "а"), row(file(), "")];
        assert_eq!(captions(&rows), 0);
        assert_eq!(captions(&[row(file(), "а"), row(Kind::Photo, "а")]), 2);
    }
}
