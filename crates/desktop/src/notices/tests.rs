use super::*;
use crate::notification_policy::Choices;
use oblique_telegram::AccountId;
use oblique_telegram::dialog_mute::{DialogMute, MuteSetting, UnixTime};
use std::cell::RefCell;
use std::collections::HashMap;

const ANNA: PeerId = PeerId(5);
const BORIS: PeerId = PeerId(6);
const CHANNEL: PeerId = PeerId(-1_000_000_000_007);
const SCOPE: Scope = Scope {
    account: AccountId(1),
    generation: 1,
};

struct Stand {
    notices: Notices,
    at: Instant,
    now: Now,
    scope: Scope,
    listed: bool,
    chats: RefCell<HashMap<PeerId, Chat<'static>>>,
}

fn chat(title: &'static str) -> Chat<'static> {
    Chat {
        title,
        mute: DialogMute::Inherit,
        inherited: Some(MuteSetting::Audible),
        read: MessageId(0),
        front: false,
        protected: false,
    }
}

fn say(text: &str) -> Content {
    Content {
        kind: "Новое сообщение",
        text: Some(text.into()),
        author: None,
        silent: false,
    }
}

impl Stand {
    fn new() -> Self {
        let chats = [(ANNA, "Анна"), (BORIS, "Борис"), (CHANNEL, "Канал")];
        Self {
            notices: Notices::default(),
            at: Instant::now(),
            now: Now {
                choices: Choices::default(),
                time: UnixTime::new(1_000).unwrap(),
                locked: false,
                streamer: false,
            },
            scope: SCOPE,
            listed: true,
            chats: RefCell::new(chats.map(|(peer, title)| (peer, chat(title))).into()),
        }
    }
    fn arrive(&mut self, peer: PeerId, id: i32, text: &str) {
        self.bring(peer, id, say(text), false);
    }
    fn bring(&mut self, peer: PeerId, id: i32, content: Content, recovered: bool) {
        let arrival = Arrival {
            peer,
            id: MessageId(id),
            content,
            recovered,
        };
        self.notices.arrived(self.scope, arrival, self.at);
    }
    fn missed(&mut self, peer: PeerId, id: i32, text: &str) {
        self.bring(peer, id, say(text), true);
    }
    fn after(&mut self, wait: Duration) -> Vec<Act> {
        self.at += wait;
        let chats = self.chats.borrow();
        let chat = |peer| chats.get(&peer).copied();
        self.notices
            .tick(self.scope, self.at, &self.now, self.listed, chat)
    }
    fn ripe(&mut self) -> Vec<Act> {
        self.after(RIPE)
    }
    fn set(&self, peer: PeerId, change: impl FnOnce(&mut Chat<'static>)) {
        change(self.chats.borrow_mut().get_mut(&peer).unwrap());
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

#[test]
fn a_message_ripens_and_calls_once() {
    let mut s = Stand::new();
    s.arrive(ANNA, 1, "Привет");
    assert_eq!(s.after(Duration::ZERO), []);
    assert_eq!(s.notices.due(s.at), Some(s.at + RIPE));
    let acts = s.ripe();
    assert_eq!(told(&acts[0]), ("Анна", "Привет", None, true, true));
    assert_eq!(acts[1..], [Act::Flash]);
    assert_eq!(s.notices.due(s.at), None);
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
    let silent = Content {
        silent: true,
        ..say("тихо")
    };
    s.bring(ANNA, 1, silent, false);
    let acts = s.ripe();
    assert_eq!(acts.len(), 1);
    assert_eq!(told(&acts[0]), ("Анна", "тихо", None, true, false));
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
    s.notices.edited(ANNA, MessageId(1), || say("привет"));
    assert_eq!(told(&s.ripe()[0]), ("Анна", "привет", None, true, true));
    s.notices.edited(ANNA, MessageId(1), || say("Привет!"));
    let acts = s.after(QUIET);
    assert_eq!(acts.len(), 1);
    assert_eq!(told(&acts[0]), ("Анна", "Привет!", None, false, false));
    s.notices.edited(ANNA, MessageId(9), || unreachable!());
    s.notices.edited(BORIS, MessageId(1), || unreachable!());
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
    assert_eq!(s.notices.due(s.at), None);
    s.set(ANNA, |chat| chat.inherited = Some(MuteSetting::Audible));
    s.set(BORIS, |chat| chat.inherited = Some(MuteSetting::Forever));
    let acts = s.after(QUIET);
    assert_eq!(told(&acts[0]).0, "Анна");
    assert_eq!(acts[1..], [Act::Flash]);
    // But hours later nobody is called.
    s.set(BORIS, |chat| chat.mute = DialogMute::Unknown);
    s.arrive(BORIS, 2, "привет");
    s.after(PATIENCE);
    s.set(BORIS, |chat| {
        chat.mute = DialogMute::Explicit(MuteSetting::Audible)
    });
    assert_eq!(s.after(QUIET), []);
}

#[test]
fn an_unlisted_chat_is_looked_for_once() {
    let mut s = Stand::new();
    let anna = s.chats.borrow_mut().remove(&ANNA).unwrap();
    s.arrive(ANNA, 1, "привет");
    s.listed = false;
    assert_eq!(s.ripe(), []);
    s.listed = true;
    assert_eq!(s.ripe(), [Act::Find(ANNA)]);
    s.arrive(ANNA, 2, "это я");
    assert_eq!(s.ripe(), []);
    s.chats.borrow_mut().insert(ANNA, anna);
    let two = Some("Новых сообщений: 2");
    let acts = s.after(QUIET);
    assert_eq!(told(&acts[0]), ("Анна", "это я", two, true, true));
}

#[test]
fn missed_messages_give_one_summary() {
    let mut s = Stand::new();
    s.chats.borrow_mut().clear();
    s.missed(ANNA, 1, "раз");
    s.missed(ANNA, 2, "два");
    assert_eq!(s.after(QUIET / 2), []);
    s.missed(BORIS, 3, "три");
    s.missed(CHANNEL, 4, "четыре");
    assert_eq!(s.after(QUIET), [], "the chats are not known yet");
    // The list comes, and only then the settings which the chats inherit.
    *s.chats.borrow_mut() = Stand::new().chats.into_inner();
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
    assert_eq!(s.notices.due(s.at), Some(s.at + HOLD - QUIET));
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
fn a_changed_level_rewords_what_is_shown() {
    let mut s = Stand::new();
    s.arrive(ANNA, 1, "привет");
    s.ripe();
    // Even while the list is empty because the connection is lost.
    s.chats.borrow_mut().clear();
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
    let shown = key(&s.ripe()[0]);
    assert_eq!(s.notices.answered(shown + 1), None);
    assert_eq!(s.notices.answered(shown), Some(ANNA));
    assert_eq!(s.after(QUIET), []);
    s.missed(ANNA, 2, "раз");
    s.missed(BORIS, 3, "два");
    let summary = key(&s.after(QUIET)[0]);
    assert_eq!(s.notices.answered(summary), None);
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
