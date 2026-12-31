// SPDX-License-Identifier: GPL-3.0-or-later
//! Scripted answers. Only one chat's settings can be read and written here.
use super::*;
use crate::MuteChange::{self, For, Forever, Off};
use crate::dialog_mute::{DialogMute, MuteSetting, UnixTime};
use crate::{Dialog, GroupDetails, GroupInfo, GroupKind, MessageId};
use grammers_session::types::{ChannelKind, PeerAuth};

/// The first row of the synthetic list.
const PEER: PeerId = PeerId(100_001);
const REQUEST: u64 = 41;
/// The server's clock, far from the clock of any computer.
const SERVER: i32 = 1_000_000;

fn old() -> t::PeerNotifySettings {
    let mut settings = t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap();
    settings.show_previews = Some(false);
    settings.silent = Some(true);
    settings.mute_until = Some(17);
    settings.ios_sound = Some(e::NotificationSound::Default);
    settings.other_sound = Some(t::NotificationSoundRingtone { id: 44 }.into());
    settings.stories_muted = Some(true);
    settings.stories_hide_sender = Some(false);
    settings.stories_other_sound = Some(e::NotificationSound::None);
    settings
}

fn read(settings: t::PeerNotifySettings) -> (u32, Result<Vec<u8>, RpcFailure>) {
    (
        f::account::GetNotifySettings::CONSTRUCTOR_ID,
        Ok(e::PeerNotifySettings::from(settings).to_bytes()),
    )
}

fn written(value: Result<bool, Failure>) -> (u32, Result<Vec<u8>, RpcFailure>) {
    (
        f::account::UpdateNotifySettings::CONSTRUCTOR_ID,
        value.map(|v| v.to_bytes()).map_err(RpcFailure::Other),
    )
}

type Bodies = Arc<Mutex<Vec<Vec<u8>>>>;

fn recorded(script: Vec<(u32, Result<Vec<u8>, RpcFailure>)>) -> (Script, Bodies) {
    let bodies = Bodies::default();
    let (seen, reply) = (bodies.clone(), scripted(script));
    let script: Script = Box::new(move |bytes| {
        seen.lock().unwrap().push(bytes.clone());
        reply(bytes)
    });
    (script, bodies)
}

fn mute(change: MuteChange) -> Command {
    Command::Mute {
        request: REQUEST,
        peer: PEER,
        change,
    }
}

fn list() -> (u32, Result<Vec<u8>, RpcFailure>) {
    let page = e::messages::Dialogs::Slice(paging::slice(1..=1));
    (f::messages::GetDialogs::CONSTRUCTOR_ID, Ok(page.to_bytes()))
}

/// Both requests must name the same single chat. Returns what was written.
fn sent(bodies: &[Vec<u8>]) -> t::InputPeerNotifySettings {
    let [read, write] = bodies else {
        panic!("expected a read and a write")
    };
    // The two methods start with the same argument.
    assert_eq!(write[4..read.len()], read[4..]);
    let peer = e::InputNotifyPeer::from_bytes(&read[4..]).unwrap();
    let e::InputNotifyPeer::Peer(target) = peer else {
        panic!("not one chat")
    };
    let e::InputPeer::User(user) = target.peer else {
        panic!("not this chat")
    };
    assert_eq!(user.user_id, PEER.0);
    let e::InputPeerNotifySettings::Settings(settings) =
        e::InputPeerNotifySettings::from_bytes(&write[read.len()..]).unwrap();
    settings
}

/// The sound of the chat is news of its own, see `every_message::delivery`.
fn quiet(events: &mut mpsc::Receiver<Event>) {
    let next = events.try_recv();
    assert!(matches!(next, Err(_) | Ok(Event::Sounds(_))));
    assert!(events.try_recv().is_err());
}

/// The answer to the own change.
fn answer(events: &mut mpsc::Receiver<Event>) -> DialogMute {
    let Ok(Event::Muted {
        request: REQUEST,
        result: Ok(mute),
        ..
    }) = events.try_recv()
    else {
        panic!("expected an answer")
    };
    quiet(events);
    mute
}

