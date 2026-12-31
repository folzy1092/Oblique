// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use std::cell::Cell;

const USER: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;
const ROWS: u32 = f::messages::GetMessages::CONSTRUCTOR_ID;
const FORWARD: u32 = f::messages::ForwardMessages::CONSTRUCTOR_ID;

fn command(ticket: &Arc<()>, destination: i64) -> Command {
    Command::Forward {
        request: 91,
        source: Box::new(chats::project(text(11).into(), None).unwrap().unwrap()),
        destination: PeerId(destination),
        silent: true,
        ticket: Arc::downgrade(ticket),
    }
}

pub(super) fn destination(change: impl FnOnce(&mut t::UserFull)) -> Vec<u8> {
    let e::users::UserFull::Full(mut full) =
        e::users::UserFull::from_bytes(&documents::full(false)).unwrap();
    let e::UserFull::Full(info) = &mut full.full_user;
    info.id = 7;
    change(info);
    full.users = vec![user(7, false)];
    e::users::UserFull::Full(full).to_bytes()
}

pub(super) async fn live(a: &Account, rpc: Script) -> Connected<'_> {
    let c = authorized_fixture(a, rpc).await;
    c.wire
        .session
        .cache_peers(vec![PeerInfo::from(user(7, false))])
        .await
        .unwrap();
    c
}

#[tokio::test]
async fn forward_rechecks_both_peers_and_exact_row_then_requires_its_own_receipt() {
    for expected in [Ok(()), Err(Failure::Unconfirmed), Err(Failure::Timeout)] {
        let vault = Arc::new(TestVault::default());
        let (a, mut events) = account(vault.clone());
        let sent = Rc::new(Cell::new(false));
        let trace = sent.clone();
        let reads = scripted(vec![
            (USER, Ok(destination(|_| {}))),
            (USER, Ok(documents::full(false))),
            (ROWS, Ok(shot::batch(vec![text(11)]))),
        ]);
        let rpc = Box::new(move |bytes: Vec<u8>| {
            if u32::from_le_bytes(bytes[..4].try_into().unwrap()) != FORWARD {
                return reads(bytes);
            }
            assert!(!trace.replace(true));
            let f = f::messages::ForwardMessages::from_boxed_bytes(&bytes).unwrap();
            assert!(matches!(f.from_peer, e::InputPeer::User(u) if u.user_id == 6));
            assert!(matches!(f.to_peer, e::InputPeer::User(u) if u.user_id == 7));
            assert_eq!(f.id, [11]);
            assert!(f.silent && !f.drop_author && !f.background && !f.from_ephemeral);
            assert!(f.allow_paid_stars.is_none() && !f.allow_paid_floodskip);
            assert!(f.send_as.is_none() && f.reply_to.is_none() && f.schedule_date.is_none());
            let [random_id] = f.random_id.as_slice() else {
                panic!("one message only")
            };
            assert_ne!(*random_id, 0);
            let random_id = match expected {
                Err(Failure::Timeout) => return Err(RpcFailure::Other(Failure::Timeout)),
                Err(_) => 0,
                Ok(()) => *random_id,
            };
            Ok(e::Updates::UpdateShort(t::UpdateShort {
                update: t::UpdateMessageId { random_id, id: 33 }.into(),
                date: 125,
            })
            .to_bytes())
        });
        let mut c = live(&a, rpc).await;
        let ticket = Arc::new(());
        let cmd = command(&ticket, 7);
        let scope = cmd.failure_scope();
        assert_eq!(c.command(cmd).await, expected);
        if let Err(error) = expected {
            assert!(
                matches!(scope.failed(error), Event::Forwarded {request: 91, result} if result == expected)
            );
        } else {
            assert!(matches!(
                events.try_recv(),
                Ok(Event::Forwarded {
                    request: 91,
                    result: Ok(())
                })
            ));
        }
        assert!(sent.get());
        assert!(events.try_recv().is_err());
        assert!(vault.load(a.id, Record::Outbox).unwrap().is_none());
    }
}

