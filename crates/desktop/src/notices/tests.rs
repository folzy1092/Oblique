use super::*;
use crate::notification_policy::{Chat, Choices, RIPE};
use oblique_telegram::AccountId;
use oblique_telegram::dialog_mute::{DialogMute, MuteSetting};
use std::collections::HashMap;

const ANNA: PeerId = PeerId(5);
const BORIS: PeerId = PeerId(6);
const CHANNEL: PeerId = PeerId(-1_000_000_000_007);
const SCOPE: Scope = Scope {
    account: AccountId(1),
    generation: 1,
};

/// The chat list as the account knows it.
struct List {
    chats: HashMap<PeerId, Chat<'static>>,
    /// Chats which Telegram does not describe.
    lost: HashMap<PeerId, Option<bool>>,
    muted: HashMap<PeerId, bool>,
}

impl Chats for List {
    fn place(&self, peer: PeerId) -> Place<'_> {
        match (self.chats.get(&peer), self.lost.get(&peer)) {
            (Some(chat), _) => Place::Listed(*chat),
            (_, Some(muted)) => Place::Lost(*muted),
            _ => Place::Awaited,
        }
    }
    fn muted(&self, person: PeerId, _: UnixTime) -> Option<bool> {
        self.muted.get(&person).copied()
    }
}

struct Stand {
    notices: Notices,
    at: Instant,
    now: Now,
    scope: Scope,
    listed: bool,
    cut: bool,
    list: List,
}

fn chat(title: &'static str) -> Chat<'static> {
    Chat {
        title,
        mute: DialogMute::Inherit,
        inherited: Some(MuteSetting::Audible),
        soundless: false,
        read: MessageId(0),
        front: false,
        protected: false,
    }
}

fn say(text: &str) -> Content {
    Content {
        kind: "Новое сообщение".into(),
        text: Some(text.into()),
        author: None,
    }
}

fn message(peer: PeerId, id: i32, text: &str) -> Arrival {
    Arrival {
        peer,
        id: MessageId(id),
        date: START as i32 + id,
        content: say(text),
        call: Call::default(),
        expires: None,
        wait: Some(RIPE),
    }
}

const START: i64 = 1_000;

impl Stand {
    fn new() -> Self {
        let chats = [(ANNA, "Анна"), (BORIS, "Борис"), (CHANNEL, "Канал")];
        Self {
            notices: Notices::default(),
            at: Instant::now(),
            now: Now {
                choices: Choices::default(),
                time: UnixTime::new(START).unwrap(),
                locked: false,
                streamer: false,
            },
            scope: SCOPE,
            listed: true,
            cut: false,
            list: List {
                chats: chats.map(|(peer, title)| (peer, chat(title))).into(),
                lost: HashMap::new(),
                muted: HashMap::new(),
            },
        }
    }
    fn bring(&mut self, arrival: Arrival) {
        self.notices.arrived(self.scope, arrival, self.at);
    }
    fn arrive(&mut self, peer: PeerId, id: i32, text: &str) {
        self.bring(message(peer, id, text));
    }
    fn missed(&mut self, peer: PeerId, id: i32, text: &str) {
        self.bring(Arrival {
            wait: None,
            ..message(peer, id, text)
        });
    }
    fn after(&mut self, wait: Duration) -> Vec<Act> {
        self.at += wait;
        let now = &self.now;
        let (listed, cut) = (self.listed, self.cut);
        self.notices
            .tick(self.scope, self.at, now, listed, cut, &self.list)
    }
    fn ripe(&mut self) -> Vec<Act> {
        self.after(RIPE)
    }
    fn set(&mut self, peer: PeerId, change: impl FnOnce(&mut Chat<'static>)) {
        change(self.list.chats.get_mut(&peer).unwrap());
    }
    fn due(&self) -> Option<Duration> {
        let due = self.notices.due(self.at, self.now.time);
        due.map(|due| due - self.at)
    }
}

/// Title, text, number, popup, sound.
type Told<'a> = (&'a str, &'a str, Option<&'a str>, bool, bool);

fn told(act: &Act) -> Told<'_> {
    let Act::Show(notice) = act else {
        panic!("{act:?}")
    };
    let words = &notice.words;
    (
        &words.title,
        &words.text,
        words.more.as_deref(),
        notice.popup,
        notice.sound,
    )
}