/// A change which some device has made.
fn event(events: &mut mpsc::Receiver<Event>) -> DialogMute {
    let Ok(Event::DialogMute { peer: PEER, mute }) = events.try_recv() else {
        panic!("expected the new setting")
    };
    quiet(events);
    mute
}

/// A connection whose list holds the chat, and whose computer clock is wrong.
async fn listed<'a>(
    a: &'a Account,
    script: Script,
    events: &mut mpsc::Receiver<Event>,
) -> Connected<'a> {
    let mut c = authorized_fixture(a, script).await;
    c.mutes.observe_server(SERVER, Instant::now());
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
    c
}

fn change(date: i32, mute_until: i32) -> Input {
    let mut notify_settings = old();
    notify_settings.mute_until = Some(mute_until);
    let packet = e::Updates::Updates(t::Updates {
        updates: vec![
            t::UpdateNotifySettings {
                peer: t::NotifyPeer {
                    peer: t::PeerUser { user_id: PEER.0 }.into(),
                }
                .into(),
                notify_settings: notify_settings.into(),
            }
            .into(),
        ],
        date,
        seq: 0,
        users: vec![],
        chats: vec![],
    });
    Input::Update(Box::new(
        UpdatesLike::from_bytes(&packet.to_bytes()).unwrap(),
    ))
}

#[tokio::test]
async fn only_the_mute_changes_and_its_end_follows_the_clock_of_the_server() {
    for (choice, expected) in [
        (Off, 0..=0),
        (Forever, i32::MAX..=i32::MAX),
        (For(3600), SERVER + 3600..=SERVER + 3605),
        (
            For(86_400 * 93),
            SERVER + 86_400 * 93..=SERVER + 86_400 * 93 + 5,
        ),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let (script, bodies) = recorded(vec![list(), read(old()), written(Ok(true))]);
        let mut c = listed(&a, script, &mut events).await;
        c.command(mute(choice)).await.unwrap();

        let sent = sent(&bodies.lock().unwrap()[1..]);
        let until = sent.mute_until.unwrap();
        assert!(expected.contains(&until), "{choice:?}: {until}");
        let known = MuteSetting::from_protocol(until.into()).unwrap();
        assert_eq!(answer(&mut events), DialogMute::Explicit(known));
        // Everything else as it was, with the sound chosen for computers.
        let old = old();
        assert_eq!(sent.show_previews, old.show_previews);
        assert_eq!(sent.silent, old.silent);
        assert_eq!(sent.sound, old.other_sound);
        assert_eq!(sent.stories_muted, old.stories_muted);
        assert_eq!(sent.stories_hide_sender, old.stories_hide_sender);
        assert_eq!(sent.stories_sound, old.stories_other_sound);
    }
}

#[tokio::test]
async fn settings_the_chat_never_had_keep_following_the_account() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let nothing = t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap();
    let (script, bodies) = recorded(vec![list(), read(nothing), written(Ok(true))]);
    let mut c = listed(&a, script, &mut events).await;
    c.command(mute(Forever)).await.unwrap();
    let mut only = t::InputPeerNotifySettings::from_bytes(&[0; 4]).unwrap();
    only.mute_until = Some(i32::MAX);
    assert_eq!(sent(&bodies.lock().unwrap()[1..]), only);
    answer(&mut events);
}

#[tokio::test]
async fn a_refusal_changes_nothing_and_a_failed_read_writes_nothing() {
    let unread = |error| (read(old()).0, Err(RpcFailure::Other(error)));
    let mut newer = read(old());
    if let Ok(body) = &mut newer.1 {
        body[4 + 3] |= 0x40;
    }
    let cases = [
        (vec![unread(Failure::Denied)], Failure::Denied),
        (vec![read(old()), written(Ok(false))], Failure::Denied),
        (
            vec![read(old()), written(Err(Failure::Timeout))],
            Failure::Timeout,
        ),
        // Nothing was sent to change, so the connection need not be dropped.
        (vec![unread(Failure::Timeout)], Failure::Server),
        (vec![unread(Failure::Protocol)], Failure::Server),
        (vec![(read(old()).0, Ok(vec![1, 2, 3]))], Failure::Server),
        // A setting this version does not know would be lost by the change.
        (vec![newer], Failure::Unsupported),
    ];
    for (answers, expected) in cases {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let count = answers.len();
        let (script, bodies) = recorded(std::iter::once(list()).chain(answers).collect());
        let mut c = listed(&a, script, &mut events).await;
        assert_eq!(c.command(mute(Forever)).await, Err(expected));
        assert!(events.try_recv().is_err());
        assert_eq!(bodies.lock().unwrap().len(), 1 + count);
        // The next change of another device is still told apart from the old value.
        c.process(change(SERVER + 1, i32::MAX)).await.unwrap();
        assert_eq!(
            event(&mut events),
            DialogMute::Explicit(MuteSetting::Forever)
        );
    }
}

