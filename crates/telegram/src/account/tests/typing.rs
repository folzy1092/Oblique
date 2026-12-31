//! Only locally encoded events, a memory session and a scripted difference.
use super::*;
use e::SendMessageAction::{SendMessageCancelAction as Cancel, SendMessageTypingAction as Typing};
use std::sync::atomic::AtomicUsize;

fn private(user_id: i64, action: e::SendMessageAction) -> t::UpdateUserTyping {
    t::UpdateUserTyping {
        user_id,
        action,
        top_msg_id: None,
    }
}

fn epoch_second() -> i32 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .try_into()
        .unwrap()
}

fn incoming(updates: Vec<e::Update>, users: Vec<e::User>) -> Input {
    incoming_at(updates, users, epoch_second())
}

fn incoming_at(updates: Vec<e::Update>, users: Vec<e::User>, date: i32) -> Input {
    let packet = e::Updates::Updates(t::Updates {
        updates,
        users,
        chats: vec![],
        date,
        seq: 0,
    });
    Input::Update(Box::new(
        UpdatesLike::from_bytes(&packet.to_bytes()).unwrap(),
    ))
}

fn short(action: e::SendMessageAction) -> Input {
    short_at(action, epoch_second())
}

fn short_at(action: e::SendMessageAction, date: i32) -> Input {
    Input::Update(Box::new(UpdatesLike::Updates(e::Updates::UpdateShort(
        t::UpdateShort {
            update: private(6, action).into(),
            date,
        },
    ))))
}

#[tokio::test]
async fn live_private_hints_preserve_order_and_one_clock_sample_per_batch() {
    let (account, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&account, scripted(vec![])).await;
    let before = Instant::now() - Duration::from_secs(1);
    c.process(incoming(
        vec![
            private(6, Typing).into(),
            private(7, Typing).into(),
            private(6, Cancel).into(),
            private(7, Cancel).into(),
        ],
        vec![user(7, false)],
    ))
    .await
    .unwrap();
    let mut stamp = None;
    for (id, on) in [(6, true), (7, true), (6, false), (7, false)] {
        let Event::Typing {
            peer,
            active,
            observed,
        } = events.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!((peer, active), (PeerId(id), on));
        assert!(observed >= before && observed <= Instant::now());
        assert_eq!(observed, *stamp.get_or_insert(observed));
    }
    c.process(short(Typing)).await.unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Event::Typing { peer: PeerId(6), active: true, observed }) if observed >= stamp.unwrap())
    );
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn no_echo_topic_group_bot_unknown_peer_or_other_action() {
    let (account, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&account, scripted(vec![])).await;
    let e::User::User(mut bot) = user(7, false) else {
        panic!()
    };
    bot.bot = true;
    // The local decoder expects a matching version field for a bot.
    bot.bot_info_version = Some(1);
    c.process(incoming(
        vec![
            private(5, Typing).into(),
            private(5, Cancel).into(),
            private(7, Typing).into(),
            private(7, Cancel).into(),
            private(8, Typing).into(),
            private(0, Typing).into(),
            private(-6, Typing).into(),
            private(i64::MAX, Typing).into(),
            private(6, e::SendMessageAction::SendMessageRecordAudioAction).into(),
            t::UpdateUserTyping {
                top_msg_id: Some(1),
                ..private(6, Typing)
            }
            .into(),
            t::UpdateUserTyping {
                top_msg_id: Some(1),
                ..private(6, Cancel)
            }
            .into(),
            t::UpdateChatUserTyping {
                chat_id: 7,
                from_id: peer(),
                action: Typing,
            }
            .into(),
            t::UpdateChannelUserTyping {
                channel_id: 8,
                top_msg_id: None,
                from_id: peer(),
                action: Cancel,
            }
            .into(),
        ],
        vec![bot.into()],
    ))
    .await
    .unwrap();
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn offline_and_recovered_activity_is_not_live() {
    let (account, mut events) = account(Arc::new(TestVault::default()));
    let mut offline = fixture(&account, scripted(vec![]));
    offline.process(short(Typing)).await.unwrap();
    assert!(events.try_recv().is_err());

    let diff = e::updates::Difference::Difference(t::updates::Difference {
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: vec![private(6, Typing).into(), private(6, Cancel).into()],
        chats: vec![],
        users: vec![],
        state: state().into(),
    });
    let script = scripted(vec![(
        f::updates::GetDifference::CONSTRUCTOR_ID,
        Ok(diff.to_bytes()),
    )]);
    let mut c = authorized_fixture(&account, script).await;
    c.process(Input::Update(Box::new(UpdatesLike::Updates(
        e::Updates::TooLong,
    ))))
    .await
    .unwrap();
    c.process(Input::Deadline).await.unwrap();
    assert!(c.boxes.get_difference().is_none());
    assert!(events.try_recv().is_err());
    c.process(short(Cancel)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Typing { active: false, .. })
    ));
}