fn key(act: &Act) -> u64 {
    match act {
        Act::Show(notice) => notice.key,
        Act::Remove(key) => *key,
        _ => panic!("{act:?}"),
    }
}

fn turn(act: &Act) -> u64 {
    match act {
        Act::Show(notice) => notice.turn,
        _ => panic!("{act:?}"),
    }
}

fn expires(act: &Act) -> Option<u32> {
    match act {
        Act::Show(notice) => notice.expires,
        _ => panic!("{act:?}"),
    }
}

#[test]
fn a_message_ripens_and_calls_once() {
    let mut s = Stand::new();
    s.arrive(ANNA, 1, "Привет");
    assert_eq!(s.after(Duration::ZERO), []);
    assert_eq!(s.due(), Some(RIPE));
    let acts = s.ripe();
    assert_eq!(told(&acts[0]), ("Анна", "Привет", None, true, true));
    assert_eq!(acts[1..], [Act::Flash]);
    assert_eq!(s.due(), None);
    assert_eq!(s.after(QUIET), []);
    // The same message from another source is not another message.
    s.arrive(ANNA, 1, "Привет");
    assert_eq!(s.after(QUIET), []);
}

#[test]
fn several_messages_of_a_chat_share_one_notification() {
    let mut s = Stand::new();
    s.arrive(ANNA, 1, "раз");
    s.arrive(ANNA, 2, "два");
    let first = s.ripe();
    let two = Some("Новых сообщений: 2");
    assert_eq!(told(&first[0]), ("Анна", "два", two, true, true));
    s.arrive(ANNA, 3, "три");
    s.arrive(BORIS, 4, "и я");
    let next = s.after(RINGING);
    let three = Some("Новых сообщений: 3");
    assert_eq!(told(&next[0]), ("Анна", "три", three, true, true));
    assert_eq!(key(&next[0]), key(&first[0]));
    assert_eq!(told(&next[1]), ("Борис", "и я", None, true, true));
    assert_ne!(key(&next[1]), key(&first[0]));
}

#[test]
fn a_busy_chat_rings_once_in_a_while() {
    let mut s = Stand::new();
    let mut rang = vec![];
    for id in 1..=8 {
        s.arrive(ANNA, id, "ещё");
        rang.push(told(&s.ripe()[0]).4);
    }
    assert_eq!(rang, [true, false, false, false, false, true, false, false]);
}

#[test]
fn a_message_without_sound_neither_rings_nor_flashes() {
    let mut s = Stand::new();
    let call = Call {
        silent: true,
        ..Call::default()
    };
    s.bring(Arrival {
        call,
        ..message(ANNA, 1, "тихо")
    });
    let acts = s.ripe();
    assert_eq!(acts.len(), 1);
    assert_eq!(told(&acts[0]), ("Анна", "тихо", None, true, false));
    // So does a chat whose sound is switched off.
    s.set(BORIS, |chat| chat.soundless = true);
    s.arrive(BORIS, 1, "тихо");
    let acts = s.ripe();
    assert_eq!(acts.len(), 1);
    assert_eq!(told(&acts[0]), ("Борис", "тихо", None, true, false));
}

#[test]
fn a_message_deleted_before_it_is_shown_gives_nothing() {
    let mut s = Stand::new();
    s.arrive(ANNA, 1, "ошибка");
    s.notices.deleted(None, &[MessageId(1)]);
    assert_eq!(s.ripe(), []);
    // The numbers of a channel are its own.
    s.arrive(CHANNEL, 1, "пост");
    s.notices.deleted(None, &[MessageId(1)]);
    assert_eq!(told(&s.ripe()[0]).0, "Канал");
    s.arrive(CHANNEL, 2, "ошибка");
    s.notices.deleted(Some(ANNA), &[MessageId(2)]);
    s.notices.deleted(Some(CHANNEL), &[MessageId(2)]);
    assert_eq!(s.ripe(), []);
}

#[test]
fn deleting_shown_messages_corrects_and_then_removes() {
    let mut s = Stand::new();
    s.arrive(ANNA, 1, "раз");
    s.arrive(ANNA, 2, "два");
    let shown = key(&s.ripe()[0]);
    s.notices.deleted(Some(ANNA), &[MessageId(2)]);
    let acts = s.after(Duration::ZERO);
    assert_eq!(acts.len(), 1);
    assert_eq!(told(&acts[0]), ("Анна", "раз", None, false, false));
    s.notices.deleted(Some(ANNA), &[MessageId(1)]);
    assert_eq!(s.after(Duration::ZERO), [Act::Remove(shown)]);
    assert_eq!(s.after(QUIET), []);
}

