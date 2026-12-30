// SPDX-License-Identifier: GPL-3.0-or-later
//! Exercise the native worker and actual encrypted storage together. The
//! transport only accepts scripted TL constructors. The synthetic authorizations
//! originate in Oblique before the settings import, never in the source.
use super::*;
use crate::vault::Lease;
use oblique_migration as migration;
use oblique_store::{LocalStatus, Record as Data, Store};

const ORDER: [u64; 7] = [1, 4, 2, 7, 6, 5, 3];
// The desktop's interrupted-import test consumes the same Settings fixture.
const PREFS: &[u8] = include_bytes!("../../../../../qa/seven-oblique.json");
const PASS: &[u8] = b"synthetic-local-phrase";
const PRESET: &[u8] =
    br##"{"format":"mawgram-preset-v1","settings":{"maw_accent_color":"#113355"}}"##;

fn client(store: &Arc<Store>, slot: u64) -> (Account, mpsc::Receiver<Event>) {
    let id = AccountId(slot);
    let vault = Arc::new(Lease::new(store.clone(), id).unwrap());
    let (send, events) = mpsc::channel(8);
    let account = Account::new(id, vault, credentials(), Network::default(), send);
    (account, events)
}

fn own_user(slot: u64) -> Vec<u8> {
    vec![user(1000 + slot as i64, true)].to_bytes()
}

async fn login_fixture(account: &Account, slot: u64, updates: t::updates::State) -> Connected<'_> {
    account
        .connect(|session, _, _| {
            Wire::fixture(
                session,
                scripted(vec![
                    (f::users::GetUsers::CONSTRUCTOR_ID, Ok(own_user(slot))),
                    (
                        f::updates::GetState::CONSTRUCTOR_ID,
                        Ok(e::updates::State::State(updates).to_bytes()),
                    ),
                ]),
            )
        })
        .await
        .unwrap()
}

async fn seed(store: &Arc<Store>, slot: u64) -> i64 {
    let (account, mut events) = client(store, slot);
    let mut connection = login_fixture(&account, slot, state()).await;
    assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Login))));
    // Start immediately after a simulated successful first sign-in to
    // Oblique, without a phone number, real account or external service.
    synthetic_dc(&connection).await;
    connection
        .authorize(Proof::SignedIn(1000 + slot as i64))
        .await
        .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Auth(Auth::Authorized))
    ));
    store
        .write(
            Data::Drafts(slot),
            format!(r#"{{"6":"draft-{slot}"}}"#).as_bytes(),
        )
        .unwrap();
    connection
        .outbox
        .stage(
            PeerId(6),
            format!("pending-{slot}"),
            None,
            SendOptions::default(),
            None,
        )
        .unwrap()
}

