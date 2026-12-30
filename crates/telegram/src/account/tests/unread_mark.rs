// SPDX-License-Identifier: GPL-3.0-or-later
//! Scripted pages and incoming TL packets only. An unexpected RPC fails.
use super::*;
use crate::{Dialog, GroupInfo, mute::Stamp};

const ID: i64 = 100_001;

fn stamp(seconds: u64) -> Stamp {
    Stamp::uncertain(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
}

fn reply(page: t::messages::DialogsSlice) -> (u32, Result<Vec<u8>, RpcFailure>) {
    (
        f::messages::GetDialogs::CONSTRUCTOR_ID,
        Ok(e::messages::Dialogs::Slice(page).to_bytes()),
    )
}

fn row(page: &mut t::messages::DialogsSlice, i: usize) -> &mut t::Dialog {
    let e::Dialog::Dialog(row) = &mut page.dialogs[i] else {
        panic!()
    };
    row
}

fn target(id: i64) -> e::Peer {
    t::PeerUser { user_id: id }.into()
}

fn mark(peer: e::Peer, unread: bool) -> t::UpdateDialogUnreadMark {
    t::UpdateDialogUnreadMark {
        peer: t::DialogPeer { peer }.into(),
        unread,
        saved_peer_id: None,
    }
}

fn packet(date: i32, updates: Vec<e::Update>, chats: Vec<e::Chat>) -> Input {
    let packet = e::Updates::Updates(t::Updates {
        date,
        updates,
        chats,
        users: vec![],
        seq: 0,
    });
    Input::Update(Box::new(
        UpdatesLike::from_bytes(&packet.to_bytes()).unwrap(),
    ))
}

fn change(date: i32, unread: bool) -> Input {
    Input::Update(Box::new(UpdatesLike::Updates(e::Updates::UpdateShort(
        t::UpdateShort {
            update: mark(target(ID), unread).into(),
            date,
        },
    ))))
}

fn expect(events: &mut mpsc::Receiver<Event>, peer: PeerId, expected: Option<bool>) {
    let Event::DialogUnreadMark {
        peer: actual,
        marked,
    } = events.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!((actual, marked), (peer, expected));
    assert!(events.try_recv().is_err());
}

async fn load_at_100(c: &mut Connected<'_>) -> Vec<Dialog> {
    let (mut dialogs, _) = chats::dialogs(&c.wire, false, Cursor::Start, &mut c.boxes)
        .await
        .unwrap();
    assert!(c.groups.watch(&dialogs).is_none());
    c.unread_marks.watch(&mut dialogs, stamp(100));
    dialogs
}

#[tokio::test]
async fn page_conflicts_affect_only_the_mark_in_the_requested_folder() {
    for first in [false, true] {
        let mut page = paging::slice(1..=3);
        row(&mut page, 0).unread_mark = first;
        let mut conflicting = row(&mut page, 0).clone();
        conflicting.unread_mark = !first;
        conflicting.unread_count = 99;
        page.dialogs.push(conflicting.into());
        row(&mut page, 1).unread_count = 0;
        row(&mut page, 1).unread_mark = true;
        let same = row(&mut page, 1).clone();
        page.dialogs.push(same.into());
        let mut other = row(&mut page, 2).clone();
        other.folder_id = Some(0);
        other.unread_mark = true;
        page.dialogs.push(other.into());
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![reply(page)])).await;
        c.command(Command::Dialogs { archived: true })
            .await
            .unwrap();
        let Event::Dialogs {
            dialogs,
            archived: true,
            more: true,
        } = events.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(
            dialogs
                .iter()
                .map(|d| (d.unread_mark, d.unread))
                .collect::<Vec<_>>(),
            [(None, 2), (Some(true), 0), (Some(false), 2)]
        );
        assert!(
            dialogs
                .iter()
                .all(|d| d.mute == crate::dialog_mute::DialogMute::Inherit
                    && d.read_inbox_max_id == MessageId(0))
        );
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn scoped_live_marks_removals_replays_and_conflicts_do_not_send_receipts() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            reply(paging::slice(1..=1)),
            reply(paging::slice(1..=1)),
        ]),
    )
    .await;
    load_at_100(&mut c).await;
    let valid = mark(target(ID), true);
    c.process(packet(
        101,
        vec![
            mark(target(6), true).into(), // cached only
            mark(target(0), true).into(),
            mark(t::PeerChat { chat_id: ID }.into(), true).into(),
            mark(t::PeerChannel { channel_id: ID }.into(), true).into(),
            t::UpdateDialogUnreadMark {
                saved_peer_id: Some(target(6)),
                ..valid.clone()
            }
            .into(),
            t::UpdateDialogUnreadMark {
                peer: t::DialogPeerFolder { folder_id: 1 }.into(),
                ..valid.clone()
            }
            .into(),
            t::UpdateDialogUnreadMark {
                peer: t::DialogPeerCommunity { community_id: ID }.into(),
                ..valid.clone()
            }
            .into(),
        ],
        vec![],
    ))
    .await
    .unwrap();
    c.process(change(99, true)).await.unwrap();
    expect(&mut events, PeerId(ID), None);
    c.process(packet(102, vec![valid.clone().into(); 512], vec![]))
        .await
        .unwrap();
    expect(&mut events, PeerId(ID), Some(true));
    c.process(change(104, true)).await.unwrap();
    c.process(change(103, false)).await.unwrap();
    assert!(events.try_recv().is_err());
    c.command(Command::Dialogs { archived: true })
        .await
        .unwrap();
    let Event::Dialogs { dialogs, .. } = events.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(dialogs[0].unread_mark, Some(true));
    c.process(change(105, false)).await.unwrap();
    expect(&mut events, PeerId(ID), Some(false));
    c.process(packet(
        106,
        vec![valid.into(), mark(target(ID), false).into()],
        vec![],
    ))
    .await
    .unwrap();
    expect(&mut events, PeerId(ID), None);
    c.process(change(106, true)).await.unwrap();
    assert!(events.try_recv().is_err());
    c.process(change(107, true)).await.unwrap();
    expect(&mut events, PeerId(ID), Some(true));
    c.process(change(0, false)).await.unwrap();
    expect(&mut events, PeerId(ID), None);
    c.process(change(108, true)).await.unwrap();
    assert!(events.try_recv().is_err());
    c.transition(Auth::Login).await.unwrap();
    c.transition(Auth::Authorized).await.unwrap();
    for _ in 0..2 {
        assert!(matches!(events.try_recv(), Ok(Event::Auth(_))));
    }
    c.process(change(109, true)).await.unwrap();
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn difference_revokes_without_replaying_and_inbox_does_not_change_the_mark() {
    let mut page = paging::slice(1..=1);
    row(&mut page, 0).unread_mark = true;
    let diff = e::updates::Difference::Difference(t::updates::Difference {
        new_messages: vec![],
        new_encrypted_messages: vec![],
        other_updates: vec![mark(target(ID), false).into()],
        users: vec![],
        chats: vec![],
        // The inbox packet below has already advanced the common cursor.
        state: t::updates::State {
            pts: 11,
            date: 101,
            ..state()
        }
        .into(),
    });
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            reply(page),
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
    assert!(
        matches!(events.try_recv(),Ok(Event::Dialogs{dialogs,..}) if dialogs[0].unread_mark==Some(true))
    );
    c.process(packet(
        101,
        vec![
            t::UpdateReadHistoryInbox {
                folder_id: None,
                peer: target(ID),
                top_msg_id: None,
                max_id: 1,
                still_unread_count: 0,
                pts: 11,
                pts_count: 1,
            }
            .into(),
        ],
        vec![],
    ))
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Inbox { unread: 0, .. })
    ));
    assert!(events.try_recv().is_err());
    c.process(Input::Update(Box::new(UpdatesLike::Updates(
        e::Updates::TooLong,
    ))))
    .await
    .unwrap();
    assert_eq!(c.boxes.get_difference().unwrap().pts, 11);
    c.process(Input::Deadline).await.unwrap();
    assert_eq!(c.boxes.session_state().pts, 11);
    expect(&mut events, PeerId(ID), None);
}