#[test]
fn reading_removes_here_and_from_another_device() {
    for front in [false, true] {
        let mut s = Stand::new();
        s.arrive(ANNA, 1, "раз");
        s.arrive(ANNA, 2, "два");
        let shown = key(&s.ripe()[0]);
        s.set(ANNA, |chat| chat.read = MessageId(1));
        let acts = s.after(Duration::ZERO);
        assert_eq!(told(&acts[0]), ("Анна", "два", None, false, false));
        s.set(ANNA, |chat| {
            chat.front = front;
            chat.read = MessageId(if front { 1 } else { 2 });
        });
        assert_eq!(s.after(Duration::ZERO), [Act::Remove(shown)]);
        s.arrive(ANNA, 3, "три");
        s.set(ANNA, |chat| chat.read = MessageId(3));
        assert_eq!(s.ripe(), []);
    }
}

#[test]
fn an_edit_corrects_without_calling_again() {
    let mut s = Stand::new();
    s.arrive(ANNA, 1, "првиет");
    s.notices.edited(ANNA, MessageId(1), None, || say("привет"));
    assert_eq!(told(&s.ripe()[0]), ("Анна", "привет", None, true, true));
    s.notices
        .edited(ANNA, MessageId(1), None, || say("Привет!"));
    let acts = s.after(QUIET);
    assert_eq!(acts.len(), 1);
    assert_eq!(told(&acts[0]), ("Анна", "Привет!", None, false, false));
    s.notices
        .edited(ANNA, MessageId(9), None, || unreachable!());
    s.notices
        .edited(BORIS, MessageId(1), None, || unreachable!());
    assert_eq!(s.after(QUIET), []);
}

#[test]
fn the_author_of_a_post_goes_from_what_waits_and_from_what_is_shown() {
    let signed = |peer, id| Arrival {
        content: Content {
            author: Some("Анна".into()),
            ..say("Новость")
        },
        ..message(peer, id, "")
    };
    let mut s = Stand::new();
    s.bring(signed(CHANNEL, 1));
    s.notices.unsigned(CHANNEL, Some("Канал"));
    let acts = s.ripe();
    assert_eq!(told(&acts[0]).1, "Канал: Новость");
    s.bring(signed(CHANNEL, 2));
    let acts = s.ripe();
    assert_eq!(told(&acts[0]).1, "Анна: Новость");
    s.notices.unsigned(CHANNEL, Some("Канал"));
    let acts = s.after(QUIET);
    assert_eq!(acts.len(), 1);
    let (_, text, _, popup, sound) = told(&acts[0]);
    assert_eq!((text, popup, sound), ("Канал: Новость", false, false));
    // Once is enough, and nobody else loses anything.
    s.notices.unsigned(CHANNEL, Some("Канал"));
    s.notices.unsigned(BORIS, None);
    assert_eq!(s.after(QUIET), []);
}

#[test]
fn an_unknown_mute_setting_waits_until_it_is_known() {
    let mut s = Stand::new();
    for peer in [ANNA, BORIS] {
        s.set(peer, |chat| chat.inherited = None);
        s.arrive(peer, 1, "привет");
    }
    assert_eq!(s.after(QUIET), []);
    assert_eq!(s.due(), Some(PATIENCE), "since the list has come");
    s.set(ANNA, |chat| chat.inherited = Some(MuteSetting::Audible));
    s.set(BORIS, |chat| chat.inherited = Some(MuteSetting::Forever));
    let acts = s.after(QUIET);
    assert_eq!(told(&acts[0]).0, "Анна");
    assert_eq!(acts[1..], [Act::Flash]);
}

