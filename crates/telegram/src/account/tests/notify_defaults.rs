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
async fn a_refusal_changes_nothing_and_keeps_the_connection() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut answers = vec![reply(Some(0)), reply(Some(0)), reply(Some(0))];
    for error in [Failure::Server, Failure::Timeout, Failure::Protocol] {
        answers.extend([reply(Some(0)), failure(error)]);
    }
    let mut c = authorized_fixture(&a, scripted(answers)).await;
    c.command(Command::NotifyDefaults).await.unwrap();
    known(&mut events);
    for _ in 0..3 {
        assert_eq!(c.command(Command::NotifyDefaults).await, Ok(()));
        assert!(matches!(events.try_recv(), Ok(Event::NotifyDefaultsFailed)));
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
async fn a_new_sign_in_starts_without_the_old_values() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let answers = vec![reply(Some(0)), reply(Some(0)), reply(Some(0))];
    let mut c = authorized_fixture(&a, scripted(answers)).await;
    c.command(Command::NotifyDefaults).await.unwrap();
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
