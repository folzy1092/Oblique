// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic TL only. The scripted Wire cannot reach a real account or server.
use super::*;
use grammers_session::types::PeerAuth;
use std::cell::Cell;

const LINK: u32 = f::channels::ExportMessageLink::CONSTRUCTOR_ID;
const PEER: PeerId = PeerId(-1_000_000_000_073);

fn answer(link: &str) -> Vec<u8> {
    e::ExportedMessageLink::Link(t::ExportedMessageLink {
        link: link.into(),
        html: "<b>ignored</b>".into(),
    })
    .to_bytes()
}

/// The peer kind is all the session knows, as before the chat's details load.
async fn live(a: &Account, rpc: Script) -> Connected<'_> {
    let c = authorized_fixture(a, rpc).await;
    let channel = PeerInfo::Channel {
        id: 73,
        auth: Some(PeerAuth::default()),
        kind: None,
    };
    c.wire.session.cache_peer(channel).await.unwrap();
    c.wire.session.publish(a.vault.as_ref(), 5).unwrap();
    c
}

fn copy(request: u64, ticket: &Arc<()>) -> Command {
    Command::CopyMessageLink {
        request,
        peer: PEER,
        id: MessageId(42),
        ticket: Arc::downgrade(ticket),
    }
}

#[tokio::test]
async fn one_press_sends_exactly_one_export_and_nothing_else() {
    for link in ["https://t.me/name/42", "https://t.me/c/73/42?single"] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let calls = Rc::new(Cell::new(0));
        let seen = calls.clone();
        let rpc = Box::new(move |bytes: Vec<u8>| {
            seen.set(seen.get() + 1);
            assert_eq!(bytes[..4], LINK.to_le_bytes());
            let sent = f::channels::ExportMessageLink::from_boxed_bytes(&bytes).unwrap();
            assert!(matches!(sent.channel, e::InputChannel::Channel(c) if c.channel_id == 73));
            assert!(sent.id == 42 && !sent.grouped && !sent.thread);
            Ok(answer(link))
        });
        let mut c = live(&a, rpc).await;
        let taken_back = copy(91, &Arc::new(()));
        assert_eq!(c.command(taken_back).await, Err(Failure::Stale));
        assert_eq!(calls.get(), 0);
        let ticket = Arc::new(());
        c.command(copy(92, &ticket)).await.unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::MessageLink { request: 92, result: Ok(found) }) if found.as_str() == link
        ));
        assert!(events.try_recv().is_err());
        assert_eq!(calls.get(), 1);
    }
}

#[tokio::test]
async fn only_messages_of_channels_reach_the_server() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = live(&a, scripted(vec![])).await;
    let ticket = Arc::new(());
    for (request, peer, id) in [
        (0, PEER, 42),
        (1, PEER, 0),
        (1, PEER, -42),
        (1, PeerId(6), 42),
        (1, PeerId(-73), 42),
    ] {
        let command = Command::CopyMessageLink {
            request,
            peer,
            id: MessageId(id),
            ticket: Arc::downgrade(&ticket),
        };
        assert_eq!(c.command(command).await, Err(Failure::Input));
    }
}

#[test]
fn a_history_reset_does_not_withdraw_a_link() {
    let mut barrier = ReadBarrier::default();
    barrier.reset(Some(PEER)).unwrap();
    barrier.reset(None).unwrap();
    assert!(!barrier.stale(&disconnected(copy(17, &Arc::new(())))));
}

#[tokio::test]
async fn refusals_are_scoped_and_only_silence_ends_the_connection() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(live(&a, scripted(vec![])).await);
    let (tx, commands) = mpsc::channel(8);
    let script = Rc::new(RefCell::new(VecDeque::from([
        // A strange link, a refusal and a server error.
        Ok(answer("https://t.me/c/74/42")),
        Err(RpcFailure::Other(Failure::Denied)),
        Err(RpcFailure::Other(Failure::Server)),
        Ok(answer("https://t.me/name/42")),
        Err(RpcFailure::Other(Failure::Timeout)),
    ])));
    let mut started = false;
    let worker = a.run_with_transport(commands, move |session, _, _| {
        assert!(!std::mem::replace(&mut started, true), "a reconnect");
        let script = script.clone();
        let rpc = move |bytes: Vec<u8>| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
            f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
            f::updates::GetDifference::CONSTRUCTOR_ID => {
                let empty = t::updates::DifferenceEmpty { date: 6, seq: 3 };
                Ok(e::updates::Difference::Empty(empty).to_bytes())
            }
            LINK => script.borrow_mut().pop_front().unwrap(),
            _ => panic!("unexpected RPC"),
        };
        Wire::fixture_active(session, Box::new(rpc))
    });
    let ui = async move {
        let ticket = Arc::new(());
        tx.try_send(disconnected(Command::Connect)).unwrap();
        while !matches!(events.recv().await, Some(Event::Auth(Auth::Authorized))) {}
        for (request, observed) in [(1, 1), (2, 1), (3, 1), (4, 0), (5, 1), (6, 1)] {
            let command = copy(request, &ticket);
            let dispatch = Dispatch {
                observed,
                ..disconnected(command)
            };
            tx.try_send(dispatch).unwrap();
        }
        for (expected, reason) in [
            (1, Some(Failure::Unsupported)),
            (2, Some(Failure::Denied)),
            (3, Some(Failure::Server)),
            (4, Some(Failure::Stale)),
            (5, None),
        ] {
            let Some(Event::MessageLink { request, result }) = events.recv().await else {
                panic!("the connection was lost");
            };
            assert_eq!((request, result.err()), (expected, reason));
        }
        // The window hears of the lost connection first and of the reason next.
        assert!(matches!(
            events.recv().await,
            Some(Event::Auth(Auth::Offline))
        ));
        assert!(matches!(
            events.recv().await,
            Some(Event::MessageLink {
                request: 6,
                result: Err(Failure::Timeout)
            })
        ));
    };
    tokio::select! {
        result = worker => panic!("worker ended: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(5), ui) => result.unwrap(),
    }
}
