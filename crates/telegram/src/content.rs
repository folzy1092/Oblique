// SPDX-License-Identifier: GPL-3.0-or-later
//! What a row says about a message besides its text: the kind of an attachment
//! or a service line. MawGram 005e8da8, data/data_media_types.cpp (the names in
//! the chat list) and history/history_item.cpp (the service lines). The window
//! can read no file references or addresses for a request in it, and no bytes
//! besides the tiny preview of a photograph.
use crate::{
    Brief, Document, Failure, Headers, Marks, Message, MessageId, Picture, Seen, TextKind, actions,
    authors, chats, entities, forward, headers, picture,
};
use grammers_client::tl::{enums as e, types as t};
use std::{borrow::Cow, sync::Arc};

/// People named by one service line. A larger number only counts the others.
const NAMED: usize = 5;
const PREVIEW: usize = 256;
const TEXT: usize = 64 * 1024;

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
    /// Only with `Kind::Photo`, and only if its shape is known.
    pub picture: Option<Arc<Picture>>,
    /// How the text is marked.
    pub marks: Marks,
    /// None for a message which answers nothing and was not forwarded.
    pub above: Option<Arc<Headers>>,
    pub delivery: crate::Delivery,
    /// Changes with whatever the row shows, `forward::source::mark`. Zero for
    /// a service line and for a row which the server has not described yet.
    pub mark: u64,
    /// Messages with the same number belong together.
    pub album: Option<i64>,
    /// The message also has buttons, a page which no link in it names, or a poll
    /// with pictures or files. They would go along with a forward, and its
    /// question does not show them.
    pub more: bool,
    /// The message is a page of its own, and every copy says whose it is.
    pub rich: bool,
    /// Bounded passive descriptions of ordinary inline bot buttons only.
    pub inline: Option<Arc<crate::inline_buttons::Keyboard>>,
}

/// What the chat list has to know about the message which its preview shows.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Head {
    /// None without a preview.
    pub id: Option<MessageId>,
    /// The date, by the server's clock, at which the preview has to be gone.
    pub expires: Option<i32>,
    /// `Kind::names_people`.
    pub people: bool,
    /// `Message::counts`.
    pub counts: bool,
    pub outgoing: bool,
    /// Zero if it is not known.
    pub date: i32,
    pub who: Who,
}

/// Who has written the last message of a chat with more than one person.
#[derive(Clone, Default, PartialEq, Eq)]
pub enum Who {
    #[default]
    Nobody,
    You,
    /// The whole name, shared with the rows, and the bytes of the first name.
    Person(Arc<str>, u16),
}

impl Who {
    pub fn of(byline: &crate::Byline) -> Self {
        match (byline.brief, &byline.speaker) {
            (Brief::You, _) => Who::You,
            (Brief::Speaker(first), Some(author)) => Who::Person(author.name.clone(), first),
            _ => Who::Nobody,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Nobody => None,
            Self::You => Some("Вы"),
            Self::Person(name, first) => {
                let name = name.get(..usize::from(*first)).unwrap_or(name);
                (!name.is_empty()).then_some(name)
            }
        }
    }
}

/// A one-time attachment is never opened here.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Once {
    Photo,
    Video,
    Voice,
    Round,
}

#[derive(Clone, Default, PartialEq, Eq, Hash)]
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
    /// Only the preview of a page. The text is empty.
    Link {
        page: Box<str>,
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
            Self::Link { page } => named("Ссылка", ": ", page, ""),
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

    /// The same without anything of the message itself, such as a file name or
    /// a length. Empty for a text and for a line which says what has happened.
    pub fn bare(&self) -> Cow<'static, str> {
        let none = || "".into();
        let bare = match self {
            Self::Video { .. } => Self::Video { seconds: 0 },
            Self::Voice { .. } => Self::Voice { seconds: 0 },
            Self::Round { .. } => Self::Round { seconds: 0 },
            Self::Audio { .. } => Self::Audio { name: none() },
            Self::Sticker { .. } => Self::Sticker { emoji: none() },
            Self::File { .. } => Self::File { name: none() },
            Self::Link { .. } => Self::Link { page: none() },
            Self::Venue { .. } => Self::Location,
            Self::Contact { .. } => Self::Contact { name: none() },
            Self::Poll { .. } => Self::Poll { question: none() },
            Self::Checklist { .. } => Self::Checklist { title: none() },
            Self::Dice { .. } => Self::Dice {
                emoji: none(),
                value: 0,
            },
            Self::Game { .. } => Self::Game { title: none() },
            Self::Invoice { .. } => Self::Invoice { title: none() },
            Self::Call(_) | Self::Service(_) => Self::Text,
            other => other.clone(),
        };
        bare.line().into_owned().into()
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
            Self::Link { page } => page,
            Self::Call(line) | Self::Service(line) => line,
            _ => "",
        }
    }
}

