// SPDX-License-Identifier: GPL-3.0-or-later
//! What a row says about a message besides its text: the kind of an attachment
//! or a service line. MawGram 005e8da8, data/data_media_types.cpp (the names in
//! the chat list) and history/history_item.cpp (the service lines). No bytes,
//! file references or addresses for a request leave the worker with it.
use crate::{Document, Failure, Message, TextKind, authors, chats};
use grammers_client::tl::{enums as e, types as t};
use std::borrow::Cow;

/// People named by one service line. A larger number only counts the others.
const NAMED: usize = 5;
const PREVIEW: usize = 256;

/// Grows with the kinds of messages which the window can show.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Extra {
    pub kind: Kind,
    /// Only for reading in the window. No copy, quote, forward or picture.
    pub protected: bool,
    /// The date, by the server's clock, at which the row has to be gone.
    pub expires: Option<i32>,
    /// An own message that the server has sent at a chosen time.
    pub scheduled: bool,
}

/// What the chat list has to know about the last message besides its preview.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Head {
    /// The date, by the server's clock, at which the preview has to be gone.
    pub expires: Option<i32>,
    /// A service line, which can name people and the chat.
    pub service: bool,
    /// `Message::counts`.
    pub counts: bool,
}

/// A one-time attachment is never opened here.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Once {
    Photo,
    Video,
    Voice,
    Round,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub enum Kind {
    /// The text is the whole message.
    #[default]
    Text,
    Photo,
    Video {
        seconds: u32,
    },
    Gif,
    Voice {
        seconds: u32,
    },
    Round {
        seconds: u32,
    },
    Audio {
        name: Box<str>,
    },
    Sticker {
        emoji: Box<str>,
    },
    File {
        name: Box<str>,
    },
    Once {
        of: Once,
        gone: bool,
    },
    Location,
    LiveLocation,
    Venue {
        title: Box<str>,
    },
    Contact {
        name: Box<str>,
    },
    Poll {
        question: Box<str>,
    },
    Checklist {
        title: Box<str>,
    },
    Dice {
        emoji: Box<str>,
        value: i32,
    },
    Game {
        title: Box<str>,
    },
    Invoice {
        title: Box<str>,
    },
    Giveaway,
    GiveawayResults,
    Stream,
    /// The three kinds whose content the server or its author limits.
    Paid,
    Story,
    Unavailable,
    Empty,
    Unsupported,
    /// The whole line. A call is one side's message, not a line in the middle.
    Call(Box<str>),
    Service(Box<str>),
}

