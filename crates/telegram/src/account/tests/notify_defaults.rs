// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic answers and updates. Reading the account's settings is the only
//! notification request which can be made here.
use super::*;
use crate::dialog_mute::MuteSetting::{self, Audible, Forever};
use crate::{GroupDetails, GroupInfo, GroupKind, NotifyDefaults};

type Reply = (u32, Result<Vec<u8>, RpcFailure>);

fn settings(value: Option<i32>) -> e::PeerNotifySettings {
    let mut settings = t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap();
    settings.mute_until = value;
    settings.into()
}

fn reply(value: Option<i32>) -> Reply {
    (
        f::account::GetNotifySettings::CONSTRUCTOR_ID,
        Ok(settings(value).to_bytes()),
    )
}

fn failure(error: Failure) -> Reply {
    (
        f::account::GetNotifySettings::CONSTRUCTOR_ID,
        Err(RpcFailure::Other(error)),
    )
}

fn change(date: i32, peer: e::NotifyPeer, value: Option<i32>) -> Input {
    let packet = e::Updates::Updates(t::Updates {
        updates: vec![
            t::UpdateNotifySettings {
                peer,
                notify_settings: settings(value),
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

/// The next second. A date further ahead would not be trusted.
fn next() -> i32 {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    now.unwrap().as_secs() as i32 + 1
}

/// Every reading of the settings starts with this.
fn owner(events: &mut mpsc::Receiver<Event>) {
    assert!(matches!(events.try_recv(), Ok(Event::Owner(PeerId(5)))));
}

fn known(events: &mut mpsc::Receiver<Event>) -> [Option<MuteSetting>; 3] {
    let Ok(Event::NotifyDefaults(d)) = events.try_recv() else {
        panic!("expected the settings");
    };
    assert!(events.try_recv().is_err());
    [d.users, d.groups, d.channels]
}

#[tokio::test]
async fn one_command_reads_three_categories_and_a_missing_value_is_muted() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let seen = bodies.clone();
    let script: Script = Box::new(move |bytes| {
        let mut seen = seen.lock().unwrap();
        seen.push(bytes);
        reply([Some(0), Some(i32::MAX), None][seen.len() - 1]).1
    });
    let mut c = authorized_fixture(&a, script).await;
    c.command(Command::NotifyDefaults).await.unwrap();
    owner(&mut events);
    assert_eq!(
        known(&mut events),
        [Some(Audible), Some(Forever), Some(Forever)]
    );
    let asked = [
        e::InputNotifyPeer::InputNotifyUsers,
        e::InputNotifyPeer::InputNotifyChats,
        e::InputNotifyPeer::InputNotifyBroadcasts,
    ]
    .map(|peer| f::account::GetNotifySettings { peer }.to_bytes());
    assert_eq!(*bodies.lock().unwrap(), asked);
}

#[tokio::test]
async fn a_later_change_replaces_its_category_and_a_doubtful_one_only_forgets_it() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let answers = vec![reply(Some(0)), reply(Some(0)), reply(Some(0))];
    let mut c = authorized_fixture(&a, scripted(answers)).await;
    // Not asked yet, so the answer will be newer than this.
    let muted = Some(i32::MAX);
    c.process(change(next(), e::NotifyPeer::NotifyChats, muted))
        .await
        .unwrap();
    assert!(events.try_recv().is_err());
    c.command(Command::NotifyDefaults).await.unwrap();
    owner(&mut events);
    assert_eq!(known(&mut events), [Some(Audible); 3]);

    let later = next();
    c.process(change(later, e::NotifyPeer::NotifyChats, muted))
        .await
        .unwrap();
    assert_eq!(
        known(&mut events),
        [Some(Audible), Some(Forever), Some(Audible)]
    );
    // The same value again, and an older packet which was delayed.
    for (date, value) in [(later, muted), (later - 1, Some(0))] {
        c.process(change(date, e::NotifyPeer::NotifyChats, value))
            .await
            .unwrap();
        assert!(events.try_recv().is_err());
    }
    // Two values with one date contradict each other.
    c.process(change(later, e::NotifyPeer::NotifyChats, Some(0)))
        .await
        .unwrap();
    assert_eq!(known(&mut events), [Some(Audible), None, Some(Audible)]);
    // A setting of one chat belongs to the chat.
    let one = t::NotifyPeer { peer: peer() }.into();
    c.process(change(next(), one, muted)).await.unwrap();
    assert!(!matches!(events.try_recv(), Ok(Event::NotifyDefaults(_))));
}

#[tokio::test]
async fn a_refusal_keeps_the_values_from_before() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut answers = vec![reply(Some(0)), reply(Some(0)), reply(Some(0))];
    for error in [Failure::Server, Failure::Timeout, Failure::Protocol] {
        answers.extend([reply(Some(0)), failure(error)]);
    }
    let mut c = authorized_fixture(&a, scripted(answers)).await;
    c.command(Command::NotifyDefaults).await.unwrap();
    owner(&mut events);
    known(&mut events);
    for _ in 0..3 {
        assert_eq!(c.command(Command::NotifyDefaults).await, Ok(()));
        owner(&mut events);
        assert!(matches!(
            events.try_recv(),
            Ok(Event::NotifyDefaultsFailed(_))
        ));
    }
    // The values from before are still followed.
    c.process(change(next(), e::NotifyPeer::NotifyUsers, Some(i32::MAX)))
        .await
        .unwrap();
    assert_eq!(
        known(&mut events),
        [Some(Forever), Some(Audible), Some(Audible)]
    );
}

#[tokio::test]
async fn every_category_follows_its_own_updates_and_a_new_answer() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let muted = Some(i32::MAX);
    let answers = [0, 0, 0, i32::MAX, 0, i32::MAX].map(|value| reply(Some(value)));
    let mut c = authorized_fixture(&a, scripted(answers.into())).await;
    c.command(Command::NotifyDefaults).await.unwrap();
    owner(&mut events);
    assert_eq!(known(&mut events), [Some(Audible); 3]);
    // A packet from before the answer cannot bring back an old value.
    let old = next() - 500;
    c.process(change(old, e::NotifyPeer::NotifyUsers, muted))
        .await
        .unwrap();
    assert_ne!(
        c.notify_defaults.known()[0],
        Some(Forever),
        "an older packet has won"
    );
    while events.try_recv().is_ok() {}
    // A second reading replaces everything, also what was in doubt.
    c.command(Command::NotifyDefaults).await.unwrap();
    owner(&mut events);
    assert_eq!(
        known(&mut events),
        [Some(Forever), Some(Audible), Some(Forever)]
    );
    let later = next();
    for (peer, value, expected) in [
        (
            e::NotifyPeer::NotifyBroadcasts,
            Some(0),
            [Some(Forever), Some(Audible), Some(Audible)],
        ),
        (
            e::NotifyPeer::NotifyUsers,
            Some(0),
            [Some(Audible), Some(Audible), Some(Audible)],
        ),
        // No value is muted here as well.
        (
            e::NotifyPeer::NotifyChats,
            None,
            [Some(Audible), Some(Forever), Some(Audible)],
        ),
    ] {
        c.process(change(later, peer, value)).await.unwrap();
        assert_eq!(known(&mut events), expected);
    }
}

/// The loop which decides about the connection, not only the command.
#[tokio::test]
async fn only_the_end_of_a_session_takes_the_account_offline() {
    // Both are sent without a wish of the user.
    let requests = [
        || Command::NotifyDefaults,
        || Command::Contacts { request: 7 },
    ];
    for ((error, offline), request) in [
        (Failure::Server, false),
        (Failure::Timeout, false),
        (Failure::Protocol, false),
        (Failure::Offline, false),
        (Failure::Proxy, false),
        (Failure::FloodWait(50), false),
        (Failure::Denied, false),
        (Failure::Revoked, true),
        (Failure::ConflictingSession, true),
    ]
    .into_iter()
    .flat_map(|case| requests.map(|request| (case, request)))
    {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        drop(authorized_fixture(&a, scripted(vec![])).await);
        let (tx, commands) = mpsc::channel(4);
        let worker = a.run_with_transport(commands, move |session, _, _| {
            Wire::fixture_active(
                session,
                Box::new(
                    move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                        f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                        f::updates::GetDifference::CONSTRUCTOR_ID => {
                            let empty = t::updates::DifferenceEmpty { date: 6, seq: 3 };
                            Ok(e::updates::Difference::Empty(empty).to_bytes())
                        }
                        _ => Err(RpcFailure::Other(error)),
                    },
                ),
            )
        });
        let ui = async {
            tx.send(disconnected(Command::Connect)).await.unwrap();
            while !matches!(events.recv().await, Some(Event::Auth(Auth::Authorized))) {}
            let command = request();
            let dispatch = Dispatch {
                observed: 1,
                history_seen: 0,
                command,
            };
            tx.send(dispatch).await.unwrap();
            let mut went_offline = false;
            loop {
                match events.recv().await.unwrap() {
                    Event::Repairing | Event::Auth(Auth::Offline) => went_offline = true,
                    Event::Failed(_) => panic!("{error:?}: an error for the user"),
                    Event::NotifyDefaultsFailed(seen)
                    | Event::ContactsFailed { error: seen, .. } => {
                        assert_eq!(seen, error);
                        break;
                    }
                    _ => (),
                }
            }
            assert_eq!(went_offline, offline, "{error:?}");
        };
        tokio::select! {
            result = worker => panic!("the worker ended: {result:?}"),
            _ = ui => (),
        }
    }
}