/// Telegram may have made the change before it failed to say so.
#[tokio::test]
async fn an_error_of_the_server_after_the_change_leaves_the_setting_unknown() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let (script, _) = recorded(vec![
        list(),
        read(old()),
        written(Err(Failure::Server)),
        list(),
    ]);
    let mut c = listed(&a, script, &mut events).await;
    assert_eq!(
        c.command(mute(Forever)).await,
        Err(Failure::Unconfirmed),
        "the window must be told that the old value may be wrong"
    );
    // Another page with the same chat does not bring the old value back.
    c.command(Command::Dialogs { archived: true })
        .await
        .unwrap();
    let Ok(Event::Dialogs { dialogs, .. }) = events.try_recv() else {
        panic!("expected a page")
    };
    assert_eq!(
        (dialogs[0].peer, dialogs[0].mute),
        (PEER, DialogMute::Unknown)
    );
    // Any newer word from the server settles it.
    c.process(change(SERVER + 1, 0)).await.unwrap();
    assert_eq!(
        event(&mut events),
        DialogMute::Explicit(MuteSetting::Audible)
    );
}

/// The page is old, the own change is new, and a delayed packet lies between.
#[tokio::test]
async fn a_packet_between_the_page_and_the_own_change_does_not_win() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let (script, _) = recorded(vec![list(), read(old()), written(Ok(true))]);
    let mut c = listed(&a, script, &mut events).await;
    c.mutes.observe_server(SERVER + 100, Instant::now());
    c.command(mute(Forever)).await.unwrap();
    answer(&mut events);
    c.process(change(SERVER + 50, 0)).await.unwrap();
    assert_eq!(event(&mut events), DialogMute::Unknown);
}

#[tokio::test]
async fn a_period_waits_for_the_clock_of_the_server_and_the_rest_does_not() {
    let clock = || {
        let state = t::updates::State {
            date: SERVER,
            ..state()
        };
        (
            f::updates::GetState::CONSTRUCTOR_ID,
            Ok(e::updates::State::State(state).to_bytes()),
        )
    };
    let unknown = || {
        (
            f::updates::GetState::CONSTRUCTOR_ID,
            Err(RpcFailure::Other(Failure::Timeout)),
        )
    };
    for (choice, answers, expected) in [
        (
            For(900),
            vec![clock(), read(old()), written(Ok(true))],
            Ok(()),
        ),
        (For(900), vec![unknown()], Err(Failure::Server)),
        (Forever, vec![read(old()), written(Ok(true))], Ok(())),
        (Off, vec![read(old()), written(Ok(true))], Ok(())),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(answers)).await;
        let command = Command::Mute {
            request: REQUEST,
            peer: PeerId(6),
            change: choice,
        };
        assert_eq!(c.command(command).await, expected);
        if let (For(period), Ok(())) = (choice, expected) {
            let DialogMute::Explicit(MuteSetting::Until(until)) = answer(&mut events) else {
                panic!("not a period")
            };
            let left = until.seconds() - i64::from(SERVER);
            assert!((i64::from(period)..i64::from(period) + 5).contains(&left));
            // The window compares deadlines with the same clock.
            let now = a.clock.now().unwrap().as_secs() as i32;
            assert!((SERVER..SERVER + 5).contains(&now));
        }
    }
}