#[tokio::test]
async fn a_flood_keeps_room_for_cancel_and_durable_events_without_waking_for_drops() {
    let (mut account, mut events) = account(Arc::new(TestVault::default()));
    let wakes = Arc::new(AtomicUsize::new(0));
    let observed = wakes.clone();
    account.wake = Some(Arc::new(move || {
        observed.fetch_add(1, Ordering::Relaxed);
    }));
    let mut c = authorized_fixture(&account, scripted(vec![])).await;
    let mut burst = vec![private(6, Typing).into(); 5000];
    burst.extend(vec![private(6, Cancel).into(); 4999]);
    burst.push(
        t::UpdateDeleteMessages {
            messages: vec![42],
            pts: 11,
            pts_count: 1,
        }
        .into(),
    );
    tokio::time::timeout(Duration::from_secs(3), c.process(incoming(burst, vec![])))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(events.len(), 17);
    assert_eq!(wakes.load(Ordering::Relaxed), 17);
    for i in 0..16 {
        assert!(matches!(events.try_recv(), Ok(Event::Typing { active, .. }) if active == (i < 8)));
    }
    assert!(matches!(events.try_recv(), Ok(Event::Deleted { ids, .. }) if ids == [MessageId(42)]));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn deleted_records_override_old_and_new_hashes_in_batches_and_short_updates() {
    let (account, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&account, scripted(vec![])).await;
    let deleted = |id, hash| {
        let e::User::User(mut row) = user(id, false) else {
            panic!()
        };
        row.access_hash = hash;
        row.deleted = true;
        row.into()
    };
    c.process(incoming(
        vec![
            private(6, Typing).into(),
            private(7, Typing).into(),
            private(8, Typing).into(),
        ],
        vec![deleted(6, None), deleted(7, Some(100)), user(8, false)],
    ))
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Typing {
            peer: PeerId(8),
            ..
        })
    ));
    c.process(short(Typing)).await.unwrap();
    c.process(incoming(
        vec![private(7, Typing).into()],
        vec![user(7, false)],
    ))
    .await
    .unwrap();
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn incomplete_or_ambiguous_raw_users_need_a_fresh_complete_record() {
    let (account, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&account, scripted(vec![])).await;
    let e::User::User(mut partial) = user(6, false) else {
        panic!()
    };
    partial.access_hash = None;
    for users in [
        vec![partial.into()],
        vec![user(6, false), user(6, false)],
        vec![t::UserEmpty { id: 6 }.into()],
    ] {
        c.process(incoming_at(
            vec![private(6, Typing).into()],
            users,
            epoch_second() - 1,
        ))
        .await
        .unwrap();
        c.process(short(Typing)).await.unwrap();
        assert!(events.try_recv().is_err());
        c.process(incoming(
            vec![private(6, Typing).into()],
            vec![user(6, false)],
        ))
        .await
        .unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::Typing {
                peer: PeerId(6),
                ..
            })
        ));
    }
}

#[tokio::test]
async fn restricted_peer_needs_a_strictly_newer_full_user_before_short_updates() {
    let (account, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&account, scripted(vec![])).await;
    let e::User::User(mut blocked) = user(6, false) else {
        panic!()
    };
    blocked.restricted = true;
    blocked.restriction_reason = Some(vec![]);
    let denied = epoch_second() - 1;
    c.process(incoming_at(vec![], vec![blocked.into()], denied))
        .await
        .unwrap();
    // A second older exclusion must not move the original boundary back.
    c.process(incoming_at(
        vec![],
        vec![t::UserEmpty { id: 6 }.into()],
        denied - 3,
    ))
    .await
    .unwrap();
    for date in [denied - 2, denied] {
        c.process(incoming_at(
            vec![private(6, Typing).into()],
            vec![user(6, false)],
            date,
        ))
        .await
        .unwrap();
        c.process(short_at(Typing, denied + 1)).await.unwrap();
        assert!(events.try_recv().is_err());
    }
    c.process(incoming_at(vec![], vec![user(6, false)], denied + 1))
        .await
        .unwrap();
    c.process(short_at(Typing, denied + 1)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Typing {
            peer: PeerId(6),
            active: true,
            ..
        })
    ));
}

#[tokio::test]
async fn old_socket_packets_do_not_restart_a_hint_or_hide_other_events() {
    let (account, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&account, scripted(vec![])).await;
    c.process(short_at(Typing, 1)).await.unwrap();
    c.process(short_at(Cancel, 0)).await.unwrap();
    assert!(events.try_recv().is_err());
    c.process(incoming(vec![], vec![t::UserEmpty { id: 6 }.into()]))
        .await
        .unwrap();
    let old = incoming_at(
        vec![
            private(6, Typing).into(),
            t::UpdateDeleteMessages {
                messages: vec![93],
                pts: 11,
                pts_count: 1,
            }
            .into(),
        ],
        vec![user(6, false)],
        1,
    );
    c.process(old).await.unwrap();
    c.process(short(Typing)).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Deleted { ids, .. }) if ids == [MessageId(93)]));
    assert!(events.try_recv().is_err());
}