/// A length as the players show it: 0:12 or 1:02:03.
fn clock(seconds: u32) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn timed(name: &'static str, seconds: u32) -> Cow<'static, str> {
    if seconds == 0 {
        name.into()
    } else {
        format!("{name} {}", clock(seconds)).into()
    }
}

/// `before` and `after` surround a detail which the message can lack.
fn named(name: &'static str, before: &str, detail: &str, after: &str) -> Cow<'static, str> {
    if detail.is_empty() {
        name.into()
    } else {
        format!("{name}{before}{detail}{after}").into()
    }
}

impl Kind {
    /// The short line which names it. Empty for a plain text.
    pub fn line(&self) -> Cow<'_, str> {
        match self {
            Self::Text => "".into(),
            Self::Photo => "Фотография".into(),
            Self::Video { seconds } => timed("Видео", *seconds),
            Self::Gif => "GIF".into(),
            Self::Voice { seconds } => timed("Голосовое сообщение", *seconds),
            Self::Round { seconds } => timed("Видеосообщение", *seconds),
            Self::Audio { name } => named("Аудиофайл", " ", name, ""),
            Self::Sticker { emoji } => named("Стикер", " ", emoji, ""),
            Self::File { name } => named("Файл", " ", name, ""),
            Self::Once { of, gone } => match (of, gone) {
                (Once::Photo, false) => "Исчезающая фотография",
                (Once::Photo, true) => "Фотография больше недоступна",
                (Once::Video, false) => "Исчезающее видео",
                (Once::Video, true) => "Видео больше недоступно",
                (Once::Voice, false) => "Одноразовое голосовое сообщение",
                (Once::Voice, true) => "Голосовое сообщение больше недоступно",
                (Once::Round, false) => "Одноразовое видеосообщение",
                (Once::Round, true) => "Видеосообщение больше недоступно",
            }
            .into(),
            Self::Location => "Местоположение".into(),
            Self::LiveLocation => "Трансляция местоположения".into(),
            Self::Venue { title } => named("Местоположение", ": ", title, ""),
            Self::Contact { name } => named("Контакт", " ", name, ""),
            Self::Poll { question } => named("Опрос", ": ", question, ""),
            Self::Checklist { title } => named("Список задач", " «", title, "»"),
            Self::Dice { emoji, value } => {
                let line = named("Бросок", " ", emoji, "");
                if *value > 0 {
                    format!("{line}: {value}").into()
                } else {
                    line
                }
            }
            Self::Game { title } => named("Игра", " «", title, "»"),
            Self::Invoice { title } => named("Счёт", " «", title, "»"),
            Self::Giveaway => "Розыгрыш".into(),
            Self::GiveawayResults => "Итоги розыгрыша".into(),
            Self::Stream => "Видеотрансляция".into(),
            Self::Paid => "Платные фото и видео".into(),
            Self::Story => "История".into(),
            Self::Unavailable => "Сообщение недоступно".into(),
            Self::Empty => "Пустое сообщение".into(),
            Self::Unsupported => "Этот вид сообщений пока не поддерживается".into(),
            Self::Call(line) | Self::Service(line) => line.as_ref().into(),
        }
    }

    /// Only this line may stand for the message. Its content stays closed.
    pub fn withheld(&self) -> bool {
        matches!(
            self,
            Self::Once { .. } | Self::Paid | Self::Story | Self::Unavailable
        )
    }

    fn details(&self) -> &str {
        match self {
            Self::Audio { name } | Self::File { name } | Self::Contact { name } => name,
            Self::Sticker { emoji } | Self::Dice { emoji, .. } => emoji,
            Self::Venue { title }
            | Self::Checklist { title }
            | Self::Game { title }
            | Self::Invoice { title } => title,
            Self::Poll { question } => question,
            Self::Call(line) | Self::Service(line) => line,
            _ => "",
        }
    }
}

impl Extra {
    /// What it adds to the size of a row in memory.
    pub fn heap_bytes(&self) -> usize {
        self.kind.details().len()
    }
}

impl Message {
    /// The line for the chat list: the text, the kind or both.
    pub fn preview(&self) -> String {
        let line = self.extra.kind.line();
        let mut text = if self.text_kind == TextKind::Poll && !line.is_empty() {
            ""
        } else {
            self.text.as_str()
        }
        .chars()
        .take(PREVIEW);
        if line.is_empty() {
            return text.collect();
        }
        let mut result = line.into_owned();
        if let Some(first) = text.next() {
            result.push_str(", ");
            result.push(first);
            result.extend(text);
        }
        result.chars().take(PREVIEW).collect()
    }

    pub fn head(&self) -> Head {
        Head {
            expires: self.extra.expires,
            service: matches!(self.extra.kind, Kind::Service(_)),
            counts: self.counts(),
        }
    }

    /// Whether it adds one to the number of unread messages while it lies
    /// behind the read position. MawGram counts service lines too, but an own
    /// message only if the server has sent it at a chosen time.
    pub fn counts(&self) -> bool {
        !self.outgoing || self.extra.scheduled
    }
}

/// How strictly the server limits a message. Two copies of one message can
/// disagree. Then every copy gets the limits of both.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Restriction {
    withheld: bool,
    protected: bool,
    period: Option<i32>,
}

impl Restriction {
    pub(crate) fn of(m: &t::Message) -> Self {
        Self {
            withheld: m.restriction_reason.is_some() || once(m) || closed(m).is_some(),
            protected: m.noforwards,
            period: m.ttl_period,
        }
    }

    pub(crate) fn any(self) -> bool {
        self != Self::default()
    }

    pub(crate) fn join(&mut self, other: Self) {
        self.withheld |= other.withheld;
        self.protected |= other.protected;
        self.period = match (self.period, other.period) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }

    /// Before anything reads the copy, so that no check sees a milder one.
    pub(crate) fn impose(self, m: &mut t::Message) {
        if self.withheld && !Self::of(m).withheld {
            m.restriction_reason = Some(Vec::new());
        }
        m.noforwards |= self.protected;
        m.ttl_period = self.period.or(m.ttl_period);
    }
}

fn once(m: &t::Message) -> bool {
    match &m.media {
        Some(e::MessageMedia::Photo(photo)) => photo.ttl_seconds.is_some(),
        Some(e::MessageMedia::Document(file)) => file.ttl_seconds.is_some(),
        _ => false,
    }
}

fn closed(m: &t::Message) -> Option<Kind> {
    match &m.media {
        Some(e::MessageMedia::PaidMedia(_)) => Some(Kind::Paid),
        Some(e::MessageMedia::Story(_)) => Some(Kind::Story),
        _ => None,
    }
}

