// SPDX-License-Identifier: GPL-3.0-or-later
//! Whatever another data centre says or does not say, the account stays online
//! and nothing else waits.
use super::*;
use crate::{Network, guest::Guests};
use PictureFailure::{Elsewhere, Gone, Later, Wait};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

type Error = fn() -> RpcFailure;

/// The first answer to this step is this failure. What the window hears about
/// the picture (nothing: it comes), and what has been asked there until then.
async fn check(step: Did, error: Error, told: Option<PictureFailure>, steps: &[Did]) {
    let town = Town::new(move |dc, did, before| {
        ((dc, did, before) == (4, step, 0)).then(|| (10, Err(error())))
    });
    let name = format!("{step:?}: {:?}", error());
    let words = name.clone();
    let session = [Failure::Revoked, Failure::ConflictingSession].map(RpcFailure::Other);
    let doubts = step == Export && session.contains(&error());
    let ui = async move |w: &mut Window| {
        w.rest(5).await;
        let missed = MISSED.get();
        w.want(&[far(1, 4), far(2, 1), want(3, 1000)]);
        let asked = Now::now();
        w.submit(history());
        let (mut left, mut heard) = (3, None);
        while left > 0 || heard.is_none() {
            match w.events.recv().await.unwrap() {
                Event::Picture { photo, result, .. } => {
                    let expected = told.filter(|_| photo == far(1, 4).picture.id());
                    let result = result.err();
                    assert!(near(result, expected), "{words}: {result:?}");
                    left -= 1;
                }
                Event::History { .. } => heard = Some(asked.elapsed()),
                Event::Repairing | Event::Auth(Auth::Offline) => panic!("{words}: offline"),
                _ => (),
            }
        }
        assert!(heard < Some(Duration::from_millis(100)), "{words}");
        // Only home can raise a doubt about the session of the account.
        w.rest(1).await;
        assert_eq!(MISSED.get() - missed, usize::from(doubts), "{words}");
    };
    visit(&town, ui).await;
    let mut did = town.did(4);
    assert_eq!(did.pop(), Some(Closed), "{name}");
    assert_eq!(did, steps, "{name}");
    assert_eq!(town.did(1), [Open, Ping, Export, Import, File, Closed]);
}