#[tokio::test]
async fn a_chat_of_a_community_does_not_take_the_account_wide_setting() {
    let mut channel = t::Channel::from_bytes(&{
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&73_i64.to_le_bytes());
        bare.extend_from_slice(&"Local".to_owned().to_bytes());
        bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
        bare.extend_from_slice(&1_i32.to_le_bytes());
        bare
    })
    .unwrap();
    channel.megagroup = true;
    let defaults = NotifyDefaults {
        groups: Some(Forever),
        ..Default::default()
    };
    for (community, expected) in [(None, Some(Forever)), (Some(900), None)] {
        channel.linked_community_id = community;
        let info = GroupInfo::project(&channel.clone().into());
        assert_eq!(defaults.of(PeerId(-73), Some(&info)), expected);
    }
}

#[tokio::test]
async fn the_owner_and_service_chats_have_no_badge() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let answers = vec![reply(Some(0)), reply(Some(0)), reply(Some(0))];
    let mut c = authorized_fixture(&a, scripted(answers)).await;
    c.command(Command::NotifyDefaults).await.unwrap();
    owner(&mut events);
    let Ok(Event::NotifyDefaults(defaults)) = events.try_recv() else {
        panic!("expected the settings");
    };
    for id in [5, 1271266957, 708513, 489000] {
        assert!(defaults.without_badge(PeerId(id)));
    }
    assert!(!defaults.without_badge(PeerId(6)));
    // Only the mark is hidden: folders still need the real value.
    assert_eq!(defaults.of(PeerId(5), None), Some(Audible));
}