fn short(text: &str) -> Box<str> {
    authors::clean(text).into()
}

fn plain(text: &e::TextWithEntities) -> Box<str> {
    let e::TextWithEntities::Entities(text) = text;
    short(&text.text)
}

fn seconds(value: i32) -> u32 {
    value.try_into().unwrap_or(0)
}

/// In the order in which data/data_document.cpp gives a document its type.
fn file(media: &t::MessageMediaDocument) -> Kind {
    use e::DocumentAttribute::{Animated, Audio, Filename, Sticker, Video};
    let attributes = match &media.document {
        Some(e::Document::Document(file)) => file.attributes.as_slice(),
        _ => &[],
    };
    let (mut gif, mut video, mut audio, mut name) = (false, None, None, None);
    for attribute in attributes {
        match attribute {
            Sticker(s) => {
                return Kind::Sticker {
                    emoji: short(&s.alt),
                };
            }
            Animated => gif = true,
            Video(v) => video = Some(v),
            Audio(a) => audio = Some(a),
            Filename(f) => name = Some(short(&f.file_name)),
            _ => (),
        }
    }
    let length = video.map_or(0, |v| v.duration as u32);
    if media.round || video.is_some_and(|v| v.round_message) {
        return Kind::Round { seconds: length };
    }
    if gif {
        return Kind::Gif;
    }
    if media.video || video.is_some() {
        return Kind::Video { seconds: length };
    }
    if media.voice || audio.is_some_and(|a| a.voice) {
        let seconds = audio.map_or(0, |a| seconds(a.duration));
        return Kind::Voice { seconds };
    }
    let name = name.unwrap_or_default();
    let Some(song) = audio else {
        return Kind::File { name };
    };
    let part = |text: &Option<String>| short(text.as_deref().unwrap_or_default());
    let name = match (&*part(&song.performer), &*part(&song.title)) {
        ("", "") => name,
        ("", one) | (one, "") => one.into(),
        (performer, title) => format!("{performer} – {title}").into(),
    };
    Kind::Audio { name }
}

fn kind(m: &t::Message) -> Kind {
    use e::MessageMedia as M;
    if m.restriction_reason.is_some() {
        return Kind::Unavailable;
    }
    if let Some(kind) = closed(m) {
        return kind;
    }
    let plainly = |text: &str| {
        if m.rich_message.is_some() && text.is_empty() || text.len() > 64 * 1024 {
            Kind::Unsupported
        } else if text.is_empty() {
            Kind::Empty
        } else {
            Kind::Text
        }
    };
    match m.media.as_ref() {
        None | Some(M::Empty | M::WebPage(_)) => plainly(&m.message),
        Some(M::Photo(photo)) if photo.ttl_seconds.is_some() => Kind::Once {
            of: Once::Photo,
            gone: !matches!(photo.photo, Some(e::Photo::Photo(_))),
        },
        Some(M::Photo(_)) => Kind::Photo,
        Some(M::Document(media)) if media.ttl_seconds.is_some() => Kind::Once {
            of: match file(media) {
                Kind::Voice { .. } | Kind::Audio { .. } => Once::Voice,
                Kind::Round { .. } => Once::Round,
                _ => Once::Video,
            },
            gone: !matches!(media.document, Some(e::Document::Document(_))),
        },
        Some(M::Document(media)) => file(media),
        Some(M::Geo(_)) => Kind::Location,
        Some(M::GeoLive(_)) => Kind::LiveLocation,
        Some(M::Venue(venue)) => Kind::Venue {
            title: short(&venue.title),
        },
        Some(M::Contact(person)) => Kind::Contact {
            name: short(&format!("{} {}", person.first_name, person.last_name)),
        },
        Some(M::Poll(poll)) => {
            let e::Poll::Poll(poll) = &poll.poll;
            Kind::Poll {
                question: plain(&poll.question),
            }
        }
        Some(M::ToDo(list)) => {
            let e::TodoList::List(list) = &list.todo;
            Kind::Checklist {
                title: plain(&list.title),
            }
        }
        Some(M::Dice(dice)) => Kind::Dice {
            emoji: short(&dice.emoticon),
            value: dice.value,
        },
        Some(M::Game(game)) => {
            let e::Game::Game(game) = &game.game;
            Kind::Game {
                title: short(&game.title),
            }
        }
        Some(M::Invoice(invoice)) => Kind::Invoice {
            title: short(&invoice.title),
        },
        Some(M::Giveaway(_)) => Kind::Giveaway,
        Some(M::GiveawayResults(_)) => Kind::GiveawayResults,
        Some(M::VideoStream(_)) => Kind::Stream,
        // Both returned above.
        Some(M::PaidMedia(_) | M::Story(_)) => Kind::Unavailable,
        Some(M::Unsupported | M::Widget(_)) => Kind::Unsupported,
    }
}

