// SPDX-License-Identifier: GPL-3.0-or-later
//! Attempts without a click, against a scripted server and a paused clock.
//! The pause covers only the timers, so an open connection must not idle here.
use super::*;
use std::cell::Cell;

const GET_USERS: u32 = f::users::GetUsers::CONSTRUCTOR_ID;
const DIFFERENCE: u32 = f::updates::GetDifference::CONSTRUCTOR_ID;
const LOG_OUT: u32 = f::auth::LogOut::CONSTRUCTOR_ID;

/// What the server says to one connection after another.
#[derive(Clone, Copy)]
enum Answer {
    /// The session is refused with this failure.
    Restore(Failure),
    /// The session is accepted, then this failure ends the connection.
    Then(Failure),
    /// The same, but not before the connection has held for long enough.
    Held(Failure),
    /// The connection works until the sign-out fails.
    SignOut(Failure),
    Online,
}

struct Stand {
    events: mpsc::Receiver<Event>,
    commands: mpsc::Sender<Dispatch>,
    link: Arc<watch::Sender<Link>>,
    opened: Rc<Cell<usize>>,
}

impl Stand {
    async fn failed(&mut self) -> Failure {
        loop {
            if let Event::Failed(failure) = self.events.recv().await.unwrap() {
                return failure;
            }
        }
    }

    /// What the window is told about the connection up to the next failure.
    /// `None` is a break which the worker repairs.
    async fn told(&mut self) -> (Vec<Option<Auth>>, Failure) {
        let mut states = vec![];
        loop {
            match self.events.recv().await.unwrap() {
                Event::Auth(auth) => states.push(Some(auth)),
                Event::Repairing => states.push(None),
                Event::Failed(failure) => return (states, failure),
                _ => (),
            }
        }
    }

    /// The first connection, and its break which the worker repairs.
    async fn broken(&mut self, failure: Failure) {
        self.submit(Command::Resume).await;
        let states = vec![Some(Auth::Offline), Some(Auth::Authorized), None];
        assert_eq!(self.told().await, (states, failure));
        assert!(matches!(self.link(), Link::Waiting { .. }));
    }

    async fn online(&mut self) {
        while !matches!(
            self.events.recv().await.unwrap(),
            Event::Auth(Auth::Authorized)
        ) {}
    }

    fn link(&self) -> Link {
        *self.link.borrow()
    }

    async fn submit(&self, command: Command) {
        self.commands.send(disconnected(command)).await.unwrap();
    }

    /// Nothing may happen by itself any more.
    async fn quiet(&mut self) {
        let hour = Duration::from_secs(3600);
        assert!(
            tokio::time::timeout(hour, self.events.recv())
                .await
                .is_err()
        );
    }
}

async fn exercise<F: Future<Output = ()>>(answers: &[Answer], ui: impl FnOnce(Stand) -> F) {
    exercise_disk(answers, false, ui).await;
}

