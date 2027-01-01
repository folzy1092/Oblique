// SPDX-License-Identifier: GPL-3.0-or-later
//! Pictures from other data centres than the one of the account, which is 2.
use super::*;
use crate::wire::{Centres, Opening, Reply};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicU8, AtomicUsize},
};
use tokio::time::{Instant as Now, sleep};

mod days;
mod ends;
mod lines;
mod shares;
mod slow;
mod trouble;

const EXPORT: u32 = f::auth::ExportAuthorization::CONSTRUCTOR_ID;
const HISTORY: u32 = f::messages::GetHistory::CONSTRUCTOR_ID;
/// What home gives out for one import.
const SECRET: [u8; 25] = *b"an exported authorization";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Did {
    Open,
    Ping,
    Export,
    Import,
    Verify,
    File,
    LogOut,
    Closed,
}
use Did::*;

/// What a test says about the nth such event at a data centre. None: it goes
/// well.
type Script = dyn Fn(i32, Did, usize) -> Option<Answer> + Send + Sync;

/// The other data centres. They know which keys belong to the account.
struct Town {
    begun: Now,
    /// When, where and what.
    log: Mutex<Vec<(u64, i32, Did)>>,
    asked: Mutex<Vec<Vec<u8>>>,
    /// When the answers to the parts on their way come, and whether from here.
    parts: Mutex<Vec<(Now, bool)>>,
    /// The line of the person, if it is a slow one.
    street: Option<Street>,
    size: usize,
    signed: Mutex<HashSet<u8>>,
    now: Mutex<HashMap<i32, u8>>,
    keys: AtomicU8,
    /// It does not know the key which it is shown.
    other: AtomicBool,
    user: Mutex<e::User>,
    /// This takes so many milliseconds more.
    slow: Mutex<Option<(Did, u64)>>,
    script: Box<Script>,
}

fn never() -> Option<Answer> {
    Some((10_000_000, Err(later())))
}

fn fails(failure: Failure) -> Option<Answer> {
    Some((10, Err(RpcFailure::Other(failure))))
}

impl Town {
    fn new(
        script: impl Fn(i32, Did, usize) -> Option<Answer> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Self::on(None, 1000, script)
    }

    fn on(
        street: Option<Street>,
        size: usize,
        script: impl Fn(i32, Did, usize) -> Option<Answer> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            begun: Now::now(),
            log: Default::default(),
            asked: Default::default(),
            parts: Default::default(),
            street,
            size,
            signed: Default::default(),
            now: Default::default(),
            keys: AtomicU8::new(1),
            other: Default::default(),
            user: Mutex::new(user(5, true)),
            slow: Default::default(),
            script: Box::new(script),
        })
    }

    /// How often this has happened there before.
    fn note(&self, dc: i32, did: Did) -> usize {
        let mut log = self.log.lock().unwrap();
        let before = log.iter().filter(|(_, at, what)| (*at, *what) == (dc, did));
        let before = before.count();
        log.push((self.begun.elapsed().as_millis() as u64, dc, did));
        before
    }

    fn did(&self, dc: i32) -> Vec<Did> {
        let log = self.log.lock().unwrap();
        let there = log.iter().filter(|(_, at, _)| *at == dc);
        there.map(|(_, _, did)| *did).collect()
    }

    fn count(&self, dc: i32, did: Did) -> usize {
        self.did(dc).into_iter().filter(|one| *one == did).count()
    }

    /// Connections which are open now, and the most at any time.
    fn lines(&self) -> (usize, usize) {
        let (mut now, mut most) = (0, 0);
        for (_, _, did) in self.log.lock().unwrap().iter() {
            match did {
                Open => now += 1,
                Closed => now -= 1,
                _ => (),
            }
            most = most.max(now);
        }
        (now, most)
    }

    fn travel(&self, answer: Answer) -> Answer {
        match (&self.street, answer) {
            (Some(street), (_, Ok(body))) => street.answer(body),
            (_, answer) => answer,
        }
    }

    /// A command has to wait for all of them.
    fn part(&self, far: bool, delay: u64) {
        let now = Now::now();
        let mut parts = self.parts.lock().unwrap();
        parts.retain(|(until, _)| *until > now);
        parts.push((now + Duration::from_millis(delay.min(30_000)), far));
        let there = parts.iter().filter(|(_, far)| *far).count();
        assert!(there <= 2 && parts.len() <= 4, "{there} of {}", parts.len());
    }

    /// Home, which gives out authorizations.
    fn export(&self, call: &[u8]) -> Answer {
        let export = f::auth::ExportAuthorization::from_boxed_bytes(call).unwrap();
        let before = self.note(export.dc_id, Export);
        (self.script)(export.dc_id, Export, before).unwrap_or_else(|| {
            let exported = t::auth::ExportedAuthorization {
                id: 5,
                bytes: SECRET.to_vec(),
            };
            let exported = e::auth::ExportedAuthorization::Authorization(exported);
            self.travel((10, Ok(exported.to_bytes())))
        })
    }
}