#[test]
fn what_stays_unknown_is_shown_without_calling_anybody() {
    let mut s = Stand::new();
    s.set(BORIS, |chat| chat.mute = DialogMute::Unknown);
    s.arrive(BORIS, 1, "привет");
    assert_eq!(s.after(Duration::ZERO), []);
    assert_eq!(s.after(PATIENCE - QUIET), []);
    let acts = s.after(QUIET);
    assert_eq!(acts.len(), 1);
    assert_eq!(told(&acts[0]), ("Борис", "привет", None, false, false));
    // Now it is known, and the person does not want to hear of this chat.
    let shown = key(&acts[0]);
    s.set(BORIS, |chat| {
        chat.mute = DialogMute::Explicit(MuteSetting::Forever)
    });
    assert_eq!(s.after(QUIET), [Act::Remove(shown)]);
    // Without the list there is nothing to wait for yet.
    s.list.chats.clear();
    s.listed = false;
    s.arrive(ANNA, 1, "привет");
    assert_eq!(s.after(PATIENCE * 3), []);
    s.listed = true;
    assert_eq!(s.after(QUIET), [Act::Find(ANNA)]);
    assert_eq!(s.after(PATIENCE - QUIET), []);
    let acts = s.after(QUIET);
    let plain = "Новое сообщение";
    assert_eq!(told(&acts[0]), ("Oblique", plain, None, false, false));
}

#[test]
fn an_unlisted_chat_is_looked_for_once_in_each_list() {
    let mut s = Stand::new();
    let group = s.list.chats.remove(&CHANNEL).unwrap();
    s.arrive(CHANNEL, 1, "привет");
    s.listed = false;
    assert_eq!(s.ripe(), []);
    s.listed = true;
    assert_eq!(s.ripe(), [Act::Find(CHANNEL)]);
    s.arrive(CHANNEL, 2, "это я");
    assert_eq!(s.ripe(), []);
    // A break, after which the list does not remember the question.
    s.listed = false;
    assert_eq!(s.ripe(), []);
    s.listed = true;
    assert_eq!(s.ripe(), [Act::Find(CHANNEL)]);
    s.list.chats.insert(CHANNEL, group);
    let two = Some("Новых сообщений: 2");
    let acts = s.after(QUIET);
    assert_eq!(told(&acts[0]), ("Канал", "это я", two, true, true));
}

#[test]
fn a_chat_which_telegram_does_not_describe_calls_without_a_name() {
    let plain = "Новое сообщение";
    for (muted, expected) in [
        (Some(false), Some((true, true))),
        // It could be one which the person has muted.
        (None, Some((true, false))),
        (Some(true), None),
    ] {
        let mut s = Stand::new();
        let group = s.list.chats.remove(&CHANNEL).unwrap();
        s.arrive(CHANNEL, 1, "тайна");
        assert_eq!(s.ripe(), [Act::Find(CHANNEL)]);
        s.list.lost.insert(CHANNEL, muted);
        let acts = s.after(QUIET);
        let Some((popup, sound)) = expected else {
            assert_eq!(acts, []);
            continue;
        };
        assert_eq!(told(&acts[0]), ("Oblique", plain, None, popup, sound));
        let shown = key(&acts[0]);
        // Later another message brings the chat, and nobody is called again.
        s.list.chats.insert(CHANNEL, group);
        let acts = s.after(QUIET);
        assert_eq!(acts.len(), 1);
        assert_eq!(told(&acts[0]), ("Канал", "тайна", None, false, false));
        assert_eq!(s.after(QUIET), []);
        // Or it turns out to be one from which nothing should come.
        s.notices.answered(shown, turn(&acts[0]));
        s.list.chats.remove(&CHANNEL);
        assert_eq!(s.after(QUIET), []);
        s.arrive(CHANNEL, 2, "ещё");
        assert_eq!(told(&s.after(QUIET)[0]).1, plain);
        s.list.chats.insert(CHANNEL, group);
        s.set(CHANNEL, |chat| chat.inherited = Some(MuteSetting::Forever));
        assert!(matches!(s.after(QUIET)[..], [Act::Remove(_)]));
    }
}

#[test]
fn a_mention_calls_from_a_muted_group_unless_its_author_is_muted() {
    let mention = |id, person| Arrival {
        call: Call {
            mention: Some(person),
            ..Call::default()
        },
        ..message(CHANNEL, id, "ты где?")
    };
    let mut s = Stand::new();
    let forever = Some(MuteSetting::Forever);
    s.set(CHANNEL, |chat| chat.inherited = forever);
    s.arrive(CHANNEL, 1, "привет всем");
    s.bring(mention(2, ANNA));
    s.bring(mention(3, BORIS));
    s.list.muted.insert(BORIS, true);
    // Whether Anna is muted is not known yet.
    assert_eq!(s.ripe(), []);
    s.list.muted.insert(ANNA, false);
    let acts = s.ripe();
    assert_eq!(told(&acts[0]), ("Канал", "ты где?", None, true, true));
    assert_eq!(s.after(QUIET), []);
}