#[tokio::test]
async fn revoked_group_needs_newer_confirmation_after_rejoining() {
    let peer = e::Peer::Chat(t::PeerChat { chat_id: 42 });
    let chat = e::Chat::Chat(t::Chat {
        creator: false,
        left: false,
        deactivated: false,
        call_active: false,
        call_not_empty: false,
        noforwards: false,
        id: 42,
        title: "fixture".into(),
        photo: e::ChatPhoto::Empty,
        participants_count: 4,
        date: 1,
        version: 1,
        migrated_to: None,
        admin_rights: None,
        default_banned_rights: None,
    });
    let forbidden = e::Chat::Forbidden(t::ChatForbidden {
        id: 42,
        title: "fixture".into(),
    });
    let mut page = paging::slice(1..=1);
    row(&mut page, 0).peer = peer.clone();
    row(&mut page, 0).unread_mark = true;
    page.chats.push(chat.clone());
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![reply(page)])).await;
    assert_eq!(load_at_100(&mut c).await[0].unread_mark, Some(true));
    let live = mark(peer, true);
    for (date, record) in [(110, forbidden), (120, chat)] {
        c.process(packet(
            date,
            vec![t::UpdateChat { chat_id: 42 }.into(), live.clone().into()],
            vec![record],
        ))
        .await
        .unwrap();
        let Event::Groups(groups) = events.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(
            matches!(groups[0].1.as_ref(), GroupInfo::Unavailable),
            date == 110
        );
        c.process(packet(115, vec![live.clone().into()], vec![]))
            .await
            .unwrap();
        assert!(events.try_recv().is_err());
    }
    c.process(packet(121, vec![live.into()], vec![]))
        .await
        .unwrap();
    expect(&mut events, PeerId(-42), Some(true));
}