impl Centres for Town {
    fn open(self: Arc<Self>, dc: i32, key: Option<[u8; 256]>) -> Opening {
        Box::pin(async move {
            let before = self.note(dc, Open);
            // A new key takes three questions more, and each waits for its
            // answer.
            for _ in 0..if key.is_some() { 2 } else { 6 } {
                let (wait, _) = self.travel((10, Ok(vec![0; 300])));
                sleep(Duration::from_millis(wait)).await;
            }
            if let Some((wait, answer)) = (self.script)(dc, Open, before) {
                sleep(Duration::from_millis(wait)).await;
                answer?;
            }
            let key = match key {
                Some(key) if !self.other.load(Ordering::Relaxed) => key[0],
                _ => self.keys.fetch_add(1, Ordering::Relaxed),
            };
            self.now.lock().unwrap().insert(dc, key);
            Ok([key; 256])
        })
    }

    fn ask(&self, dc: i32, call: Vec<u8>) -> Reply {
        let did = match method(&call) {
            f::Ping::CONSTRUCTOR_ID => Ping,
            f::auth::ImportAuthorization::CONSTRUCTOR_ID => Import,
            f::auth::LogOut::CONSTRUCTOR_ID => LogOut,
            f::users::GetUsers::CONSTRUCTOR_ID => Verify,
            FILE => File,
            _ => panic!("an unexpected request to another data centre"),
        };
        let before = self.note(dc, did);
        let key = self.now.lock().unwrap()[&dc];
        let mut signed = self.signed.lock().unwrap();
        let answer = (self.script)(dc, did, before).unwrap_or_else(|| {
            let answer = match did {
                Ping => {
                    let pong = t::Pong {
                        msg_id: 1,
                        ping_id: 1,
                    };
                    Ok(e::Pong::Pong(pong).to_bytes())
                }
                Import => {
                    let import = f::auth::ImportAuthorization::from_boxed_bytes(&call).unwrap();
                    assert!((import.id, &import.bytes[..]) == (5, &SECRET[..]));
                    signed.insert(key);
                    let done = t::auth::Authorization {
                        setup_password_required: false,
                        otherwise_relogin_days: None,
                        tmp_sessions: None,
                        future_auth_token: None,
                        user: self.user.lock().unwrap().clone(),
                    };
                    Ok(e::auth::Authorization::Authorization(done).to_bytes())
                }
                Verify if signed.contains(&key) => {
                    let who = f::users::GetUsers::from_boxed_bytes(&call).unwrap();
                    assert!(matches!(&who.id[..], [e::InputUser::UserSelf]));
                    Ok(vec![self.user.lock().unwrap().clone()].to_bytes())
                }
                LogOut => {
                    signed.remove(&key);
                    Ok(sign_out::left())
                }
                _ if signed.contains(&key) => {
                    let part = GetFile::from_boxed_bytes(&call).unwrap().limit;
                    assert_eq!(part, FIRST as i32);
                    good(&call, self.size)
                }
                _ => Err(RpcFailure::Other(Failure::Revoked)),
            };
            self.travel((10, answer))
        });
        self.asked.lock().unwrap().push(call);
        let more = self.slow.lock().unwrap().filter(|(what, _)| *what == did);
        let (delay, answer) = answer;
        let delay = delay + more.map_or(0, |(_, more)| more);
        if did == File {
            self.part(true, delay);
        }
        Box::pin(async move {
            sleep(Duration::from_millis(delay)).await;
            answer
        })
    }

    fn closed(&self, dc: i32) {
        self.note(dc, Closed);
    }
}

