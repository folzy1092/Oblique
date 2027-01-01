// SPDX-License-Identifier: GPL-3.0-or-later
//! What is remembered about another data centre for minutes and days. The loop
//! of the account does not bear a paused clock for so long, so this is `Guests`
//! alone.
use super::*;
use crate::guest::{Guests, Refusal};

struct Guest {
    guests: Guests,
    session: Arc<AccountSession>,
    courier: crate::wire::Courier,
    /// Of an answer from home, in milliseconds.
    delay: Rc<Cell<u64>>,
}

impl Guest {
    async fn new(vault: &Arc<TestVault>, town: &Arc<Town>) -> Self {
        let (a, _events) = account(vault.clone());
        drop(authorized_fixture(&a, scripted(vec![])).await);
        let session = AccountSession::open(vault.as_ref(), AccountId(2), 1).unwrap();
        let (session, home) = (Arc::new(session), town.clone());
        let delay = Rc::new(Cell::new(10));
        let pace = delay.clone();
        let answer = move |call: Vec<u8>| -> Reply {
            let (delay, answer) = match method(&call) {
                EXPORT => home.export(&call),
                _ => (pace.get(), good(&call, 1000)),
            };
            Box::pin(async move {
                sleep(Duration::from_millis(delay)).await;
                answer
            })
        };
        let wire = Wire::fixture_far(session.clone(), Box::new(answer), town.clone());
        let (guests, courier) = (Guests::new(vault.clone()), wire.courier());
        guests.attach(Some(courier.clone()));
        Self {
            guests,
            session,
            courier,
            delay,
        }
    }

    /// Seconds until the data centre can be asked again. None after an answer.
    async fn load(&self, dc: i32) -> Option<u64> {
        let request = request(1);
        let result = async {
            for _ in 0..2 {
                self.guests.enter(dc, &Cell::new(false)).await?;
                match self.guests.ask(dc, &request).await {
                    Err(Refusal::SignedOut) => (),
                    answer => return answer.map(drop),
                }
            }
            Err(Refusal::SignedOut)
        };
        if result.await.is_ok() {
            return None;
        }
        let shut = self.guests.shut(dc).expect("nothing keeps it from trying");
        assert!(!shut.demanded);
        Some((shut.until - Now::now()).as_secs_f64().round() as u64)
    }

    /// The person sees something new from home.
    async fn home(&self) {
        assert!(self.courier.ask(&request(2)).await.is_ok());
    }
}

fn request(id: i64) -> GetFile {
    let location = t::InputPhotoFileLocation {
        id,
        access_hash: 1,
        file_reference: vec![1],
        thumb_size: "x".into(),
    };
    GetFile {
        precise: false,
        cdn_supported: false,
        location: location.into(),
        offset: 0,
        limit: FIRST as i32,
    }
}

async fn pass(seconds: u64) {
    sleep(Duration::from_secs(seconds)).await;
}

/// Telegram would list each of them as a device, for all we know.
#[tokio::test(start_paused = true)]
async fn at_most_three_authorizations_are_made_in_a_day() {
    let town = Town::new(|_, did, _| (did == File).then(|| fails(Failure::Revoked)).flatten());
    let guest = Guest::new(&Default::default(), &town).await;
    // Once more at once, and then only after a pause.
    assert_eq!(guest.load(4).await, Some(600));
    assert_eq!(town.count(4, Import), 2);
    let begun = Now::now();
    let day = 24 * 3600;
    while begun.elapsed() < Duration::from_secs(2 * day - 60) {
        pass(guest.load(4).await.unwrap()).await;
    }
    assert_eq!((town.count(4, Import), town.count(4, Export)), (6, 6));
    // A new connection of the account does not count anew.
    guest.guests.attach(None);
    guest.guests.attach(Some(guest.courier.clone()));
    pass(guest.load(4).await.unwrap()).await;
    assert!(town.count(4, Import) <= 9);
}

/// The person wants each of them, in one run of the program.
#[tokio::test(start_paused = true)]
async fn a_sign_out_ends_the_count_of_authorizations() {
    let town = Town::new(|_, _, _| None);
    let guest = Guest::new(&Default::default(), &town).await;
    for login in 1..=5 {
        assert_eq!(guest.load(4).await, None);
        assert_eq!(town.count(4, Import), login);
        guest.guests.sign_out().await;
        // The next session begins without keys.
        guest.session.forget_key(4);
        guest.guests.attach(None);
        guest.guests.attach(Some(guest.courier.clone()));
    }
}

