// SPDX-License-Identifier: GPL-3.0-or-later
//! Exercise the real submission and polling paths with a local actor. Every
//! transport is a fixture and an unexpected RPC fails the test.
use super::*;
use tokio::sync::oneshot;

pub(super) fn handle(
    actor: &Account,
    events: mpsc::Receiver<Event>,
) -> (Telegram, mpsc::Receiver<Dispatch>) {
    let (commands, rx) = mpsc::channel(2);
    let client = Telegram {
        scope: Scope {
            account: actor.id,
            generation: 3,
        },
        commands,
        observed: 0,
        history_seen: 0,
        login: actor.login.clone(),
        shown: actor.shown.clone(),
        reaction_view: actor.reaction_view.clone(),
        moderation_view: actor.moderation_view.clone(),
        wanted: Default::default(),
        link: actor.link.clone(),
        closed: Default::default(),
        clock: Default::default(),
        cancelling: std::sync::atomic::AtomicUsize::new(0),
        events,
        stop: None,
        worker: None,
    };
    (client, rx)
}

async fn next(client: &mut Telegram) -> Event {
    loop {
        if let Some(event) = client.poll_scoped(client.scope()).unwrap() {
            return event;
        }
        tokio::task::yield_now().await;
    }
}

async fn expect_auth(client: &mut Telegram, expected: Auth) {
    assert!(matches!(next(client).await, Event::Auth(actual) if actual == expected));
}

async fn exercise(actor: impl Future<Output = Result<(), Failure>>, ui: impl Future<Output = ()>) {
    let (result, ()) =
        tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(actor, ui) })
            .await
            .expect("worker did not complete cancellation");
    result.unwrap();
}

#[tokio::test]
async fn stalled_login_is_interrupted_despite_a_full_queue_and_retry_is_explicit() {
    for command in [Command::LoginQr, Command::RequestCode("00000".into())] {
        let vault = Arc::new(TestVault::default());
        let (actor, events) = account(vault.clone());
        let (mut client, commands) = handle(&actor, events);
        let (started, invoked) = oneshot::channel();
        let mut started = Some(started);
        let worker = actor.run_with_transport(commands, move |session, _, _| {
            if let Some(started) = started.take() {
                Wire::fixture_pending(session, started)
            } else {
                Wire::fixture_active(session, scripted(vec![]))
            }
        });
        let ui = async move {
            let scope = client.scope();
            expect_auth(&mut client, Auth::Offline).await;
            client.submit(scope, Command::Connect).unwrap();
            expect_auth(&mut client, Auth::Login).await;
            client.submit(scope, command).unwrap();
            invoked.await.unwrap();
            client.submit(scope, Command::Connect).unwrap();
            client.submit(scope, Command::LoginQr).unwrap();
            assert_eq!(client.submit(scope, Command::LoginQr), Err(Failure::Busy));
            for stale in [
                Scope {
                    generation: 4,
                    ..scope
                },
                Scope {
                    account: AccountId(9),
                    ..scope
                },
            ] {
                assert_eq!(
                    client.submit(stale, Command::CancelLogin),
                    Err(Failure::Stale)
                );
            }
            client.submit(scope, Command::CancelLogin).unwrap();
            assert_eq!(client.submit(scope, Command::Connect), Err(Failure::Stale));
            expect_auth(&mut client, Auth::Offline).await;
            assert!(matches!(
                next(&mut client).await,
                Event::Failed(Failure::LoginUnconfirmed)
            ));
            assert!(vault.records.lock().unwrap().is_empty());
            client.submit(scope, Command::Connect).unwrap();
            expect_auth(&mut client, Auth::Login).await;
            // A queued request which never started cannot have opened a session.
            client.submit(scope, Command::LoginQr).unwrap();
            client.submit(scope, Command::CancelLogin).unwrap();
            expect_auth(&mut client, Auth::Offline).await;
            assert!(client.poll().unwrap().is_none());
        };
        exercise(worker, ui).await;
    }
}

