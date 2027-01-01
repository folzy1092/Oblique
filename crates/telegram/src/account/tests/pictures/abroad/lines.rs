// SPDX-License-Identifier: GPL-3.0-or-later
//! How many connections there are and how long, what is kept of them, and the
//! waits which Telegram demands.
use super::*;
use PictureFailure::{Elsewhere, Later, Wait};

#[tokio::test(start_paused = true)]
async fn an_idle_connection_is_closed_and_opens_again_without_an_import() {
    let town = Town::new(|_, _, _| None);
    let seen = town.clone();
    let ui = async move |w: &mut Window| {
        w.want(&[far(1, 4)]);
        assert!(w.picture().await.1.is_ok());
        // Used soon after, it is not even asked whether it is there.
        w.rest(10).await;
        w.want(&[far(2, 4)]);
        assert!(w.picture().await.1.is_ok());
        w.rest(30).await;
        w.want(&[far(3, 4)]);
        assert!(w.picture().await.1.is_ok());
        w.rest(49).await;
        assert_eq!(seen.lines().0, 1);
        w.rest(2).await;
        assert_eq!(seen.lines().0, 0);
        w.want(&[far(4, 4)]);
        assert!(w.picture().await.1.is_ok());
    };
    visit(&town, ui).await;
    let all = [
        Open, Ping, Export, Import, File, File, Ping, File, Closed, Open, Ping, File, Closed,
    ];
    assert_eq!(town.did(4), all);
}

/// Six other data centres, and a window which takes nothing.
#[tokio::test(start_paused = true)]
async fn there_are_few_connections_and_few_pictures_in_memory() {
    let vault = Arc::new(TestVault::default());
    let dcs = [1, 3, 4, 5, 6, 7];
    let town = Town::new(|_, _, _| None);
    let seen = town.clone();
    let all: Vec<_> = (0..64)
        .map(|id| match id % 7 {
            0 => want(id + 1, 1000),
            n => far(id + 1, dcs[n as usize - 1]),
        })
        .collect();
    let count = all.len();
    let ui = async move |w: &mut Window| {
        w.want(&all);
        w.rest(300).await;
        let home = w.files().len();
        let there = || dcs.map(|dc| seen.count(dc, File)).iter().sum::<usize>();
        assert_eq!((home, there()), (4, 4));
        let mut came = 0;
        while came < count {
            let (want, result) = w.picture().await;
            assert!(result.is_ok());
            came += 1;
            let rest = w.wanted.borrow().clone();
            let rest: Vec<_> = rest.into_iter().filter(|w| *w != want).collect();
            w.want(&rest);
            w.rest(0).await;
        }
        assert_eq!(there(), count - count.div_ceil(7));
        assert_eq!(seen.lines().1, 4);
    };
    // Telegram has told of two more.
    let (a, _events) = account(vault.clone());
    let c = authorized_fixture(&a, scripted(vec![])).await;
    for id in [6, 7] {
        let mut option = c.wire.session.dc_option(1).unwrap().unwrap();
        option.id = id;
        c.wire.session.set_dc_option(&option).await.unwrap();
    }
    c.wire.session.checkpoint(vault.as_ref()).unwrap();
    drop(c);
    visit_with(&vault, &town, |_| None, ui).await;
}