#[tokio::test(start_paused = true)]
async fn a_sign_out_forgets_refusals_but_no_demanded_wait() {
    for (step, failure, stays) in [
        (Import, Failure::Denied, false),
        (Export, Failure::FloodWait(600), true),
    ] {
        let town = Town::new(move |_, did, _| (did == step).then(|| fails(failure)).flatten());
        let guest = Guest::new(&Default::default(), &town).await;
        assert!(guest.guests.enter(4, &Cell::new(false)).await.is_err());
        assert!(guest.guests.shut(4).is_some());
        guest.guests.sign_out().await;
        assert_eq!(guest.guests.shut(4).is_some(), stays, "{step:?}");
    }
}

/// Another person must never be shown as this one, whatever Telegram says.
#[tokio::test(start_paused = true)]
async fn an_authorization_of_somebody_else_is_thrown_away() {
    let empty = |id| e::User::Empty(t::UserEmpty { id });
    let users = [(user(6, true), false), (empty(6), false), (empty(5), true)];
    for (user, good) in users {
        let vault = Arc::new(TestVault::default());
        let town = Town::new(|_, _, _| None);
        *town.user.lock().unwrap() = user;
        let guest = Guest::new(&vault, &town).await;
        for _ in 0..3 {
            let rest = guest.load(4).await;
            assert_eq!(rest.is_none(), good);
            assert!(rest.is_none_or(|rest| rest > 300 * 24 * 3600));
            pass(24 * 3600).await;
        }
        assert_eq!(town.count(4, Import), 1);
        assert_eq!(town.count(4, File), if good { 3 } else { 0 });
        let kept = AccountSession::open(vault.as_ref(), AccountId(2), 1).unwrap();
        for session in [&kept, guest.session.as_ref()] {
            assert_eq!(session.owner().unwrap(), Some(5));
            assert_eq!(session.has_key(4), good);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn somebody_who_would_have_to_sign_up_is_not_signed_in() {
    let town = Town::new(|_, did, _| {
        let new = t::auth::AuthorizationSignUpRequired {
            terms_of_service: None,
        };
        let new = e::auth::Authorization::SignUpRequired(new).to_bytes();
        (did == Import).then_some((10, Ok(new)))
    });
    let guest = Guest::new(&Default::default(), &town).await;
    assert!(guest.load(4).await > Some(300 * 24 * 3600));
    assert!(!guest.session.has_key(4));
    assert_eq!(town.did(4), [Open, Ping, Export, Import, Closed]);
}

#[tokio::test(start_paused = true)]
async fn a_silent_data_centre_is_asked_less_and_less() {
    let town = Town::new(|dc, did, _| (dc == 4 && did == Open).then(never).flatten());
    let guest = Guest::new(&Default::default(), &town).await;
    // How long it is waited for, and the pause afterwards.
    for (limit, pause) in [(15, 5), (30, 30), (60, 120), (120, 600), (120, 600)] {
        let begun = Now::now();
        let news = async {
            pass(10).await;
            guest.home().await;
        };
        let (rest, ()) = tokio::join!(guest.load(4), news);
        assert_eq!((begun.elapsed().as_secs(), rest), (limit, Some(pause)));
        // Meanwhile nothing goes there.
        assert_eq!(guest.load(4).await, Some(pause));
        pass(pause).await;
    }
    assert_eq!(town.did(4).len(), 10);
    assert_eq!(town.count(4, Ping), 0);
}

/// Without a word from home it can be the line of the person, but not for ever:
/// a quiet account asks nothing there, and a refusal leaves it no time.
#[tokio::test(start_paused = true)]
async fn a_broken_line_is_no_dead_data_centre() {
    let refused = || fails(Failure::Offline);
    for (answer, busy) in [(never as fn() -> Option<Answer>, false), (refused, true)] {
        let town = Town::new(move |_, did, before| {
            let fails = did == Open && before < 6 || did == Ping && before == 1;
            fails.then(answer).flatten()
        });
        let guest = Guest::new(&Default::default(), &town).await;
        guest.home().await;
        let mut pauses = Vec::new();
        while let Some(rest) = guest.load(4).await {
            pauses.push(rest);
            if busy {
                guest.home().await;
            }
            pass(rest).await;
        }
        assert_eq!(pauses, [5, 30, 30, 600, 600, 600]);
        // A good answer has ended the row.
        pass(60).await;
        assert_eq!(guest.load(4).await, Some(5));
    }
}

/// A slow line shows itself in the last answer of home.
#[tokio::test(start_paused = true)]
async fn a_slow_line_gets_more_time_to_connect() {
    for (home, limit) in [(10, 15), (5_000, 40), (25_000, 120)] {
        let town = Town::new(|_, did, _| (did == Open).then(never).flatten());
        let guest = Guest::new(&Default::default(), &town).await;
        guest.delay.set(home);
        guest.home().await;
        let begun = Now::now();
        guest.load(4).await;
        assert_eq!(begun.elapsed().as_secs(), limit);
    }
}

/// Whatever is remembered belongs to one person.
#[tokio::test(start_paused = true)]
async fn another_owner_of_the_account_begins_anew() {
    let town = Town::new(|_, did, _| (did == Open).then(|| fails(Failure::Protocol)).flatten());
    let guest = Guest::new(&Default::default(), &town).await;
    assert_eq!(guest.load(4).await, Some(120));
    for (owner, rest) in [(5, Some(120)), (6, None)] {
        guest.session.replace_owner(owner);
        guest.guests.attach(None);
        guest.guests.attach(Some(guest.courier.clone()));
        let shut = guest.guests.shut(4);
        assert_eq!(shut.map(|s| (s.until - Now::now()).as_secs()), rest);
    }
}

/// Telegram can mean both by it. A second one is about the file.
#[tokio::test(start_paused = true)]
async fn an_unknown_file_is_only_once_a_reason_to_sign_in_again() {
    let unknown = || Some((10, Err(RpcFailure::File(FileRefusal::Invalid))));
    for good in [0, 1] {
        let town = Town::new(move |_, did, before| {
            (did == File && before >= good).then(unknown).flatten()
        });
        let guest = Guest::new(&Default::default(), &town).await;
        let picture = request(1);
        let mut signed = 0;
        for _ in 0..6 {
            assert!(guest.guests.enter(4, &Cell::new(false)).await.is_ok());
            match guest.guests.ask(4, &picture).await {
                Err(Refusal::SignedOut) => signed += 1,
                Ok(_) | Err(Refusal::Rpc(RpcFailure::File(FileRefusal::Invalid))) => (),
                Err(_) => panic!("another answer"),
            }
        }
        // Whoever has got a file there is signed in.
        assert_eq!(signed, 1 - good);
        assert_eq!(town.count(4, Import), 2 - good);
    }
}

#[tokio::test(start_paused = true)]
async fn the_key_of_home_is_never_touched() {
    let guest = Guest::new(&Default::default(), &Town::new(|_, _, _| None)).await;
    let session = &guest.session;
    let kept = session.dc_option(2).unwrap().unwrap().auth_key;
    assert!(kept.is_some());
    assert!(!session.learn_key(2, &[9; 256]) && !session.learn_key(77, &[9; 256]));
    session.forget_key(2);
    assert!(session.dc_option(2).unwrap().unwrap().auth_key == kept);
    assert!(!session.abroad().contains(&2) && !session.knows(77));
    assert!(session.learn_key(4, &[9; 256]) && !session.learn_key(4, &[9; 256]));
    assert!(session.has_key(4));
}

#[tokio::test(start_paused = true)]
async fn foreign_authorization_export_is_bound_to_the_home_owner() {
    for id in [0, 6] {
        let town = Town::new(move |_, step, _| {
            (step == Export).then(|| {
                let exported = t::auth::ExportedAuthorization {
                    id,
                    bytes: SECRET.to_vec(),
                };
                (
                    10,
                    Ok(e::auth::ExportedAuthorization::Authorization(exported).to_bytes()),
                )
            })
        });
        let guest = Guest::new(&Default::default(), &town).await;
        assert!(guest.load(4).await.is_some());
        assert_eq!(town.count(4, Import), 0);
        assert_eq!(town.count(4, File), 0);
        guest.home().await;
    }
}

#[tokio::test(start_paused = true)]
async fn an_unconfirmed_persisted_foreign_key_is_never_an_identity() {
    let vault = Arc::new(TestVault::default());
    let disk = vault.clone();
    let town = Town::new(move |_, step, _| {
        if step == Import {
            disk.reject.store(true, Ordering::Relaxed);
        }
        None
    });
    *town.user.lock().unwrap() = user(6, true);
    let guest = Guest::new(&vault, &town).await;
    assert!(guest.load(4).await.is_some());
    assert_eq!(town.count(4, File), 0);
    // The failed cleanup did not remove the earlier durable but unverified key.
    assert!(
        AccountSession::open(vault.as_ref(), AccountId(2), 1)
            .unwrap()
            .has_key(4)
    );
    drop(guest);
    vault.reject.store(false, Ordering::Relaxed);
    let guest = Guest::new(&vault, &town).await;
    assert!(guest.load(4).await.is_some());
    assert_eq!(town.count(4, Verify), 1);
    assert_eq!(town.count(4, File), 0);
    assert_eq!(town.count(4, Import), 1);
    guest.home().await;
}

#[tokio::test(start_paused = true)]
async fn an_import_without_an_id_needs_the_foreign_self_before_any_file() {
    // A definite refusal of the query or an incomplete user keeps the key:
    // neither is evidence of another identity. Later, self can confirm it.
    for first in [Some(true), Some(false), None] {
        let town = Town::new(move |_, step, before| {
            (step == Verify).then(|| match (before, first) {
                (0, Some(true)) => (10, Err(RpcFailure::Other(Failure::Denied))),
                (0, Some(false)) => (
                    10,
                    Ok(vec![e::User::Empty(t::UserEmpty { id: 0 })].to_bytes()),
                ),
                _ => (10, Ok(vec![user(5, true)].to_bytes())),
            })
        });
        *town.user.lock().unwrap() = e::User::Empty(t::UserEmpty { id: 0 });
        let guest = Guest::new(&Default::default(), &town).await;
        let pause = guest.load(4).await;
        assert_eq!(town.count(4, Verify), 1);
        assert!(guest.session.has_key(4));
        if first.is_some() {
            let pause = pause.expect("unverified import cannot deliver a file");
            assert!(pause > 0 && pause <= 900);
            assert_eq!(town.count(4, File), 0);
            guest.home().await;
            pass(pause + 1).await;
            assert_eq!(guest.load(4).await, None);
            assert_eq!(town.count(4, Verify), 2);
        } else {
            assert_eq!(pause, None);
        }
        assert_eq!(town.count(4, Import), 1);
        assert_eq!(town.count(4, File), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn signing_out_never_sends_logout_to_an_unconfirmed_foreign_user() {
    for (response, allowed) in [(user(5, true), true), (user(6, true), false)] {
        let vault = Arc::new(TestVault::default());
        let town = Town::new(|_, _, _| None);
        let guest = Guest::new(&vault, &town).await;
        assert_eq!(guest.load(4).await, None);
        drop(guest);
        *town.user.lock().unwrap() = response;
        let guest = Guest::new(&vault, &town).await;
        guest.guests.sign_out().await;
        assert_eq!(town.count(4, Verify), 1);
        assert_eq!(town.count(4, LogOut), usize::from(allowed));
        assert_eq!(town.count(4, Import), 1);
        assert_eq!(town.count(4, File), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn inconclusive_foreign_identity_keeps_the_key_but_delivers_no_files() {
    for denied in [true, false] {
        let vault = Arc::new(TestVault::default());
        let town = Town::new(move |_, step, before| {
            (step == Verify && before == 0).then(|| {
                if denied {
                    (10, Err(RpcFailure::Other(Failure::Denied)))
                } else {
                    (
                        10,
                        Ok(vec![e::User::Empty(t::UserEmpty { id: 0 })].to_bytes()),
                    )
                }
            })
        });
        let guest = Guest::new(&vault, &town).await;
        assert_eq!(guest.load(4).await, None);
        drop(guest);
        let guest = Guest::new(&vault, &town).await;
        let pause = guest
            .load(4)
            .await
            .expect("unverified identity is not authorization");
        assert!(pause > 0 && pause <= 900);
        assert_eq!(town.count(4, File), 1);
        assert_eq!(town.count(4, Import), 1);
        assert!(
            AccountSession::open(vault.as_ref(), AccountId(2), 1)
                .unwrap()
                .has_key(4)
        );
        guest.home().await;
        pass(pause + 1).await;
        assert_eq!(guest.load(4).await, None);
        assert_eq!(town.count(4, Import), 1);
    }
}
