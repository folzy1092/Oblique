// SPDX-License-Identifier: GPL-3.0-or-later
//! How much room the parts from elsewhere get, and who gets it.
use super::*;

fn ten_parts(id: i32, dc: i32) -> WantedPicture {
    want_from(PeerId(6), id, dc, 10 * FIRST)
}

/// These pictures in the order in which they have come, and the milliseconds.
async fn arrivals(w: &mut Window, pictures: &[WantedPicture]) -> Vec<(i32, u64)> {
    let begun = Now::now();
    w.want(pictures);
    let mut came = Vec::new();
    for _ in pictures {
        let (want, result) = w.picture().await;
        assert!(result.is_ok());
        came.push((want.message.0, begun.elapsed().as_millis() as u64));
    }
    came
}

/// An answer takes so many milliseconds.
fn town(delay: u64) -> Arc<Town> {
    let town = Town::on(None, 10 * FIRST, |_, _, _| None);
    *town.slow.lock().unwrap() = Some((File, delay - 10));
    town
}

/// Every data centre has been used.
async fn enter(w: &mut Window) {
    arrivals(w, &[1, 3, 4, 5].map(|dc| ten_parts(90 + dc, dc))).await;
}

#[tokio::test(start_paused = true)]
async fn a_fast_line_brings_two_parts_at_a_time() {
    // How many answers one after the other the 20 parts take.
    for (before, delay, rounds) in [
        (200, 200, 10),
        (1200, 1200, 10),
        (1500, 1500, 20),
        // Two are on their way when it becomes slow.
        (200, 6000, 19),
    ] {
        let town = town(before);
        let seen = town.clone();
        let ui = async move |w: &mut Window| {
            enter(w).await;
            *seen.slow.lock().unwrap() = Some((File, delay - 10));
            let came = arrivals(w, &[ten_parts(1, 4), ten_parts(2, 5)]).await;
            let late = came[1].1 - rounds * delay;
            assert!(late < 500, "{before}, {delay}: {came:?}");
        };
        visit(&town, ui).await;
    }
}

/// The others wait, however many data centres want to answer.
#[tokio::test(start_paused = true)]
async fn the_first_picture_of_the_window_gets_the_room() {
    let town = town(2000);
    let ui = async |w: &mut Window| {
        enter(w).await;
        let all = [(1, 5), (2, 1), (3, 4), (4, 3)].map(|(id, dc)| ten_parts(id, dc));
        let came = arrivals(w, &all).await;
        for (index, (id, at)) in came.iter().enumerate() {
            let turn = index as u64 + 1;
            assert_eq!(*id, turn as i32, "{came:?}");
            assert!(at.abs_diff(turn * 20_000) < 500, "{came:?}");
        }
    };
    visit(&town, ui).await;
}

/// Its connection is closed meanwhile.
#[tokio::test(start_paused = true)]
async fn an_overtaken_picture_keeps_its_parts() {
    let town = town(200);
    let seen = town.clone();
    let ui = async move |w: &mut Window| {
        enter(w).await;
        *seen.slow.lock().unwrap() = Some((File, 11_990));
        let (parts, opens) = (seen.count(4, File), seen.count(4, Open));
        w.want(&[ten_parts(1, 4)]);
        w.rest(90).await;
        // Newer ones come below it and go first, for 240 seconds.
        let all = [(2, 1), (3, 1), (1, 4)].map(|(id, dc)| ten_parts(id, dc));
        let came = arrivals(w, &all).await;
        assert_eq!(came.last().unwrap().0, 1);
        assert_eq!(seen.count(4, File) - parts, 10);
        assert!(seen.count(4, Open) - opens <= 2);
    };
    visit(&town, ui).await;
}

/// Data centre 4 falls silent. So many milliseconds later a picture comes from
/// another one, while an answer from home takes `home`.
async fn beside_a_silent_one(home: Option<u64>) -> u64 {
    let town =
        Town::new(|dc, did, before| ((dc, did) == (4, File) && before > 0).then(never).flatten());
    // So the line does not count as fast.
    *town.slow.lock().unwrap() = Some((File, 1990));
    let took = Rc::new(Cell::new(0));
    let told = took.clone();
    let answer =
        move |call: &[u8]| (method(call) == FILE).then(|| (home.unwrap(), good(call, 1000)));
    let ui = async move |w: &mut Window| {
        arrivals(w, &[far(91, 4), far(92, 1)]).await;
        let mut list = vec![far(1, 4), far(2, 1)];
        list.extend((10..14).filter(|_| home.is_some()).map(|id| want(id, 1000)));
        let begun = Now::now();
        for next in 20.. {
            w.want(&list);
            let (come, result) = w.picture().await;
            if come.message.0 == 2 {
                assert!(result.is_ok());
                break;
            }
            let index = list.iter().position(|one| *one == come).unwrap();
            match come.message.0 {
                1 => drop(list.remove(index)),
                _ => list[index] = want(next, 1000),
            }
        }
        told.set(begun.elapsed().as_millis() as u64);
    };
    visit_with(&Default::default(), &town, answer, ui).await;
    took.get()
}