#[tokio::test]
async fn forward_rejects_restricted_users_paid_chats_unreviewed_quotes_and_changed_text() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let ticket = Arc::new(());
    for bytes in [
        destination(|u| u.blocked = true),
        destination(|u| u.noforwards_peer_enabled = true),
        destination(|u| u.send_paid_messages_stars = Some(2)),
        destination(|u| u.ttl_period = Some(10)),
        documents::full(false), // different user
    ] {
        let mut c = live(&a, scripted(vec![(USER, Ok(bytes))])).await;
        assert_eq!(c.command(command(&ticket, 7)).await, Err(Failure::Denied));
    }
    let mut c = live(
        &a,
        scripted(vec![
            (USER, Ok(destination(|_| {}))),
            (USER, Ok(documents::full(true))),
        ]),
    )
    .await;
    assert_eq!(c.command(command(&ticket, 7)).await, Err(Failure::Denied));
    drop(c);
    for failure in [Failure::Changed, Failure::Denied] {
        let mut row = text(11);
        if failure == Failure::Denied {
            row.reply_to = Some(t::MessageReplyHeader::from_bytes(&[0; 4]).unwrap().into());
        } else {
            row.message.push('!');
        }
        let mut c = live(
            &a,
            scripted(vec![
                (USER, Ok(destination(|_| {}))),
                (USER, Ok(documents::full(false))),
                (ROWS, Ok(shot::batch(vec![row]))),
            ]),
        )
        .await;
        assert_eq!(c.command(command(&ticket, 7)).await, Err(failure));
    }
}

#[tokio::test]
async fn forward_stops_before_writing_on_cancel_and_scopes_stale_failures() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let ticket = Arc::new(());
    let mut c = live(&a, scripted(vec![])).await;
    for to in [0, -4, 6] {
        assert_eq!(c.command(command(&ticket, to)).await, Err(Failure::Input));
    }
    assert_eq!(c.command(command(&ticket, 5)).await, Err(Failure::Denied));
    let cancelled = command(&Arc::new(()), 7);
    assert_eq!(c.command(cancelled).await, Err(Failure::Stale));
    c.process(Input::Stale(command(&ticket, 7).failure_scope()))
        .await
        .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Forwarded {
            request: 91,
            result: Err(Failure::Stale)
        })
    ));
    drop(c);
    let cmd = command(&ticket, 7);
    let pending = RefCell::new(Some(ticket));
    let reads = scripted(vec![
        (USER, Ok(destination(|_| {}))),
        (USER, Ok(documents::full(false))),
        (ROWS, Ok(shot::batch(vec![text(11)]))),
    ]);
    let mut c = live(
        &a,
        Box::new(move |bytes| {
            if u32::from_le_bytes(bytes[..4].try_into().unwrap()) == ROWS {
                pending.borrow_mut().take();
            }
            reads(bytes)
        }),
    )
    .await;
    assert_eq!(c.command(cmd).await, Err(Failure::Stale));
    assert!(events.try_recv().is_err());
}

#[tokio::test(start_paused = true)]
async fn slow_checks_stop_before_the_message_and_keep_the_connection() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let answer = |call: Vec<u8>| match u32::from_le_bytes(call[..4].try_into().unwrap()) {
        USER => {
            let get = f::users::GetFullUser::from_boxed_bytes(&call).unwrap();
            let source = matches!(get.id, e::InputUser::User(u) if u.user_id == 6);
            Ok(if source {
                documents::full(false)
            } else {
                destination(|_| ())
            })
        }
        ROWS => Ok(shot::batch(vec![text(11)])),
        _ => panic!("the message left"),
    };
    let mut c = live(&a, Box::new(answer)).await;
    let consent = Arc::new(());
    c.wire.delay = Duration::from_secs(5);
    assert_eq!(c.command(command(&consent, 7)).await, Err(Failure::Slow));
}
