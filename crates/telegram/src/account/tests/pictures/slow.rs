// SPDX-License-Identifier: GPL-3.0-or-later
//! Pictures on a slow connection, where the answers come one after the other,
//! and during a wait which the server demands.
use super::*;
use tokio::time::Instant as Now;

const HISTORY: u32 = f::messages::GetHistory::CONSTRUCTOR_ID;
const FULL: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;
const ROWS: u32 = Messages::CONSTRUCTOR_ID;

/// The answers of a connection with this many bytes a second. One after 30
/// seconds is the timeout of `Wire`.
struct Pipe {
    rate: usize,
    busy: Cell<Option<Now>>,
}

impl Pipe {
    fn new(rate: usize) -> Rc<Self> {
        Rc::new(Self {
            rate,
            busy: Cell::new(None),
        })
    }

    fn answer(&self, body: Vec<u8>) -> Answer {
        let now = Now::now();
        let ready = now + Duration::from_millis(50);
        let start = self.busy.get().map_or(ready, |busy| busy.max(ready));
        let end = start + Duration::from_secs_f64(body.len() as f64 / self.rate as f64);
        self.busy.set(Some(end));
        match end - now {
            late if late > Duration::from_secs(30) => (30_000, Err(later())),
            wait => (wait.as_millis() as u64, Ok(body)),
        }
    }
}

/// Three photographs fit on the screen and a new one comes in every 300 ms. It
/// is asked for after a look of 150 ms. One which has arrived is not any more.
async fn scroll(w: &mut Window, seconds: u64, size: usize) {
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
            .map(|id| want(id, size))
            .filter(|want| !done.contains(&want.picture.id()))
            .collect();
        w.want(&list);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    w.want(&[]);
}

fn open_history() -> Command {
    Command::History {
        request: 1,
        peer: PeerId(6),
        before: None,
    }
}

fn check_shot(ticket: &Arc<()>) -> Command {
    Command::CheckShot {
        request: 7,
        rows: vec![chats::project(text(11).into(), None).unwrap().unwrap()],
        ticket: Arc::downgrade(ticket),
    }
}

/// Whether the check went well. The account must stay online.
async fn checked(w: &mut Window) -> bool {
    loop {
        match w.events.recv().await.unwrap() {
            Event::ShotChecked { result, .. } => return result.is_ok(),
            Event::Repairing | Event::Auth(Auth::Offline) => {
                panic!("a check has ended the connection")
            }
            _ => (),
        }
    }
}

fn flood(seconds: u32) -> Answer {
    let wait = RpcFailure::Other(Failure::FloodWait(seconds));
    (100, Err(wait))
}

#[tokio::test(start_paused = true)]
async fn whatever_has_been_passed_by_does_not_pile_up_before_a_command() {
    for rate in [1_250_000, 125_000, 32_000] {
        let pipe = Pipe::new(rate);
        let answer = move |call: &[u8]| {
            pipe.answer(match method(call) {
                FILE => good(call, 100_000).unwrap(),
                HISTORY => found(PeerId(6), text(3)),
                _ => panic!("unexpected RPC"),
            })
        };
        let ui = async move |w: &mut Window| {
            scroll(w, 20, 100_000).await;
            let asked = Now::now();
            w.submit(open_history());
            loop {
                match w.events.recv().await.unwrap() {
                    Event::History { .. } => break,
                    Event::Repairing | Event::Auth(Auth::Offline) => panic!("offline"),
                    _ => (),
                }
            }
            let two = Duration::from_secs_f64(2. * 100_000. / rate as f64);
            let late = asked.elapsed();
            assert!(late <= two + Duration::from_millis(200), "{rate}: {late:?}");
        };
        run(answer, ui).await;
    }
}

/// With 64 kbit/s two parts of 128 KiB take longer than any answer may.
#[tokio::test(start_paused = true)]
async fn pictures_leave_room_for_commands_on_a_very_slow_connection() {
    let (pipe, limits) = (Pipe::new(8_000), Rc::new(RefCell::new(Vec::new())));
    let seen = limits.clone();
    let answer = move |call: &[u8]| {
        pipe.answer(match method(call) {
            FILE => {
                let request = GetFile::from_boxed_bytes(call).unwrap();
                seen.borrow_mut().push(request.limit as usize);
                good(call, 300_000).unwrap()
            }
            _ => found(PeerId(6), text(3)),
        })
    };
    let ui = async |w: &mut Window| {
        w.want(&[want(1, 300_000), want(2, 300_000)]);
        for _ in 0..8 {
            let asked = Now::now();
            w.submit(open_history());
            loop {
                match w.events.recv().await.unwrap() {
                    Event::History { .. } => break,
                    Event::Repairing | Event::Auth(Auth::Offline) => panic!("offline"),
                    _ => (),
                }
            }
            assert!(asked.elapsed() < Duration::from_secs(15));
            w.rest(1).await;
        }
    };
    run(answer, ui).await;
    assert!(limits.borrow().iter().all(|limit| *limit == FIRST));
}