async fn exercise_disk<F: Future<Output = ()>>(
    answers: &[Answer],
    full: bool,
    ui: impl FnOnce(Stand) -> F,
) {
    let vault = Arc::new(TestVault::default());
    let (actor, events) = account(vault.clone());
    drop(authorized_fixture(&actor, scripted(vec![])).await);
    vault.reject.store(full, Ordering::Relaxed);
    let (commands, incoming) = mpsc::channel(8);
    let opened = Rc::new(Cell::new(0));
    let stand = Stand {
        events,
        commands,
        link: actor.link.clone(),
        opened: opened.clone(),
    };
    let worker = actor.run_with_transport(incoming, move |session, _, _| {
        let answer = *answers.get(opened.get()).expect("one attempt too many");
        opened.set(opened.get() + 1);
        Wire::fixture_active(
            session,
            Box::new(move |bytes| {
                let method = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                match (method, answer) {
                    (GET_USERS, Answer::Restore(failure)) => Err(RpcFailure::Other(failure)),
                    (GET_USERS, _) => Ok(vec![user(5, true)].to_bytes()),
                    (DIFFERENCE, Answer::Then(failure)) => Err(RpcFailure::Other(failure)),
                    (DIFFERENCE, Answer::Held(failure)) => {
                        // The paused clock does not count here.
                        std::thread::sleep(crate::link::HELD);
                        Err(RpcFailure::Other(failure))
                    }
                    (DIFFERENCE, _) => {
                        let empty = t::updates::DifferenceEmpty { date: 6, seq: 3 };
                        Ok(e::updates::Difference::Empty(empty).to_bytes())
                    }
                    (LOG_OUT, Answer::SignOut(failure)) => Err(RpcFailure::Other(failure)),
                    _ => panic!("a command was repeated"),
                }
            }),
        )
    });
    tokio::select! {
        // The worker computes its pauses from the real clock, so one of them
        // may already be over here. The window looks at every state first.
        biased;
        () = ui(stand) => (),
        () = tokio::time::sleep(Duration::from_secs(24 * 3600)) => panic!("nothing happens"),
        result = worker => panic!("the worker ended: {result:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_start_without_a_network_goes_on_until_there_is_one() {
    use Answer::*;
    let answers = [
        Restore(Failure::Offline),
        Restore(Failure::Proxy),
        Restore(Failure::Timeout),
        Online,
    ];
    exercise(&answers, |mut stand| async move {
        assert_eq!(stand.link(), Link::Idle);
        stand.submit(Command::Resume).await;
        for expected in [Failure::Offline, Failure::Proxy, Failure::Timeout] {
            assert_eq!(stand.failed().await, expected);
            assert!(matches!(stand.link(), Link::Waiting { .. }));
        }
        stand.online().await;
        assert_eq!(stand.link(), Link::Working);
        assert_eq!(stand.opened.get(), 4);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_attempt_by_hand_answers_once() {
    exercise(
        &[Answer::Restore(Failure::Offline)],
        |mut stand| async move {
            stand.submit(Command::Connect).await;
            assert_eq!(stand.failed().await, Failure::Offline);
            stand.quiet().await;
            assert_eq!(stand.link(), Link::Idle);
        },
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_start_waits_as_long_as_telegram_demands() {
    use Answer::*;
    let answers = [Restore(Failure::FloodWait(40)), Online];
    exercise(&answers, |mut stand| async move {
        let start = Instant::now();
        stand.submit(Command::Resume).await;
        assert_eq!(stand.failed().await, Failure::FloodWait(40));
        let Link::Waiting { at, demanded, .. } = stand.link() else {
            panic!("{:?}", stand.link());
        };
        assert!(demanded && at.duration_since(start) >= Duration::from_secs(40));
        // An impatient person cannot shorten it.
        stand.submit(Command::Connect).await;
        assert!(matches!(stand.failed().await, Failure::FloodWait(39..=40)));
        assert_eq!(stand.opened.get(), 1);
        assert!(matches!(stand.link(), Link::Waiting { .. }));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_full_disk_does_not_shorten_what_telegram_demands() {
    let answers = [Answer::Restore(Failure::FloodWait(3600))];
    exercise_disk(&answers, true, |mut stand| async move {
        stand.submit(Command::Resume).await;
        assert_eq!(stand.failed().await, Failure::FloodWait(3600));
        assert!(matches!(
            stand.link(),
            Link::Waiting {
                demanded: true,
                left: None,
                ..
            }
        ));
        let half = tokio::time::timeout(Duration::from_secs(1800), stand.failed());
        assert!(half.await.is_err());
        assert_eq!(stand.opened.get(), 1);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn pauses_grow_while_every_connection_breaks_soon() {
    use Answer::*;
    let mut answers = [Then(Failure::Offline); 9];
    answers[6] = Held(Failure::Offline);
    exercise(&answers, |mut stand| async move {
        stand.submit(Command::Resume).await;
        // The seventh connection has held, so its break is followed quickly.
        for seconds in [1, 2, 4, 8, 16, 32, 1, 2] {
            assert_eq!(stand.failed().await, Failure::Offline);
            let Link::Waiting { at, left, demanded } = stand.link() else {
                panic!("{:?}", stand.link());
            };
            assert_eq!((left, demanded), (None, false));
            let pause = at.saturating_duration_since(Instant::now());
            // Up to a second is added by chance, and some time has passed.
            let bounds = (seconds as f32 * 0.5)..(seconds as f32 + 1.);
            assert!(bounds.contains(&pause.as_secs_f32()), "{seconds} {pause:?}");
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn what_can_never_succeed_is_asked_once() {
    for failure in [
        Failure::Revoked,
        Failure::ConflictingSession,
        Failure::Identity,
        Failure::Credentials,
        Failure::Vault(VaultError::Corrupt),
        Failure::Vault(VaultError::Locked),
    ] {
        for answer in [Answer::Restore(failure), Answer::Then(failure)] {
            exercise(&[answer], |mut stand| async move {
                stand.submit(Command::Resume).await;
                assert_eq!(stand.failed().await, failure);
                assert_eq!(stand.link(), Link::Refused);
                stand.quiet().await;
                assert_eq!(stand.link(), Link::Refused);
            })
            .await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_broken_answer_or_store_is_tried_again_a_few_times() {
    for failure in [Failure::Protocol, Failure::Vault(VaultError::Unavailable)] {
        // The first connection worked. Later ones fail at once or work for
        // a moment, which must not bring the attempts back.
        let answers = [
            Answer::Then(failure),
            Answer::Restore(failure),
            Answer::Then(failure),
            Answer::Restore(failure),
            Answer::Then(failure),
            Answer::Then(failure),
            Answer::Online,
        ];
        exercise(&answers, |mut stand| async move {
            stand.submit(Command::Resume).await;
            let mut last = Instant::now();
            for (pause, tries) in [(5, 4), (20, 3), (60, 2), (180, 1)] {
                assert_eq!(stand.failed().await, failure);
                let Link::Waiting { at, left, demanded } = stand.link() else {
                    panic!("{:?}", stand.link());
                };
                assert_eq!((left, demanded), (Some(tries), false));
                assert!(at.duration_since(last) >= Duration::from_secs(pause));
                assert!(at.duration_since(last) < Duration::from_secs(pause + 5));
                last = Instant::now();
            }
            assert_eq!(stand.failed().await, failure);
            assert_eq!(stand.link(), Link::Idle);
            stand.quiet().await;
            assert_eq!((stand.opened.get(), stand.link()), (5, Link::Idle));

            // The button starts from the beginning.
            stand.submit(Command::Connect).await;
            assert_eq!(stand.failed().await, failure);
            assert!(matches!(stand.link(), Link::Waiting { left: Some(4), .. }));
            stand.online().await;
            assert_eq!(stand.opened.get(), 7);
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_first_attempt_by_hand_tells_a_broken_answer_at_once() {
    exercise(
        &[Answer::Restore(Failure::Protocol)],
        |mut stand| async move {
            stand.submit(Command::Connect).await;
            assert_eq!(stand.failed().await, Failure::Protocol);
            stand.quiet().await;
            assert_eq!(stand.link(), Link::Idle);
        },
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn going_offline_ends_every_attempt() {
    use Answer::*;
    let answers = [Restore(Failure::Offline), Restore(Failure::Offline)];
    exercise(&answers, |mut stand| async move {
        stand.submit(Command::Resume).await;
        stand.failed().await;
        stand.failed().await;
        stand.submit(Command::Disconnect).await;
        assert!(matches!(
            stand.events.recv().await,
            Some(Event::Auth(Auth::Offline))
        ));
        assert_eq!(stand.link(), Link::Idle);
        stand.quiet().await;
    })
    .await;
}

#[tokio::test]
async fn an_attempt_shows_from_the_moment_it_is_asked_for() {
    for command in [Command::Connect, Command::Resume, Command::Reauthorize] {
        let (actor, events) = account(Arc::new(TestVault::default()));
        // The worker has not run yet.
        let (client, _commands) = super::cancel::handle(&actor, events);
        assert_eq!(client.link(), Link::Idle);
        client.submit(client.scope(), command).unwrap();
        assert_eq!(client.link(), Link::Working);
    }
}

/// README: "нельзя сократить кнопкой", also after a click by hand.
#[tokio::test(start_paused = true)]
async fn the_button_cannot_shorten_a_demanded_wait_on_a_full_disk() {
    for full in [false, true] {
        let answers = [Answer::Restore(Failure::FloodWait(3600)); 4];
        exercise_disk(&answers, full, |mut stand| async move {
            for _ in 0..3 {
                stand.submit(Command::Connect).await;
                assert_eq!(stand.failed().await, Failure::FloodWait(3600));
            }
            assert_eq!(stand.opened.get(), 1, "full disk {full}");
        })
        .await;
    }
}

/// An outage, a connection which breaks soon after it, and its pause.
#[tokio::test(start_paused = true)]
async fn the_first_break_after_a_long_outage_is_repaired_at_once() {
    use Answer::*;
    let mut answers = vec![Restore(Failure::Offline); 7];
    answers.push(Then(Failure::Offline));
    answers.push(Online);
    exercise(&answers, |mut stand| async move {
        stand.submit(Command::Resume).await;
        let mut pauses = vec![];
        for _ in 0..8 {
            stand.failed().await;
            let Link::Waiting { at, .. } = stand.link() else {
                panic!("{:?}", stand.link());
            };
            pauses.push(at.saturating_duration_since(Instant::now()).as_secs());
        }
        // Seven attempts of the outage, and the first one after it.
        assert!(pauses[6] > 30 && pauses[7] <= 1, "{pauses:?}");
        stand.online().await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_repaired_break_is_told_once_and_ends_with_authorized() {
    use Answer::*;
    let answers = [
        Then(Failure::Offline),
        Restore(Failure::Offline),
        Restore(Failure::Proxy),
        Restore(Failure::Timeout),
        Online,
    ];
    exercise(&answers, |mut stand| async move {
        stand.broken(Failure::Offline).await;
        for failure in [Failure::Offline, Failure::Proxy, Failure::Timeout] {
            assert_eq!(stand.told().await, (vec![], failure));
        }
        let next = stand.events.recv().await;
        assert!(matches!(next, Some(Event::Auth(Auth::Authorized))));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_last_used_attempt_ends_in_one_offline_before_its_failure() {
    for failure in [Failure::Protocol, Failure::Vault(VaultError::Unavailable)] {
        let mut answers = [Answer::Restore(failure); 5];
        answers[0] = Answer::Then(failure);
        exercise(&answers, |mut stand| async move {
            stand.broken(failure).await;
            for _ in 0..3 {
                assert_eq!(stand.told().await, (vec![], failure));
            }
            let last = (vec![Some(Auth::Offline)], failure);
            assert_eq!(stand.told().await, last);
            assert_eq!(stand.link(), Link::Idle);
            stand.quiet().await;
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_revoked_session_during_the_repair_is_rejected_without_an_offline_after_it() {
    let answers = [
        Answer::Then(Failure::Offline),
        Answer::Restore(Failure::Revoked),
    ];
    exercise(&answers, |mut stand| async move {
        stand.broken(Failure::Offline).await;
        let end = (vec![Some(Auth::RestoreRejected)], Failure::Revoked);
        assert_eq!(stand.told().await, end);
        stand.quiet().await;
        assert_eq!(stand.link(), Link::Refused);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_hopeless_failure_is_offline_at_once() {
    for failure in [
        Failure::Revoked,
        Failure::ConflictingSession,
        Failure::Identity,
        Failure::Credentials,
        Failure::Vault(VaultError::Corrupt),
        Failure::Vault(VaultError::Locked),
    ] {
        exercise(&[Answer::Then(failure)], |mut stand| async move {
            stand.submit(Command::Resume).await;
            let states = [Auth::Offline, Auth::Authorized, Auth::Offline].map(Some);
            assert_eq!(stand.told().await, (states.into(), failure));
            stand.quiet().await;
        })
        .await;
        if failure == Failure::Revoked {
            continue;
        }
        // The same if only an attempt of the repair brings it.
        let answers = [Answer::Then(Failure::Offline), Answer::Restore(failure)];
        exercise(&answers, |mut stand| async move {
            stand.broken(Failure::Offline).await;
            let end = (vec![Some(Auth::Offline)], failure);
            assert_eq!(stand.told().await, end);
            stand.quiet().await;
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_disconnect_during_the_wait_is_offline() {
    exercise(&[Answer::Then(Failure::Offline)], |mut stand| async move {
        stand.broken(Failure::Offline).await;
        stand.submit(Command::Disconnect).await;
        let next = stand.events.recv().await;
        assert!(matches!(next, Some(Event::Auth(Auth::Offline))));
        assert_eq!(stand.link(), Link::Idle);
        stand.quiet().await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_command_during_the_wait_is_refused_and_never_runs_later() {
    let answers = [Answer::Then(Failure::Offline), Answer::Online];
    exercise(&answers, |mut stand| async move {
        stand.broken(Failure::Offline).await;
        let send = |request| Dispatch {
            observed: 1,
            ..disconnected(Command::Send {
                request,
                peer: PeerId(5),
                text: "test".into(),
                reply_to: None,
                options: SendOptions::default(),
                draft: None,
            })
        };
        stand.commands.send(send(7)).await.unwrap();
        assert!(matches!(
            stand.events.recv().await,
            Some(Event::SendFailed {
                request: 7,
                error: Failure::Offline,
                ..
            })
        ));
        stand.online().await;
        // The window has not read of the return yet. The server of this test
        // knows no command, so it would complain about a repeated one.
        stand.commands.send(send(8)).await.unwrap();
        assert!(matches!(
            stand.events.recv().await,
            Some(Event::SendFailed {
                request: 8,
                error: Failure::Stale,
                ..
            })
        ));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_demanded_wait_during_the_repair_keeps_the_state() {
    let wait = Failure::FloodWait(40);
    let answers = [Answer::Then(Failure::Offline), Answer::Restore(wait)];
    exercise(&answers, |mut stand| async move {
        stand.broken(Failure::Offline).await;
        assert_eq!(stand.told().await, (vec![], wait));
        assert!(matches!(stand.link(), Link::Waiting { demanded: true, .. }));
        stand.submit(Command::Connect).await;
        let (states, again) = stand.told().await;
        assert!(states.is_empty() && matches!(again, Failure::FloodWait(39..=40)));
        assert_eq!(stand.opened.get(), 2);
    })
    .await;
}

/// The worker may plan an attempt then. The chats still have to go, because
/// nobody knows whether the session has ended.
#[tokio::test(start_paused = true)]
async fn a_failed_sign_out_is_offline_even_if_a_reconnect_is_planned() {
    let answers = [
        Answer::Then(Failure::Offline),
        Answer::SignOut(Failure::Offline),
    ];
    exercise(&answers, |mut stand| async move {
        stand.broken(Failure::Offline).await;
        stand.online().await;
        let leave = Dispatch {
            observed: 2,
            ..disconnected(Command::Logout)
        };
        stand.commands.send(leave).await.unwrap();
        let end = (vec![Some(Auth::Offline)], Failure::Offline);
        assert_eq!(stand.told().await, end);
        assert!(matches!(stand.link(), Link::Waiting { .. }));
    })
    .await;
}