#[test]
fn packet_age_reduces_lifetime_and_time_ties_survive_clock_skew() {
    let mut ingress = crate::typing::Ingress::default();
    let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
    let now = Instant::now() + Duration::from_secs(10);
    let sample = |date| {
        let Input::Update(packet) = short_at(Typing, date) else {
            panic!()
        };
        packet
    };
    for date in [-1, 0, 1, 94, 102, i32::MAX] {
        assert_eq!(ingress.observed(&sample(date), now, wall), None);
    }
    let half = Duration::from_millis(500);
    let (_, at) = ingress.observed(&sample(95), now, wall + half).unwrap();
    // Five and a half seconds old, with only half a second left to display.
    assert_eq!(now.duration_since(at), Duration::from_millis(5500));
    // A replay after a backward wall-clock adjustment cannot extend its TTL.
    assert_eq!(ingress.observed(&sample(95), now + half, wall), None);
    let (_, fresh) = ingress.observed(&sample(100), now, wall + half).unwrap();
    assert!(fresh < now);
    assert_eq!(
        ingress.observed(&sample(100), now + half, wall + half),
        Some((100, fresh))
    );
    // Slightly ahead of our wall clock, but never project a future instant.
    assert_eq!(ingress.observed(&sample(101), now, wall), Some((101, now)));
    let combined = UpdatesLike::Updates(e::Updates::Combined(t::UpdatesCombined {
        date: 101,
        seq_start: 4,
        seq: 4,
        users: vec![],
        chats: vec![],
        updates: vec![private(6, Cancel).into()],
    }));
    assert_eq!(
        ingress.observed(&combined, now + half, wall + half),
        Some((101, now))
    );
}

fn partial_user(id: i64) -> t::User {
    let e::User::User(mut partial) = user(id, false) else {
        panic!()
    };
    partial.min = true;
    partial.access_hash = None;
    partial
}

#[tokio::test]
async fn incidental_min_must_not_make_a_known_bot_eligible() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let id = 100_001;
    let mut page = paging::slice(1..=1);
    let e::User::User(bot) = &mut page.users[0] else {
        panic!()
    };
    bot.bot = true;
    bot.bot_info_version = Some(1);
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(
            f::messages::GetDialogs::CONSTRUCTOR_ID,
            Ok(e::messages::Dialogs::Slice(page).to_bytes()),
        )]),
    )
    .await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    // A bot never says what it has read.
    assert!(matches!(events.try_recv(), Ok(Event::Seen(_))));
    assert!(
        matches!(events.try_recv(),Ok(Event::Dialogs{dialogs,..}) if dialogs[0].peer==PeerId(id))
    );
    c.process(incoming(vec![private(id, Typing).into()], vec![]))
        .await
        .unwrap();
    assert!(events.try_recv().is_err());
    c.process(incoming(
        vec![private(id, Typing).into()],
        vec![partial_user(id).into()],
    ))
    .await
    .unwrap();
    assert!(
        !matches!(
            events.try_recv(),
            Ok(Event::Typing {
                peer: PeerId(100_001),
                ..
            })
        ),
        "bot acquired a typing hint after a min user"
    );
}

#[tokio::test]
async fn incidental_min_record_does_not_disable_known_private_hints() {
    let page = e::messages::Messages::Slice(t::messages::MessagesSlice {
        inexact: false,
        count: 1,
        next_rate: None,
        offset_id_offset: None,
        search_flood: None,
        messages: vec![text(7).into()],
        topics: vec![],
        chats: vec![],
        users: vec![user(6, false)],
    });
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(
            f::messages::GetHistory::CONSTRUCTOR_ID,
            Ok(page.to_bytes()),
        )]),
    )
    .await;
    c.process(incoming(
        vec![
            t::UpdateUserStatus {
                user_id: 6,
                status: e::UserStatus::Empty,
            }
            .into(),
        ],
        vec![partial_user(6).into()],
    ))
    .await
    .unwrap();
    c.command(Command::History {
        request: 1,
        peer: PeerId(6),
        before: None,
    })
    .await
    .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::History { .. })));
    c.process(short(Typing)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Typing {
            peer: PeerId(6),
            ..
        })
    ));
}

#[tokio::test]
async fn a_min_record_neither_grants_access_nor_clears_earlier_restrictions() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let mut other = partial_user(45);
    other.access_hash = Some(120);
    let mut blocked = partial_user(6);
    blocked.restricted = true;
    blocked.restriction_reason = Some(vec![]);
    c.process(incoming_at(
        vec![private(45, Typing).into(), private(6, Typing).into()],
        vec![other.into(), blocked.into()],
        epoch_second() - 1,
    ))
    .await
    .unwrap();
    c.process(incoming(
        vec![private(6, Typing).into()],
        vec![partial_user(6).into()],
    ))
    .await
    .unwrap();
    c.process(short(Typing)).await.unwrap();
    assert!(events.try_recv().is_err());
}
