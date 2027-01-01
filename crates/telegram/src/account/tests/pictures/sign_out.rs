// SPDX-License-Identifier: GPL-3.0-or-later
//! What a sign-out leaves behind while pictures are loaded.
use super::*;

const LOG_OUT: u32 = f::auth::LogOut::CONSTRUCTOR_ID;

pub(super) fn left() -> Vec<u8> {
    let out = t::auth::LoggedOut {
        future_auth_token: None,
    };
    e::auth::LoggedOut::Out(out).to_bytes()
}

pub(super) fn records(vault: &TestVault) -> [bool; 2] {
    let records = vault.records.lock().unwrap();
    [Record::Session, Record::Outbox].map(|record| records.contains_key(&(AccountId(2), record)))
}

/// Until the account is offline, and what it has said about that.
pub(super) async fn leave(w: &mut Window) -> Option<Failure> {
    w.submit(Command::Logout);
    while !matches!(w.events.recv().await, Some(Event::Auth(Auth::Offline))) {}
    w.rest(60).await;
    let mut said = None;
    while let Ok(event) = w.events.try_recv() {
        if let Event::Failed(failure) = event {
            assert_eq!(said.replace(failure), None);
        }
    }
    said
}

/// The answer to a picture comes while the account signs out.
#[tokio::test(start_paused = true)]
async fn a_wait_which_comes_during_a_sign_out_brings_no_record_back() {
    let vault = Arc::new(TestVault::default());
    let answer = |call: &[u8]| match method(call) {
        LOG_OUT => (500, Ok(left())),
        _ => (100, Err(RpcFailure::Other(Failure::FloodWait(600)))),
    };
    let ui = async |w: &mut Window| {
        w.want(&[want(1, 1000)]);
        w.rest(0).await;
        assert_eq!(leave(w).await, None);
        assert_eq!(w.files().len(), 1);
    };
    start(&vault, answer, ui).await;
    assert_eq!(records(&vault), [false, false]);
}

#[tokio::test(start_paused = true)]
async fn a_record_which_cannot_be_erased_keeps_nothing_else() {
    for stuck in [Record::Session, Record::Outbox] {
        let vault = Arc::new(TestVault::default());
        let kept = vault.clone();
        *vault.stuck.lock().unwrap() = Some(stuck);
        let ui = async move |w: &mut Window| {
            let journal = br#"{"version":1,"account":2,"owner":5,"retry_until":0,"pending":[]}"#;
            kept.commit(AccountId(2), Record::Outbox, journal).unwrap();
            let failure = Failure::Vault(VaultError::Unavailable);
            assert_eq!(leave(w).await, Some(failure));
        };
        start(&vault, |_| (10, Ok(left())), ui).await;
        let expected = [Record::Session, Record::Outbox].map(|record| record == stuck);
        assert_eq!(records(&vault), expected);
    }
}

/// The person is still signed in, so the pictures go on.
#[tokio::test(start_paused = true)]
async fn a_sign_out_which_has_to_wait_stops_nothing() {
    let vault = Arc::new(TestVault::default());
    let answer = |call: &[u8]| match method(call) {
        LOG_OUT => (100, Err(RpcFailure::Other(Failure::FloodWait(60)))),
        _ => (1000, good(call, 1000)),
    };
    let ui = async |w: &mut Window| {
        w.want(&[want(1, 1000)]);
        w.rest(0).await;
        w.submit(Command::Logout);
        assert!(w.picture().await.1.is_ok());
        assert_eq!(w.count(LOG_OUT), 1);
    };
    start(&vault, answer, ui).await;
    assert_eq!(records(&vault), [true, true]);
}