#[tokio::test]
async fn cancellation_hides_a_queued_qr_image_even_after_an_older_offline_event() {
    let (actor, events) = account(Arc::new(TestVault::default()));
    let (mut client, commands) = handle(&actor, events);
    let worker = actor.run_with_transport(commands, |session, _, _| {
        let token = e::auth::LoginToken::Token(t::auth::LoginToken {
            expires: SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i32
                + 45,
            token: vec![0; 32],
        });
        Wire::fixture_active(
            session,
            scripted(vec![(
                f::auth::ExportLoginToken::CONSTRUCTOR_ID,
                Ok(token.to_bytes()),
            )]),
        )
    });
    let ui = async move {
        let scope = client.scope();
        client.submit(scope, Command::Connect).unwrap();
        client.submit(scope, Command::LoginQr).unwrap();
        // Leave the initial Offline, Login, Qr and image unconsumed. Only
        // the Offline caused by this cancellation may release the filter.
        while client.events.len() < 4 {
            tokio::task::yield_now().await;
        }
        client.submit(scope, Command::CancelLogin).unwrap();
        assert!(client.poll().unwrap().is_none());
        expect_auth(&mut client, Auth::Offline).await;
        assert!(matches!(
            next(&mut client).await,
            Event::Failed(Failure::LoginUnconfirmed)
        ));
    };
    exercise(worker, ui).await;
}

#[tokio::test]
async fn flood_wait_during_request_cancel_code_or_verification_survives_reconnect() {
    // With a full disk only the worker remembers the wait.
    for (limited_rpc, full) in [
        f::auth::SendCode::CONSTRUCTOR_ID,
        f::auth::CancelCode::CONSTRUCTOR_ID,
        f::users::GetUsers::CONSTRUCTOR_ID,
    ]
    .into_iter()
    .flat_map(|rpc| [(rpc, false), (rpc, true)])
    {
        let during_cancel_code = limited_rpc == f::auth::CancelCode::CONSTRUCTOR_ID;
        let vault = Arc::new(TestVault::default());
        let (actor, events) = account(vault.clone());
        let (mut client, commands) = handle(&actor, events);
        let login = actor.login.clone();
        let disk = vault.clone();
        let mut opened = false;
        let worker = actor.run_with_transport(commands, move |session, _, _| {
            assert!(!opened, "reconnected while rate limited");
            opened = true;
            let (login, disk) = (login.clone(), disk.clone());
            Wire::fixture_active(
                session,
                Box::new(move |bytes| {
                    let id = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                    if id != limited_rpc {
                        assert_eq!(id, f::auth::SendCode::CONSTRUCTOR_ID);
                        if during_cancel_code {
                            return Ok(sent_code().to_bytes());
                        }
                        let accepted = e::auth::SentCode::Success(t::auth::SentCodeSuccess {
                            authorization: t::auth::Authorization {
                                setup_password_required: false,
                                otherwise_relogin_days: None,
                                tmp_sessions: None,
                                future_auth_token: None,
                                user: user(5, true),
                            }
                            .into(),
                        });
                        return Ok(accepted.to_bytes());
                    }
                    disk.reject.store(full, Ordering::Relaxed);
                    if !during_cancel_code {
                        login.cancel().unwrap();
                    }
                    Err(RpcFailure::Other(Failure::FloodWait(120)))
                }),
            )
        });
        let ui = async move {
            let scope = client.scope();
            expect_auth(&mut client, Auth::Offline).await;
            client.submit(scope, Command::Connect).unwrap();
            expect_auth(&mut client, Auth::Login).await;
            client
                .submit(scope, Command::RequestCode("00000".into()))
                .unwrap();
            if during_cancel_code {
                expect_auth(&mut client, Auth::Code).await;
                client.submit(scope, Command::CancelLogin).unwrap();
            }
            expect_auth(&mut client, Auth::Offline).await;
            let notice = next(&mut client).await;
            if limited_rpc == f::users::GetUsers::CONSTRUCTOR_ID {
                assert!(matches!(
                    notice,
                    Event::LoginFailed(Failure::FloodWait(120))
                ));
            } else {
                assert!(matches!(notice, Event::Failed(Failure::FloodWait(120))));
            }
            client.submit(scope, Command::Connect).unwrap();
            assert!(matches!(
                next(&mut client).await,
                Event::Failed(Failure::FloodWait(1..=120))
            ));
            assert!(
                vault
                    .load(scope.account, Record::Session)
                    .unwrap()
                    .is_none()
            );
        };
        exercise(worker, ui).await;
    }
}

