// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use std::cell::Cell;

#[tokio::test]
async fn send_from_the_previous_frame_cannot_cross_an_unpolled_restore() {
    let vault = Arc::new(TestVault::default());
    let (actor, events) = account(vault.clone());
    drop(authorized_fixture(&actor, scripted(vec![])).await);
    let (mut client, commands) = handle(&actor, events);
    let sent = Rc::new(Cell::new(None));
    let trace = sent.clone();
    let worker = actor.run_with_transport(commands, move |session, _, _| {
        let trace = trace.clone();
        Wire::fixture_active(
            session,
            Box::new(
                move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                    f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                    f::updates::GetDifference::CONSTRUCTOR_ID => {
                        Ok(e::updates::Difference::Empty(t::updates::DifferenceEmpty {
                            date: 6,
                            seq: 4,
                        })
                        .to_bytes())
                    }
                    f::messages::SendMessage::CONSTRUCTOR_ID => {
                        let send = f::messages::SendMessage::from_boxed_bytes(&bytes).unwrap();
                        assert_eq!(send.message, "current frame");
                        assert!(!send.silent && !send.no_webpage);
                        assert!(trace.replace(Some(send.random_id)).is_none());
                        Ok(e::Updates::UpdateShort(t::UpdateShort {
                            update: t::UpdateMessageId {
                                random_id: send.random_id,
                                id: 72,
                            }
                            .into(),
                            date: 7,
                        })
                        .to_bytes())
                    }
                    _ => panic!("unexpected RPC"),
                },
            ),
        )
    });
    let ui = async move {
        let scope = client.scope();
        let send = |request, text: &str, options| Command::Send {
            request,
            peer: PeerId(6),
            text: text.into(),
            reply_to: None,
            options,
            draft: None,
        };
        expect_auth(&mut client, Auth::Offline).await;
        client.submit(scope, Command::Connect).unwrap();
        expect_auth(&mut client, Auth::Authorized).await;
        client.submit(scope, Command::Disconnect).unwrap();
        client.submit(scope, Command::Connect).unwrap();
        // The worker has restored the same owner, but the UI still displays
        // the previous connection. Poll both events only after submission.
        while client.events.len() < 2 {
            tokio::task::yield_now().await;
        }
        let stale = SendOptions {
            silent: true,
            no_webpage: true,
            schedule_date: None,
        };
        client
            .submit(scope, send(41, "previous frame", stale))
            .unwrap();
        expect_auth(&mut client, Auth::Offline).await;
        expect_auth(&mut client, Auth::Authorized).await;
        assert!(matches!(
            next(&mut client).await,
            Event::SendFailed {
                request: 41,
                peer: PeerId(6),
                error: Failure::Stale,
            }
        ));
        assert!(sent.get().is_none());
        assert!(vault.load(scope.account, Record::Outbox).unwrap().is_none());
        assert!(client.poll().unwrap().is_none());

        client
            .submit(scope, send(42, "current frame", SendOptions::default()))
            .unwrap();
        let Event::Pending {
            request: Some(42),
            peer: PeerId(6),
            random_id,
            text,
            options,
        } = next(&mut client).await
        else {
            panic!("expected a new send intent");
        };
        assert_eq!(text, "current frame");
        assert_eq!(options, SendOptions::default());
        assert!(matches!(
            next(&mut client).await,
            Event::Sent {
                peer: PeerId(6),
                random_id: ack,
                id: MessageId(72),
            } if ack == random_id
        ));
        assert_eq!(sent.get(), Some(random_id));
    };
    exercise(worker, ui).await;
}

#[tokio::test]
async fn round2_second_send_is_rejected_when_the_first_times_out() {
    let vault = Arc::new(TestVault::default());
    let (actor, events) = account(vault.clone());
    drop(authorized_fixture(&actor, scripted(vec![])).await);
    let (mut client, commands) = handle(&actor, events);
    let worker = actor.run_with_transport(commands, move |session, _, _| {
        Wire::fixture_active(
            session,
            Box::new(
                move |bytes| match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                    f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                    f::updates::GetDifference::CONSTRUCTOR_ID => {
                        Ok(e::updates::Difference::Empty(t::updates::DifferenceEmpty {
                            date: 6,
                            seq: 4,
                        })
                        .to_bytes())
                    }
                    // What Wire returns after RPC_TIMEOUT on a dead network.
                    f::messages::SendMessage::CONSTRUCTOR_ID => {
                        Err(RpcFailure::Other(Failure::Timeout))
                    }
                    _ => panic!("unexpected RPC"),
                },
            ),
        )
    });
    let ui = async move {
        let scope = client.scope();
        let send = |request, text: &str| Command::Send {
            request,
            peer: PeerId(6),
            text: text.into(),
            reply_to: None,
            options: SendOptions::default(),
            draft: None,
        };
        expect_auth(&mut client, Auth::Offline).await;
        client.submit(scope, Command::Connect).unwrap();
        expect_auth(&mut client, Auth::Authorized).await;
        // Both are queued while the worker waits for the first RPC.
        client.submit(scope, send(1, "one")).unwrap();
        client.submit(scope, send(2, "two")).unwrap();
        let first = next(&mut client).await;
        assert!(matches!(
            first,
            Event::Pending {
                request: Some(1),
                ..
            }
        ));
        expect_auth(&mut client, Auth::Offline).await;
        assert!(matches!(
            next(&mut client).await,
            Event::SendFailed {
                request: 1,
                error: Failure::Timeout,
                ..
            }
        ));
        assert!(matches!(
            next(&mut client).await,
            Event::SendFailed {
                request: 2,
                error: Failure::Offline,
                ..
            }
        ));
        // Only the first message reached the durable journal.
        let journal = Outbox::open(vault.clone(), scope.account).unwrap();
        let texts: Vec<_> = journal.pending().iter().map(|i| i.text.clone()).collect();
        println!("journal {texts:?}");
        assert_eq!(texts, ["one"]);
    };
    exercise(worker, ui).await;
}