#[tokio::test(start_paused = true)]
async fn parts_become_small_again_when_the_connection_slows_down() {
    let limits = Rc::new(RefCell::new(Vec::new()));
    let seen = limits.clone();
    let answer = move |call: &[u8]| {
        let request = GetFile::from_boxed_bytes(call).unwrap();
        let mut limits = seen.borrow_mut();
        limits.push(request.limit as usize);
        let slow = limits.len() > 4;
        (if slow { 6_000 } else { 100 }, good(call, PART + 1000))
    };
    let ui = async |w: &mut Window| {
        w.want(&[want(1, PART + 1000)]);
        assert!(w.picture().await.1.is_ok());
        w.want(&[want(2, PART + 1000)]);
        assert!(w.picture().await.1.is_ok());
    };
    run(answer, ui).await;
    let expected = [&[FIRST; 4][..], &[PART], &[FIRST; 5]].concat();
    assert_eq!(*limits.borrow(), expected);
}

/// `Wire::within` takes silence for a broken connection.
#[tokio::test(start_paused = true)]
async fn parts_of_a_picture_show_that_the_connection_is_alive() {
    let answer = |call: &[u8]| match method(call) {
        FILE => (4_000, good(call, 4 * PART)),
        FULL => (13_000, Ok(documents::full(false))),
        _ => (100, Ok(found(PeerId(6), text(3)))),
    };
    let ui = async |w: &mut Window| {
        w.want(&[want(1, 4 * PART)]);
        w.rest(0).await;
        let consent = Arc::new(());
        w.submit(check_shot(&consent));
        assert!(!checked(w).await);
    };
    run(answer, ui).await;
}

#[tokio::test(start_paused = true)]
async fn a_demanded_wait_is_noticed_by_everything_that_loads_files() {
    // The user scrolls on, and the refused picture has left the list before
    // its answer comes.
    for delay in [150, 800, 1500] {
        let told = Rc::new(Cell::new(None::<Now>));
        let answer = move |_: &[u8]| {
            let now = Now::now();
            assert!(told.get().is_none_or(|told| told >= now), "{delay}");
            let answer = now + Duration::from_millis(delay);
            told.set(Some(told.get().unwrap_or(answer)));
            (delay, Err(RpcFailure::Other(Failure::FloodWait(60))))
        };
        run(answer, async |w: &mut Window| scroll(w, 58, 1000).await).await;
    }
    // Two are loaded at a time. The second one waits as well, and goes on.
    let first = Cell::new(true);
    let answer = move |call: &[u8]| match asked_photo(call) {
        1 if first.take() => flood(4),
        1 => (200, good(call, 1000)),
        _ => (200, good(call, 4 * FIRST)),
    };
    let ui = async |w: &mut Window| {
        w.want(&[want(1, 1000), want(2, 4 * FIRST)]);
        w.rest(3).await;
        assert_eq!(w.files().len(), 2);
        assert!(w.picture().await.1.is_ok() && w.picture().await.1.is_ok());
    };
    run(answer, ui).await;
}

