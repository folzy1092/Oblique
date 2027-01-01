// SPDX-License-Identifier: GPL-3.0-or-later
//! Everything elsewhere ends with the connection of the account.
use super::*;
use sign_out::{leave, records};

const LOG_OUT: u32 = f::auth::LogOut::CONSTRUCTOR_ID;

/// The same picture is loaded, or it is on its way in each of these steps.
const STEPS: [Did; 5] = [Open, Ping, Export, Import, File];

fn stopped(at: Did) -> Arc<Town> {
    Town::new(move |dc, did, _| ((dc, did) == (4, at)).then(never).flatten())
}

/// `visit` checks that nothing stays open. The worker is dropped at the end of
/// the test, as when the window is locked or another account is chosen.
#[tokio::test(start_paused = true)]
async fn nothing_elsewhere_outlives_the_worker() {
    for step in STEPS {
        let town = stopped(step);
        let ui = async |w: &mut Window| {
            w.want(&[far(1, 4)]);
            w.rest(1).await;
        };
        visit(&town, ui).await;
        assert_eq!(town.did(4).last(), Some(&Closed));
        assert_eq!(town.count(4, step), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn a_disconnect_closes_everything_elsewhere() {
    for step in STEPS {
        let town = stopped(step);
        let seen = town.clone();
        let ui = async move |w: &mut Window| {
            w.want(&[far(1, 4), far(2, 1)]);
            w.rest(1).await;
            assert_eq!(seen.lines().0, 2);
            w.submit(Command::Disconnect);
            while !matches!(w.events.recv().await, Some(Event::Auth(Auth::Offline))) {}
            w.rest(1).await;
            assert_eq!(seen.lines().0, 0);
            w.rest(60).await;
            assert_eq!(seen.count(4, Open), 1);
        };
        visit(&town, ui).await;
    }
}

/// The disk is empty before any other data centre is asked, and a silent one
/// holds the person for five seconds.
#[tokio::test(start_paused = true)]
async fn a_sign_out_reaches_every_data_centre_with_a_key() {
    let vault = Arc::new(TestVault::default());
    let kept = vault.clone();
    let town = Town::new(move |dc, did, _| {
        if did == LogOut {
            assert_eq!(records(&kept), [false, false]);
        }
        ((dc, did) == (4, LogOut)).then(never).flatten()
    });
    let seen = town.clone();
    let home = |call: &[u8]| (method(call) == LOG_OUT).then(|| (10, Ok(sign_out::left())));
    let ui = async move |w: &mut Window| {
        w.want(&[far(1, 4), far(2, 1), far(3, 5)]);
        for _ in 0..3 {
            assert!(w.picture().await.1.is_ok());
        }
        // One of them is closed by now, and one has a picture on its way.
        w.rest(60).await;
        w.want(&[far(4, 1)]);
        w.rest(0).await;
        let begun = Now::now();
        w.submit(Command::Logout);
        while !matches!(w.events.recv().await, Some(Event::Auth(Auth::Offline))) {}
        let took = begun.elapsed();
        assert!((5..6).contains(&took.as_secs()), "{took:?}");
        w.rest(1).await;
        assert_eq!(seen.lines().0, 0);
    };
    visit_with(&vault, &town, home, ui).await;
    for dc in [1, 4, 5] {
        assert_eq!(town.count(dc, LogOut), 1, "{dc}");
        assert_eq!(town.count(dc, Import), 1, "{dc}");
    }
    assert_eq!(town.did(3), []);
    assert_eq!(records(&vault), [false, false]);
}

/// The picture holds its data centre, but nobody waits for it any more.
#[tokio::test(start_paused = true)]
async fn a_picture_on_its_way_does_not_delay_the_sign_out() {
    for step in [Ping, File] {
        let vault = Arc::new(TestVault::default());
        let town =
            Town::new(move |_, did, before| ((did, before) == (step, 1)).then(never).flatten());
        let home = |call: &[u8]| (method(call) == LOG_OUT).then(|| (10, Ok(sign_out::left())));
        let ui = async move |w: &mut Window| {
            w.want(&[far(1, 4)]);
            assert!(w.picture().await.1.is_ok());
            w.rest(20).await;
            w.want(&[far(2, 4)]);
            w.rest(1).await;
            let begun = Now::now();
            w.submit(Command::Logout);
            while !matches!(w.events.recv().await, Some(Event::Auth(Auth::Offline))) {}
            assert!(begun.elapsed() < Duration::from_secs(1), "{step:?}");
        };
        visit_with(&vault, &town, home, ui).await;
        assert_eq!(town.count(4, LogOut), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn nobody_else_is_signed_out_if_home_refuses() {
    let vault = Arc::new(TestVault::default());
    let town = Town::new(|_, _, _| None);
    let home = |call: &[u8]| (method(call) == LOG_OUT).then(|| fails(Failure::FloodWait(60)));
    let ui = async |w: &mut Window| {
        w.want(&[far(1, 4)]);
        assert!(w.picture().await.1.is_ok());
        w.want(&[]);
        w.submit(Command::Logout);
        w.rest(1).await;
        w.want(&[far(2, 4)]);
        assert!(w.picture().await.1.is_ok());
    };
    visit_with(&vault, &town, move |call| home(call).flatten(), ui).await;
    assert_eq!(town.count(4, LogOut), 0);
    assert_eq!(town.count(4, Import), 1);
    assert!(records(&vault)[0]);
}

/// The sign-out has stopped its picture, and the person has gone on.
#[tokio::test(start_paused = true)]
async fn a_refused_sign_out_leaves_no_half_open_connection() {
    for step in [Open, Ping, Import, File] {
        let town = Town::new(move |_, did, _| {
            let slow = step == Open && did == Open;
            slow.then(|| (2000, Ok(Vec::new())))
        });
        *town.slow.lock().unwrap() = Some((step, 2000));
        let seen = town.clone();
        let home = |call: &[u8]| (method(call) == LOG_OUT).then(|| fails(Failure::FloodWait(60)));
        let ui = async move |w: &mut Window| {
            w.want(&[far(1, 4)]);
            w.rest(1).await;
            assert_eq!(seen.did(4).last(), Some(&step));
            w.submit(Command::Logout);
            w.rest(0).await;
            w.want(&[]);
            w.rest(60).await;
            assert_eq!(seen.lines().0, 0, "{step:?}");
        };
        let home = move |call: &[u8]| home(call).flatten();
        visit_with(&Default::default(), &town, home, ui).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_broken_disk_or_a_wait_elsewhere_does_not_stop_the_sign_out() {
    for stuck in [Record::Session, Record::Outbox] {
        let vault = Arc::new(TestVault::default());
        let town = Town::new(|_, did, _| {
            (did == LogOut)
                .then(|| fails(Failure::FloodWait(600)))
                .flatten()
        });
        let home = |call: &[u8]| (method(call) == LOG_OUT).then(|| (10, Ok(sign_out::left())));
        let (kept, seen) = (vault.clone(), town.clone());
        let ui = async move |w: &mut Window| {
            w.want(&[far(1, 4)]);
            assert!(w.picture().await.1.is_ok());
            *kept.stuck.lock().unwrap() = Some(stuck);
            let failure = Failure::Vault(VaultError::Unavailable);
            assert_eq!(leave(w).await, Some(failure));
            assert_eq!(seen.count(4, LogOut), 1);
        };
        visit_with(&vault, &town, home, ui).await;
        // The wait has not been written, and the other record has gone.
        assert_eq!(records(&vault), [stuck == Record::Session, false]);
    }
}

/// A command ends the connection of the account right after the import. The
/// next one reads the session from the disk.
#[tokio::test(start_paused = true)]
async fn a_new_connection_of_the_account_uses_the_same_key() {
    let town = Town::new(|_, _, _| None);
    let broken = Cell::new(false);
    let home = move |call: &[u8]| {
        let breaks = method(call) == HISTORY && !broken.replace(true);
        breaks.then(|| fails(Failure::Offline)).flatten()
    };
    let ui = async |w: &mut Window| {
        w.want(&[far(1, 4)]);
        assert!(w.picture().await.1.is_ok());
        w.submit(history());
        while !matches!(w.events.recv().await, Some(Event::Repairing)) {}
        while !matches!(w.events.recv().await, Some(Event::Auth(Auth::Authorized))) {}
        w.want(&[far(2, 4)]);
        assert!(w.picture().await.1.is_ok());
    };
    visit_with(&Default::default(), &town, home, ui).await;
    let all = [
        Open, Ping, Export, Import, File, Closed, Open, Ping, Verify, File, Closed,
    ];
    assert_eq!(town.did(4), all);
}

/// Telegram signs a key in before its answer is here. A key which nobody
/// remembers could never be signed out.
#[tokio::test(start_paused = true)]
async fn no_authorization_is_lost_when_the_worker_ends() {
    for at in (0..400).step_by(20) {
        let vault = Arc::new(TestVault::default());
        let town = Town::new(|_, _, _| None);
        *town.slow.lock().unwrap() = Some((Import, 150));
        let ui = async move |w: &mut Window| {
            w.want(&[far(1, 4)]);
            sleep(Duration::from_millis(at)).await;
        };
        visit_with(&vault, &town, |_| None, ui).await;
        let ui = async |w: &mut Window| {
            w.want(&[far(1, 4)]);
            assert!(w.picture().await.1.is_ok());
        };
        visit_with(&vault, &town, |_| None, ui).await;
        assert_eq!(town.signed.lock().unwrap().len(), 1, "after {at} ms");
    }
}

/// The next connection of the account knows nothing of the answer.
#[tokio::test(start_paused = true)]
async fn no_authorization_is_lost_when_home_breaks() {
    let town = Town::new(|_, _, _| None);
    *town.slow.lock().unwrap() = Some((Import, 400));
    let broken = Cell::new(false);
    let home = move |call: &[u8]| {
        let breaks = method(call) == HISTORY && !broken.replace(true);
        breaks.then(|| fails(Failure::Offline)).flatten()
    };
    let seen = town.clone();
    let ui = async move |w: &mut Window| {
        w.want(&[far(1, 4)]);
        while seen.count(4, Import) == 0 {
            sleep(Duration::from_millis(5)).await;
        }
        w.submit(history());
        while !matches!(w.events.recv().await, Some(Event::Repairing)) {}
        assert!(w.picture().await.1.is_ok());
    };
    visit_with(&Default::default(), &town, home, ui).await;
    let all = [
        Open, Ping, Export, Import, Closed, Open, Ping, Verify, File, Closed,
    ];
    assert_eq!(town.did(4), all);
}

/// A pause ends with the connection of the account, a refusal does not.
#[tokio::test(start_paused = true)]
async fn a_new_connection_of_the_account_forgets_the_trouble_with_the_network() {
    for (failure, opens) in [(Failure::Offline, 4), (Failure::Protocol, 1)] {
        let town = Town::new(move |_, did, before| {
            (did == Open && before < 3)
                .then(|| fails(failure))
                .flatten()
        });
        let seen = town.clone();
        let ui = async move |w: &mut Window| {
            let mut want = far(1, 4);
            w.want(std::slice::from_ref(&want));
            assert!(w.picture().await.1.is_err());
            for (command, state) in [
                (Command::Disconnect, Auth::Offline),
                (Command::Connect, Auth::Authorized),
            ] {
                w.submit(command);
                while !matches!(w.events.recv().await, Some(Event::Auth(now)) if now == state) {}
            }
            want.answers += 1;
            w.want(&[want]);
            w.rest(6).await;
            assert_eq!(seen.count(4, Open), opens);
        };
        visit(&town, ui).await;
    }
}