#[test]
fn a_planned_message_comes_quietly_even_in_a_muted_chat() {
    let mut s = Stand::new();
    let planned = |id| Arrival {
        call: Call {
            scheduled: true,
            ..Call::default()
        },
        ..message(ANNA, id, "полить цветы")
    };
    s.bring(planned(1));
    assert_eq!(
        told(&s.ripe()[0]),
        ("Анна", "полить цветы", None, true, true)
    );
    s.set(ANNA, |chat| chat.inherited = Some(MuteSetting::Forever));
    s.bring(planned(2));
    let acts = s.ripe();
    assert_eq!(acts.len(), 1);
    let two = Some("Новых сообщений: 2");
    assert_eq!(told(&acts[0]), ("Анна", "полить цветы", two, true, false));
}

#[test]
fn a_reader_on_another_device_gets_the_time_to_read_it() {
    let mut s = Stand::new();
    let wait = Duration::from_secs(30);
    s.bring(Arrival {
        wait: Some(wait),
        ..message(ANNA, 1, "привет")
    });
    assert_eq!(s.after(wait - QUIET), []);
    assert_eq!(s.due(), Some(QUIET));
    s.set(ANNA, |chat| chat.read = MessageId(1));
    assert_eq!(s.after(QUIET), []);
    s.bring(Arrival {
        wait: Some(wait),
        ..message(ANNA, 2, "ты тут?")
    });
    assert_eq!(told(&s.after(wait)[0]).1, "ты тут?");
}

#[test]
fn missed_messages_give_one_summary() {
    let mut s = Stand::new();
    s.list.chats.clear();
    s.missed(ANNA, 1, "раз");
    s.missed(ANNA, 2, "два");
    assert_eq!(s.after(QUIET / 2), [Act::Find(ANNA)]);
    s.missed(BORIS, 3, "три");
    s.missed(CHANNEL, 4, "четыре");
    let find = [CHANNEL, BORIS].map(Act::Find);
    assert_eq!(s.after(QUIET), find, "the chats are not known yet");
    assert_eq!(s.after(QUIET), []);
    // The list comes, and only then the settings which the chats inherit.
    s.list.chats = Stand::new().list.chats;
    for peer in [ANNA, BORIS, CHANNEL] {
        s.set(peer, |chat| chat.inherited = None);
    }
    assert_eq!(s.after(QUIET), []);
    for peer in [ANNA, BORIS, CHANNEL] {
        let mute = match peer {
            CHANNEL => MuteSetting::Forever,
            _ => MuteSetting::Audible,
        };
        s.set(peer, |chat| chat.inherited = Some(mute));
    }
    let acts = s.after(Duration::ZERO);
    let text = "Новых сообщений: 3, чатов: 2";
    assert_eq!(told(&acts[0]), ("Oblique", text, None, true, true));
    assert_eq!(acts[1..], [Act::Flash]);
    let summary = key(&acts[0]);
    assert_eq!(s.after(QUIET), []);
    // Reading corrects the numbers and at last removes the summary.
    s.set(ANNA, |chat| chat.read = MessageId(2));
    let acts = s.after(QUIET);
    let text = "Новых сообщений: 1, чатов: 1";
    assert_eq!(told(&acts[0]), ("Oblique", text, None, false, false));
    s.set(BORIS, |chat| chat.read = MessageId(3));
    assert_eq!(s.after(QUIET), [Act::Remove(summary)]);
}

#[test]
fn an_unknown_chat_holds_the_summary_only_for_a_while() {
    let mut s = Stand::new();
    s.set(CHANNEL, |chat| chat.mute = DialogMute::Unknown);
    for (id, peer) in [(1, ANNA), (2, BORIS), (3, CHANNEL)] {
        s.missed(peer, id, "привет");
    }
    assert_eq!(s.after(QUIET), []);
    assert_eq!(s.due(), Some(HOLD - QUIET));
    let acts = s.after(HOLD);
    assert_eq!(told(&acts[0]).1, "Новых сообщений: 2, чатов: 2");
    // What becomes known later joins the summary without another call.
    s.set(CHANNEL, |chat| {
        chat.mute = DialogMute::Explicit(MuteSetting::Audible)
    });
    let acts = s.after(QUIET);
    let text = "Новых сообщений: 3, чатов: 3";
    assert_eq!(told(&acts[0]), ("Oblique", text, None, false, false));
}

