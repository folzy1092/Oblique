// SPDX-License-Identifier: GPL-3.0-or-later
//! Which messages call the person, how loudly, and in which words
//! (OB-NOTIFY-01). MawGram 005e8da8, window/notifications_manager.cpp.
//! Pure: no clock, no window, no system calls. `crate::notices` keeps the
//! messages, `crate::desktop_shell` shows the result.
use crate::model::{short_line, text_prefix};
use oblique_telegram::dialog_mute::{DialogMute, MuteSetting, UnixTime};
use oblique_telegram::{Message, MessageId, PeerId, TextKind};
use serde::{Deserialize, Serialize};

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
    pub read: MessageId,
    /// Its newest messages are in front of the person right now.
    pub front: bool,
    /// The chat forbids to pass its messages on, or can no longer be read.
    pub protected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Nothing,
    /// The chat or its mute setting is not known yet. Neither call the person
    /// from a muted chat nor lose the message: ask again when more is known.
    Wait,
    Show {
        /// Not sent "without sound", so the taskbar button may flash.
        alert: bool,
        sound: bool,
    },
}

/// `chat` is absent while the list has not loaded it.
pub fn decide(id: MessageId, silent: bool, chat: Option<&Chat>, now: &Now) -> Verdict {
    if now.locked || !now.choices.enabled {
        return Verdict::Nothing;
    }
    let Some(chat) = chat else {
        return Verdict::Wait;
    };
    if chat.front || id.0 <= chat.read.0 {
        return Verdict::Nothing;
    }
    match chat.mute.effective(chat.inherited, now.time).is_muted() {
        None => Verdict::Wait,
        Some(true) => Verdict::Nothing,
        Some(false) => Verdict::Show {
            alert: !silent,
            sound: !silent && now.choices.sound,
        },
    }
}

/// What a message has to say, before anything is hidden.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Content {
    /// Said instead of the text whenever that is absent or must not be shown.
    pub kind: &'static str,
    pub text: Option<String>,
    pub author: Option<String>,
    pub silent: bool,
}

const MESSAGE: &str = "Новое сообщение";

/// The only place which turns a row into words. A new kind of row gets its
/// short line here, and so does the mark "without sound" once a row has it.
pub fn content(message: &Message) -> Content {
    let (kind, text) = if message.text_kind == TextKind::Poll {
        // The text of this row is a button.
        ("Опрос", None)
    } else if message.document.is_some() {
        ("Файл", Some(&message.text))
    } else {
        (MESSAGE, Some(&message.text))
    };
    let author = message.byline.author.as_ref().map(|a| name(&a.name));
    Content {
        kind,
        text: text.and_then(|text| line(text)),
        author: author.filter(|name| !name.is_empty()),
        silent: false,
    }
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
    let text = text.unwrap_or(last.kind);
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

#[cfg(test)]
mod tests {
    use super::*;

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
            read: MessageId(9),
            front: false,
            protected: false,
        }
    }

    const LOUD: Verdict = Verdict::Show {
        alert: true,
        sound: true,
    };

    fn text(text: &str) -> Content {
        Content {
            kind: MESSAGE,
            text: Some(text.into()),
            author: None,
            silent: false,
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

    #[test]
    fn a_new_message_calls_with_sound_by_default() {
        assert_eq!(decide(ID, false, Some(&chat()), &now()), LOUD);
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
            assert_eq!(decide(ID, false, Some(&chat()), &now), Verdict::Nothing);
            // Nor is anything kept for later.
            assert_eq!(decide(ID, false, None, &now), Verdict::Nothing);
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
            assert_eq!(decide(ID, false, Some(&chat), &now()), Verdict::Nothing);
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
            let verdict = decide(ID, false, Some(&chat), &now());
            assert_eq!(verdict, expected, "{mute:?} {inherited:?}");
        }
        assert_eq!(decide(ID, false, None, &now()), wait);
    }

    #[test]
    fn a_message_without_sound_is_shown_quietly() {
        let quiet = |alert| Verdict::Show {
            alert,
            sound: false,
        };
        assert_eq!(decide(ID, true, Some(&chat()), &now()), quiet(false));
        // The switched-off sound still lets the taskbar button flash.
        let mut mute = now();
        mute.choices.sound = false;
        assert_eq!(decide(ID, false, Some(&chat()), &mute), quiet(true));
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
    }

    #[test]
    fn codes_and_protected_messages_are_never_quoted() {
        let code = Content {
            author: None,
            ..text("Код для входа: 12345")
        };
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
    fn a_row_tells_its_text_or_only_its_kind() {
        assert_eq!(content(&message("Привет")), text("Привет"));
        assert_eq!(content(&message(" \n\t ")).text, None);
        let mut poll = message("Опрос · Открыть");
        poll.text_kind = TextKind::Poll;
        let poll = content(&poll);
        assert_eq!((poll.kind, &poll.text), ("Опрос", &None));
        let w = words(PERSON, "Анна", false, Some(&poll), 1, Level::Full);
        assert_eq!(w.text, "Опрос");
        // The kind is part of the message, not of the name.
        let w = words(PERSON, "Анна", false, Some(&poll), 1, Level::Name);
        assert_eq!(w.text, MESSAGE);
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
        let long = content(&message(&"я".repeat(300))).text.unwrap();
        assert_eq!(long.chars().count(), TEXT_LIMIT + 1);
        assert!(long.ends_with('…'));
        let exact = "я".repeat(TEXT_LIMIT);
        assert_eq!(content(&message(&exact)).text, Some(exact));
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
