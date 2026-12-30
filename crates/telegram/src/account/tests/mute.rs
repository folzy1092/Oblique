// SPDX-License-Identifier: GPL-3.0-or-later
//! Encoded local dialogs and updates. Only the scripted page and explicit
//! difference requests are possible. No notification operations.
use super::*;
use crate::dialog_mute::{DialogMute, MuteSetting, UnixTime};
use crate::mute::Stamp;
use DialogMute::{Explicit, Inherit, Unknown};
use MuteSetting::{Audible, Forever, Until};

const ID: i64 = 100_001;

fn settings(value: Option<i32>) -> e::PeerNotifySettings {
    let mut settings = t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap();
    settings.mute_until = value;
    settings.silent = Some(true);
    settings.stories_muted = Some(true);
    settings.into()
}

fn page(values: &[Option<i32>]) -> (u32, Result<Vec<u8>, RpcFailure>) {
    let mut page = paging::slice(1..=values.len() as i32);
    for (row, &value) in page.dialogs.iter_mut().zip(values) {
        let e::Dialog::Dialog(row) = row else {
            unreachable!()
        };
        row.notify_settings = settings(value);
    }
    (
        f::messages::GetDialogs::CONSTRUCTOR_ID,
        Ok(e::messages::Dialogs::Slice(page).to_bytes()),
    )
}

fn target(id: i64) -> e::Peer {
    t::PeerUser { user_id: id }.into()
}

fn update(target: e::NotifyPeer, value: Option<i32>) -> e::Update {
    t::UpdateNotifySettings {
        peer: target,
        notify_settings: settings(value),
    }
    .into()
}

fn personal(peer: e::Peer, value: Option<i32>) -> e::Update {
    update(t::NotifyPeer { peer }.into(), value)
}

fn packet(date: i32, updates: Vec<e::Update>) -> Input {
    let packet = e::Updates::Updates(t::Updates {
        updates,
        date,
        seq: 0,
        users: vec![],
        chats: vec![],
    });
    Input::Update(Box::new(
        UpdatesLike::from_bytes(&packet.to_bytes()).unwrap(),
    ))
}

