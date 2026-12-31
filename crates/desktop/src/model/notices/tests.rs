// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::model::fixture;
use oblique_telegram::dialog_mute::DialogMute;
use oblique_telegram::{AccountId, Command, Event, Failure, NotifyDefaults, Scope};

const SCOPE: Scope = Scope {
    account: AccountId(1),
    generation: 1,
};
const LISTED: PeerId = PeerId(1);
const HOUR: Duration = Duration::from_secs(3600);

fn page() -> Event {
    Event::Dialogs {
        archived: false,
        dialogs: vec![fixture::contact_dialog(LISTED)],
        more: true,
    }
}

fn connected() -> Model {
    let mut m = Model::new(SCOPE);
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    m.commands.clear();
    m.ingest(SCOPE, page());
    m
}

fn place(m: &Model, peer: PeerId) -> Place<'_> {
    let front = [None; 2];
    // The answer borrows the chat, not this look at the list.
    match (Seen { model: m, front }).place(peer) {
        Place::Listed(_) => Place::Listed(m.notice_chat(m.dialog(peer).unwrap(), false)),
        Place::Awaited => Place::Awaited,
        Place::Lost(muted) => Place::Lost(muted),
    }
}

/// Refuse the next question about chats which may be asked after `wait`. The
/// folders themselves are refused too, which must not matter.
fn refuse(m: &mut Model, wait: Duration, error: Failure) -> Option<Vec<PeerId>> {
    for _ in 0..4 {
        m.request_folders_at(Instant::now() + wait);
        let command = m.commands.pop()?;
        let chats = match &command {
            Command::FolderChats { peers, .. } => Some(peers.clone()),
            _ => None,
        };
        m.ingest(SCOPE, command.failure_scope().failed(error));
        if chats.is_some() {
            return chats;
        }
    }
    None
}

#[test]
fn a_chat_is_looked_up_several_times_before_it_counts_as_lost() {
    for peer in [PeerId(900), PeerId(-900), PeerId(-1_000_000_000_900)] {
        let mut m = connected();
        assert!(matches!(place(&m, LISTED), Place::Listed(_)));
        m.find_for_notice(peer);
        for (wait, error) in [
            (Duration::ZERO, Failure::FloodWait(500)),
            (HOUR, Failure::Server),
            (HOUR, Failure::Timeout),
        ] {
            assert!(matches!(place(&m, peer), Place::Awaited), "{error:?}");
            let asked = refuse(&mut m, wait, error);
            assert_eq!(asked, Some(vec![peer]), "{peer:?} {error:?}");
            if let Failure::FloodWait(seconds) = error {
                let early = Duration::from_secs(u64::from(seconds) - 5);
                assert_eq!(refuse(&mut m, early, error), None);
                assert!(m.chats_due().unwrap() > early);
            }
        }
        assert!(matches!(place(&m, peer), Place::Lost(_)));
        // Another message is worth another question.
        m.find_for_notice(peer);
        assert!(matches!(place(&m, peer), Place::Awaited));
        assert_eq!(refuse(&mut m, HOUR, Failure::Denied), Some(vec![peer]));
        assert!(matches!(place(&m, peer), Place::Lost(_)), "a clear answer");
        assert!(m.dialog(peer).is_none());
    }
}

#[test]
fn a_new_connection_asks_for_the_same_chat_again() {
    let peer = PeerId(-900);
    let mut m = connected();
    m.find_for_notice(peer);
    assert!(refuse(&mut m, Duration::ZERO, Failure::Denied).is_some());
    assert!(matches!(place(&m, peer), Place::Lost(_)) && m.chats_listed());
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert!(!m.chats_listed());
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    m.commands.clear();
    assert!(!m.chats_listed(), "the first page is still on its way");
    m.ingest(SCOPE, page());
    assert!(m.chats_listed() && matches!(place(&m, peer), Place::Awaited));
    // An account without any chats has a list too.
    let mut m = Model::new(SCOPE);
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    let empty = Event::Dialogs {
        archived: false,
        dialogs: vec![],
        more: false,
    };
    m.ingest(SCOPE, empty);
    assert!(m.chats_listed());
}

#[test]
fn a_lost_chat_has_the_mute_setting_of_all_it_could_be() {
    use MuteSetting::{Audible, Forever};
    let peers = [PeerId(900), PeerId(-900), PeerId(-1_000_000_000_900)];
    let mut m = connected();
    m.clock.set(1_000, Instant::now());
    let mut told = |users, groups, channels| {
        let defaults = NotifyDefaults {
            users,
            groups,
            channels,
            owner: None,
        };
        m.ingest(SCOPE, Event::NotifyDefaults(defaults));
        peers.map(|peer| m.lost_muted(peer))
    };
    let (yes, no) = (Some(true), Some(false));
    assert_eq!(told(None, None, None), [None; 3]);
    let all = told(Some(Audible), Some(Forever), Some(Forever));
    assert_eq!(all, [no, yes, yes]);
    // Its number does not tell a large group from a channel.
    let mixed = told(Some(Forever), Some(Audible), Some(Forever));
    assert_eq!(mixed, [yes, no, None]);
}

