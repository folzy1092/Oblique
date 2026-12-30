// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic TL only. The scripted Wire cannot reach a real account or server.
use super::*;
use crate::Message;
use std::cell::Cell;

const ROW: u32 = f::channels::GetMessages::CONSTRUCTOR_ID;
const LINK: u32 = f::channels::ExportMessageLink::CONSTRUCTOR_ID;
const ID: i64 = 73;

fn channel() -> t::Channel {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&ID.to_le_bytes());
    bare.extend_from_slice(&"Public fixture".to_owned().to_bytes());
    bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
    bare.extend_from_slice(&1_i32.to_le_bytes());
    let mut c = t::Channel::from_bytes(&bare).unwrap();
    c.access_hash = Some(0);
    c.broadcast = true;
    c.username = Some("fixture_name".into());
    c
}

fn deny_view() -> e::ChatBannedRights {
    let mut rights = t::ChatBannedRights::from_bytes(&[0; 8]).unwrap();
    rights.view_messages = true;
    rights.into()
}

fn row() -> t::Message {
    let mut r = text(42);
    r.peer_id = t::PeerChannel { channel_id: ID }.into();
    r.post = true;
    r
}

fn source() -> Message {
    chats::project(row().into(), None).unwrap().unwrap()
}

fn page(r: t::Message, groups: Vec<e::Chat>) -> Vec<u8> {
    e::messages::Messages::Messages(t::messages::Messages {
        messages: vec![r.into()],
        chats: groups,
        topics: vec![],
        users: vec![],
    })
    .to_bytes()
}

fn link(value: &str) -> Vec<u8> {
    e::ExportedMessageLink::Link(t::ExportedMessageLink {
        link: value.into(),
        html: "<b>ignored</b>".into(),
    })
    .to_bytes()
}

async fn live(a: &Account, rpc: Script) -> Connected<'_> {
    let c = authorized_fixture(a, rpc).await;
    c.wire
        .session
        .cache_peers(vec![PeerInfo::from(e::Chat::Channel(channel()))])
        .await
        .unwrap();
    c
}

#[tokio::test]
async fn public_link_uses_exact_checked_tl_and_revalidates_before_return() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let step = Rc::new(Cell::new(0));
    let calls = step.clone();
    let rpc = Box::new(move |bytes: Vec<u8>| {
        let n = calls.get();
        calls.set(n + 1);
        let tag = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        if n == 1 {
            assert_eq!(tag, LINK);
            let q = f::channels::ExportMessageLink::from_boxed_bytes(&bytes).unwrap();
            assert!(matches!(q.channel, e::InputChannel::Channel(c) if c.channel_id == ID));
            assert_eq!(q.id, 42);
            assert!(!q.grouped && !q.thread);
            Ok(link("https://t.me/fixture_name/42"))
        } else {
            assert!(n == 0 || n == 2);
            assert_eq!(tag, ROW);
            let q = f::channels::GetMessages::from_boxed_bytes(&bytes).unwrap();
            assert!(matches!(q.channel, e::InputChannel::Channel(c) if c.channel_id == ID));
            assert!(matches!(q.id.as_slice(), [e::InputMessage::Id(i)] if i.id == 42));
            Ok(page(row(), vec![channel().into()]))
        }
    });
    let c = live(&a, rpc).await;
    let ticket = Arc::new(());
    let result = crate::message_link::export(&c.wire, &source(), &Arc::downgrade(&ticket))
        .await
        .unwrap();
    assert_eq!(result.as_str(), "https://t.me/fixture_name/42");
    assert_eq!(step.get(), 3);
}

#[tokio::test]
async fn preflight_denies_private_protected_unknown_changed_and_duplicates() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let ticket = Arc::new(());
    for i in 0..14 {
        let mut ch = channel();
        let mut r = row();
        match i {
            0 => ch.noforwards = true,
            1 => ch.username = None,
            2 => ch.min = true,
            3 => ch.left = true,
            4 => ch.restricted = true,
            5 => ch.id += 1,
            6 => r.noforwards = true,
            7 => r.ttl_period = Some(60),
            8 => r.message = "changed".into(),
            9 => r.peer_id = t::PeerChannel { channel_id: ID + 1 }.into(),
            12 => ch.default_banned_rights = Some(deny_view()),
            13 => ch.banned_rights = Some(deny_view()),
            _ => {}
        }
        let groups = match i {
            10 => vec![],
            11 => vec![ch.clone().into(), ch.into()],
            _ => vec![ch.into()],
        };
        let c = live(&a, scripted(vec![(ROW, Ok(page(r, groups)))])).await;
        assert!(
            crate::message_link::export(&c.wire, &source(), &Arc::downgrade(&ticket))
                .await
                .is_err(),
            "restriction {i}"
        );
    }
    let c = live(&a, scripted(vec![])).await;
    let private = chats::project(text(42).into(), None).unwrap().unwrap();
    assert!(matches!(
        crate::message_link::export(&c.wire, &private, &Arc::downgrade(&ticket)).await,
        Err(Failure::Input)
    ));
}

