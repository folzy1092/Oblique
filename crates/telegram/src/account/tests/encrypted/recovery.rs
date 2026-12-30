// SPDX-License-Identifier: GPL-3.0-or-later
//! Only simulated replies. Never deserialize or print a session in the test.
use super::*;

fn confirmation(slot: u64) -> Script {
    let mut updated = state();
    updated.pts = 23;
    scripted(vec![
        (f::users::GetUsers::CONSTRUCTOR_ID, Ok(own_user(slot))),
        (
            f::updates::GetState::CONSTRUCTOR_ID,
            Ok(e::updates::State::State(updated).to_bytes()),
        ),
    ])
}

// Verify the stored update cursor through the same restore path used at
// startup. No new user, login, implicit send or logout is expected.
async fn cursor(store: &Arc<Store>, slot: u64) -> i32 {
    let (actor, _events) = client(store, slot);
    let live = actor
        .connect(|session, _, _| {
            Wire::fixture(
                session,
                scripted(vec![(
                    f::users::GetUsers::CONSTRUCTOR_ID,
                    Ok(own_user(slot)),
                )]),
            )
        })
        .await
        .unwrap();
    live.wire.session.updates_state().await.unwrap().pts
}

pub(super) async fn same_owner(store: &Arc<Store>, slot: u64, pending: i64) {
    let (actor, mut events) = client(store, slot);
    // Confirming a new login is not enough to replace any stored data.
    let mut cancelled = actor
        .open(true, |session, _, _| {
            Wire::fixture(session, scripted(vec![]))
        })
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Login))));
    assert!(cancelled.wire.session.owner().unwrap().is_none());
    cancelled.flush().await.unwrap();
    drop(cancelled);

    // A correctly formed authorization for the wrong user must be rejected.
    let mut wrong = actor
        .open(true, |session, _, _| {
            Wire::fixture(session, confirmation(8))
        })
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Login))));
    synthetic_dc(&wrong).await;
    assert_eq!(
        wrong.authorize(Proof::SignedIn(1008)).await,
        Err(Failure::Identity)
    );
    assert!(events.try_recv().is_err());
    drop(wrong);
    // Verify the previously stored cursor locally. No server acceptance of
    // the old, rejected authorization is simulated here.
    let stored = AccountSession::open(actor.vault.as_ref(), actor.id, 1).unwrap();
    assert_eq!(stored.updates_state().await.unwrap().pts, state().pts);
    drop(stored);

    let mut fresh = actor
        .open(true, |session, _, _| {
            Wire::fixture(session, confirmation(slot))
        })
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Login))));
    synthetic_dc(&fresh).await;
    fresh
        .authorize(Proof::SignedIn(1000 + slot as i64))
        .await
        .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Auth(Auth::Authorized))
    ));
    assert!(
        matches!(events.try_recv(),Ok(Event::Pending {random_id, request: None, ..}) if random_id == pending)
    );
    assert!(events.try_recv().is_err());
    drop(fresh);
    drop(actor);
    assert_eq!(cursor(store, slot).await, 23);
}

#[tokio::test]
async fn worker_requires_a_rejected_restore_and_explicit_confirmation_for_each_attempt() {
    let vault = Arc::new(TestVault::default());
    let (actor, mut events) = account(vault.clone());
    drop(authorized_fixture(&actor, scripted(vec![])).await);
    let attempt = actor.login.clone();
    let (commands, incoming) = mpsc::channel(8);
    let mut calls = 0;
    let run = actor.run_with_transport(incoming, |session, _, _| {
        calls += 1;
        let script = match calls {
            1 | 2 => scripted(vec![(
                f::users::GetUsers::CONSTRUCTOR_ID,
                Err(RpcFailure::Other(if calls == 1 {
                    Failure::ConflictingSession
                } else {
                    Failure::Revoked
                })),
            )]),
            3 => scripted(vec![]),
            _ => panic!("unexpected connection"),
        };
        Wire::fixture_active(session, script)
    });
    let exercise = async move {
        assert!(matches!(
            events.recv().await,
            Some(Event::Auth(Auth::Offline))
        ));
        commands
            .send(disconnected(Command::Reauthorize))
            .await
            .unwrap();
        assert!(matches!(
            events.recv().await,
            Some(Event::Failed(Failure::State))
        ));
        commands.send(disconnected(Command::Connect)).await.unwrap();
        assert!(matches!(
            events.recv().await,
            Some(Event::Failed(Failure::ConflictingSession))
        ));
        commands
            .send(disconnected(Command::Reauthorize))
            .await
            .unwrap();
        assert!(matches!(
            events.recv().await,
            Some(Event::Failed(Failure::State))
        ));
        commands.send(disconnected(Command::Connect)).await.unwrap();
        assert!(matches!(
            events.recv().await,
            Some(Event::Auth(Auth::RestoreRejected))
        ));
        assert!(matches!(
            events.recv().await,
            Some(Event::Failed(Failure::Revoked))
        ));
        commands
            .send(disconnected(Command::Reauthorize))
            .await
            .unwrap();
        assert!(matches!(
            events.recv().await,
            Some(Event::Auth(Auth::Offline))
        ));
        assert!(matches!(
            events.recv().await,
            Some(Event::Auth(Auth::Login))
        ));
        attempt.cancel().unwrap();
        assert!(matches!(
            events.recv().await,
            Some(Event::Auth(Auth::Offline))
        ));
        commands
            .send(disconnected(Command::Reauthorize))
            .await
            .unwrap();
        assert!(matches!(
            events.recv().await,
            Some(Event::Failed(Failure::State))
        ));
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        let (result, ()) = tokio::join!(run, exercise);
        result.unwrap();
    })
    .await
    .unwrap();
    assert_eq!(calls, 3);
    assert!(vault.verify_owner(AccountId(2), Some(5)).unwrap());
}

#[tokio::test]
async fn abandoning_a_pending_restore_preserves_the_bound_local_session() {
    let vault = Arc::new(TestVault::default());
    let (actor, mut events) = account(vault.clone());
    drop(authorized_fixture(&actor, scripted(vec![])).await);
    let scope = actor.id;
    let login = actor.login.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    {
        let work = actor.connect(|session, _, _| Wire::fixture_pending(session, tx));
        tokio::select! {
            _ = work => panic!("stalled restore was reported as complete"),
            ready = rx => ready.unwrap(),
            _ = tokio::time::sleep(Duration::from_secs(3)) => panic!("self verification not started"),
        }
    }
    assert_eq!(login.cancel(), Err(Failure::State));
    assert!(events.try_recv().is_err());
    assert!(vault.verify_owner(scope, Some(5)).unwrap());
    let live = actor
        .connect(|session, _, _| {
            Wire::fixture(
                session,
                scripted(vec![(
                    f::users::GetUsers::CONSTRUCTOR_ID,
                    Ok(vec![user(5, true)].to_bytes()),
                )]),
            )
        })
        .await
        .unwrap();
    assert_eq!(live.auth, Auth::Authorized);
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Auth(Auth::Authorized))
    ));
}

#[tokio::test]
async fn new_slot_cannot_replace_a_nonexistent_session() {
    let (worker, mut events) = account(Arc::new(TestVault::default()));
    assert!(matches!(
        worker
            .open(true, |_, _, _| panic!("unexpected transport"))
            .await,
        Err(Failure::State)
    ));
    assert!(events.try_recv().is_err());
}