#[tokio::test(start_paused = true)]
async fn whatever_has_left_the_screen_begins_nothing_new() {
    for (step, next) in [(Ping, Export), (Import, File), (File, File)] {
        let town = Town::on(None, 3 * FIRST, |_, _, _| None);
        *town.slow.lock().unwrap() = Some((step, 2000));
        let seen = town.clone();
        let ui = async move |w: &mut Window| {
            w.want(&[want_from(PeerId(6), 1, 4, 3 * FIRST)]);
            w.rest(1).await;
            assert_eq!(seen.count(4, step), 1);
            w.want(&[]);
            let before = seen.count(4, next);
            w.rest(40).await;
            assert_eq!(seen.count(4, next), before, "{step:?}");
        };
        visit(&town, ui).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_wait_concerns_its_data_centre_alone_and_outlives_a_restart() {
    let vault = Arc::new(TestVault::default());
    let town = Town::new(|dc, did, _| {
        ((dc, did) == (4, File))
            .then(|| fails(Failure::FloodWait(600)))
            .flatten()
    });
    let ui = async |w: &mut Window| {
        w.want(&[far(1, 4)]);
        assert!(near(w.picture().await.1.err(), Some(Wait(601))));
        w.want(&[far(2, 1), want(3, 1000), far(4, 4)]);
        for _ in 0..3 {
            let (want, result) = w.picture().await;
            let expected = (want.message.0 == 4).then_some(Wait(601));
            assert!(near(result.err(), expected));
        }
    };
    visit_with(&vault, &town, |_| None, ui).await;
    assert_eq!(town.count(4, File), 1);
    let again = Town::new(|_, _, _| None);
    again.signed.lock().unwrap().extend(1..9);
    let ui = async |w: &mut Window| {
        w.want(&[far(5, 4), far(6, 1)]);
        for _ in 0..2 {
            let (want, result) = w.picture().await;
            let told = result.err();
            match want.message.0 {
                5 => assert!(matches!(told, Some(Wait(550..=601))), "{told:?}"),
                _ => assert_eq!(told, None),
            }
        }
    };
    visit_with(&vault, &again, |_| None, ui).await;
    assert_eq!(again.did(4), []);
}

/// The same file at home or elsewhere, in twelve parts. An answer takes 1.5
/// seconds, and `waits` says which of them demand a wait of so many seconds.
/// Returns how often a part has been asked for.
async fn with_waits(
    dc: i32,
    seconds: u32,
    waits: fn(usize) -> bool,
    ui: impl AsyncFnOnce(&mut Window) + 'static,
) -> usize {
    const SIZE: usize = 12 * FIRST;
    let refuse = move |before| {
        let wait = RpcFailure::Other(Failure::FloodWait(seconds));
        waits(before).then_some((0, Err(wait)))
    };
    let town = Town::on(None, SIZE, move |_, did, before| {
        (did == File).then(|| refuse(before)).flatten()
    });
    *town.slow.lock().unwrap() = Some((File, 1_500));
    let asked = Rc::new(Cell::new(0));
    let count = asked.clone();
    let home = move |call: &[u8]| {
        (method(call) == FILE).then(|| {
            count.set(count.get() + 1);
            let answer = refuse(count.get() - 1);
            (1_500, answer.map_or_else(|| good(call, SIZE), |(_, no)| no))
        })
    };
    let ui = async move |w: &mut Window| {
        w.want(&[want_from(PeerId(6), 1, dc, SIZE)]);
        ui(w).await;
    };
    visit_with(&Default::default(), &town, home, ui).await;
    asked.get() + town.count(dc, File)
}

#[tokio::test(start_paused = true)]
async fn the_loaded_parts_outlive_a_wait() {
    for dc in [2, 4] {
        for seconds in [3, 6, 30] {
            let ui = async |w: &mut Window| assert!(w.picture().await.1.is_ok());
            let asked = with_waits(dc, seconds, |before| before % 8 == 7, ui).await;
            assert_eq!(asked, 12 + 1, "{dc} {seconds}");
        }
    }
}

/// The window says so, and the picture begins anew after it.
#[tokio::test(start_paused = true)]
async fn nothing_waits_for_minutes_or_before_its_first_part() {
    type WaitScenario = (u32, fn(usize) -> bool, usize);
    let longer: [WaitScenario; 2] = [(300, |n| n == 2, 3), (30, |n| n == 0, 1)];
    for dc in [2, 4] {
        for (seconds, waits, parts) in longer {
            let ui = async move |w: &mut Window| {
                assert!(near(w.picture().await.1.err(), Some(Wait(seconds + 1))));
            };
            let asked = with_waits(dc, seconds, waits, ui).await;
            assert_eq!(asked, parts, "{dc} {seconds}");
        }
    }
}

/// Each of them is short, but nothing comes any more.
#[tokio::test(start_paused = true)]
async fn short_waits_without_an_end_are_a_failure() {
    for dc in [2, 4] {
        let ui = async |w: &mut Window| {
            let begun = Now::now();
            assert_eq!(w.picture().await.1.err(), Some(Later));
            assert!(begun.elapsed() < Duration::from_secs(30));
            w.rest(300).await;
        };
        let asked = with_waits(dc, 3, |before| before > 2, ui).await;
        assert_eq!(asked, 3 + 5, "{dc}");
    }
}

#[tokio::test(start_paused = true)]
async fn nothing_goes_on_after_a_wait_which_nobody_sees() {
    for dc in [2, 4] {
        for seconds in [3, 50] {
            let ui = async |w: &mut Window| {
                w.rest(6).await;
                w.want(&[]);
                w.rest(90).await;
            };
            let asked = with_waits(dc, seconds, |before| before == 2, ui).await;
            assert_eq!(asked, 3, "{dc} {seconds}");
        }
    }
}

/// It concerns those which still need an authorization.
#[tokio::test(start_paused = true)]
async fn a_wait_for_authorizations_stops_no_signed_in_data_centre() {
    let town = Town::new(|dc, did, _| {
        ((dc, did) == (4, Export))
            .then(|| fails(Failure::FloodWait(300)))
            .flatten()
    });
    let ui = async |w: &mut Window| {
        w.want(&[far(1, 1)]);
        assert!(w.picture().await.1.is_ok());
        w.want(&[far(2, 4)]);
        assert!(near(w.picture().await.1.err(), Some(Wait(301))));
        w.want(&[far(3, 1), far(4, 5)]);
        for _ in 0..2 {
            let (want, result) = w.picture().await;
            let expected = (want.message.0 == 4).then_some(Wait(301));
            assert!(near(result.err(), expected));
        }
        // Afterwards both go on by themselves.
        w.rest(300).await;
        w.want(&[far(5, 5)]);
        assert!(w.picture().await.1.is_ok());
    };
    visit(&town, ui).await;
    assert_eq!(town.count(5, Export), 1);
}

/// Neither the exported authorization nor a key is anywhere but in the session.
#[tokio::test(start_paused = true)]
async fn keys_are_kept_in_the_session_alone() {
    let vault = Arc::new(TestVault::default());
    let town = Town::new(|_, _, _| None);
    town.keys.store(0xc7, Ordering::Relaxed);
    let ui = async |w: &mut Window| {
        w.want(&[far(1, 4)]);
        assert!(w.picture().await.1.is_ok());
    };
    visit_with(&vault, &town, |_| None, ui).await;
    let records = vault.records.lock().unwrap();
    let holds = |bytes: &[u8], what: &[u8]| bytes.windows(what.len()).any(|w| w == what);
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    for ((_, record), bytes) in records.iter() {
        assert!(!holds(bytes, &SECRET) && !holds(bytes, hex(&SECRET).as_bytes()));
        let key = holds(bytes, hex(&[0xc7; 256]).as_bytes());
        assert_eq!(key, *record == Record::Session);
    }
}

/// A full disk pauses only a new foreign sign-in. Home and an already
/// authorized data centre still work; saving again permits one new import.
#[tokio::test(start_paused = true)]
async fn a_full_disk_is_no_trouble_of_the_account() {
    let vault = Arc::new(TestVault::default());
    let town = Town::new(|_, _, _| None);
    let (full, seen) = (vault.clone(), town.clone());
    let ui = async move |w: &mut Window| {
        w.want(&[far(1, 1)]);
        assert!(w.picture().await.1.is_ok());
        full.reject.store(true, Ordering::Relaxed);
        w.want(&[far(2, 4)]);
        let failed = w.picture().await.1.err();
        assert_eq!(seen.count(4, Import), 0, "cannot import an unrecorded key");
        assert!(near(failed, Some(PictureFailure::Elsewhere(120))));
        let saved = AccountSession::open(full.as_ref(), AccountId(2), 1).unwrap();
        assert!(saved.has_key(1));
        assert!(!saved.has_key(4));
        for (id, dc) in [(3, 2), (4, 1)] {
            w.want(&[far(id, dc)]);
            assert!(w.picture().await.1.is_ok());
        }
        assert!(answered(w).await < Duration::from_millis(100));
        assert_eq!(seen.count(1, Import), 1);

        full.reject.store(false, Ordering::Relaxed);
        w.want(&[far(5, 4)]);
        assert!(near(
            w.picture().await.1.err(),
            Some(PictureFailure::Elsewhere(120))
        ));
        w.want(&[]);
        w.rest(121).await;
        w.want(&[far(6, 4)]);
        assert!(w.picture().await.1.is_ok());
        assert_eq!(seen.count(4, Import), 1);
        assert!(
            AccountSession::open(full.as_ref(), AccountId(2), 1)
                .unwrap()
                .has_key(4)
        );
    };
    visit_with(&vault, &town, |_| None, ui).await;
    let ui = async |w: &mut Window| {
        w.want(&[far(7, 4)]);
        assert!(w.picture().await.1.is_ok());
    };
    visit_with(&vault, &town, |_| None, ui).await;
    assert_eq!(town.count(4, Import), 1);
}

/// `Elsewhere` never ends the list: the clock goes on, and the rest is loaded.
#[tokio::test(start_paused = true)]
async fn a_long_list_for_a_dead_data_centre_is_told_and_forgotten() {
    let town = Town::new(|dc, did, _| {
        ((dc, did) == (4, Open))
            .then(|| fails(Failure::Protocol))
            .flatten()
    });
    let ui = async |w: &mut Window| {
        let mut all: Vec<_> = (1..60).map(|id| far(id, 4)).collect();
        all.push(far(60, 1));
        w.want(&all);
        for _ in 0..60 {
            let (want, result) = w.picture().await;
            let expected = (want.message.0 < 60).then_some(Elsewhere(121));
            assert!(near(result.err(), expected));
        }
    };
    visit(&town, ui).await;
    assert_eq!(town.count(4, Open), 1);
}

/// Covered photographs and the mode for streamers leave the list empty.
#[tokio::test(start_paused = true)]
async fn without_a_picture_from_elsewhere_there_is_no_connection() {
    let town = Town::new(|_, _, _| None);
    let ui = async |w: &mut Window| {
        w.rest(60).await;
        w.want(&[want(1, 1000)]);
        assert!(w.picture().await.1.is_ok());
        w.want(&[]);
        w.rest(60).await;
        assert_eq!(w.count(EXPORT), 0);
    };
    visit(&town, ui).await;
    assert!(town.log.lock().unwrap().is_empty());
}
