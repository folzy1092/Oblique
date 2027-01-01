// SPDX-License-Identifier: GPL-3.0-or-later
//! Public worker entry point with real encrypted synthetic profile storage.
//! All commands are deliberately offline: a failing fixture cannot initiate
//! network access or mutate any Telegram account.
use oblique_store::{Record, Store};
use oblique_telegram::{
    AccountId, Auth, Command, Credentials, Event, Failure, Network, PeerId, Scope, Telegram,
    VaultError,
};
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

const PASS: &[u8] = b"synthetic-worker-scope-phrase";
const FIRST: Scope = Scope {
    account: AccountId(1),
    generation: 7,
};
const SECOND: Scope = Scope {
    account: AccountId(2),
    generation: 7,
};
const REOPENED: Scope = Scope {
    account: AccountId(1),
    generation: 8,
};

fn worker(store: &Arc<Store>, scope: Scope) -> Result<(Telegram, mpsc::Receiver<()>), Failure> {
    let (wake, ready) = mpsc::channel();
    let client = Telegram::with_profile(
        scope,
        store.clone(),
        Credentials::new(1, "0".repeat(32)).unwrap(),
        Network::default(),
        Arc::new(move || {
            let _ = wake.send(());
        }),
    )?;
    Ok((client, ready))
}

fn await_wake(ready: &mpsc::Receiver<()>) {
    ready.recv_timeout(Duration::from_secs(10)).unwrap();
}

fn history(request: u64) -> Command {
    Command::History {
        peer: PeerId(42),
        request,
        before: None,
    }
}

fn expect_history_failure(client: &mut Telegram, scope: Scope, request: u64) {
    assert!(matches!(
        client.poll_scoped(scope).unwrap(),
        Some(Event::HistoryFailed {
            peer: PeerId(42),
            request: seen,
            error: Failure::Offline,
        }) if seen == request
    ));
    assert!(client.poll_scoped(scope).unwrap().is_none());
}

#[test]
fn concurrent_slots_and_generation_replacement_preserve_routes_and_exclusive_leases() {
    let temp = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let root = temp.path().canonicalize().unwrap().join("profile");
    #[cfg(not(unix))]
    let root = temp.path().join("profile");
    let store = Arc::new(Store::create(&root, PASS, b"synthetic").unwrap());
    // Distinct drafts at the same peer ID. Dormant workers must not clear
    // them on startup, rejection, or shutdown.
    let first_drafts = br#"{"42":"slot-one"}"#;
    let second_drafts = br#"{"42":"slot-two"}"#;
    store.write(Record::Drafts(1), first_drafts).unwrap();
    store.write(Record::Drafts(2), second_drafts).unwrap();

    let (mut first, first_ready) = worker(&store, FIRST).unwrap();
    let (mut second, second_ready) = worker(&store, SECOND).unwrap();
    assert_eq!(first.scope(), FIRST);
    assert_eq!(second.scope(), SECOND);
    assert!(matches!(
        worker(&store, REOPENED),
        Err(Failure::Vault(VaultError::Unavailable))
    ));
    assert!(store.lease(2).is_err());

    // Establish the output is already queued before probing a wrong scope.
    await_wake(&first_ready);
    await_wake(&second_ready);
    assert!(matches!(first.poll_scoped(SECOND), Err(Failure::Stale)));
    assert!(matches!(first.poll_scoped(REOPENED), Err(Failure::Stale)));
    assert!(matches!(
        first.poll_scoped(FIRST).unwrap(),
        Some(Event::Auth(Auth::Offline))
    ));
    assert!(matches!(second.poll_scoped(FIRST), Err(Failure::Stale)));
    assert!(matches!(
        second.poll_scoped(SECOND).unwrap(),
        Some(Event::Auth(Auth::Offline))
    ));

    // Both use the same peer with distinct correlation tokens. Reject stale
    // commands even when the generation number or account slot alone matches.
    assert_eq!(first.submit(SECOND, history(90)), Err(Failure::Stale));
    assert_eq!(first.submit(REOPENED, history(91)), Err(Failure::Stale));
    assert_eq!(second.submit(FIRST, history(92)), Err(Failure::Stale));
    first.submit(FIRST, history(1)).unwrap();
    second.submit(SECOND, history(2)).unwrap();
    await_wake(&first_ready);
    await_wake(&second_ready);
    assert!(matches!(first.poll_scoped(SECOND), Err(Failure::Stale)));
    assert!(matches!(second.poll_scoped(FIRST), Err(Failure::Stale)));
    expect_history_failure(&mut first, FIRST, 1);
    expect_history_failure(&mut second, SECOND, 2);

    // Leave an event queued on the retiring worker. It cannot reach the
    // replacement worker (even with the same peer and request number).
    first.submit(FIRST, history(3)).unwrap();
    await_wake(&first_ready);
    first.shutdown().unwrap();
    assert!(store.lease(2).is_err());

    let (mut reopened, reopened_ready) = worker(&store, REOPENED).unwrap();
    await_wake(&reopened_ready);
    assert!(matches!(reopened.poll_scoped(FIRST), Err(Failure::Stale)));
    assert!(matches!(
        reopened.poll_scoped(REOPENED).unwrap(),
        Some(Event::Auth(Auth::Offline))
    ));
    assert!(reopened.poll_scoped(REOPENED).unwrap().is_none());
    assert_eq!(reopened.submit(FIRST, history(93)), Err(Failure::Stale));
    reopened.submit(REOPENED, history(3)).unwrap();
    second.submit(SECOND, history(4)).unwrap();
    await_wake(&reopened_ready);
    await_wake(&second_ready);
    expect_history_failure(&mut reopened, REOPENED, 3);
    expect_history_failure(&mut second, SECOND, 4);

    reopened.shutdown().unwrap();
    second.shutdown().unwrap();
    for (slot, expected) in [(1, first_drafts.as_slice()), (2, second_drafts.as_slice())] {
        assert!(store.lease(slot).is_ok());
        assert_eq!(
            store
                .read(Record::Drafts(slot))
                .unwrap()
                .unwrap()
                .as_slice(),
            expected
        );
        for record in [
            Record::Session(slot),
            Record::Owner(slot),
            Record::Outbox(slot),
        ] {
            assert!(store.read(record).unwrap().is_none());
        }
    }
}