#[tokio::test]
async fn cancellation_before_a_redirect_or_password_reply_prevents_follow_up() {
    let redirect = e::auth::LoginToken::MigrateTo(t::auth::LoginTokenMigrateTo {
        dc_id: 1,
        token: vec![0; 32],
    });
    let password = e::account::Password::Password(t::account::Password {
        has_recovery: false,
        has_secure_values: false,
        has_password: false,
        current_algo: None,
        srp_b: None,
        srp_id: None,
        hint: None,
        email_unconfirmed_pattern: None,
        new_algo: e::PasswordKdfAlgo::Unknown,
        new_secure_algo: e::SecurePasswordKdfAlgo::Unknown,
        secure_random: vec![],
        pending_reset_date: None,
        login_email_pattern: None,
    });
    for (auth, command, id, reply) in [
        (
            Auth::Login,
            Command::RequestCode("00000".into()),
            f::auth::SendCode::CONSTRUCTOR_ID,
            Err(RpcFailure::Migrate(1)),
        ),
        (
            Auth::Login,
            Command::LoginQr,
            f::auth::ExportLoginToken::CONSTRUCTOR_ID,
            Ok(redirect.to_bytes()),
        ),
        (
            Auth::Password,
            Command::SubmitPassword("fixture".into()),
            f::account::GetPassword::CONSTRUCTOR_ID,
            Ok(password.to_bytes()),
        ),
    ] {
        let vault = Arc::new(TestVault::default());
        let (actor, mut events) = account(vault.clone());
        let gate = actor.login.clone();
        let reply = RefCell::new(Some(reply));
        let mut c = actor
            .connect(|session, _, _| {
                Wire::fixture(
                    session,
                    Box::new(move |bytes| {
                        assert_eq!(u32::from_le_bytes(bytes[..4].try_into().unwrap()), id);
                        gate.cancel().unwrap();
                        reply.take().expect("follow-up request after cancellation")
                    }),
                )
            })
            .await
            .unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Login))));
        c.auth = auth;
        c.wire.session.set_home_dc_id(2).await.unwrap();
        assert_eq!(c.command(command).await, Err(Failure::Stale));
        assert_eq!(c.wire.session.home_dc_id().unwrap(), 2);
        assert!(vault.records.lock().unwrap().is_empty());
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn cancellation_during_verification_cannot_replace_the_session_or_outbox() {
    for last_rpc in [
        f::users::GetUsers::CONSTRUCTOR_ID,
        f::updates::GetState::CONSTRUCTOR_ID,
    ] {
        let vault = Arc::new(TestVault::default());
        let (actor, events) = account(vault.clone());
        let (client, mut commands) = handle(&actor, events);
        let mut old = authorized_fixture(&actor, scripted(vec![])).await;
        old.outbox
            .stage(
                PeerId(6),
                "queued".into(),
                None,
                SendOptions::default(),
                None,
            )
            .unwrap();
        drop(old);
        vault
            .commit(AccountId(3), Record::Owner, &7_i64.to_le_bytes())
            .unwrap();
        let before = vault.records.lock().unwrap().clone();
        let gate = actor.login.clone();
        let mut c = actor
            .open(true, |session, _, _| {
                let script = Box::new(move |bytes: Vec<u8>| {
                    let id = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                    if id == last_rpc {
                        gate.cancel().unwrap();
                    }
                    match id {
                        f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                        f::updates::GetState::CONSTRUCTOR_ID if id == last_rpc => {
                            Ok(e::updates::State::State(state()).to_bytes())
                        }
                        _ => panic!("unexpected RPC after cancellation"),
                    }
                });
                Wire::fixture(session, script)
            })
            .await
            .unwrap();
        synthetic_dc(&c).await;
        assert_eq!(c.authorize(Proof::Password).await, Err(Failure::Stale));
        assert_eq!(c.auth, Auth::Login);
        actor
            .cancel_login(c, &mut commands, true, None)
            .await
            .unwrap();
        assert_eq!(*vault.records.lock().unwrap(), before);
        assert_eq!(client.events.len(), 3);
    }
}