/// So many bytes a second for all connections of the person together.
struct Street {
    rate: AtomicUsize,
    busy: Mutex<Option<Now>>,
}

impl Street {
    fn new(rate: usize) -> Option<Self> {
        Some(Self {
            rate: rate.into(),
            busy: Default::default(),
        })
    }

    fn answer(&self, body: Vec<u8>) -> Answer {
        let now = Now::now();
        let mut busy = self.busy.lock().unwrap();
        let ready = now + Duration::from_millis(50);
        let start = busy.map_or(ready, |busy| busy.max(ready));
        let rate = self.rate.load(Ordering::Relaxed) as f64;
        let end = start + Duration::from_secs_f64(body.len() as f64 / rate);
        *busy = Some(end);
        match end - now {
            late if late > Duration::from_secs(30) => (30_000, Err(later())),
            wait => (wait.as_millis() as u64, Ok(body)),
        }
    }
}

fn far(id: i32, dc: i32) -> WantedPicture {
    want_from(PeerId(6), id, dc, 1000)
}

/// The account at home, beside `town`. Home gives its own pictures and the
/// history of a chat.
async fn visit_with(
    vault: &Arc<TestVault>,
    town: &Arc<Town>,
    home: impl Fn(&[u8]) -> Option<Answer> + 'static,
    ui: impl AsyncFnOnce(&mut Window) + 'static,
) {
    let streets = town.clone();
    let answer = move |call: &[u8]| {
        if method(call) == EXPORT {
            return streets.export(call);
        }
        let answer = home(call).unwrap_or_else(|| {
            streets.travel(match method(call) {
                FILE => (10, good(call, streets.size)),
                HISTORY => (10, Ok(found(PeerId(6), text(3)))),
                _ => panic!("an unexpected request to home"),
            })
        });
        if method(call) == FILE {
            streets.part(false, answer.0);
        }
        answer
    };
    start_in(vault, town.clone(), answer, ui).await;
    // Whatever was open has been closed, and never two at one place.
    assert_eq!(town.lines().0, 0);
    let log = town.log.lock().unwrap();
    for dc in 1..=6 {
        let there = log.iter().filter(|(_, at, _)| *at == dc);
        let ways = there.filter(|(_, _, did)| matches!(did, Open | Closed));
        for (index, (_, _, did)) in ways.enumerate() {
            assert_eq!(*did, [Open, Closed][index % 2], "{dc}");
        }
    }
}

async fn visit(town: &Arc<Town>, ui: impl AsyncFnOnce(&mut Window) + 'static) {
    visit_with(&Default::default(), town, |_| None, ui).await;
}

fn history() -> Command {
    Command::History {
        request: 1,
        peer: PeerId(6),
        before: None,
    }
}

/// How long a command takes. No picture may end the connection meanwhile.
async fn answered(w: &mut Window) -> Duration {
    let asked = Now::now();
    w.submit(history());
    loop {
        match w.events.recv().await.unwrap() {
            Event::History { .. } => return asked.elapsed(),
            Event::Repairing | Event::Auth(Auth::Offline) => panic!("offline"),
            _ => (),
        }
    }
}

fn near(told: Option<PictureFailure>, expected: Option<PictureFailure>) -> bool {
    use PictureFailure::*;
    let about = |a: u32, b: u32| a.abs_diff(b) <= 1;
    match (told, expected) {
        (Some(Wait(a)), Some(Wait(b))) | (Some(Elsewhere(a)), Some(Elsewhere(b))) => about(a, b),
        (told, expected) => told == expected,
    }
}