#[test]
fn missed_messages_of_one_chat_keep_its_name() {
    let mut s = Stand::new();
    s.missed(ANNA, 1, "раз");
    s.missed(ANNA, 2, "два");
    let acts = s.after(QUIET);
    let two = Some("Новых сообщений: 2");
    assert_eq!(told(&acts[0]), ("Анна", "два", two, true, true));
    // A new message after the reconnect calls by itself.
    s.arrive(BORIS, 3, "привет");
    assert_eq!(told(&s.ripe()[0]).0, "Борис");
}

#[test]
fn a_lock_an_account_change_and_the_switch_take_everything_back() {
    type Change = fn(&mut Stand);
    let lock: Change = |s| s.now.locked = true;
    let switch: Change = |s| s.scope.generation += 1;
    let off: Change = |s| s.now.choices.enabled = false;
    let sign_out: Change = |s| s.notices.clear();
    for change in [lock, switch, off, sign_out] {
        let mut s = Stand::new();
        s.arrive(ANNA, 1, "привет");
        s.ripe();
        s.arrive(BORIS, 2, "ещё ждёт");
        change(&mut s);
        assert_eq!(s.ripe(), [Act::Clear]);
        s.now = Stand::new().now;
        assert_eq!(s.after(QUIET), []);
        // What the next account hears first is not lost.
        s.arrive(ANNA, 3, "привет");
        assert_eq!(told(&s.ripe()[0]), ("Анна", "привет", None, true, true));
        s.scope.generation += 1;
        s.arrive(BORIS, 1, "другой");
        let acts = s.ripe();
        assert_eq!(acts[0], Act::Clear);
        assert_eq!(told(&acts[1]).0, "Борис");
    }
}

#[test]
fn what_comes_while_notifications_are_off_is_not_told_later() {
    let mut s = Stand::new();
    s.now.choices.enabled = false;
    let wait = Duration::from_secs(30);
    s.bring(Arrival {
        wait: Some(wait),
        ..message(ANNA, 1, "привет")
    });
    assert_eq!(s.after(QUIET), []);
    s.now.choices.enabled = true;
    assert_eq!(s.after(wait), []);
}

#[test]
fn a_changed_level_rewords_what_is_shown() {
    let mut s = Stand::new();
    s.arrive(ANNA, 1, "привет");
    s.ripe();
    // Even while the list is empty because the connection is lost.
    s.list.chats.clear();
    s.now.streamer = true;
    let acts = s.after(QUIET);
    let plain = "Новое сообщение";
    assert_eq!(told(&acts[0]), ("Oblique", plain, None, false, false));
    s.now.streamer = false;
    s.now.choices.level = Level::Name;
    let acts = s.after(QUIET);
    assert_eq!(told(&acts[0]), ("Анна", plain, None, false, false));
    assert_eq!(s.after(QUIET), []);
}

#[test]
fn an_answered_notification_leads_to_its_chat_once() {
    let mut s = Stand::new();
    s.arrive(ANNA, 1, "привет");
    let shown = &s.ripe()[0];
    let (key, turn) = (key(shown), turn(shown));
    assert_eq!(s.notices.answered(key + 1000, turn), None);
    assert_eq!(s.notices.answered(key, turn), Some(ANNA));
    assert_eq!(s.after(QUIET), []);
    s.missed(ANNA, 2, "раз");
    s.missed(BORIS, 3, "два");
    let summary = &s.after(QUIET)[0];
    let (key, turn) = (self::key(summary), self::turn(summary));
    assert_eq!(s.notices.answered(key, turn), None);
    assert_eq!(s.after(QUIET), []);
}