#[tokio::test]
async fn initially_unavailable_group_has_no_mark_in_projection_or_watch() {
    let peer = e::Peer::Chat(t::PeerChat { chat_id: 42 });
    let mut page = paging::slice(1..=1);
    row(&mut page, 0).peer = peer.clone();
    row(&mut page, 0).unread_mark = true;
    page.chats.push(
        t::ChatForbidden {
            id: 42,
            title: "fixture".into(),
        }
        .into(),
    );
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![reply(page)])).await;
    let (mut rows, _) = chats::dialogs(&c.wire, false, Cursor::Start, &mut c.boxes)
        .await
        .unwrap();
    assert_eq!(rows[0].unread_mark, None);
    rows[0].unread_mark = Some(true); // The watch checks access independently.
    c.unread_marks.watch(&mut rows, stamp(100));
    assert_eq!(rows[0].unread_mark, None);
    c.process(packet(101, vec![mark(peer, true).into()], vec![]))
        .await
        .unwrap();
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn bounded_watches_never_evict_a_visible_mark() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![reply(paging::slice(1..=1))])).await;
    let mut rows = load_at_100(&mut c).await;
    for n in 1..=40_000 {
        rows[0].peer = PeerId(ID + n);
        rows[0].unread_mark = Some(true);
        c.unread_marks.watch(&mut rows, stamp(101));
        assert_eq!(rows[0].unread_mark, (n < 40_000).then_some(true));
    }
    c.process(packet(
        102,
        vec![mark(target(ID + 40_000), true).into()],
        vec![],
    ))
    .await
    .unwrap();
    assert!(events.try_recv().is_err());
    c.process(change(103, true)).await.unwrap();
    expect(&mut events, PeerId(ID), Some(true));
}

#[tokio::test]
async fn fast_snapshot_clock_cannot_keep_a_stale_unread_dot() {
    let mut page = paging::slice(1..=1);
    row(&mut page, 0).unread_mark = true;
    row(&mut page, 0).unread_count = 0;
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![reply(page)])).await;
    let (mut rows, _) = chats::dialogs(&c.wire, false, Cursor::Start, &mut c.boxes)
        .await
        .unwrap();
    c.unread_marks.watch(&mut rows, stamp(700));
    c.process(change(99, true)).await.unwrap();
    assert!(events.try_recv().is_err());
    c.process(change(100, false)).await.unwrap();
    expect(&mut events, PeerId(ID), None);
    c.process(change(101, true)).await.unwrap();
    assert!(events.try_recv().is_err());
    c.process(change(701, true)).await.unwrap();
    expect(&mut events, PeerId(ID), Some(true));
    c.process(change(699, false)).await.unwrap();
    assert!(events.try_recv().is_err());
}