#[tokio::test]
async fn malformed_or_unrelated_export_never_returns_a_link() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let ticket = Arc::new(());
    for bad in [
        "https://t.me/c/73/42",
        "https://t.me/fixture_name/43",
        "https://t.me/other_name/42",
        "https://example.test/fixture_name/42",
        "https://t.me/fixture_name/42?single",
    ] {
        let c = live(
            &a,
            scripted(vec![
                (ROW, Ok(page(row(), vec![channel().into()]))),
                (LINK, Ok(link(bad))),
            ]),
        )
        .await;
        assert!(matches!(
            crate::message_link::export(&c.wire, &source(), &Arc::downgrade(&ticket)).await,
            Err(Failure::Changed)
        ));
    }
    let c = live(
        &a,
        scripted(vec![
            (ROW, Ok(page(row(), vec![channel().into()]))),
            (LINK, Err(RpcFailure::Other(Failure::Timeout))),
        ]),
    )
    .await;
    assert!(matches!(
        crate::message_link::export(&c.wire, &source(), &Arc::downgrade(&ticket)).await,
        Err(Failure::Timeout)
    ));
}

#[tokio::test]
async fn changed_permission_or_username_after_export_withholds_link() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let ticket = Arc::new(());
    for i in 0..5 {
        let mut ch = channel();
        let mut r = row();
        match i {
            0 => ch.noforwards = true,
            1 => ch.username = Some("renamed".into()),
            2 => r.message = "changed".into(),
            3 => ch.default_banned_rights = Some(deny_view()),
            _ => ch.banned_rights = Some(deny_view()),
        }
        let c = live(
            &a,
            scripted(vec![
                (ROW, Ok(page(row(), vec![channel().into()]))),
                (LINK, Ok(link("https://t.me/fixture_name/42"))),
                (ROW, Ok(page(r, vec![ch.into()]))),
            ]),
        )
        .await;
        assert!(
            crate::message_link::export(&c.wire, &source(), &Arc::downgrade(&ticket))
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn cancellation_before_or_during_reads_stops_exact_request() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let c = live(&a, scripted(vec![])).await;
    let cancelled = Arc::downgrade(&Arc::new(()));
    assert!(matches!(
        crate::message_link::export(&c.wire, &source(), &cancelled).await,
        Err(Failure::Stale)
    ));
    for cancel_at in 0..=2 {
        let ticket = Arc::new(());
        let weak = Arc::downgrade(&ticket);
        let holder = RefCell::new(Some(ticket));
        let n = Cell::new(0);
        let rpc = Box::new(move |bytes: Vec<u8>| {
            let at = n.get();
            n.set(at + 1);
            assert!(at <= cancel_at);
            if at == cancel_at {
                holder.borrow_mut().take();
            }
            let expected = if at == 1 { LINK } else { ROW };
            assert_eq!(u32::from_le_bytes(bytes[..4].try_into().unwrap()), expected);
            Ok(if at == 1 {
                link("https://t.me/fixture_name/42")
            } else {
                page(row(), vec![channel().into()])
            })
        });
        let c = live(&a, rpc).await;
        assert!(matches!(
            crate::message_link::export(&c.wire, &source(), &weak).await,
            Err(Failure::Stale)
        ));
    }
}

#[tokio::test]
async fn command_route_emits_only_scoped_result_and_failure() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let ticket = Arc::new(());
    let mut c = live(
        &a,
        scripted(vec![
            (ROW, Ok(page(row(), vec![channel().into()]))),
            (LINK, Ok(link("https://t.me/fixture_name/42"))),
            (ROW, Ok(page(row(), vec![channel().into()]))),
        ]),
    )
    .await;
    c.command(Command::CopyMessageLink {
        request: 91,
        source: source(),
        ticket: Arc::downgrade(&ticket),
    })
    .await
    .unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Event::MessageLink {request: 91, result: Ok(value)}) if value.as_str() == "https://t.me/fixture_name/42")
    );
    assert!(events.try_recv().is_err());

    let cancelled = Arc::downgrade(&Arc::new(()));
    let command = Command::CopyMessageLink {
        request: 92,
        source: source(),
        ticket: cancelled,
    };
    let scope = command.failure_scope();
    assert_eq!(c.command(command).await, Err(Failure::Stale));
    assert!(matches!(
        scope.failed(Failure::Stale),
        Event::MessageLink {
            request: 92,
            result: Err(Failure::Stale)
        }
    ));
    assert!(events.try_recv().is_err());
}

#[test]
fn reset_barrier_rejects_old_link_dispatches_before_any_rpc() {
    let peer = source().peer;
    let other = PeerId(-1_000_000_000_074);
    let owner = Arc::new(());
    let dispatch = |peer, seen| {
        let mut row = source();
        row.peer = peer;
        let mut d = disconnected(Command::CopyMessageLink {
            request: 17,
            source: row,
            ticket: Arc::downgrade(&owner),
        });
        d.history_seen = seen;
        d
    };
    let mut barrier = ReadBarrier::default();
    assert!(!barrier.stale(&dispatch(peer, 0)));
    assert!(barrier.stale(&dispatch(peer, 1)));
    barrier.reset(Some(peer)).unwrap();
    assert!(barrier.stale(&dispatch(peer, 0)));
    assert!(!barrier.stale(&dispatch(other, 0)));
    assert!(!barrier.stale(&dispatch(peer, 1)));
    barrier.reset(None).unwrap();
    for target in [peer, other] {
        assert!(barrier.stale(&dispatch(target, 1)));
        assert!(!barrier.stale(&dispatch(target, 2)));
        assert!(barrier.stale(&dispatch(target, 3)));
    }
}

#[tokio::test]
async fn stale_link_dispatch_gets_scoped_failure_without_exporting() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    c.process(Input::Stale(crate::FailureScope::MessageLink(17)))
        .await
        .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::MessageLink {
            request: 17,
            result: Err(Failure::Stale),
        })
    ));
    assert!(events.try_recv().is_err());
    assert_eq!(c.auth, Auth::Authorized);
}