async fn verify(store: &Arc<Store>, pending: &[i64; 7], reject: Option<u64>) {
    assert_eq!(
        store.read(Data::Preferences).unwrap().unwrap().as_slice(),
        PREFS
    );
    assert_eq!(
        store.local_status(&ORDER).unwrap(),
        ORDER.map(|s| (s, LocalStatus::SessionRecord))
    );
    let mut resumed = 0;
    for (i, slot) in ORDER.into_iter().enumerate() {
        let (account, mut events) = client(store, slot);
        assert!(store.lease(slot).is_err());
        // Exactly one self-user check is required. Neither skipping the check
        // nor querying a different peer with the same constructor is valid.
        let checked = Rc::new(std::cell::Cell::new(false));
        let seen = checked.clone();
        let expected = f::users::GetUsers {
            id: vec![e::InputUser::UserSelf],
        }
        .to_bytes();
        let result = account
            .connect(|session, _, _| {
                Wire::fixture(
                    session,
                    Box::new(move |bytes| {
                        assert!(
                            bytes == expected && !seen.replace(true),
                            "unexpected restore RPC"
                        );
                        if reject == Some(slot) {
                            Err(RpcFailure::Other(Failure::Revoked))
                        } else {
                            Ok(own_user(slot))
                        }
                    }),
                )
            })
            .await;
        assert!(checked.get(), "missing restore RPC");
        if reject == Some(slot) {
            assert!(matches!(result, Err(Failure::Revoked)));
        } else {
            let live = result.unwrap();
            assert_eq!(live.auth, Auth::Authorized);
            assert!(matches!(
                events.try_recv(),
                Ok(Event::Auth(Auth::Authorized))
            ));
            assert!(
                matches!(events.try_recv(), Ok(Event::Pending { request: None, peer: PeerId(6), random_id, text, .. })
                if random_id == pending[i] && text == format!("pending-{slot}"))
            );
            resumed += 1;
        }
        assert!(events.try_recv().is_err());
        assert_eq!(
            store.read(Data::Drafts(slot)).unwrap().unwrap().as_slice(),
            format!(r#"{{"6":"draft-{slot}"}}"#).as_bytes()
        );
    }
    assert_eq!(resumed, 7 - usize::from(reject.is_some()));
}

#[tokio::test]
async fn seven_oblique_sessions_survive_settings_cancel_commit_restart_and_undo() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let base = dir.path().canonicalize().unwrap();
    #[cfg(not(unix))]
    let base = dir.path().to_path_buf();
    let root = base.join("oblique");
    let destination = root.join("import");
    let source = base.join("synthetic.mawpreset");
    std::fs::write(&source, PRESET).unwrap();
    let open = || Arc::new(Store::open(&root, PASS, false).unwrap());
    let store = Arc::new(Store::create(&root, PASS, PREFS).unwrap());
    let mut pending = [0; 7];
    for (i, slot) in ORDER.into_iter().enumerate() {
        pending[i] = seed(&store, slot).await;
    }
    drop(store);

    let cancel = AtomicBool::new(true);
    let plan = migration::preview_preset(&source)
        .unwrap()
        .review_against(None)
        .unwrap();
    assert_eq!(plan.summary().auth, migration::AuthStatus::Unsupported);
    assert_eq!(plan.summary().accounts, 0);
    assert_eq!(plan.summary().active, None);
    assert!(matches!(
        plan.commit(&destination, &cancel),
        Err(migration::Error::Cancelled)
    ));
    assert!(migration::reopen(&destination).unwrap().is_none());
    verify(&open(), &pending, None).await;

    cancel.store(false, Ordering::Release);
    let accepted = plan.commit(&destination, &cancel).unwrap();
    assert_eq!(accepted.accent(), [17, 51, 85]);
    // One rejection must not log out or overwrite any of the seven accounts.
    verify(&open(), &pending, Some(4)).await;
    cancel.store(true, Ordering::Release);
    assert!(matches!(
        migration::rollback_if(&destination, &accepted, &cancel),
        Err(migration::Error::Cancelled)
    ));
    assert_eq!(
        migration::reopen(&destination).unwrap().as_ref(),
        Some(&accepted)
    );
    verify(&open(), &pending, Some(4)).await;

    cancel.store(false, Ordering::Release);
    assert!(
        migration::rollback_if(&destination, &accepted, &cancel)
            .unwrap()
            .is_none()
    );
    assert!(migration::reopen(&destination).unwrap().is_none());
    verify(&open(), &pending, Some(4)).await;
    recovery::same_owner(&open(), 4, pending[1]).await;
    verify(&open(), &pending, None).await;
    assert_eq!(std::fs::read(source).unwrap(), PRESET);
}

#[tokio::test]
async fn invalid_first_session_or_lost_claim_never_reserves_a_slot() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let root = dir.path().canonicalize().unwrap().join("oblique");
    #[cfg(not(unix))]
    let root = dir.path().join("oblique");
    let store = Arc::new(Store::create(&root, PASS, PREFS).unwrap());
    let (worker, mut events) = client(&store, 2);
    // A positive pts alone is insufficient. Both fixtures fail full
    // checkpoint validation after the scripted identity check succeeds.
    for missing_dc in [true, false] {
        let mut updates = state();
        if !missing_dc {
            updates.qts = -1;
        }
        let mut login = login_fixture(&worker, 2, updates).await;
        assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Login))));
        if !missing_dc {
            synthetic_dc(&login).await;
        }
        assert_eq!(
            login.authorize(Proof::SignedIn(1002)).await,
            Err(Failure::Vault(VaultError::Corrupt))
        );
        assert_eq!(login.auth, Auth::Login);
        assert!(events.try_recv().is_err());
        assert!(store.vacant(2).unwrap());
    }

    // Both workers pass preflight. The first to finish owns the only
    // session for this synthetic user, even after a cold restart.
    let mut loser = login_fixture(&worker, 7, state()).await;
    assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Login))));
    synthetic_dc(&loser).await;
    seed(&store, 7).await;
    assert_eq!(
        loser.authorize(Proof::SignedIn(1007)).await,
        Err(Failure::Identity)
    );
    assert_eq!(loser.auth, Auth::Login);
    assert!(events.try_recv().is_err());
    drop(loser);
    drop(worker);
    drop(store);

    let reopened = Arc::new(Store::open(&root, PASS, false).unwrap());
    assert!(reopened.vacant(2).unwrap());
    assert!(reopened.lease(7).unwrap().verify_owner(Some(1007)).unwrap());
    // Subsequent, unrelated sign-in is still possible in the losing slot.
    seed(&reopened, 2).await;
    assert!(reopened.lease(2).unwrap().verify_owner(Some(1002)).unwrap());
}

mod drafts;
mod recovery;