#[tokio::test(start_paused = true)]
async fn a_picture_of_another_data_centre_is_loaded_there() {
    let vault = Arc::new(TestVault::default());
    let size = 2 * FIRST + 1000;
    let town = Town::on(None, size, |_, _, _| None);
    let ui = async move |w: &mut Window| {
        w.want(&[want_from(CHANNEL, 9, 4, size)]);
        assert!(*w.picture().await.1.ok().unwrap() == *jpeg(size));
        assert_eq!(w.asked.borrow().len(), 1);
        assert_eq!(w.count(EXPORT), 1);
    };
    visit_with(&vault, &town, |_| None, ui).await;
    let all = [Open, Ping, Export, Import, File, File, File, Closed];
    assert_eq!(town.did(4), all);
    let place = |offset: usize| GetFile {
        precise: false,
        cdn_supported: false,
        location: t::InputPhotoFileLocation {
            id: 9,
            access_hash: 90,
            file_reference: vec![1],
            thumb_size: "x".into(),
        }
        .into(),
        offset: offset as i64,
        limit: FIRST as i32,
    };
    let files: Vec<_> = {
        let asked = town.asked.lock().unwrap();
        let files = asked.iter().filter(|call| method(call) == FILE);
        files
            .map(|call| GetFile::from_boxed_bytes(call).unwrap())
            .collect()
    };
    assert!(files == [0, FIRST, 2 * FIRST].map(place));
    // The key has been kept, so nothing is imported after a restart.
    town.log.lock().unwrap().clear();
    let ui = async move |w: &mut Window| {
        w.want(&[want_from(CHANNEL, 9, 4, size)]);
        assert!(w.picture().await.1.is_ok());
    };
    visit_with(&vault, &town, |_| None, ui).await;
    assert_eq!(town.did(4), [Open, Ping, Verify, File, File, File, Closed]);
}

#[tokio::test(start_paused = true)]
async fn the_small_picture_of_a_person_comes_from_there_too() {
    let town = Town::new(|_, _, _| None);
    let ui = async |w: &mut Window| {
        w.want(&[faces::face(PeerId(6), 1000, 4)]);
        assert!(w.picture().await.1.is_ok());
        // Nobody knows this one.
        w.want(&[faces::face(PeerId(6), 1001, 77)]);
        assert_eq!(
            w.picture().await.1.err(),
            Some(PictureFailure::Elsewhere(900))
        );
    };
    visit(&town, ui).await;
    assert_eq!(town.count(4, File), 1);
    assert_eq!(town.count(77, Open), 0);
}

/// An old reference is renewed at home, from the message.
#[tokio::test(start_paused = true)]
async fn an_old_reference_is_renewed_at_home() {
    let town = Town::new(|_, did, before| {
        let expired = (10, Err(RpcFailure::File(FileRefusal::Expired)));
        (did == File && before == 0).then_some(expired)
    });
    let home = |call: &[u8]| {
        assert_eq!(method(call), Messages::CONSTRUCTOR_ID);
        let mut message = fresh(PeerId(6), 9, 9, 2);
        message.media = Some(media(9, 4, 2, 1000).into());
        Some((10, Ok(found(PeerId(6), message))))
    };
    let ui = async |w: &mut Window| {
        w.want(&[far(9, 4)]);
        assert!(w.picture().await.1.is_ok());
        assert_eq!(w.count(Messages::CONSTRUCTOR_ID), 1);
    };
    visit_with(&Default::default(), &town, home, ui).await;
    assert_eq!(town.count(4, File), 2);
    let asked = town.asked.lock().unwrap();
    let last = GetFile::from_boxed_bytes(asked.last().unwrap()).unwrap();
    let e::InputFileLocation::InputPhotoFileLocation(place) = last.location else {
        panic!("not a photograph")
    };
    assert_eq!(place.file_reference, [2]);
}

/// Two are silent, and however much is wanted from there, the others go on.
#[tokio::test(start_paused = true)]
async fn data_centres_do_not_wait_for_each_other() {
    let town = Town::new(|dc, did, _| match (dc, did) {
        (4 | 5, _) => never(),
        _ => None,
    });
    let ui = async |w: &mut Window| {
        let begun = Now::now();
        let silent = [(11, 4), (12, 4), (13, 5), (14, 5)].map(|(id, dc)| far(id, dc));
        w.want(&[&silent[..], &[far(3, 1), want(4, 1000), far(5, 3)]].concat());
        let mut came = Vec::new();
        for _ in 0..3 {
            let (want, result) = w.picture().await;
            assert!(result.is_ok());
            came.push(want.message.0);
        }
        came.sort();
        assert_eq!(came, [3, 4, 5]);
        assert!(begun.elapsed() < Duration::from_secs(1));
        assert!(answered(w).await < Duration::from_millis(100));
    };
    visit(&town, ui).await;
    assert_eq!(town.did(4), [Open, Closed]);
    assert_eq!(town.did(5), [Open, Closed]);
}
