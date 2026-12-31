// SPDX-License-Identifier: GPL-3.0-or-later
//! Which messages call the person, how loudly, and in which words
//! (OB-NOTIFY-01). MawGram 005e8da8, window/notifications_manager.cpp.
//! Pure: no clock, no window, no system calls. `crate::notices` keeps the
//! messages, `crate::desktop_shell` shows the result.
use crate::model::{short_line, text_prefix};
use oblique_telegram::dialog_mute::{DialogMute, MuteSetting, UnixTime};
use oblique_telegram::{Author, Kind, Message, MessageId, PeerId};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::time::Duration;

const APP: &str = "Oblique";
/// As in the reference. Windows shows less, but keeps the rest in its list.
const TEXT_LIMIT: usize = 255;
const NAME_LIMIT: usize = 64;

/// Telegram's own chats with sign-in codes, and Verification Codes, where
/// other services send theirs. A code must not stand on a locked screen.
const CODES: [PeerId; 3] = [PeerId(777_000), PeerId(333_000), PeerId(489_000)];

/// How much a notification may tell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Level {
    Nothing,
    Name,
    #[default]
    Full,
}

/// The person's choices, saved with the other preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Choices {
    pub enabled: bool,
    pub level: Level,
    pub sound: bool,
    /// The number on the taskbar button includes muted chats.
    pub count_muted: bool,
    /// The close button leaves the program running in the tray.
    pub to_tray: bool,
    /// The person has been told so once.
    pub tray_told: bool,
}

impl Default for Choices {
    fn default() -> Self {
        Self {
            enabled: true,
            level: Level::Full,
            sound: true,
            count_muted: true,
            to_tray: true,
            tray_told: false,
        }
    }
}

impl Choices {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The program at the moment of the decision.
#[derive(Clone, Copy, Debug)]
pub struct Now {
    pub choices: Choices,
    pub time: UnixTime,
    /// Locked, closing, or no profile is open yet.
    pub locked: bool,
    pub streamer: bool,
}

impl Now {
    /// Streamer mode hides names and texts whatever has been chosen.
    pub fn level(&self) -> Level {
        if self.streamer {
            Level::Nothing
        } else {
            self.choices.level
        }
    }
}

/// What the chat list knows about the chat of a message.
#[derive(Clone, Copy, Debug)]
pub struct Chat<'a> {
    pub title: &'a str,
    pub mute: DialogMute,
    /// What it inherits. Absent if the server has not told it.
    pub inherited: Option<MuteSetting>,
    /// The person has switched off its sound, or that of its category.
    pub soundless: bool,
    pub read: MessageId,
    /// Its newest messages are in front of the person right now.
    pub front: bool,
    /// The chat forbids to pass its messages on, or can no longer be read.
    pub protected: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum Place<'a> {
    Listed(Chat<'a>),
    /// No page has brought it, and the question about it is not answered.
    Awaited,
    /// Telegram does not describe it. Whether such chats are muted, if that is
    /// known and the same for all which it could be.
    Lost(Option<bool>),
}

/// The chat list of the account.
pub trait Chats {
    fn place(&self, peer: PeerId) -> Place<'_>;
    /// Whether this person has been muted. `None` as long as nobody knows.
    fn muted(&self, person: PeerId, now: UnixTime) -> Option<bool>;
}

/// What the message itself says about the way in which it may call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Call {
    /// Sent "without sound".
    pub silent: bool,
    /// Who mentions the person in a group or answers them. The mute setting of
    /// this author decides then, not only that of the group.
    pub mention: Option<PeerId>,
    /// Written by the person for this time. It comes even in a muted chat.
    pub scheduled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Nothing,
    /// The chat or its mute setting is not known yet. Neither call the person
    /// from a muted chat nor lose the message: ask again when more is known.
    Wait,
    Show {
        /// Not "without sound", so the taskbar button may flash.
        alert: bool,
        sound: bool,
    },
}

/// Shown, but neither heard nor seen on the taskbar.
pub const QUIETLY: Verdict = Verdict::Show {
    alert: false,
    sound: false,
};