impl Kind {
    /// Whether the line can hold the name of a person or of the chat, which is
    /// more than what the message says.
    pub fn names_people(&self) -> bool {
        matches!(self, Self::Service(_) | Self::Contact { .. })
    }
}

impl Extra {
    /// What it adds to the size of a row in memory.
    pub fn heap_bytes(&self) -> usize {
        let picture = self.picture.as_ref().map_or(0, |p| p.heap_bytes());
        let above = self.above.as_ref().map_or(0, |a| a.heap_bytes());
        let inline = self.inline.as_ref().map_or(0, |k| k.heap_bytes());
        self.kind.details().len() + picture + self.marks.heap_bytes() + above + inline
    }
}

impl Message {
    /// The line for the chat list: the text, the kind or both.
    pub fn preview(&self) -> String {
        let line = self.extra.kind.line();
        let text = if self.text_kind == TextKind::Poll && !line.is_empty() {
            "".into()
        } else {
            self.uncovered()
        };
        let mut text = text.chars().take(PREVIEW);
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

    /// The text for every place where nobody has asked to see a spoiler.
    pub fn uncovered(&self) -> Cow<'_, str> {
        if self.extra.marks.has_spoiler() {
            self.extra.marks.covered(&self.text).into()
        } else {
            self.text.as_str().into()
        }
    }

    pub fn seen(&self) -> Seen {
        Seen {
            id: self.id,
            mark: self.extra.mark,
        }
    }

    pub fn head(&self) -> Head {
        Head {
            id: Some(self.id),
            expires: self.extra.expires,
            people: self.extra.kind.names_people(),
            counts: self.counts(),
            outgoing: self.outgoing || self.byline.own == Some(true),
            date: self.date,
            who: Who::of(&self.byline),
        }
    }

    /// Whether it adds one to the number of unread messages while it lies
    /// behind the read position. MawGram counts service lines too, but an own
    /// message only if the server has sent it at a chosen time.
    pub fn counts(&self) -> bool {
        !self.outgoing || self.extra.scheduled
    }
}

/// `Message::counts` before there is a row. For a group or a channel.
pub(crate) fn counts(raw: &e::Message) -> bool {
    match raw {
        e::Message::Message(m) => !m.out || m.from_scheduled,
        e::Message::Service(m) => !m.out,
        e::Message::Empty(_) => false,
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
            withheld: unavailable(m) || once(m) || closed(m),
            protected: m.noforwards,
            period: m.ttl_period,
        }
    }

    pub(crate) fn of_any(raw: &e::Message) -> Self {
        match raw {
            e::Message::Message(m) => Self::of(m),
            e::Message::Service(m) => Self {
                period: m.ttl_period,
                ..Default::default()
            },
            e::Message::Empty(_) => Self::default(),
        }
    }

    pub(crate) fn any(self) -> bool {
        self != Self::default()
    }

    pub(crate) fn join(&mut self, other: Self) {
        self.withheld |= other.withheld;
        self.protected |= other.protected;
        self.period = match (self.period, other.period) {
            // Zero is no timer, but still no ordinary message.
            (Some(a), Some(b)) if a > 0 && b > 0 => Some(a.min(b)),
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }

    /// Before anything reads the copy, so that no check sees a milder one.
    pub(crate) fn impose(self, raw: &mut e::Message) {
        let m = match raw {
            e::Message::Message(m) => m,
            e::Message::Service(m) => {
                m.ttl_period = self.period.or(m.ttl_period);
                return;
            }
            e::Message::Empty(_) => return,
        };
        if self.withheld && !Self::of(m).withheld {
            m.restriction_reason = Some(Vec::new());
        }
        m.noforwards |= self.protected;
        m.ttl_period = self.period.or(m.ttl_period);
    }
}