#[test]
fn the_author_of_a_mention_has_a_mute_setting_of_their_own() {
    let mut m = connected();
    let time = UnixTime::new(1_000).unwrap();
    let muted = |m: &Model, person| {
        let front = [None; 2];
        (Seen { model: m, front }).muted(person, time)
    };
    let stranger = PeerId(900);
    assert_eq!(muted(&m, stranger), None);
    assert_eq!(muted(&m, PeerId(-900)), Some(true), "nobody to be muted");
    let defaults = NotifyDefaults {
        users: Some(MuteSetting::Audible),
        groups: None,
        channels: None,
        owner: None,
    };
    m.ingest(SCOPE, Event::NotifyDefaults(defaults));
    assert_eq!(muted(&m, stranger), Some(false));
    assert_eq!(muted(&m, LISTED), Some(false));
    let mute = DialogMute::Explicit(MuteSetting::Forever);
    m.ingest(SCOPE, Event::DialogMute { peer: LISTED, mute });
    assert_eq!(muted(&m, LISTED), Some(true));
}

#[test]
fn saved_messages_have_no_sound_of_their_own() {
    let mut m = connected();
    let silent = vec![(Whose::Chat(LISTED), Some(false))];
    m.ingest(SCOPE, Event::Sounds(silent));
    let soundless = |m: &Model| m.soundless(m.dialog(LISTED).unwrap());
    assert!(soundless(&m));
    m.ingest(SCOPE, Event::Owner(LISTED));
    assert!(!soundless(&m));
    m.ingest(SCOPE, Event::Sounds(vec![(Whose::People, Some(false))]));
    assert!(soundless(&m));
}

/// The chat has got a message while there was no connection. What a tick says
/// before and after this connection has described it.
#[cfg(feature = "lab")]
fn missed(setting: MuteSetting) -> [Vec<crate::notices::Act>; 2] {
    use crate::notices::{Act, Arrival, Notices};
    use crate::notification_policy::{Call, Choices, Content, Now};
    let mut m = connected();
    m.dialogs[0].mute = DialogMute::Explicit(MuteSetting::Audible);
    let mut notices = Notices::default();
    let time = UnixTime::new(1_000).unwrap();
    let now = Now {
        choices: Choices::default(),
        time,
        locked: false,
        streamer: false,
    };
    let start = Instant::now();
    let tick = |m: &Model, notices: &mut Notices, minutes: u64| {
        let front = [None; 2];
        let at = start + Duration::from_secs(60 * minutes);
        let seen = Seen { model: m, front };
        let mut acts = notices.tick(SCOPE, at, &now, m.chats_listed(), false, &seen);
        acts.retain(|act| !matches!(act, Act::Find(_)));
        acts
    };
    assert_eq!(tick(&m, &mut notices, 0), []);
    m.hold();
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    m.commands.clear();
    let arrival = Arrival {
        peer: LISTED,
        id: MessageId(50),
        date: 1_000,
        content: Content {
            kind: "Новое сообщение".into(),
            text: None,
            author: None,
        },
        call: Call::default(),
        expires: None,
        wait: None,
    };
    notices.arrived(SCOPE, arrival, start);
    assert!(matches!(place(&m, LISTED), Place::Awaited) && !m.chats_listed());
    let person = |m: &Model| {
        let front = [None; 2];
        (Seen { model: m, front }).muted(LISTED, time)
    };
    assert_eq!(person(&m), None);
    // The kept rows are no reason to give it up.
    let before = [1, 30, 60].map(|minutes| tick(&m, &mut notices, minutes));
    let mut row = fixture::contact_dialog(LISTED);
    row.mute = DialogMute::Explicit(setting);
    row.top_message = MessageId(50);
    let page = Event::Dialogs {
        archived: false,
        dialogs: vec![row],
        more: true,
    };
    m.ingest(SCOPE, page);
    assert_eq!(person(&m), Some(setting == MuteSetting::Forever));
    [before.concat(), tick(&m, &mut notices, 61)]
}

#[test]
#[cfg(feature = "lab")]
fn missed_messages_wait_for_the_new_facts_of_their_chat() {
    let [before, after] = missed(MuteSetting::Audible);
    assert_eq!(before, []);
    assert!(matches!(after[0], crate::notices::Act::Show(_)));
}

#[test]
#[cfg(feature = "lab")]
fn a_chat_muted_during_the_break_stays_silent() {
    assert_eq!(missed(MuteSetting::Forever), [vec![], vec![]]);
}