#[tokio::test]
async fn a_new_sign_in_starts_without_the_old_values() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let answers = vec![reply(Some(0)), reply(Some(0)), reply(Some(0))];
    let mut c = authorized_fixture(&a, scripted(answers)).await;
    c.command(Command::NotifyDefaults).await.unwrap();
    owner(&mut events);
    known(&mut events);
    c.transition(Auth::Login).await.unwrap();
    c.transition(Auth::Authorized).await.unwrap();
    while events.try_recv().is_ok() {}
    c.process(change(next(), e::NotifyPeer::NotifyUsers, Some(i32::MAX)))
        .await
        .unwrap();
    assert!(events.try_recv().is_err());
}

#[test]
fn every_chat_inherits_from_its_own_category() {
    let defaults = NotifyDefaults {
        users: Some(Audible),
        groups: Some(Forever),
        channels: None,
        owner: None,
    };
    let active = |kind| {
        GroupInfo::Active(GroupDetails {
            kind,
            members: None,
            role: None,
            protected: false,
            admin: Box::new([]),
            personal: None,
            defaults: None,
            community: false,
        })
    };
    let of = |id, group: Option<GroupInfo>| defaults.of(PeerId(id), group.as_ref());
    assert_eq!(of(5, None), Some(Audible));
    for kind in [
        GroupKind::Group,
        GroupKind::Supergroup,
        GroupKind::Forum,
        GroupKind::Gigagroup,
    ] {
        assert_eq!(of(-5, Some(active(kind))), Some(Forever));
    }
    assert_eq!(of(-5, Some(active(GroupKind::Broadcast))), None);
    // Neither a guess for an unknown kind nor for a chat without access.
    assert_eq!(of(-5, None), None);
    for info in [
        active(GroupKind::Community),
        GroupInfo::Partial,
        GroupInfo::Unavailable,
    ] {
        assert_eq!(of(-5, Some(info)), None);
    }
}

/// The dates belong to the server, not to a computer whose clock is wrong.
#[tokio::test]
async fn a_change_is_trusted_when_the_computer_clock_is_ten_minutes_off() {
    for drift in [600, -600] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let answers = vec![reply(Some(0)), reply(Some(0)), reply(Some(0))];
        let mut c = authorized_fixture(&a, scripted(answers)).await;
        let server = next() + drift;
        c.mutes.observe_server(server, Instant::now());
        c.command(Command::NotifyDefaults).await.unwrap();
        owner(&mut events);
        assert_eq!(known(&mut events), [Some(Audible); 3]);
        c.process(change(
            server + 1,
            e::NotifyPeer::NotifyChats,
            Some(i32::MAX),
        ))
        .await
        .unwrap();
        assert_eq!(
            known(&mut events),
            [Some(Audible), Some(Forever), Some(Audible)],
            "{drift}"
        );
    }
}

/// Telegram may deliver an update late. One made before the answer must not
/// replace it.
#[tokio::test]
async fn a_change_made_before_the_answer_only_asks_again() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let answers = vec![reply(Some(0)), reply(Some(0)), reply(Some(0))];
    let mut c = authorized_fixture(&a, scripted(answers)).await;
    // Connected ten seconds ago, asked now, changed in between.
    let connected = next() - 11;
    c.mutes
        .observe_server(connected, Instant::now() - Duration::from_secs(10));
    c.command(Command::NotifyDefaults).await.unwrap();
    owner(&mut events);
    assert_eq!(known(&mut events), [Some(Audible); 3]);
    c.process(change(
        connected + 5,
        e::NotifyPeer::NotifyChats,
        Some(i32::MAX),
    ))
    .await
    .unwrap();
    assert_eq!(known(&mut events), [Some(Audible), None, Some(Audible)]);
}