#[test]
fn an_answer_to_an_older_version_leaves_the_newer_one_alone() {
    let mut s = Stand::new();
    s.arrive(ANNA, 1, "раз");
    let first = s.ripe();
    s.arrive(ANNA, 2, "два");
    let second = s.ripe();
    assert_eq!(key(&first[0]), key(&second[0]));
    // It was pressed while the second message was on its way. The chat opens,
    // and what has just been shown stays right.
    let answer = s.notices.answered(key(&first[0]), turn(&first[0]));
    assert_eq!(answer, Some(ANNA));
    assert_eq!(s.after(QUIET), []);
    s.set(ANNA, |chat| chat.read = MessageId(2));
    assert_eq!(s.after(QUIET), [Act::Remove(key(&first[0]))]);
    // The same for the missed messages of several chats.
    let mut s = Stand::new();
    s.missed(ANNA, 1, "раз");
    s.missed(BORIS, 1, "два");
    let first = s.after(QUIET);
    s.missed(CHANNEL, 1, "три");
    let second = s.after(QUIET);
    assert_eq!(told(&second[0]).1, "Новых сообщений: 3, чатов: 3");
    s.notices.answered(key(&first[0]), turn(&first[0]));
    s.set(ANNA, |chat| chat.read = MessageId(1));
    let acts = s.after(QUIET);
    assert_eq!(told(&acts[0]).1, "Новых сообщений: 2, чатов: 2");
}

#[test]
fn a_repeated_message_is_not_told_twice() {
    let mut s = Stand::new();
    s.arrive(ANNA, 5, "привет");
    let shown = &s.ripe()[0];
    let (key, turn) = (key(shown), turn(shown));
    // Still in the list of the system.
    s.missed(ANNA, 5, "привет");
    assert_eq!(s.after(QUIET), []);
    // Thrown away without having been read, and then a short break.
    s.notices.answered(key, turn);
    s.missed(ANNA, 5, "привет");
    assert_eq!(s.after(QUIET), []);
    s.missed(ANNA, 6, "ещё");
    assert_eq!(told(&s.after(QUIET)[0]).1, "ещё");
}

#[test]
fn every_break_calls_once_for_what_it_has_brought() {
    let mut s = Stand::new();
    let summary = |messages, chats| format!("Новых сообщений: {messages}, чатов: {chats}");
    s.missed(ANNA, 1, "раз");
    s.missed(BORIS, 1, "раз");
    let acts = s.after(QUIET);
    let first = key(&acts[0]);
    let text = summary(2, 2);
    assert_eq!(told(&acts[0]), ("Oblique", &*text, None, true, true));
    // The older summary is still unread.
    for (last, (messages, peer)) in [(3, ANNA), (4, CHANNEL)].into_iter().enumerate() {
        s.missed(peer, 2 + last as i32, "ещё");
        let acts = s.after(QUIET);
        assert_eq!(key(&acts[0]), first);
        let text = summary(messages, 2 + last);
        assert_eq!(told(&acts[0]), ("Oblique", &*text, None, true, true));
        assert_eq!(acts[1..], [Act::Flash]);
        assert_eq!(s.after(QUIET), []);
    }
    // One person who writes in every break has no summary, but calls as well.
    let mut s = Stand::new();
    for id in 1..4 {
        s.missed(ANNA, id, "ты тут?");
        let acts = s.after(QUIET);
        let (title, text, _, popup, sound) = told(&acts[0]);
        assert_eq!((title, text, popup, sound), ("Анна", "ты тут?", true, true));
    }
}

#[test]
fn what_comes_late_joins_the_messages_of_its_own_break() {
    let mut s = Stand::new();
    for peer in [ANNA, BORIS, CHANNEL] {
        s.missed(peer, 1, "привет");
    }
    s.set(CHANNEL, |chat| chat.inherited = None);
    let acts = s.after(HOLD);
    assert_eq!(told(&acts[0]).1, "Новых сообщений: 2, чатов: 2");
    // During the next break the answer about the third chat comes.
    s.missed(ANNA, 2, "ещё");
    s.set(CHANNEL, |chat| chat.inherited = Some(MuteSetting::Audible));
    let acts = s.after(QUIET / 2);
    let text = "Новых сообщений: 3, чатов: 3";
    assert_eq!(told(&acts[0]), ("Oblique", text, None, false, false));
    let acts = s.after(QUIET);
    let text = "Новых сообщений: 4, чатов: 3";
    assert_eq!(told(&acts[0]), ("Oblique", text, None, true, true));
}