/// The official desktop client outside of the stores follows only the reasons
/// for every platform, and "sensitive" does not close a message there. A list
/// without a reason explains nothing, so it closes. MawGram 005e8da8,
/// UnavailableReason::Extract and HistoryItem::createComponentsHelper.
fn unavailable(m: &t::Message) -> bool {
    let closes = |e::RestrictionReason::Reason(r): &e::RestrictionReason| {
        r.platform == "all" && r.reason != "sensitive"
    };
    let reasons = m.restriction_reason.as_deref();
    reasons.is_some_and(|list| list.is_empty() || list.iter().any(closes))
}

/// Not for everyone. MawGram shows such media behind a spoiler until the person
/// turns that off for the account.
fn sensitive(m: &t::Message) -> bool {
    let reasons = m.restriction_reason.iter().flatten();
    let mut names = reasons.map(|e::RestrictionReason::Reason(r)| r.reason.as_str());
    names.any(|name| name == "sensitive")
}

fn once(m: &t::Message) -> bool {
    match &m.media {
        Some(e::MessageMedia::Photo(photo)) => photo.ttl_seconds.is_some(),
        Some(e::MessageMedia::Document(file)) => file.ttl_seconds.is_some(),
        _ => false,
    }
}

fn closed(m: &t::Message) -> bool {
    use e::MessageMedia::{PaidMedia, Story};
    matches!(m.media, Some(PaidMedia(_) | Story(_)))
}

fn short(text: &str) -> Box<str> {
    authors::clean(text).into()
}