#[tokio::test(start_paused = true)]
async fn a_refused_file_ends_this_picture_only() {
    const ONCE: [Did; 5] = [Open, Ping, Export, Import, File];
    let rows: [(Error, _); 6] = [
        (|| RpcFailure::Other(Failure::Denied), Gone),
        (|| RpcFailure::Other(Failure::Server), Later),
        (|| RpcFailure::File(FileRefusal::Elsewhere), Elsewhere(900)),
        (|| RpcFailure::Other(Failure::FloodWait(60)), Wait(61)),
        (|| RpcFailure::Password, Later),
        (|| RpcFailure::SlowMode(9), Later),
    ];
    for (error, told) in rows {
        check(File, error, Some(told), &ONCE).await;
    }
    // The connection is over as well.
    let rows: [(Error, _); 5] = [
        (|| RpcFailure::Other(Failure::Timeout), Later),
        (|| RpcFailure::Other(Failure::Offline), Later),
        (|| RpcFailure::Other(Failure::Proxy), Later),
        (|| RpcFailure::Other(Failure::Protocol), Elsewhere(121)),
        (
            || RpcFailure::Other(Failure::ConflictingSession),
            Elsewhere(601),
        ),
    ];
    for (error, told) in rows {
        check(File, error, Some(told), &ONCE).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_missing_authorization_is_brought_once_more() {
    let again = [Open, Ping, Export, Import, File, Export, Import, File];
    check(File, || RpcFailure::Other(Failure::Revoked), None, &again).await;
    // MawGram takes an unknown file for it, once.
    check(
        File,
        || RpcFailure::File(FileRefusal::Invalid),
        None,
        &again,
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_refused_import_shuts_only_this_data_centre() {
    let refused: [(Error, _); 6] = [
        (|| RpcFailure::Password, Elsewhere(601)),
        (|| RpcFailure::Other(Failure::Denied), Elsewhere(601)),
        (|| RpcFailure::Other(Failure::Revoked), Elsewhere(601)),
        (
            || RpcFailure::Other(Failure::ConflictingSession),
            Elsewhere(601),
        ),
        (|| RpcFailure::Other(Failure::Protocol), Elsewhere(121)),
        (|| RpcFailure::Other(Failure::FloodWait(60)), Wait(61)),
    ];
    for (error, told) in refused {
        check(Import, error, Some(told), &[Open, Ping, Export, Import]).await;
        // Home refuses to give out one. A refusal of the session makes the
        // account ask for itself.
        check(Export, error, Some(told), &[Open, Ping, Export]).await;
    }
}

/// The first pause is so short that the window hears nothing.
#[tokio::test(start_paused = true)]
async fn a_short_trouble_is_waited_out() {
    let server: Error = || RpcFailure::Other(Failure::Server);
    let offline: Error = || RpcFailure::Other(Failure::Offline);
    let late: Error = || RpcFailure::Other(Failure::Timeout);
    let proxy: Error = || RpcFailure::Other(Failure::Proxy);
    for error in [server, offline, late, proxy] {
        // The connection of the account has been in trouble, not this one.
        let steps = [Open, Ping, Export, Export, Import, File];
        check(Export, error, None, &steps).await;
    }
    for error in [offline, late, proxy] {
        // Telegram may have done it, so nothing is imported again.
        let first = [Open, Ping, Export, Import, Closed, Open, Ping, Verify];
        let steps = [&first[..], &[Export, Import, File]].concat();
        check(Import, error, None, &steps).await;
        let steps = [Open, Closed, Open, Ping, Export, Import, File];
        check(Open, error, None, &steps).await;
    }
    let steps = [Open, Ping, Export, Import, Export, Import, File];
    check(Import, server, None, &steps).await;
}

#[tokio::test(start_paused = true)]
async fn a_refused_connection_is_not_tried_again_soon() {
    let refused: [(Error, _); 3] = [
        (|| RpcFailure::Other(Failure::Revoked), 601),
        (|| RpcFailure::Other(Failure::ConflictingSession), 601),
        // Such as "too many connections".
        (|| RpcFailure::Other(Failure::Protocol), 121),
    ];
    for (error, seconds) in refused {
        check(Open, error, Some(Elsewhere(seconds)), &[Open]).await;
    }
}

/// A key from the disk which Telegram does not know any more.
#[tokio::test(start_paused = true)]
async fn an_ended_key_is_replaced_at_once() {
    let vault = Arc::new(TestVault::default());
    let load = async |w: &mut Window| {
        w.want(&[far(1, 4)]);
        assert!(w.picture().await.1.is_ok());
    };
    visit_with(&vault, &Town::new(|_, _, _| None), |_| None, load).await;
    let town = Town::new(|_, did, before| {
        let ended = fails(Failure::ConflictingSession);
        ended.filter(|_| (did, before) == (Open, 0))
    });
    town.keys.store(50, Ordering::Relaxed);
    visit_with(&vault, &town, |_| None, load).await;
    let new = [Open, Closed, Open, Ping, Export, Import, File, Closed];
    assert_eq!(town.did(4), new);
    let restarted = Town::new(|_, _, _| None);
    restarted.signed.lock().unwrap().insert(50);
    visit_with(&vault, &restarted, |_| None, load).await;
    assert_eq!(restarted.did(4), [Open, Ping, Verify, File, Closed]);
}

/// The real connection to somebody who knows no key. He cannot make one
/// either, so here it ends with the first word about a new one.
#[tokio::test]
async fn a_key_which_telegram_does_not_know_is_forgotten() {
    for (status, known) in [(404i32, false), (429, true)] {
        let vault = Arc::new(TestVault::default());
        let place = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (a, _events) = account(vault.clone());
        let c = authorized_fixture(&a, scripted(vec![])).await;
        let session = c.wire.session.clone();
        drop(c);
        let mut option = session.dc_option(4).unwrap().unwrap();
        option.ipv4 = place.local_addr().unwrap().to_string().parse().unwrap();
        option.auth_key = Some([7; 256]);
        session.set_dc_option(&option).await.unwrap();
        session.checkpoint(vault.as_ref()).unwrap();

        let wire = Wire::open(session, 1, Network::default());
        let guests = Guests::new(vault.clone());
        guests.attach(Some(wire.courier()));
        let stop = Cell::new(false);
        let mut keys = Vec::new();
        // Windows throws an answer away if the connection ends before all of
        // the request has been read.
        let mut streams = Vec::new();
        let answer = async {
            loop {
                let (mut stream, _) = place.accept().await.unwrap();
                // The length, a number and the name of the key.
                let mut start = [0; 16];
                stream.read_exact(&mut start).await.unwrap();
                keys.push(start[8..] != [0; 8]);
                let status = (-status).to_le_bytes();
                stream.write_all(&status).await.unwrap();
                streams.push(stream);
            }
        };
        tokio::select! {
            result = guests.enter(4, &stop) => assert!(result.is_err()),
            () = answer => (),
        }
        assert_eq!(keys, if known { vec![true] } else { vec![true, false] });
        let kept = AccountSession::open(vault.as_ref(), AccountId(2), 1).unwrap();
        assert_eq!(kept.has_key(4), known, "{status}");
    }
}

/// The transport has made a new key by itself.
#[tokio::test(start_paused = true)]
async fn a_changed_key_is_signed_in_before_it_is_used() {
    let vault = Arc::new(TestVault::default());
    let load = async |w: &mut Window| {
        w.want(&[far(1, 4)]);
        assert!(w.picture().await.1.is_ok());
    };
    visit_with(&vault, &Town::new(|_, _, _| None), |_| None, load).await;
    let town = Town::new(|_, _, _| None);
    town.keys.store(50, Ordering::Relaxed);
    town.other.store(true, Ordering::Relaxed);
    visit_with(&vault, &town, |_| None, load).await;
    assert_eq!(town.did(4), [Open, Ping, Export, Import, File, Closed]);
}
