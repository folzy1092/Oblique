// SPDX-License-Identifier: GPL-3.0-or-later
//! No live endpoint is constructed, even if local validation regresses.
use super::*;

async fn rejected_before_transport(account: &Account) -> Failure {
    match account
        .connect(|_, _, _| panic!("transport started before local checks passed"))
        .await
    {
        Ok(_) => panic!("invalid profile admitted"),
        Err(failure) => failure,
    }
}

#[tokio::test]
async fn orphan_mismatch_duplicate_and_damaged_owners_cannot_start_transport() {
    let vault = Arc::new(TestVault::default());
    let (worker, mut events) = account(vault.clone());
    drop(authorized_fixture(&worker, scripted(vec![])).await);
    for (owner, error) in [
        (None, Failure::Vault(VaultError::Corrupt)),
        (Some(vec![1; 7]), Failure::Vault(VaultError::Corrupt)),
        (Some(vec![0; 8]), Failure::Vault(VaultError::Corrupt)),
        (Some(9_i64.to_le_bytes().to_vec()), Failure::Identity),
    ] {
        vault.erase(worker.id, Record::Owner).unwrap();
        if let Some(value) = &owner {
            vault.commit(worker.id, Record::Owner, value).unwrap();
        }
        assert_eq!(rejected_before_transport(&worker).await, error);
        let saved = vault.load(worker.id, Record::Owner).unwrap();
        assert!(saved.as_deref() == owner.as_ref());
    }
    let expected = 5_i64.to_le_bytes();
    vault.commit(worker.id, Record::Owner, &expected).unwrap();
    // A pre-existing duplicate even outside the current UI roster matters.
    vault
        .commit(AccountId(100), Record::Owner, &expected)
        .unwrap();
    assert_eq!(rejected_before_transport(&worker).await, Failure::Identity);
    assert!(events.try_recv().is_err());
    assert_eq!(vault.records.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn mismatched_session_bad_state_and_outbox_are_rejected_before_transport() {
    let vault = Arc::new(TestVault::default());
    let (worker, mut events) = account(vault.clone());
    drop(authorized_fixture(&worker, scripted(vec![])).await);
    let original = vault.load(worker.id, Record::Session).unwrap().unwrap();
    let mut synthetic: serde_json::Value = serde_json::from_slice(&original).unwrap();
    for (field, wrong) in [
        ("/account", 7),
        ("/api_id", 2),
        ("/version", 2),
        ("/state/pts", 0),
        ("/owner", 9),
    ] {
        let saved = synthetic.pointer_mut(field).unwrap().take();
        *synthetic.pointer_mut(field).unwrap() = wrong.into();
        let invalid = serde_json::to_vec(&synthetic).unwrap();
        vault.commit(worker.id, Record::Session, &invalid).unwrap();
        assert_eq!(
            rejected_before_transport(&worker).await,
            Failure::Vault(VaultError::Corrupt)
        );
        *synthetic.pointer_mut(field).unwrap() = saved;
    }
    vault.commit(worker.id, Record::Session, &original).unwrap();
    vault.commit(worker.id, Record::Outbox, b"{").unwrap();
    assert_eq!(
        rejected_before_transport(&worker).await,
        Failure::Vault(VaultError::Corrupt)
    );
    vault.erase(worker.id, Record::Outbox).unwrap();
    let mut outbox = Outbox::open(vault, worker.id).unwrap();
    outbox.bind(Some(9)).unwrap();
    outbox
        .stage(
            PeerId(6),
            "synthetic".into(),
            None,
            SendOptions::default(),
            None,
        )
        .unwrap();
    assert_eq!(rejected_before_transport(&worker).await, Failure::Identity);
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn rejection_at_sign_in_never_publishes_a_session_or_replaces_an_owner() {
    for proof in [Proof::SignedIn(5), Proof::Password] {
        let vault = Arc::new(TestVault::default());
        let (worker, mut events) = account(vault.clone());
        let mut connection = worker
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
        assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Login))));
        synthetic_dc(&connection).await;
        // Another slot completes sign-in after preflight but before the
        // current slot's final authorization. The atomic claim must lose.
        assert_eq!(vault.publish_session(AccountId(7), 5, b"other"), Ok(true));
        assert_eq!(connection.authorize(proof).await, Err(Failure::Identity));
        assert_eq!(connection.auth, Auth::Login);
        assert!(events.try_recv().is_err());
        let records = vault.records.lock().unwrap();
        assert_eq!(records.len(), 2);
        assert!(records.contains_key(&(AccountId(7), Record::Owner)));
        assert!(records.contains_key(&(AccountId(7), Record::Session)));
    }
}

#[tokio::test]
async fn qr_success_must_match_the_independently_verified_self_user() {
    let vault = Arc::new(TestVault::default());
    let (worker, mut events) = account(vault.clone());
    let login = e::auth::LoginToken::Success(t::auth::LoginTokenSuccess {
        authorization: t::auth::Authorization {
            setup_password_required: false,
            otherwise_relogin_days: None,
            tmp_sessions: None,
            future_auth_token: None,
            user: user(5, true),
        }
        .into(),
    });
    let mut connection = worker
        .connect(|session, _, _| {
            Wire::fixture(
                session,
                scripted(vec![
                    (
                        f::auth::ExportLoginToken::CONSTRUCTOR_ID,
                        Ok(login.to_bytes()),
                    ),
                    (
                        f::users::GetUsers::CONSTRUCTOR_ID,
                        Ok(vec![user(7, true)].to_bytes()),
                    ),
                ]),
            )
        })
        .await
        .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Login))));
    synthetic_dc(&connection).await;
    assert_eq!(
        connection.command(Command::LoginQr).await,
        Err(Failure::Identity)
    );
    assert!(events.try_recv().is_err());
    assert!(vault.records.lock().unwrap().is_empty());
}