fn plain(text: &e::TextWithEntities) -> Box<str> {
    let e::TextWithEntities::Entities(text) = text;
    short(&entities::marks(&text.text, Some(&text.entities)).covered(&text.text))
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

/// The title of a page, or else its address.
fn page(page: &e::WebPage) -> Box<str> {
    let (title, url) = match page {
        e::WebPage::Page(page) => (page.title.as_deref(), Some(&*page.url)),
        e::WebPage::Pending(page) => (None, page.url.as_deref()),
        e::WebPage::Empty(page) => (None, page.url.as_deref()),
        e::WebPage::NotModified(_) => (None, None),
    };
    let title = short(title.unwrap_or_default());
    if title.is_empty() {
        short(url.unwrap_or_default())
    } else {
        title
    }
}

fn kind(m: &t::Message) -> Kind {
    use e::MessageMedia as M;
    if unavailable(m) {
        return Kind::Unavailable;
    }
    let plainly = |text: &str| {
        if m.rich_message.is_some() && text.is_empty() || text.len() > TEXT {
            Kind::Unsupported
        } else if text.is_empty() {
            Kind::Empty
        } else {
            Kind::Text
        }
    };
    match &m.media {
        None | Some(M::Empty) => plainly(&m.message),
        Some(M::WebPage(_)) if !m.message.is_empty() => plainly(&m.message),
        Some(media) => attached(media),
    }
}

/// The kind of a message which has nothing but this.
pub(crate) fn attached(media: &e::MessageMedia) -> Kind {
    use e::MessageMedia as M;
    match media {
        M::Empty => Kind::Empty,
        M::WebPage(link) => Kind::Link {
            page: page(&link.webpage),
        },
        M::Photo(photo) if photo.ttl_seconds.is_some() => Kind::Once {
            of: Once::Photo,
            gone: !matches!(photo.photo, Some(e::Photo::Photo(_))),
        },
        M::Photo(_) => Kind::Photo,
        M::Document(media) if media.ttl_seconds.is_some() => Kind::Once {
            of: match file(media) {
                Kind::Voice { .. } | Kind::Audio { .. } => Once::Voice,
                Kind::Round { .. } => Once::Round,
                _ => Once::Video,
            },
            gone: !matches!(media.document, Some(e::Document::Document(_))),
        },
        M::Document(media) => file(media),
        M::Geo(_) => Kind::Location,
        M::GeoLive(_) => Kind::LiveLocation,
        M::Venue(venue) => Kind::Venue {
            title: short(&venue.title),
        },
        M::Contact(person) => Kind::Contact {
            name: short(&format!("{} {}", person.first_name, person.last_name)),
        },
        M::Poll(poll) => {
            let e::Poll::Poll(poll) = &poll.poll;
            Kind::Poll {
                question: plain(&poll.question),
            }
        }
        M::ToDo(list) => {
            let e::TodoList::List(list) = &list.todo;
            Kind::Checklist {
                title: plain(&list.title),
            }
        }
        M::Dice(dice) => Kind::Dice {
            emoji: short(&dice.emoticon),
            value: dice.value,
        },
        M::Game(game) => {
            let e::Game::Game(game) = &game.game;
            Kind::Game {
                title: short(&game.title),
            }
        }
        M::Invoice(invoice) => Kind::Invoice {
            title: short(&invoice.title),
        },
        M::Giveaway(_) => Kind::Giveaway,
        M::GiveawayResults(_) => Kind::GiveawayResults,
        M::VideoStream(_) => Kind::Stream,
        M::PaidMedia(_) => Kind::Paid,
        M::Story(_) => Kind::Story,
        M::Unsupported | M::Widget(_) => Kind::Unsupported,
    }
}

/// What a poll has besides its words, for the question and for the answers.
pub(crate) fn poll_media(m: &t::Message) -> impl Iterator<Item = &e::MessageMedia> {
    let poll = match &m.media {
        Some(e::MessageMedia::Poll(media)) => Some(media),
        _ => None,
    };
    poll.into_iter().flat_map(|media| {
        let e::Poll::Poll(poll) = &media.poll;
        let answers = poll.answers.iter().filter_map(|answer| match answer {
            e::PollAnswer::Answer(answer) => answer.media.as_ref(),
            _ => None,
        });
        media.attached_media.iter().chain(answers)
    })
}

/// The part of a row which the text does not say. The second value is false
/// for a kind which must not show the text or caption of the message.
pub(crate) fn extra(m: &t::Message) -> (Extra, bool) {
    let limits = Restriction::of(m);
    let kind = kind(m);
    let text = !limits.withheld && !matches!(kind, Kind::Unsupported) && m.message.len() <= TEXT;
    let picture = match (&kind, &m.media) {
        (Kind::Photo, Some(e::MessageMedia::Photo(photo))) => picture::of(photo, sensitive(m)),
        _ => None,
    };
    let buttons = matches!(m.reply_markup, Some(e::ReplyMarkup::ReplyInlineMarkup(_)));
    let more = buttons || m.rich_message.is_some() || actions::hides_page(m);
    let mut extra = Extra {
        kind,
        protected: limits.protected || limits.withheld,
        expires: expires(m.date, m.ttl_period),
        scheduled: m.out && m.from_scheduled,
        picture,
        marks: Marks::default(),
        above: None,
        delivery: Default::default(),
        mark: 0,
        album: m.grouped_id,
        more: more || poll_media(m).next().is_some(),
        rich: m.rich_message.is_some(),
        inline: if text {
            crate::inline_buttons::project(m)
        } else {
            None
        },
    };
    extra.mark = forward::source::mark(m, &extra);
    (extra, text)
}

fn expires(date: i32, period: Option<i32>) -> Option<i32> {
    let period = period.filter(|period| *period > 0)?;
    Some(date.saturating_add(period))
}

/// A row with everything the answer says about its author and its people.
pub(crate) fn row(
    raw: e::Message,
    document: Option<Document>,
    names: &authors::Names,
    owner: i64,
) -> Result<Option<Message>, Failure> {
    let byline = names.byline(&raw, owner);
    let (line, scheduled, above) = match &raw {
        e::Message::Service(m) => (Some(service(m, Some((names, owner)))), false, None),
        e::Message::Message(m) => {
            let withheld = Restriction::of(m).withheld;
            let above = headers::of(m, names, owner, byline.speaker.as_ref(), withheld);
            (None, m.from_scheduled, above)
        }
        e::Message::Empty(_) => (None, false, None),
    };
    let mut row = chats::project(raw, document)?;
    if let Some(row) = &mut row {
        row.byline = byline;
        row.extra.above = above;
        // The server does not mark own notes as outgoing.
        row.extra.scheduled |= scheduled && row.peer.0 == owner;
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

fn call(out: bool, what: &str, state: &str, length: i32) -> Kind {
    let state = match (out, state) {
        (true, "missed") => "Отменённый",
        (false, "missed") => "Пропущенный",
        (_, "busy") if !out => "Отклонённый",
        (true, _) => "Исходящий",
        (false, _) => "Входящий",
    };
    let mut line = format!("{state} {what}");
    if length > 0 {
        line.push(' ');
        line.push_str(&clock(seconds(length)));
    }
    Kind::Call(line.into())
}

/// A call of several people. Only one that has ended has a length, and a missed
/// one has been declined by the others. data_media_types.cpp, ComputeCallData.
fn conference(out: bool, a: &t::MessageActionConferenceCall) -> Kind {
    let what = if a.video {
        "групповой видеозвонок"
    } else {
        "групповой звонок"
    };
    let length = a.duration.unwrap_or_default();
    let line = match (length > 0, a.missed, a.active) {
        (true, ..) => return call(out, what, "", length),
        (_, true, _) if out => format!("Отклонённый {what}"),
        (_, true, _) => return call(out, what, "missed", 0),
        (_, _, true) => format!("Идёт {what}"),
        _ => format!("Приглашение в {what}"),
    };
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
    let row = chats::peer_id(&m.peer_id).ok().map(|peer| (peer, m.id));
    let user = |id: i64| {
        let (names, _) = people?;
        let waited = || row.and_then(|row| names.waited(row, id));
        names.person(id).or_else(waited)
    };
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
    // Empty if nobody is known.
    let list = |ids: &[i64]| {
        let known = ids.iter().take(NAMED).filter_map(|id| user(*id));
        let known: Vec<_> = known.collect();
        let others = ids.len() - known.len();
        let mut list = known.join(", ");
        if others > 0 && !known.is_empty() {
            list.push_str(&format!(" и ещё {others}"));
        }
        list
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
        ChatAddUser(a) => match (actor, &*list(&a.users)) {
            (_, "") if a.users.len() > 1 => format!("Новые участники группы: {}", a.users.len()),
            (_, "") => "Новый участник группы".into(),
            (Some(name), list) => format!("{name} добавляет в группу: {list}"),
            (None, list) => format!("Теперь в группе: {list}"),
        },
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
            let what = if a.video {
                "видеозвонок"
            } else {
                "звонок"
            };
            return call(m.out, what, state, a.duration.unwrap_or_default());
        }
        ConferenceCall(a) => return conference(m.out, a),
        GroupCall(a) => {
            let length = a.duration.map(|length| clock(seconds(length)));
            match (m.post, length, actor) {
                (true, None, _) => "Трансляция началась".into(),
                (true, Some(length), _) => format!("Трансляция завершена: {length}"),
                (false, None, Some(name)) => format!("{name} начинает видеочат"),
                (false, None, None) => "Видеочат начался".into(),
                (false, Some(length), Some(name)) => format!("{name} завершает видеочат: {length}"),
                (false, Some(length), None) => format!("Видеочат завершён: {length}"),
            }
        }
        InviteToGroupCall(a) => match (actor, &*list(&a.users)) {
            (Some(name), "") => format!("{name} приглашает в видеочат"),
            (Some(name), list) => format!("{name} приглашает в видеочат: {list}"),
            (None, "") => "Приглашение в видеочат".into(),
            (None, list) => format!("Приглашение в видеочат: {list}"),
        },
        ScreenshotTaken => match actor {
            Some(name) => format!("{name} делает снимок экрана"),
            None => "Сделан снимок экрана".into(),
        },
        TopicCreate(a) => named("Новая тема", " «", &short(&a.title), "»").into_owned(),
        // The server's own words.
        CustomAction(a) => match short(&a.message) {
            text if text.is_empty() => "Служебное сообщение".into(),
            text => text.into(),
        },
        NoForwardsToggle(a) => match (a.new_value, a.prev_value, actor) {
            (true, false, Some(name)) => format!("{name} запрещает копировать и пересылать"),
            (true, false, None) => "Копировать и пересылать запрещено".into(),
            (false, true, Some(name)) => format!("{name} разрешает копировать и пересылать"),
            (false, _, _) => "Копировать и пересылать разрешено".into(),
            // The other person has not allowed it yet.
            (true, true, _) => "Копировать и пересылать по-прежнему запрещено".into(),
        },
        NoForwardsRequest(_) => match actor {
            Some(name) => format!("{name} просит разрешить копировать и пересылать"),
            None => "Просьба разрешить копировать и пересылать".into(),
        },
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