#[tokio::test]
async fn a_wait_for_the_change_is_honoured_before_anything_is_read() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let (script, bodies) = recorded(vec![
        list(),
        read(old()),
        written(Err(Failure::FloodWait(60))),
    ]);
    let mut c = listed(&a, script, &mut events).await;
    for _ in 0..2 {
        let result = c.command(mute(Forever)).await;
        assert!(matches!(result, Err(Failure::FloodWait(1..=60))));
    }
    assert_eq!(bodies.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn a_later_change_replaces_the_own_one_and_an_older_one_never_does() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let (script, _) = recorded(vec![list(), read(old()), written(Ok(true))]);
    let mut c = authorized_fixture(&a, script).await;
    let start = Instant::now() - Duration::from_secs(10);
    c.mutes.observe_server(SERVER, start);
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
    c.command(mute(Forever)).await.unwrap();
    answer(&mut events);
    // Repeats what is known, whenever it was sent.
    c.process(change(SERVER + 3, i32::MAX)).await.unwrap();
    quiet(&mut events);
    // Made before the own change and delivered after it: only doubt remains.
    c.process(change(SERVER + 4, 0)).await.unwrap();
    assert_eq!(event(&mut events), DialogMute::Unknown);
    let end = i64::from(SERVER + 500);
    c.process(change(SERVER + 11, SERVER + 500)).await.unwrap();
    assert_eq!(
        event(&mut events),
        DialogMute::Explicit(MuteSetting::Until(UnixTime::new(end).unwrap()))
    );
}

#[tokio::test]
async fn chats_without_this_setting_and_wrong_periods_are_refused_without_a_request() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let community = PeerId(-1_000_000_000_099);
    let id = Id::from_bot_api_dialog_id(community.0).unwrap();
    c.wire
        .session
        .cache_peers(vec![PeerInfo::Channel {
            id: id.bare_id().unwrap(),
            auth: Some(PeerAuth::from_hash(99)),
            kind: Some(ChannelKind::Community),
        }])
        .await
        .unwrap();
    let [forum, partial, unlisted] = [81, 82, 83].map(|id| PeerId(-1_000_000_000_000 - id));
    let row = |peer, group: GroupInfo| Dialog {
        peer,
        group: Some(group.into()),
        title: String::new(),
        preview: String::new(),
        read_inbox_max_id: MessageId(0),
        top_message: MessageId(1),
        unread: 0,
        head: Default::default(),
        unread_mark: None,
        mute: DialogMute::Unknown,
        pinned: false,
        archived: false,
    };
    let details = GroupDetails {
        kind: GroupKind::Forum,
        members: None,
        role: None,
        protected: false,
        admin: Box::new([]),
        personal: None,
        defaults: None,
        community: false,
    };
    c.groups.watch(&[
        row(forum, GroupInfo::Active(details)),
        row(partial, GroupInfo::Partial),
    ]);
    for (peer, change, expected) in [
        (PeerId(5), Forever, Failure::Unsupported),
        (community, Forever, Failure::Unsupported),
        (forum, Forever, Failure::Unsupported),
        (partial, Forever, Failure::Unsupported),
        (unlisted, Forever, Failure::Unsupported),
        (PeerId(77), Forever, Failure::UnknownPeer),
        (PeerId(6), For(0), Failure::Input),
        (PeerId(6), For(86_400 * 93 + 1), Failure::Input),
        (PeerId(6), For(u32::MAX), Failure::Input),
    ] {
        assert_eq!(
            c.command(Command::Mute {
                request: REQUEST,
                peer,
                change
            })
            .await,
            Err(expected)
        );
    }
    assert!(events.try_recv().is_err());
}

/// Signing in starts everything else anew, but the window keeps this clock.
#[tokio::test]
async fn the_window_still_sees_the_clock_after_a_new_sign_in() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    assert!(a.clock.now().is_none());
    c.transition(Auth::Login).await.unwrap();
    let passed = Duration::from_secs(30);
    c.mutes.observe_server(SERVER, Instant::now() - passed);
    let now = a.clock.now().unwrap().as_secs() as i32;
    assert!((SERVER + 29..SERVER + 35).contains(&now), "{now}");
}