/// The part of a row which the text does not say. The second value is false
/// for a kind which must not show the text or caption of the message.
pub(crate) fn extra(m: &t::Message) -> (Extra, bool) {
    let limits = Restriction::of(m);
    let kind = kind(m);
    let text = !limits.withheld && !matches!(kind, Kind::Unsupported);
    let extra = Extra {
        kind,
        protected: limits.protected || limits.withheld,
        expires: expires(m.date, m.ttl_period),
        scheduled: m.out && m.from_scheduled,
    };
    (extra, text)
}

fn expires(date: i32, period: Option<i32>) -> Option<i32> {
    period.map(|period| date.saturating_add(period.max(0)))
}

/// A row with everything the answer says about its author and its people.
pub(crate) fn row(
    raw: e::Message,
    document: Option<Document>,
    names: &authors::Names,
    owner: i64,
) -> Result<Option<Message>, Failure> {
    let byline = names.byline(&raw, owner);
    let line = match &raw {
        e::Message::Service(m) => Some(service(m, Some((names, owner)))),
        _ => None,
    };
    let mut row = chats::project(raw, document)?;
    if let Some(row) = &mut row {
        row.byline = byline;
        if let Some(kind) = line {
            row.extra.kind = kind;
        }
    }
    Ok(row)
}

pub(crate) fn project_service(m: &t::MessageService) -> Result<Message, Failure> {
    if m.id <= 0 || m.date < 0 {
        return Err(Failure::Protocol);
    }
    Ok(Message {
        peer: chats::peer_id(&m.peer_id)?,
        id: crate::MessageId(m.id),
        text: String::new(),
        text_kind: TextKind::Other,
        outgoing: m.out,
        date: m.date,
        edited: false,
        document: None,
        byline: Default::default(),
        extra: Extra {
            kind: service(m, None),
            expires: expires(m.date, m.ttl_period),
            ..Default::default()
        },
    })
}

fn call(out: bool, video: bool, state: &str, length: Option<i32>) -> Kind {
    let what = match (video, state) {
        (false, _) => "звонок",
        (true, _) => "видеозвонок",
    };
    let state = match (out, state) {
        (true, "missed") => "Отменённый",
        (true, _) => "Исходящий",
        (false, "missed") => "Пропущенный",
        (false, "busy") => "Отклонённый",
        (false, _) => "Входящий",
    };
    let mut line = format!("{state} {what}");
    if let Some(length) = length.filter(|n| *n > 0) {
        line.push(' ');
        line.push_str(&clock(seconds(length)));
    }
    Kind::Call(line.into())
}

/// 1 день, 2 дня, 5 дней.
fn plural(n: i32, forms: [&str; 3]) -> String {
    let form = match (n % 10, n % 100) {
        (1, tens) if tens != 11 => forms[0],
        (2..=4, tens) if !(12..=14).contains(&tens) => forms[1],
        _ => forms[2],
    };
    format!("{n} {form}")
}

/// The largest unit that leaves no rest. The menu of the clients offers whole
/// days, weeks, months of 31 days and years.
fn period(seconds: i32) -> String {
    const DAY: i32 = 24 * 3600;
    let units = [
        (365 * DAY, ["год", "года", "лет"]),
        (31 * DAY, ["месяц", "месяца", "месяцев"]),
        (7 * DAY, ["неделя", "недели", "недель"]),
        (DAY, ["день", "дня", "дней"]),
        (3600, ["час", "часа", "часов"]),
        (60, ["минута", "минуты", "минут"]),
        (1, ["секунда", "секунды", "секунд"]),
    ];
    let whole = units.into_iter().find(|(size, _)| seconds % size == 0);
    let (size, forms) = whole.expect("a second divides everything");
    plural(seconds / size, forms)
}