#[test]
fn nothing_outlives_its_timer() {
    let mut s = Stand::new();
    let until = |id, text, left: i64| Arrival {
        expires: Some((START + left) as i32),
        ..message(ANNA, id, text)
    };
    s.arrive(ANNA, 1, "остаётся");
    s.bring(until(2, "исчезает", 60));
    s.bring(until(3, "исчезло", 0));
    let acts = s.ripe();
    let two = Some("Новых сообщений: 2");
    assert_eq!(told(&acts[0]), ("Анна", "исчезает", two, true, true));
    // Windows removes it even if this program does not run any more.
    assert_eq!(expires(&acts[0]), Some(60));
    assert_eq!(s.due(), Some(Duration::from_secs(60)));
    s.now.time = UnixTime::new(START + 60).unwrap();
    let acts = s.after(Duration::from_secs(60));
    assert_eq!(told(&acts[0]), ("Анна", "остаётся", None, false, false));
    assert_eq!(expires(&acts[0]), None);
    assert_eq!(s.due(), None);
    // The timer can also be set later.
    s.notices
        .edited(ANNA, MessageId(1), Some(START as i32 + 90), || {
            say("остаётся")
        });
    let acts = s.after(QUIET);
    assert_eq!(expires(&acts[0]), Some(30));
    s.now.time = UnixTime::new(START + 90).unwrap();
    let acts = s.after(QUIET);
    assert_eq!(acts, [Act::Remove(key(&acts[0]))]);
}

#[test]
fn the_end_of_the_connection_is_told_once() {
    let mut s = Stand::new();
    s.arrive(ANNA, 1, "привет");
    s.cut = true;
    let acts = s.ripe();
    assert_eq!(told(&acts[0]).0, "Анна");
    let lost = policy::lost();
    let (title, text, more, popup, sound) = told(&acts[1]);
    assert_eq!((title, more, popup, sound), ("Oblique", None, true, true));
    assert_eq!(text, lost.text);
    let notice = (key(&acts[1]), turn(&acts[1]));
    assert_eq!(s.after(QUIET), []);
    // It goes with its reason, or when the window has been opened.
    s.cut = false;
    assert_eq!(s.after(QUIET), [Act::Remove(notice.0)]);
    s.cut = true;
    s.now.choices.sound = false;
    let acts = s.after(QUIET);
    assert!(!told(&acts[0]).4);
    s.notices.answered(key(&acts[0]), turn(&acts[0]));
    assert_eq!(s.after(QUIET), []);
    s.cut = false;
    assert_eq!(s.after(QUIET), []);
    // After the end of the session everything else is taken back before.
    s.cut = true;
    s.notices.clear();
    let acts = s.after(QUIET);
    assert_eq!((&acts[0], acts.len()), (&Act::Clear, 2));
    assert_eq!(told(&acts[1]).1, lost.text);
    // Whoever wants no notifications gets none of this kind either.
    s.now.choices.enabled = false;
    assert_eq!(s.after(QUIET), [Act::Clear]);
    assert_eq!(s.after(QUIET), []);
}

#[test]
fn a_lock_clears_the_list_of_the_system_whatever_is_remembered() {
    let mut s = Stand::new();
    assert_eq!(s.after(QUIET), []);
    // The summary of an earlier run of the account could still be there.
    s.now.locked = true;
    assert_eq!(s.after(QUIET), [Act::Clear]);
    assert_eq!(s.after(QUIET), []);
    s.now.locked = false;
    assert_eq!(s.after(QUIET), []);
    s.scope.generation += 1;
    assert_eq!(s.after(QUIET), [Act::Clear]);
    assert_eq!(s.after(QUIET), []);
}

#[test]
fn a_left_chat_takes_its_notification_along() {
    let mut s = Stand::new();
    s.arrive(ANNA, 1, "привет");
    let shown = key(&s.ripe()[0]);
    s.notices.forget(ANNA);
    s.notices.forget(BORIS);
    assert_eq!(s.after(QUIET), [Act::Remove(shown)]);
}

#[test]
fn a_flood_stays_within_its_limits() {
    let mut s = Stand::new();
    for id in 1..=2 * MAX_ROWS as i32 {
        s.arrive(ANNA, id, "ещё");
    }
    let entry = &s.notices.chats[&ANNA.0];
    let texts = entry.rows.values().filter(|row| row.content.is_some());
    assert_eq!((entry.rows.len(), texts.count()), (MAX_ROWS, TEXTS));
    for peer in 100..100 + 2 * MAX_CHATS as i64 {
        s.arrive(PeerId(peer), 1, "ещё");
    }
    assert_eq!(s.notices.chats.len(), MAX_CHATS);
}