pub fn decide(id: MessageId, call: &Call, place: &Place, now: &Now, chats: &impl Chats) -> Verdict {
    if now.locked || !now.choices.enabled {
        return Verdict::Nothing;
    }
    let show = |quiet: bool| Verdict::Show {
        alert: !quiet,
        sound: !quiet && now.choices.sound,
    };
    let chat = match place {
        Place::Listed(chat) => chat,
        Place::Awaited => return Verdict::Wait,
        Place::Lost(Some(true)) => return Verdict::Nothing,
        // It could be a chat which the person has muted.
        Place::Lost(muted) => return show(call.silent || muted.is_none()),
    };
    if chat.front || id.0 <= chat.read.0 {
        return Verdict::Nothing;
    }
    let loud = show(call.silent || chat.soundless);
    match chat.mute.effective(chat.inherited, now.time).is_muted() {
        None => Verdict::Wait,
        Some(false) => loud,
        Some(true) => match call.mention.map(|person| chats.muted(person, now.time)) {
            Some(Some(false)) => loud,
            Some(None) => Verdict::Wait,
            _ if call.scheduled => QUIETLY,
            _ => Verdict::Nothing,
        },
    }
}

/// Time for a deletion or a receipt of another device which comes right after
/// the message, and for several messages at once.
pub const RIPE: Duration = Duration::from_millis(100);

/// How long a message waits because the person may be reading it on another
/// device: at `elsewhere` they were last active there, or will be until then.
/// `here` is the last second in which they looked at this window. The numbers
/// are the ones which the reference takes when the server names none.
pub fn ripening(now: i64, elsewhere: Option<i32>, here: Option<i64>) -> Duration {
    const RECENT: i64 = 300;
    let Some(elsewhere) = elsewhere.map(i64::from) else {
        return RIPE;
    };
    let active = here.is_some_and(|here| here >= now);
    if !active && elsewhere + RECENT > now && here.is_none_or(|here| elsewhere > here) {
        Duration::from_secs(30)
    } else if elsewhere >= now {
        Duration::from_millis(1500)
    } else {
        RIPE
    }
}

/// What a message has to say, before anything is hidden.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Content {
    /// Said instead of the text whenever that is absent or must not be shown.
    pub kind: Cow<'static, str>,
    pub text: Option<String>,
    pub author: Option<String>,
}

const MESSAGE: &str = "Новое сообщение";

/// The only place which turns a row into words. They are those of the chat
/// list, except that a protected message tells no more than its kind.
pub fn content(message: &Message) -> Content {
    let kind = &message.extra.kind;
    // A one-time attachment has a line of its own instead of its content.
    let text = message.preview();
    let (kind_line, text) = if kind.withheld() {
        (text.into(), None)
    } else {
        let bare = Some(kind.bare()).filter(|bare| !bare.is_empty());
        let open = !message.extra.protected;
        (bare.unwrap_or(MESSAGE.into()), open.then_some(text))
    };
    // A service line names the person itself.
    let named = !matches!(kind, Kind::Service(_));
    let author = message.byline.author.as_ref().filter(|_| named);
    Content {
        kind: kind_line,
        text: text.and_then(|text| line(&text)),
        author: author.and_then(author_name),
    }
}

pub fn author_name(author: &Author) -> Option<String> {
    Some(name(&author.name)).filter(|name| !name.is_empty())
}