fn expect(events: &mut mpsc::Receiver<Event>, expected: DialogMute) {
    let Event::DialogMute { peer, mute } = events.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!((peer, mute), (PeerId(ID), expected));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn dialog_page_projects_only_mute_until_and_keeps_malformed_rows() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![page(&[
            None,
            Some(0),
            Some(17),
            Some(i32::MAX),
            Some(-1),
        ])]),
    )
    .await;
    c.command(Command::Dialogs { archived: true })
        .await
        .unwrap();
    let Event::Dialogs {
        dialogs,
        archived: true,
        ..
    } = events.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(
        dialogs.iter().map(|d| d.mute).collect::<Vec<_>>(),
        [
            Inherit,
            Explicit(Audible),
            Explicit(Until(UnixTime::new(17).unwrap())),
            Explicit(Forever),
            Unknown,
        ]
    );
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn conflicting_duplicates_revoke_only_their_own_page_override_in_either_order() {
    for (first, last, expected) in [
        (Some(0), Some(i32::MAX), Unknown),
        (Some(i32::MAX), Some(0), Unknown),
        (None, Some(0), Unknown),
        (Some(0), Some(-1), Unknown),
        (Some(i32::MAX), Some(i32::MAX), Explicit(Forever)),
    ] {
        let mut page = paging::slice(1..=2);
        let e::Dialog::Dialog(row) = &mut page.dialogs[0] else {
            unreachable!()
        };
        row.notify_settings = settings(first);
        let mut duplicate = row.clone();
        duplicate.notify_settings = settings(last);
        duplicate.unread_count = 57;
        page.dialogs.push(duplicate.into());

        let e::Dialog::Dialog(neighbor) = &mut page.dialogs[1] else {
            unreachable!()
        };
        neighbor.notify_settings = settings(Some(0));
        let mut other_folder = neighbor.clone();
        other_folder.folder_id = Some(1);
        other_folder.notify_settings = settings(Some(i32::MAX));
        page.dialogs.push(other_folder.into());

        let (a, mut events) = account(Arc::new(TestVault::default()));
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
        let Event::Dialogs {
            dialogs,
            more: true,
            archived: false,
        } = events.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(dialogs.len(), 2);
        assert_eq!(
            (dialogs[0].peer, dialogs[0].mute, dialogs[0].unread),
            (PeerId(ID), expected, 2)
        );
        assert_eq!(
            (dialogs[1].peer, dialogs[1].mute),
            (PeerId(ID + 1), Explicit(Audible))
        );
        assert!(matches!(
            c.cursors[0],
            Cursor::After {
                id: 2,
                date: 49_998,
                ..
            }
        ));
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn only_current_loaded_dialog_receives_live_changes_and_overlap_preserves_them() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![page(&[None]), page(&[Some(0)])])).await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
    let date = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i32
        + 1;
    let forever = Some(i32::MAX);
    c.process(packet(
        date,
        vec![
            update(e::NotifyPeer::NotifyUsers, forever),
            update(e::NotifyPeer::NotifyChats, forever),
            update(e::NotifyPeer::NotifyBroadcasts, forever),
            update(
                t::NotifyForumTopic {
                    peer: target(ID),
                    top_msg_id: 1,
                }
                .into(),
                forever,
            ),
            personal(t::PeerChat { chat_id: ID }.into(), forever),
            personal(t::PeerChannel { channel_id: ID }.into(), forever),
            personal(target(0), forever),
            personal(target(6), forever), // Cached but absent from the dialog list.
        ],
    ))
    .await
    .unwrap();
    assert!(events.try_recv().is_err());
    let short = || {
        Input::Update(Box::new(UpdatesLike::Updates(e::Updates::UpdateShort(
            t::UpdateShort {
                update: personal(target(ID), forever),
                date,
            },
        ))))
    };
    c.process(short()).await.unwrap();
    expect(&mut events, Explicit(Forever));
    c.process(short()).await.unwrap();
    assert!(events.try_recv().is_err());
    c.command(Command::Dialogs { archived: true })
        .await
        .unwrap();
    let Event::Dialogs { dialogs, .. } = events.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(dialogs[0].mute, Explicit(Forever));
    c.transition(Auth::Login).await.unwrap();
    c.transition(Auth::Authorized).await.unwrap();
    for _ in 0..2 {
        assert!(matches!(events.try_recv(), Ok(Event::Auth(_))));
    }
    c.process(short()).await.unwrap();
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn old_packets_cannot_replace_snapshots_and_ties_revoke_before_emission() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![page(&[Some(0)])])).await;
    let (mut rows, _) = chats::dialogs(&c.wire, false, Cursor::Start, &mut c.boxes)
        .await
        .unwrap();
    c.mutes.watch(
        &mut rows,
        Stamp::uncertain(SystemTime::UNIX_EPOCH + Duration::from_secs(100)),
    );
    let change = |date, value| packet(date, vec![personal(target(ID), value)]);
    c.process(change(99, Some(0))).await.unwrap();
    assert!(events.try_recv().is_err());
    c.process(change(100, Some(i32::MAX))).await.unwrap();
    expect(&mut events, Unknown);
    c.process(change(101, Some(0))).await.unwrap();
    expect(&mut events, Explicit(Audible));
    c.process(change(103, Some(0))).await.unwrap(); // Same value advances watermark.
    c.process(change(102, Some(i32::MAX))).await.unwrap();
    assert!(events.try_recv().is_err());
    c.process(packet(
        104,
        vec![
            personal(target(ID), None),
            personal(target(ID), Some(i32::MAX)),
        ],
    ))
    .await
    .unwrap();
    expect(&mut events, Unknown);
    c.process(change(104, Some(i32::MAX))).await.unwrap();
    assert!(events.try_recv().is_err());
    c.process(change(105, None)).await.unwrap();
    expect(&mut events, Inherit);
    c.process(change(106, Some(-1))).await.unwrap();
    expect(&mut events, Unknown);
    c.process(change(107, Some(200))).await.unwrap();
    expect(&mut events, Explicit(Until(UnixTime::new(200).unwrap())));
    c.process(change(i32::MAX, Some(i32::MAX))).await.unwrap();
    expect(&mut events, Unknown);
}