#[tokio::test(start_paused = true)]
async fn a_wait_for_messages_stops_only_the_renewal() {
    let answer = |call: &[u8]| match method(call) {
        FULL => (10, Ok(documents::full(false))),
        ROWS => flood(600),
        FILE if asked_photo(call) == 1 => (10, Err(RpcFailure::File(FileRefusal::Expired))),
        FILE => (10, good(call, 1000)),
        _ => panic!("unexpected RPC"),
    };
    // A command has been told, or the queue itself.
    for by_command in [true, false] {
        let ui = async move |w: &mut Window| {
            if by_command {
                assert!(!{
                    let consent = Arc::new(());
                    w.submit(check_shot(&consent));
                    checked(w).await
                });
            }
            for _ in 0..3 {
                w.want(&[want(1, 1000)]);
                let told = w.picture().await.1.err();
                assert!(matches!(told, Some(PictureFailure::Wait(540..=600))));
                w.want(&[]);
                w.rest(1).await;
            }
            w.want(&[want(2, 1000)]);
            assert!(w.picture().await.1.is_ok());
            assert_eq!(w.count(ROWS), 1);
        };
        run(answer, ui).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_wait_is_still_owed_after_a_restart() {
    for refused in [FILE, ROWS] {
        let vault = Arc::new(TestVault::default());
        let answer = move |call: &[u8]| match method(call) {
            method if method == refused => flood(600),
            _ => (10, Err(RpcFailure::File(FileRefusal::Expired))),
        };
        for asked in [1, 0] {
            let ui = async move |w: &mut Window| {
                w.want(&[want(1, 1000)]);
                w.rest(30).await;
                assert_eq!(w.count(refused), asked);
            };
            start(&vault, answer, ui).await;
        }
    }
}

/// Two answers which never come do not hold both places until their timeout.
#[tokio::test(start_paused = true)]
async fn a_lost_answer_gives_its_place_back() {
    let answer = |call: &[u8]| match asked_photo(call) {
        1 | 2 => (30_000, Err(later())),
        _ => (100, good(call, 1000)),
    };
    let ui = async |w: &mut Window| {
        w.want(&[want(1, 1000), want(2, 1000)]);
        w.rest(1).await;
        w.want(&[want(3, 1000)]);
        let start = Now::now();
        assert!(w.picture().await.1.is_ok());
        assert!(start.elapsed() < Duration::from_secs(11));
    };
    run(answer, ui).await;
}

/// And two more which never come do not end the loading for good.
#[tokio::test(start_paused = true)]
async fn many_lost_answers_do_not_end_the_loading() {
    let answer = |call: &[u8]| match asked_photo(call) {
        1..=4 => (10_000_000, Err(later())),
        _ => (100, good(call, 1000)),
    };
    let ui = async |w: &mut Window| {
        for pair in [[1, 2], [3, 4]] {
            w.want(&pair.map(|id| want(id, 1000)));
            w.rest(12).await;
        }
        w.want(&[want(5, 1000)]);
        let start = Now::now();
        assert!(w.picture().await.1.is_ok());
        assert!(start.elapsed() < Duration::from_secs(100));
    };
    run(answer, ui).await;
}

/// A late answer is no longer on its way, so another lost one can follow.
#[tokio::test(start_paused = true)]
async fn a_late_answer_makes_room_for_the_next_lost_one() {
    let answer = |call: &[u8]| match asked_photo(call) {
        1 | 2 => (30_000, Err(later())),
        3 | 4 => (10_000_000, Err(later())),
        _ => (100, good(call, 1000)),
    };
    let ui = async |w: &mut Window| {
        for pair in [[1, 2], [3, 4]] {
            w.want(&pair.map(|id| want(id, 1000)));
            w.rest(12).await;
        }
        w.want(&[want(5, 1000)]);
        let start = Now::now();
        assert!(w.picture().await.1.is_ok());
        assert!(start.elapsed() < Duration::from_secs(12));
    };
    run(answer, ui).await;
}

/// Whatever was lost on the last connection takes nothing from a new one.
#[tokio::test(start_paused = true)]
async fn a_new_connection_owes_no_lost_answers() {
    let answer = |call: &[u8]| match asked_photo(call) {
        1..=4 => (10_000_000, Err(later())),
        _ => (100, good(call, 1000)),
    };
    let ui = async |w: &mut Window| {
        w.want(&[want(1, 1000), want(2, 1000)]);
        w.rest(1).await;
        w.want(&[]);
        w.rest(12).await;
        for (command, state) in [
            (Command::Disconnect, Auth::Offline),
            (Command::Connect, Auth::Authorized),
        ] {
            w.submit(command);
            while !matches!(w.events.recv().await, Some(Event::Auth(now)) if now == state) {}
        }
        w.want(&[want(3, 1000), want(4, 1000)]);
        w.rest(1).await;
        w.want(&[want(5, 1000)]);
        let start = Now::now();
        assert!(w.picture().await.1.is_ok());
        assert!(start.elapsed() < Duration::from_secs(12));
    };
    run(answer, ui).await;
}

/// The person scrolls while a good connection becomes a bad one.
#[tokio::test(start_paused = true)]
async fn a_command_is_answered_when_a_fast_connection_becomes_slow() {
    for (rate, seconds) in [
        (32_000, 40),
        (12_500, 20),
        (12_500, 40),
        (12_500, 60),
        (8_000, 40),
    ] {
        let (fast, slow) = (Pipe::new(1_250_000), Pipe::new(rate));
        let slowed = Rc::new(Cell::new(false));
        let now = slowed.clone();
        let answer = move |call: &[u8]| {
            let pipe = if now.get() { &slow } else { &fast };
            pipe.answer(match method(call) {
                FILE => good(call, 200_000).unwrap(),
                HISTORY => found(PeerId(6), text(3)),
                _ => panic!("unexpected RPC"),
            })
        };
        let ui = async move |w: &mut Window| {
            w.want(&[want(900, 200_000)]);
            assert!(w.picture().await.1.is_ok());
            w.want(&[]);
            w.rest(1).await;
            slowed.set(true);
            scroll(w, seconds, 200_000).await;
            w.submit(open_history());
            loop {
                match w.events.recv().await.unwrap() {
                    Event::History { .. } => break,
                    Event::Auth(Auth::Offline) => panic!("offline at {rate}, {seconds} s"),
                    _ => (),
                }
            }
        };
        run(answer, ui).await;
    }
}

/// The answer which demands the wait comes when its picture has no place any
/// more.
#[tokio::test(start_paused = true)]
async fn a_wait_in_a_late_answer_is_noticed() {
    for delay in [1_500, 9_000, 11_000, 25_000] {
        let told = Rc::new(Cell::new(None::<Now>));
        let late = Rc::new(Cell::new(0));
        let count = late.clone();
        let answer = move |_: &[u8]| {
            let now = Now::now();
            if told.get().is_some_and(|told| told < now) {
                count.set(count.get() + 1);
            }
            let answer = now + Duration::from_millis(delay);
            told.set(Some(told.get().unwrap_or(answer)));
            (delay, Err(RpcFailure::Other(Failure::FloodWait(600))))
        };
        run(answer, async |w: &mut Window| scroll(w, 120, 1000).await).await;
        assert_eq!(late.get(), 0, "answers after {delay} ms");
    }
}

/// In a quiet account nothing else would ask Telegram for a long time.
#[tokio::test(start_paused = true)]
async fn a_refused_session_is_noticed_at_once() {
    for refusal in [Failure::Revoked, Failure::ConflictingSession] {
        for ended in [true, false] {
            ENDED.set(None);
            let answer = move |_: &[u8]| (50, Err(RpcFailure::Other(refusal)));
            let ui = async move |w: &mut Window| {
                w.rest(5).await;
                while w.events.try_recv().is_ok() {}
                let before = MISSED.get();
                ENDED.set(ended.then_some(refusal));
                w.want(&[want(1, 1000), want(2, 1000), want(3, 1000)]);
                w.rest(3).await;
                let mut offline = false;
                while let Ok(event) = w.events.try_recv() {
                    offline |= matches!(event, Event::Auth(state) if state != Auth::Authorized);
                }
                // The answer to the account decides, and not the one to a
                // picture, and three refusals bring one question.
                assert_eq!(offline, ended, "{refusal:?}");
                if !ended {
                    assert_eq!(MISSED.get(), before + 1);
                }
            };
            run(answer, ui).await;
        }
    }
}

/// Both use the same method.
#[tokio::test(start_paused = true)]
async fn a_document_does_not_go_on_when_a_picture_has_been_told_to_wait() {
    const RANGE: usize = 64 * 1024;
    // The longest file which Oblique offers.
    let size = 4 * RANGE;
    let mut row = text(11);
    row.message.clear();
    row.media = Some(note(size).into());
    let told = Cell::new(None::<Now>);
    let answer = move |call: &[u8]| match method(call) {
        HISTORY | ROWS => (100, Ok(found(PeerId(6), row.clone()))),
        FULL => (100, Ok(documents::full(false))),
        _ => {
            let request = GetFile::from_boxed_bytes(call).unwrap();
            let now = Now::now();
            if let e::InputFileLocation::InputPhotoFileLocation(_) = request.location {
                told.set(Some(now + Duration::from_millis(100)));
                return flood(60);
            }
            assert!(told.get().is_none_or(|told| told >= now));
            let left = size - request.offset as usize;
            let bytes = vec![b'x'; left.min(request.limit as usize)];
            (100, Ok(part(e::storage::FileType::FileUnknown, &bytes)))
        }
    };
    let ui = async |w: &mut Window| {
        w.submit(open_history());
        let row = loop {
            if let Event::History { mut messages, .. } = w.events.recv().await.unwrap() {
                break messages.remove(0);
            }
        };
        let consent = Arc::new(());
        w.submit(Command::Download {
            request: 7,
            document: row.document.clone().unwrap(),
            ticket: Arc::downgrade(&consent),
        });
        w.want(&[want(1, 1000)]);
        loop {
            match w.events.recv().await.unwrap() {
                Event::DownloadFailed { .. } => break,
                Event::Downloaded { .. } => panic!("the wait was not noticed"),
                Event::Repairing | Event::Auth(Auth::Offline) => panic!("offline"),
                _ => (),
            }
        }
    };
    run(answer, ui).await;
}

pub(in crate::account::tests) fn note(size: usize) -> t::MessageMediaDocument {
    let file = t::Document {
        id: 42,
        access_hash: 81,
        file_reference: vec![1],
        date: 120,
        mime_type: "text/plain".to_owned(),
        size: size as i64,
        thumbs: None,
        video_thumbs: None,
        dc_id: 2,
        attributes: vec![
            t::DocumentAttributeFilename {
                file_name: "note.txt".into(),
            }
            .into(),
        ],
    };
    let mut media = t::MessageMediaDocument::from_bytes(&[0; 4]).unwrap();
    media.document = Some(file.into());
    media
}