/// Marks which reverse the direction could dress up a name or a text as
/// something else, and the system refuses control characters.
fn printable(c: char) -> bool {
    !(c.is_control() && c != '\n'
        || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{fffe}' | '\u{ffff}'))
}

fn line(text: &str) -> Option<String> {
    // Read no more of a long message than could be needed.
    let clean: String = text
        .chars()
        .take(4 * TEXT_LIMIT)
        .filter(|c| printable(*c))
        .collect();
    let clean = clean.trim();
    let short = text_prefix(clean, TEXT_LIMIT);
    match short.len() == clean.len() {
        _ if short.is_empty() => None,
        true => Some(short.into()),
        false => Some(format!("{}…", short.trim_end())),
    }
}

fn name(text: &str) -> String {
    let clean: String = text.chars().filter(|c| printable(*c)).collect();
    short_line(&clean, NAME_LIMIT)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Words {
    pub title: String,
    pub text: String,
    /// How many unread messages this one notification stands for.
    pub more: Option<String>,
}

/// One notification stands for all new messages of a chat and quotes the last.
pub fn words(
    peer: PeerId,
    title: &str,
    protected: bool,
    last: Option<&Content>,
    count: usize,
    level: Level,
) -> Words {
    let number = || format!("Новых сообщений: {count}");
    let title = match level {
        Level::Nothing => String::new(),
        Level::Name | Level::Full => name(title),
    };
    let title = if title.is_empty() { APP.into() } else { title };
    let (Level::Full, Some(last)) = (level, last) else {
        return Words {
            title,
            text: if count > 1 { number() } else { MESSAGE.into() },
            more: None,
        };
    };
    let hidden = protected || CODES.contains(&peer);
    let text = last.text.as_deref().filter(|_| !hidden);
    let text = text.unwrap_or(&last.kind);
    Words {
        title,
        text: match &last.author {
            Some(author) => format!("{author}: {text}"),
            None => text.into(),
        },
        more: (count > 1).then(number),
    }
}

/// What came while the program was offline is told at once, not chat by chat.
pub fn summary(messages: usize, chats: usize) -> Words {
    Words {
        title: APP.into(),
        text: format!("Новых сообщений: {messages}, чатов: {chats}"),
        more: None,
    }
}

/// Nothing will come until the person connects again.
pub fn lost() -> Words {
    Words {
        title: APP.into(),
        text: "Связь с Telegram прекращена, новые сообщения не приходят. Откройте Oblique, чтобы подключиться снова.".into(),
        more: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::{Once, TextKind};

    const ID: MessageId = MessageId(10);
    const PERSON: PeerId = PeerId(5);

    fn now() -> Now {
        Now {
            choices: Choices::default(),
            time: UnixTime::new(1_000).unwrap(),
            locked: false,
            streamer: false,
        }
    }

    fn chat() -> Chat<'static> {
        Chat {
            title: "Анна",
            mute: DialogMute::Inherit,
            inherited: Some(MuteSetting::Audible),
            soundless: false,
            read: MessageId(9),
            front: false,
            protected: false,
        }
    }

    const LOUD: Verdict = Verdict::Show {
        alert: true,
        sound: true,
    };

    /// Whether the author of a mention is muted.
    struct Author(Option<bool>);

    impl Chats for Author {
        fn place(&self, _: PeerId) -> Place<'_> {
            unreachable!()
        }
        fn muted(&self, person: PeerId, _: UnixTime) -> Option<bool> {
            assert_eq!(person, PERSON);
            self.0
        }
    }

    fn ask(place: &Place, now: &Now) -> Verdict {
        decide(ID, &Call::default(), place, now, &Author(None))
    }

    fn text(text: &str) -> Content {
        Content {
            kind: MESSAGE.into(),
            text: Some(text.into()),
            author: None,
        }
    }

    fn message(text: &str) -> Message {
        Message {
            peer: PERSON,
            id: ID,
            text: text.into(),
            text_kind: TextKind::Plain,
            outgoing: false,
            date: 1_000,
            edited: false,
            document: None,
            byline: Default::default(),
            extra: Default::default(),
        }
    }

    fn of(kind: Kind, text: &str) -> Message {
        let mut message = message(text);
        message.extra.kind = kind;
        message
    }

    #[test]
    fn a_new_message_calls_with_sound_by_default() {
        assert_eq!(ask(&Place::Listed(chat()), &now()), LOUD);
        assert_eq!(Choices::default().level, Level::Full);
        assert!(Choices::default().count_muted);
    }

    #[test]
    fn nothing_is_shown_while_locked_or_switched_off() {
        let locked = Now {
            locked: true,
            ..now()
        };
        let mut off = now();
        off.choices.enabled = false;
        for now in [locked, off] {
            // Nor is anything kept for later.
            for place in [Place::Listed(chat()), Place::Awaited, Place::Lost(None)] {
                assert_eq!(ask(&place, &now), Verdict::Nothing);
            }
        }
    }

    #[test]
    fn a_read_message_and_the_chat_in_front_do_not_call() {
        let front = Chat {
            front: true,
            ..chat()
        };
        let read = Chat { read: ID, ..chat() };
        for chat in [front, read] {
            assert_eq!(ask(&Place::Listed(chat), &now()), Verdict::Nothing);
        }
    }

    #[test]
    fn mute_settings_known_inherited_and_unknown() {
        use DialogMute::*;
        let until = |seconds| MuteSetting::Until(UnixTime::new(seconds).unwrap());
        let (nothing, wait) = (Verdict::Nothing, Verdict::Wait);
        for (mute, inherited, expected) in [
            (
                Explicit(MuteSetting::Forever),
                Some(MuteSetting::Audible),
                nothing,
            ),
            (
                Explicit(MuteSetting::Audible),
                Some(MuteSetting::Forever),
                LOUD,
            ),
            (Explicit(MuteSetting::Audible), None, LOUD),
            (Explicit(until(1_001)), None, nothing),
            (Explicit(until(1_000)), None, LOUD),
            (Inherit, Some(MuteSetting::Forever), nothing),
            (Inherit, Some(until(1_001)), nothing),
            (Inherit, Some(until(999)), LOUD),
            (Inherit, None, wait),
            (Unknown, Some(MuteSetting::Audible), wait),
        ] {
            let chat = Chat {
                mute,
                inherited,
                ..chat()
            };
            let verdict = ask(&Place::Listed(chat), &now());
            assert_eq!(verdict, expected, "{mute:?} {inherited:?}");
        }
    }

    #[test]
    fn a_chat_outside_the_list_calls_unless_it_must_be_muted() {
        for (place, expected) in [
            (Place::Awaited, Verdict::Wait),
            (Place::Lost(Some(false)), LOUD),
            (Place::Lost(Some(true)), Verdict::Nothing),
            (Place::Lost(None), QUIETLY),
        ] {
            assert_eq!(ask(&place, &now()), expected, "{place:?}");
        }
    }

    #[test]
    fn a_message_without_sound_is_shown_quietly() {
        let silent = Call {
            silent: true,
            ..Call::default()
        };
        let place = Place::Listed(chat());
        let verdict = decide(ID, &silent, &place, &now(), &Author(None));
        assert_eq!(verdict, QUIETLY);
        let soundless = Chat {
            soundless: true,
            ..chat()
        };
        assert_eq!(ask(&Place::Listed(soundless), &now()), QUIETLY);
        // The switched-off sound still lets the taskbar button flash.
        let mut mute = now();
        mute.choices.sound = false;
        let flash = Verdict::Show {
            alert: true,
            sound: false,
        };
        assert_eq!(ask(&place, &mute), flash);
    }

    #[test]
    fn a_muted_chat_lets_a_mention_and_a_planned_message_through() {
        let muted = Place::Listed(Chat {
            mute: DialogMute::Explicit(MuteSetting::Forever),
            ..chat()
        });
        let mention = Call {
            mention: Some(PERSON),
            ..Call::default()
        };
        let planned = Call {
            scheduled: true,
            ..Call::default()
        };
        let ask = |call: &Call, author| decide(ID, call, &muted, &now(), &Author(author));
        assert_eq!(ask(&mention, Some(false)), LOUD);
        assert_eq!(ask(&mention, Some(true)), Verdict::Nothing);
        assert_eq!(ask(&mention, None), Verdict::Wait);
        assert_eq!(ask(&planned, None), QUIETLY);
        // The mention can be sent without sound too.
        let quiet = Call {
            silent: true,
            ..mention
        };
        assert_eq!(ask(&quiet, Some(false)), QUIETLY);
    }

    #[test]
    fn a_reader_on_another_device_is_given_time() {
        let long = Duration::from_secs(30);
        let short = Duration::from_millis(1500);
        for (elsewhere, here, expected) in [
            (None, None, RIPE),
            (None, Some(1000), RIPE),
            // Active there now or a few minutes ago, and not here since.
            (Some(1200), None, long),
            (Some(701), None, long),
            (Some(701), Some(600), long),
            (Some(700), None, RIPE),
            // In front of this window: nearly no time, whatever happens there.
            (Some(1200), Some(1000), short),
            (Some(990), Some(1000), RIPE),
            // The person has come over from there.
            (Some(900), Some(950), RIPE),
        ] {
            let wait = ripening(1000, elsewhere, here);
            assert_eq!(wait, expected, "{elsewhere:?} {here:?}");
        }
    }

    #[test]
    fn the_level_decides_about_name_and_text() {
        let say = |level, count| {
            let w = words(PERSON, "Анна", false, Some(&text("Привет")), count, level);
            (w.title, w.text, w.more)
        };
        let some = |s: &str| Some(s.to_owned());
        let three = "Новых сообщений: 3";
        assert_eq!(say(Level::Full, 1), ("Анна".into(), "Привет".into(), None));
        assert_eq!(
            say(Level::Full, 3),
            ("Анна".into(), "Привет".into(), some(three))
        );
        assert_eq!(say(Level::Name, 1), ("Анна".into(), MESSAGE.into(), None));
        assert_eq!(say(Level::Name, 3), ("Анна".into(), three.into(), None));
        assert_eq!(say(Level::Nothing, 1), (APP.into(), MESSAGE.into(), None));
        assert_eq!(say(Level::Nothing, 3), (APP.into(), three.into(), None));
    }

    #[test]
    fn streamer_mode_tells_neither_name_nor_text() {
        for level in [Level::Full, Level::Name, Level::Nothing] {
            let mut now = now();
            now.choices.level = level;
            assert_eq!(now.level(), level);
            now.streamer = true;
            assert_eq!(now.level(), Level::Nothing);
        }
        // The names in a service line are part of its text.
        let line = content(&of(Kind::Service("Анна вступила в группу".into()), ""));
        let w = words(PERSON, "Поход", false, Some(&line), 1, Level::Nothing);
        assert_eq!((&*w.title, &*w.text), (APP, MESSAGE));
    }

    #[test]
    fn codes_and_protected_messages_are_never_quoted() {
        let code = text("Код для входа: 12345");
        for peer in [777_000, 333_000, 489_000] {
            let w = words(PeerId(peer), "Коды", false, Some(&code), 1, Level::Full);
            assert_eq!((&*w.title, &*w.text), ("Коды", MESSAGE), "{peer}");
        }
        let w = words(PERSON, "Группа", true, Some(&code), 2, Level::Full);
        assert_eq!(w.text, MESSAGE);
        let shown = words(PERSON, "Анна", false, Some(&code), 1, Level::Full);
        assert!(shown.text.contains("12345"));
    }

    #[test]
    fn a_row_speaks_as_in_the_chat_list() {
        assert_eq!(content(&message("Привет")), text("Привет"));
        assert_eq!(content(&message(" \n\t ")).text, None);
        let photo = of(Kind::Photo, "Лес");
        let words_of = |message: &Message, level| {
            words(PERSON, "Анна", false, Some(&content(message)), 1, level).text
        };
        assert_eq!(words_of(&photo, Level::Full), photo.preview());
        assert!(photo.preview().contains("Лес"));
        // The kind is part of the message, not of the name.
        assert_eq!(words_of(&photo, Level::Name), MESSAGE);
        // Who has done it is said in the line itself.
        let mut service = of(Kind::Service("Борис закрепил сообщение".into()), "");
        service.byline.author = Some(oblique_telegram::Author {
            name: "Борис".into(),
            color: 0,
        });
        let line = "Борис закрепил сообщение";
        assert_eq!(words_of(&service, Level::Full), line);
    }

    #[test]
    fn what_is_protected_tells_only_its_kind() {
        let name: Box<str> = "Отчёт.pdf".into();
        for (kind, expected) in [
            (Kind::Text, MESSAGE),
            (Kind::Photo, "Фотография"),
            (Kind::File { name: name.clone() }, "Файл"),
            (Kind::Poll { question: name }, "Опрос"),
            (Kind::Service("Анна сделала снимок".into()), MESSAGE),
        ] {
            let mut row = of(kind, "тайна");
            row.extra.protected = true;
            let from_row = content(&row);
            assert_eq!((&*from_row.kind, &from_row.text), (expected, &None));
            // A protected chat says the same about an open message.
            row.extra.protected = false;
            let open = content(&row);
            let w = words(PERSON, "Группа", true, Some(&open), 1, Level::Full);
            assert_eq!(w.text, expected);
        }
        // One-time and paid media say that they are such, and nothing else.
        let once = Kind::Once {
            of: Once::Photo,
            gone: false,
        };
        for kind in [once, Kind::Paid, Kind::Story, Kind::Unavailable] {
            let row = of(kind, "");
            let content = content(&row);
            assert_eq!((&*content.kind, content.text), (&*row.preview(), None));
        }
    }

    /// As the chat list, which closes them too.
    #[cfg(feature = "lab")]
    #[test]
    fn words_below_a_spoiler_stay_covered() {
        use oblique_telegram::{Mark, Marks, Style};
        for (kind, line) in [(Kind::Text, ""), (Kind::Photo, "Фотография, ")] {
            let mut row = of(kind, "Убийца — дворецкий");
            let start = row.text.find("дворецкий").unwrap();
            row.extra.marks = Marks::lab(vec![Mark::lab(start..row.text.len(), Style::Spoiler)]);
            let content = content(&row);
            let text = words(PERSON, "Анна", false, Some(&content), 1, Level::Full).text;
            assert!(text.starts_with(&format!("{line}Убийца — ")), "{text}");
            assert!(!text.contains("дворецкий"), "{text}");
        }
    }

    #[test]
    fn a_group_names_who_writes() {
        let mut row = message("Привет");
        let author = |name: &str| {
            Some(oblique_telegram::Author {
                name: name.into(),
                color: 0,
            })
        };
        row.byline.author = author("Борис");
        let w = words(PERSON, "Поход", false, Some(&content(&row)), 1, Level::Full);
        assert_eq!(w.text, "Борис: Привет");
        let w = words(PERSON, "Поход", true, Some(&content(&row)), 1, Level::Full);
        assert_eq!(w.text, "Борис: Новое сообщение");
        row.byline.author = author("");
        assert_eq!(content(&row).author, None);
    }

    #[test]
    fn long_and_disguised_texts_are_made_plain() {
        let long = line(&"я".repeat(300)).unwrap();
        assert_eq!(long.chars().count(), TEXT_LIMIT + 1);
        assert!(long.ends_with('…'));
        let exact = "я".repeat(TEXT_LIMIT);
        assert_eq!(line(&exact), Some(exact));
        let odd = content(&message("a\u{0}b\u{202e}c\nd\u{ffff}"));
        assert_eq!(odd.text.as_deref(), Some("abc\nd"));
        let w = words(PERSON, "Анна\n\u{202e}Код", false, None, 1, Level::Full);
        assert_eq!(w.title, "Анна Код");
        let w = words(PERSON, " \u{202e} ", false, None, 1, Level::Full);
        assert_eq!(w.title, APP);
    }

    #[test]
    fn choices_are_read_as_saved() {
        let choices = Choices {
            level: Level::Name,
            sound: false,
            ..Default::default()
        };
        let saved = serde_json::to_string(&choices).unwrap();
        assert_eq!(serde_json::from_str::<Choices>(&saved).unwrap(), choices);
        assert_eq!(
            serde_json::from_str::<Choices>("{}").unwrap(),
            Choices::default()
        );
        assert!(serde_json::from_str::<Choices>(r#"{"unknown":1}"#).is_err());
    }
}
