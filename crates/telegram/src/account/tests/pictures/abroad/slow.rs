// SPDX-License-Identifier: GPL-3.0-or-later
//! All connections share the line of the person. A command must be answered
//! within 30 seconds, whatever pictures are on their way.
use super::*;

/// Three pictures fit on the screen and a new one comes in every 300 ms, from
/// one data centre after the other.
async fn scroll(w: &mut Window, seconds: u64) {
    let mut done = Vec::new();
    for now in (0..seconds * 1000).step_by(20) {
        while let Ok(event) = w.events.try_recv() {
            match event {
                Event::Picture { photo, .. } => done.push(photo),
                Event::Repairing | Event::Auth(Auth::Offline) => panic!("offline after {now} ms"),
                _ => (),
            }
        }
        let first = (now / 300) as i32 + 1;
        let list: Vec<_> = (first..first + 3)
            .filter(|id| *id < 4 || now >= (*id as u64 - 3) * 300 + 150)
            .map(some)
            .filter(|want| !done.contains(&want.picture.id()))
            .collect();
        w.want(&list);
        sleep(Duration::from_millis(20)).await;
    }
}

const SIZE: usize = 200_000;

/// One of three is at home, as in a chat with people from everywhere.
fn some(id: i32) -> WantedPicture {
    let dc = [2, 1, 4, 2, 3, 5][id as usize % 6];
    want_from(PeerId(6), id, dc, SIZE)
}

/// How long the last command took, after the person has scrolled or while the
/// screen is still.
async fn longest(rate: usize, later: Option<usize>, scrolls: bool) -> Duration {
    let town = Town::on(Street::new(rate), SIZE, |_, _, _| None);
    let most = Rc::new(Cell::new(Duration::ZERO));
    let (seen, told) = (town.clone(), most.clone());
    let ui = async move |w: &mut Window| {
        if let Some(later) = later {
            // Every data centre is signed in, and the parts have grown.
            let all: Vec<_> = (900..906).map(some).collect();
            w.want(&all);
            for _ in &all {
                assert!(w.picture().await.1.is_ok());
            }
            w.want(&[]);
            w.rest(1).await;
            let street = seen.street.as_ref().unwrap();
            street.rate.store(later, Ordering::Relaxed);
        }
        for seconds in [10, 7, 13, 20] {
            if scrolls {
                scroll(w, seconds).await;
            } else {
                w.want(&(1..13).map(some).collect::<Vec<_>>());
                w.rest(seconds).await;
            }
            while w.events.try_recv().is_ok() {}
            told.set(told.get().max(answered(w).await));
        }
    };
    visit(&town, ui).await;
    most.get()
}

#[tokio::test(start_paused = true)]
async fn pictures_of_all_centres_leave_room_for_commands() {
    for (rate, most) in [(5_000, 30), (8_000, 18), (32_000, 9), (125_000, 4)] {
        for scrolls in [false, true] {
            let late = longest(rate, None, scrolls).await;
            assert!(
                late < Duration::from_secs(most),
                "{rate}, {scrolls}: {late:?}"
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_command_is_answered_when_a_fast_line_becomes_slow() {
    for scrolls in [false, true] {
        let late = longest(1_250_000, Some(12_500), scrolls).await;
        assert!(late < Duration::from_secs(28), "{scrolls}: {late:?}");
    }
}

/// Everybody needs a new key first, which takes six answers through the line,
/// one after the other, while home loads its own.
#[tokio::test(start_paused = true)]
async fn a_picture_comes_through_a_very_slow_line_in_the_end() {
    let town = Town::on(Street::new(8_000), 60_000, |_, _, _| None);
    let ui = async |w: &mut Window| {
        let mut all: Vec<_> = (1..40)
            .map(|id| want_from(PeerId(6), id, 2, 60_000))
            .collect();
        all.push(want_from(PeerId(6), 50, 4, 60_000));
        let begun = Now::now();
        loop {
            w.want(&all);
            let (want, result) = w.picture().await;
            let index = all.iter().position(|one| *one == want).unwrap();
            match (result, want.message.0) {
                (Ok(_), 50) => break,
                (Ok(_), _) => drop(all.remove(index)),
                (Err(PictureFailure::Elsewhere(rest)), 50) => {
                    w.rest(rest.into()).await;
                    all[index].answers += 1;
                }
                (Err(other), id) => panic!("{id}: {other:?}"),
            }
        }
        assert!(begun.elapsed() < Duration::from_secs(300));
    };
    visit(&town, ui).await;
}

/// Ask for a shot and wait for what becomes of it. None if the connection of
/// the account is made anew.
async fn shot(w: &mut Window) -> Option<Failure> {
    let consent = Arc::new(());
    w.submit(Command::CheckShot {
        request: 7,
        rows: vec![chats::project(text(11).into(), None).unwrap().unwrap()],
        ticket: Arc::downgrade(&consent),
    });
    loop {
        match w.events.recv().await.unwrap() {
            Event::ShotChecked { result, .. } => return result.err(),
            Event::Repairing => return None,
            _ => (),
        }
    }
}

/// `Wire::within` takes silence for a broken connection. Here only the parts
/// from elsewhere show that it is none.
#[tokio::test(start_paused = true)]
async fn parts_from_elsewhere_show_that_the_internet_works() {
    let town = Town::on(None, 8 * FIRST, |_, _, _| None);
    *town.slow.lock().unwrap() = Some((File, 2_000));
    let home = |call: &[u8]| {
        let full = Ok(documents::full(false));
        let person = f::users::GetFullUser::CONSTRUCTOR_ID;
        (method(call) == person).then_some((13_000, full))
    };
    let ui = async |w: &mut Window| {
        w.want(&[want_from(PeerId(6), 1, 4, 8 * FIRST)]);
        w.rest(1).await;
        // It is too slow for a shot, but that ends nothing.
        assert_eq!(shot(w).await, Some(Failure::Slow));
        answered(w).await;
    };
    visit_with(&Default::default(), &town, home, ui).await;
}

/// Then only silence of home itself shows that its connection is dead.
#[tokio::test(start_paused = true)]
async fn parts_from_elsewhere_do_not_hide_a_dead_home_for_long() {
    let town = Town::on(None, 15 * FIRST, |_, _, _| None);
    *town.slow.lock().unwrap() = Some((File, 300));
    let home = |call: &[u8]| (method(call) != EXPORT).then(never).flatten();
    let seen = town.clone();
    let ui = async move |w: &mut Window| {
        let all: Vec<_> = (1..40)
            .map(|id| want_from(PeerId(6), id, 4, 15 * FIRST))
            .collect();
        w.want(&all);
        // Home still answers questions for missed updates, at any moment.
        let (mut begun, mut missed) = (Now::now(), MISSED.get());
        while shot(w).await.is_some() {
            if missed != MISSED.get() {
                (begun, missed) = (Now::now(), MISSED.get());
            }
        }
        let took = begun.elapsed().as_secs();
        assert!((20..50).contains(&took), "{took}");
        assert!(seen.count(4, File) > 100);
    };
    visit_with(&Default::default(), &town, home, ui).await;
}