#[tokio::test(start_paused = true)]
async fn a_silent_data_centre_gives_its_room_back_if_the_line_is_alive() {
    // Home shows it.
    let took = beside_a_silent_one(Some(400)).await;
    assert!((12_000..12_500).contains(&took), "{took}");
    // Its answer may still come through a slow line, and nobody knows whether
    // this one is slow.
    for home in [Some(6_000), None] {
        let took = beside_a_silent_one(home).await;
        assert!((32_000..32_500).contains(&took), "{home:?}: {took}");
    }
}

/// Its answer comes through the same line.
#[tokio::test(start_paused = true)]
async fn a_renewal_takes_the_room_of_a_part() {
    let town = Town::new(|dc, did, _| match (dc, did) {
        (4, File) => never(),
        (1, File) => Some((2000, Err(RpcFailure::File(FileRefusal::Expired)))),
        _ => None,
    });
    let home = |_: &[u8]| Some((10, Err(RpcFailure::Other(Failure::Denied))));
    let ui = async |w: &mut Window| {
        w.want(&[far(2, 1)]);
        w.rest(1).await;
        // This one goes first, and nothing comes.
        w.want(&[far(1, 4), far(2, 1)]);
        w.rest(20).await;
        assert_eq!(w.count(Messages::CONSTRUCTOR_ID), 0);
        w.rest(12).await;
        assert_eq!(w.count(Messages::CONSTRUCTOR_ID), 1);
    };
    visit_with(&Default::default(), &town, home, ui).await;
}

/// Home answers after 25 seconds, and so does everybody else from now on. Only
/// a `fast` line has shown before that it is one.
async fn slow_visit(fast: bool, ui: impl AsyncFnOnce(&mut Window, &Town) + 'static) {
    let town = town(200);
    let seen = town.clone();
    let home = |call: &[u8]| (method(call) == FILE).then(|| (25_000, good(call, 1000)));
    let ui = async move |w: &mut Window| {
        if fast {
            arrivals(w, &[ten_parts(90, 1)]).await;
        }
        *seen.slow.lock().unwrap() = Some((File, 24_990));
        ui(w, &seen).await;
    };
    visit_with(&Default::default(), &town, home, ui).await;
}

/// `Town::part` counts all of them.
#[tokio::test(start_paused = true)]
async fn home_gives_fewer_places_away_beside_a_part_from_elsewhere() {
    for (fast, soon) in [(false, 2), (true, 3)] {
        slow_visit(fast, async move |w, town| {
            w.want(&[want(1, 1000), want(2, 1000), ten_parts(3, 4)]);
            w.rest(1).await;
            assert_eq!((w.count(FILE), town.count(4, File)), (2, 1));
            w.want(&[ten_parts(3, 4), want(4, 1000), want(5, 1000)]);
            w.rest(12).await;
            assert_eq!(w.count(FILE), soon, "{fast}");
            // Until an answer has come.
            w.rest(13).await;
            assert_eq!(w.count(FILE), 4);
        })
        .await;
    }
}

/// Home owes answers for pictures which have left the screen.
#[tokio::test(start_paused = true)]
async fn nothing_comes_from_elsewhere_while_home_owes_answers() {
    for (fast, owed, comes) in [
        (false, 1, false),
        (false, 2, false),
        (true, 1, true),
        (true, 2, false),
    ] {
        slow_visit(fast, async move |w, town| {
            w.want(&[want(1, 1000), want(2, 1000)]);
            w.rest(1).await;
            let mut list = vec![want(1 + owed, 1000), want(2 + owed, 1000)];
            w.want(&list);
            w.rest(12).await;
            assert_eq!(w.count(FILE), 2 + owed as usize);
            list.push(ten_parts(5, 4));
            w.want(&list);
            w.rest(10).await;
            let came = (town.count(4, Import), town.count(4, File));
            assert_eq!(came, (1, usize::from(comes)), "{fast}, {owed}");
            w.rest(3).await;
            assert_eq!(town.count(4, File), 1);
        })
        .await;
    }
}