#[tokio::test]
async fn recovery_can_invalidate_but_cannot_replay_an_override() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let diff = e::updates::Difference::Difference(t::updates::Difference {
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: vec![personal(target(ID), Some(0))],
        chats: vec![],
        users: vec![],
        state: state().into(),
    });
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            page(&[Some(i32::MAX)]),
            (
                f::updates::GetDifference::CONSTRUCTOR_ID,
                Ok(diff.to_bytes()),
            ),
        ]),
    )
    .await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
    c.process(Input::Update(Box::new(UpdatesLike::Updates(
        e::Updates::TooLong,
    ))))
    .await
    .unwrap();
    c.process(Input::Deadline).await.unwrap();
    expect(&mut events, Unknown);
}

#[tokio::test]
async fn rejoined_group_needs_a_new_snapshot_even_for_the_previous_value() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![page(&[Some(i32::MAX)])])).await;
    let (mut rows, _) = chats::dialogs(&c.wire, false, Cursor::Start, &mut c.boxes)
        .await
        .unwrap();
    let peer = PeerId(-42);
    rows[0].peer = peer;
    rows[0].group = Some(crate::GroupInfo::Partial.into());
    let clock = |sec| SystemTime::UNIX_EPOCH + Duration::from_secs(sec);
    c.mutes.watch(&mut rows, Stamp::uncertain(clock(100)));
    let change = |date| {
        packet(
            date,
            vec![personal(t::PeerChat { chat_id: 42 }.into(), Some(i32::MAX))],
        )
    };
    c.mutes.groups(
        &Event::Groups(vec![(peer, crate::GroupInfo::Unavailable.into())]),
        crate::mute::Stamp::uncertain(clock(110)),
    );
    c.process(change(115)).await.unwrap();
    assert!(events.try_recv().is_err());
    c.mutes.groups(
        &Event::Groups(vec![(peer, crate::GroupInfo::Partial.into())]),
        crate::mute::Stamp::uncertain(clock(120)),
    );
    c.process(change(119)).await.unwrap();
    assert!(events.try_recv().is_err());
    c.process(change(121)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::DialogMute {
            peer: PeerId(-42),
            mute: Explicit(Forever)
        })
    ));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn server_state_allows_live_mute_with_a_slow_clock_but_not_older_or_future_packets() {
    for behind in [3, 600] {
        let server = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i32
            + behind;
        let reply = e::updates::Difference::Empty(t::updates::DifferenceEmpty {
            date: server,
            seq: 3,
        });
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(
            &a,
            scripted(vec![
                (
                    f::updates::GetDifference::CONSTRUCTOR_ID,
                    Ok(reply.to_bytes()),
                ),
                page(&[Some(0)]),
            ]),
        )
        .await;
        c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
            .await
            .unwrap();
        c.recover().await.unwrap();
        c.command(Command::Dialogs { archived: false })
            .await
            .unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
        let change = |date, value| packet(date, vec![personal(target(ID), Some(value))]);
        c.process(change(server + 1, i32::MAX)).await.unwrap();
        expect(&mut events, Explicit(Forever));
        c.process(change(server, 0)).await.unwrap();
        assert!(events.try_recv().is_err());
        c.process(change(server + 1, 0)).await.unwrap();
        expect(&mut events, Unknown);
        c.process(change(server + 60, i32::MAX)).await.unwrap();
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn page_before_server_sample_requires_a_strictly_newer_change_for_both_badges() {
    for local in [100, 1300] {
        let diff = e::updates::Difference::Difference(t::updates::Difference {
            new_messages: vec![],
            new_encrypted_messages: vec![],
            other_updates: vec![],
            chats: vec![],
            users: vec![],
            state: t::updates::State {
                date: 700,
                ..state()
            }
            .into(),
        });
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(
            &a,
            scripted(vec![
                page(&[Some(0)]),
                (
                    f::updates::GetDifference::CONSTRUCTOR_ID,
                    Ok(diff.to_bytes()),
                ),
            ]),
        )
        .await;
        let (mut rows, _) = chats::dialogs(&c.wire, false, Cursor::Start, &mut c.boxes)
            .await
            .unwrap();
        rows[0].unread_mark = Some(false);
        let stamp = Stamp::uncertain(SystemTime::UNIX_EPOCH + Duration::from_secs(local));
        c.mutes.watch(&mut rows, stamp);
        c.unread_marks.watch(&mut rows, stamp);
        c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
            .await
            .unwrap();
        c.recover().await.unwrap();
        let both = |date| {
            packet(
                date,
                vec![
                    personal(target(ID), Some(i32::MAX)),
                    t::UpdateDialogUnreadMark {
                        peer: t::DialogPeer { peer: target(ID) }.into(),
                        saved_peer_id: None,
                        unread: true,
                    }
                    .into(),
                ],
            )
        };
        for date in [699, 700, 701] {
            c.process(both(date)).await.unwrap();
            if date == 700 {
                assert!(events.try_recv().is_err());
                continue;
            }
            let expected = if date == 701 {
                Explicit(Forever)
            } else {
                Unknown
            };
            assert!(
                matches!(events.try_recv(), Ok(Event::DialogMute { peer:PeerId(ID), mute }) if mute == expected)
            );
            assert!(
                matches!(events.try_recv(), Ok(Event::DialogUnreadMark { peer: PeerId(ID), marked }) if marked == (date == 701).then_some(true))
            );
            assert!(events.try_recv().is_err());
        }
    }
}

#[test]
fn badge_clock_uses_elapsed_time_and_never_takes_a_reference_from_the_packet() {
    let mut mutes = crate::mute::Loaded::default();
    let start = Instant::now();
    let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
    let live = |date| {
        let Input::Update(u) = packet(date, vec![personal(target(ID), Some(0))]) else {
            unreachable!()
        };
        u
    };
    for bad in [0, -1, i32::MAX] {
        mutes.observe_server(bad, start);
        assert_eq!(mutes.stamp(wall, start).date, 100);
    }
    let mut page = mutes.stamp(wall, start);
    let sample = |date| page.live(&live(date));
    assert_eq!(sample(700).date, 100);
    mutes.observe_server(700, start);
    let after = start + Duration::from_secs(5);
    mutes.observe_server(703, after);
    let now = mutes.stamp(SystemTime::UNIX_EPOCH, after);
    assert_eq!(now.date, 705);
    for date in [0, -1, 707, i32::MAX] {
        assert_eq!(
            page.reconcile(now.live(&live(date)), Some(false), Some(true), None),
            None
        );
    }
    assert_eq!(
        page.reconcile(now.live(&live(706)), None, Some(true), None),
        Some(true)
    );
    assert_eq!(page.reconcile(now, Some(true), Some(true), None), None);
    assert_eq!(
        page.reconcile(now.live(&live(705)), None, Some(false), None),
        None
    );
    assert_eq!(page.date, 706);
}

#[tokio::test]
async fn rejoining_after_clock_correction_rejects_both_badges_from_before_reentry() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![page(&[Some(0)])])).await;
    let (mut rows, _) = chats::dialogs(&c.wire, false, Cursor::Start, &mut c.boxes)
        .await
        .unwrap();
    let peer = PeerId(-42);
    rows[0].peer = peer;
    rows[0].group = Some(crate::GroupInfo::Partial.into());
    let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(1300);
    let stamp = Stamp::uncertain(wall);
    c.mutes.watch(&mut rows, stamp);
    c.unread_marks.watch(&mut rows, stamp);
    let start = Instant::now();
    c.mutes.observe_server(700, start);
    let at = |seconds| start + Duration::from_secs(seconds);
    for (elapsed, info) in [
        (10, crate::GroupInfo::Unavailable),
        (20, crate::GroupInfo::Partial),
    ] {
        let event = Event::Groups(vec![(peer, info.into())]);
        let stamp = c.mutes.stamp(wall, at(elapsed));
        c.mutes.groups(&event, stamp);
        c.unread_marks.groups(&event, stamp);
    }
    for date in [719, 720, 721] {
        let chat = || t::PeerChat { chat_id: 42 }.into();
        let updates = vec![
            personal(chat(), Some(i32::MAX)),
            t::UpdateDialogUnreadMark {
                peer: t::DialogPeer { peer: chat() }.into(),
                saved_peer_id: None,
                unread: true,
            }
            .into(),
        ];
        let Input::Update(input) = packet(date, updates) else {
            unreachable!()
        };
        let stamp = c.mutes.stamp(wall, at(21)).live(&input);
        let batch = c.boxes.process_updates(*input).unwrap();
        assert_eq!(
            c.mutes.changes(&batch, stamp).len(),
            usize::from(date == 721)
        );
        assert_eq!(
            c.unread_marks.changes(&batch, stamp).len(),
            usize::from(date == 721)
        );
    }
}