#[tokio::test]
async fn a_late_cancel_never_closes_a_successful_login_or_another_worker() {
    let vault = Arc::new(TestVault::default());
    let (actor, events) = account(vault.clone());
    let (mut client, _commands) = handle(&actor, events);
    let mut c = actor
        .connect(|session, _, _| {
            Wire::fixture(
                session,
                scripted(vec![
                    (
                        f::users::GetUsers::CONSTRUCTOR_ID,
                        Ok(vec![user(5, true)].to_bytes()),
                    ),
                    (
                        f::updates::GetState::CONSTRUCTOR_ID,
                        Ok(e::updates::State::State(state()).to_bytes()),
                    ),
                ]),
            )
        })
        .await
        .unwrap();
    synthetic_dc(&c).await;
    c.authorize(Proof::SignedIn(5)).await.unwrap();
    let saved = vault.records.lock().unwrap().clone();
    assert_eq!(
        client.submit(client.scope(), Command::CancelLogin),
        Err(Failure::State)
    );
    let unrelated = LoginControl::new();
    unrelated.begin();
    unrelated.cancel().unwrap();
    assert!(!actor.login.cancelled());
    assert!(matches!(client.poll(), Ok(Some(Event::Auth(Auth::Login)))));
    assert!(matches!(
        client.poll(),
        Ok(Some(Event::Auth(Auth::Authorized)))
    ));
    assert!(client.poll().unwrap().is_none());
    assert_eq!(c.auth, Auth::Authorized);
    assert_eq!(*vault.records.lock().unwrap(), saved);
}

#[tokio::test]
async fn shutdown_or_drop_during_a_ready_login_reply_prevents_publication() {
    for shutdown in [false, true] {
        let vault = Arc::new(TestVault::default());
        let (actor, events) = account(vault.clone());
        let (mut client, _commands) = handle(&actor, events);
        let (stop, mut stopped) = oneshot::channel();
        client.stop = Some(stop);
        let client = RefCell::new(Some(client));
        let mut connection = actor
            .connect(|session, _, _| {
                Wire::fixture(
                    session,
                    Box::new(move |bytes| {
                        match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
                            f::users::GetUsers::CONSTRUCTOR_ID => {
                                Ok(vec![user(5, true)].to_bytes())
                            }
                            f::updates::GetState::CONSTRUCTOR_ID => {
                                // The worker cannot poll its stop receiver until
                                // this reply and the rest of authorize() yield.
                                let mut handle = client.take().unwrap();
                                if shutdown {
                                    handle.worker = Some(std::thread::spawn(|| Ok(())));
                                    handle.shutdown().unwrap();
                                } else {
                                    drop(handle);
                                }
                                Ok(e::updates::State::State(state()).to_bytes())
                            }
                            _ => panic!("unexpected RPC"),
                        }
                    }),
                )
            })
            .await
            .unwrap();
        synthetic_dc(&connection).await;
        assert_eq!(
            connection.authorize(Proof::SignedIn(5)).await,
            Err(Failure::Stale)
        );
        assert_eq!(stopped.try_recv(), Ok(()));
        assert_eq!(connection.auth, Auth::Login);
        assert!(vault.records.lock().unwrap().is_empty());
    }
}
mod reconnect;

/// Telegram demands a wait at the sign-in, and the disk is full.
#[tokio::test]
async fn a_wait_at_the_sign_in_is_kept_on_a_full_disk() {
    for full in [false, true] {
        let vault = Arc::new(TestVault::default());
        let (actor, events) = account(vault.clone());
        let (mut client, commands) = handle(&actor, events);
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = asked.clone();
        let worker = actor.run_with_transport(commands, move |session, _, _| {
            let count = count.clone();
            Wire::fixture_active(
                session,
                Box::new(move |bytes| {
                    let id = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                    assert_eq!(id, f::auth::SendCode::CONSTRUCTOR_ID);
                    count.fetch_add(1, Ordering::Relaxed);
                    Err(RpcFailure::Other(Failure::FloodWait(3600)))
                }),
            )
        });
        let seen = asked.clone();
        let ui = async move {
            let scope = client.scope();
            expect_auth(&mut client, Auth::Offline).await;
            for attempt in 0..3 {
                let _ = client.submit(scope, Command::Connect);
                for _ in 0..200 {
                    tokio::task::yield_now().await;
                }
                if attempt == 0 {
                    vault.reject.store(full, Ordering::Relaxed);
                }
                let _ = client.submit(scope, Command::RequestCode("00000".into()));
                for _ in 0..200 {
                    tokio::task::yield_now().await;
                }
                let mut waits = 0;
                while let Ok(Some(event)) = client.poll_scoped(scope) {
                    waits += u32::from(matches!(event, Event::Failed(Failure::FloodWait(_))));
                }
                assert!(waits > 0, "full disk {full}, attempt {attempt}");
            }
        };
        exercise(worker, ui).await;
        assert_eq!(seen.load(Ordering::Relaxed), 1, "full disk {full}");
    }
}