/// The lines avoid a past tense, which would need the gender of a person.
/// A person without a name in the same answer leaves a neutral line.
fn service(m: &t::MessageService, people: Option<(&authors::Names, i64)>) -> Kind {
    use e::MessageAction::*;
    let user = |id: i64| people.and_then(|(names, _)| names.person(id));
    let from = match (&m.from_id, &m.peer_id) {
        _ if m.post => None,
        (Some(e::Peer::User(user)), _) => Some(user.user_id),
        // Another chat speaks. The line is about the chat then.
        (Some(_), _) => None,
        (None, _) if m.out => people.map(|(_, owner)| owner),
        (None, e::Peer::User(user)) => Some(user.user_id),
        (None, _) => None,
    };
    let actor = from.and_then(user);
    let (chat, genitive, made) = if m.post {
        ("Канал", "канала", "создан")
    } else {
        ("Группа", "группы", "создана")
    };
    let created = |title: &str| match (&*short(title), &actor) {
        ("", _) => format!("{chat} {made}"),
        (title, Some(name)) => format!("{name} создаёт группу «{title}»"),
        (title, None) => format!("{chat} «{title}» {made}"),
    };
    let line = match &m.action {
        ChatCreate(a) => created(&a.title),
        ChannelCreate(a) => created(&a.title),
        ChatEditTitle(a) => {
            let title = short(&a.title);
            match actor {
                Some(name) => format!("{name} меняет название {genitive}: «{title}»"),
                None => format!("Новое название {genitive}: «{title}»"),
            }
        }
        ChatEditPhoto(_) => match actor {
            Some(name) => format!("{name} меняет фотографию {genitive}"),
            None => format!("Новая фотография {genitive}"),
        },
        ChatDeletePhoto => match actor {
            Some(name) => format!("{name} удаляет фотографию {genitive}"),
            None => format!("Фотография {genitive} удалена"),
        },
        ChatAddUser(a) if a.users.len() == 1 && from == Some(a.users[0]) => match actor {
            Some(name) => format!("{name} теперь в группе"),
            None => "Новый участник группы".into(),
        },
        ChatAddUser(a) => {
            let known: Vec<_> = a
                .users
                .iter()
                .take(NAMED)
                .filter_map(|id| user(*id))
                .collect();
            let others = a.users.len() - known.len();
            let mut list = known.join(", ");
            if others > 0 && !known.is_empty() {
                list.push_str(&format!(" и ещё {others}"));
            }
            match (actor, known.is_empty()) {
                (Some(name), false) => format!("{name} добавляет в группу: {list}"),
                (None, false) => format!("Теперь в группе: {list}"),
                (_, true) if others > 1 => format!("Новые участники группы: {others}"),
                (_, true) => "Новый участник группы".into(),
            }
        }
        ChatDeleteUser(a) => match (user(a.user_id), actor) {
            (Some(name), _) if from == Some(a.user_id) => format!("{name} больше не в группе"),
            (Some(name), Some(by)) => format!("{by} удаляет из группы: {name}"),
            (Some(name), None) => format!("{name} больше не в группе"),
            (None, _) => "Участник больше не в группе".into(),
        },
        ChatJoinedByLink(_) => match actor {
            Some(name) => format!("{name} теперь в группе по ссылке"),
            None => "Новый участник группы по ссылке".into(),
        },
        ChatJoinedByRequest => match actor {
            Some(name) if !m.post => format!("{name} теперь в группе: заявка принята"),
            _ => "Заявка на вступление принята".into(),
        },
        ChatMigrateTo(_) | ChannelMigrateFrom(_) => "Группа преобразована в супергруппу".into(),
        PinMessage => match actor {
            Some(name) => format!("{name} закрепляет сообщение"),
            None => "Сообщение закреплено".into(),
        },
        PhoneCall(a) => {
            use e::PhoneCallDiscardReason as R;
            let state = match &a.reason {
                Some(R::Missed) => "missed",
                Some(R::Busy) => "busy",
                _ => "",
            };
            return call(m.out, a.video, state, a.duration);
        }
        ConferenceCall(a) => {
            let state = if a.missed { "missed" } else { "" };
            return call(m.out, a.video, state, a.duration);
        }
        SetMessagesTtl(a) if a.period > 0 => {
            let time = period(a.period);
            match actor {
                Some(name) => format!("{name} включает автоудаление сообщений: {time}"),
                None => format!("Автоудаление сообщений: {time}"),
            }
        }
        SetMessagesTtl(_) => match actor {
            Some(name) => format!("{name} выключает автоудаление сообщений"),
            None => "Автоудаление сообщений выключено".into(),
        },
        ContactSignUp => match actor {
            Some(name) => format!("{name} теперь в Telegram"),
            None => "Новый контакт в Telegram".into(),
        },
        HistoryClear => "История очищена".into(),
        _ => "Служебное сообщение".into(),
    };
    Kind::Service(line.into())
}