#[tokio::test]
async fn waiting_for_storage_does_not_move_the_dialog_snapshot_past_an_update() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![page(&[Some(0)])])).await;
    let (mut rows, _) = chats::dialogs(&c.wire, false, Cursor::Start, &mut c.boxes)
        .await
        .unwrap();
    let start = Instant::now();
    let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
    c.mutes.observe_server(700, start);
    let received = c.mutes.stamp(wall, start);
    let after_flush = c.mutes.stamp(wall, start + Duration::from_secs(3));
    c.mutes.watch(&mut rows, received);
    let Input::Update(input) = packet(701, vec![personal(target(ID), Some(i32::MAX))]) else {
        unreachable!()
    };
    let stamp = after_flush.live(&input);
    let batch = c.boxes.process_updates(*input).unwrap();
    assert!(matches!(
        c.mutes.changes(&batch, stamp).as_slice(),
        [Event::DialogMute {
            peer: PeerId(ID),
            mute: Explicit(Forever)
        }]
    ));
}

#[tokio::test]
async fn only_a_fresh_login_can_use_the_get_state_date() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let users = || {
        (
            f::users::GetUsers::CONSTRUCTOR_ID,
            Ok(vec![user(5, true)].to_bytes()),
        )
    };
    let fresh = e::updates::State::State(t::updates::State {
        date: 700,
        ..state()
    });
    let mut c = prepared_fixture(
        &a,
        5,
        scripted(vec![
            users(),
            (f::updates::GetState::CONSTRUCTOR_ID, Ok(fresh.to_bytes())),
            users(),
        ]),
    )
    .await;
    let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
    c.authorize(Proof::SignedIn(5)).await.unwrap();
    assert_eq!(c.mutes.stamp(wall, Instant::now()).date, 700);
    c.transition(Auth::Login).await.unwrap();
    assert_eq!(c.mutes.stamp(wall, Instant::now()).date, 100);
    c.restore().await.unwrap();
    assert_eq!(c.mutes.stamp(wall, Instant::now()).date, 100);
}

#[tokio::test]
async fn fast_snapshot_clock_cannot_keep_a_stale_mute() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![page(&[Some(i32::MAX)])])).await;
    let (mut rows, _) = chats::dialogs(&c.wire, false, Cursor::Start, &mut c.boxes)
        .await
        .unwrap();
    c.mutes.watch(
        &mut rows,
        Stamp::uncertain(SystemTime::UNIX_EPOCH + Duration::from_secs(700)),
    );
    let change = |date, value| packet(date, vec![personal(target(ID), Some(value))]);
    c.process(change(99, i32::MAX)).await.unwrap();
    assert!(events.try_recv().is_err());
    c.process(change(100, 0)).await.unwrap();
    expect(&mut events, Unknown);
    c.process(change(101, i32::MAX)).await.unwrap();
    assert!(events.try_recv().is_err());
    c.process(change(701, 0)).await.unwrap();
    expect(&mut events, Explicit(Audible));
    c.process(change(699, i32::MAX)).await.unwrap();
    assert!(events.try_recv().is_err());
}
