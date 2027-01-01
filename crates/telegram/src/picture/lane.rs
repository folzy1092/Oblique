// SPDX-License-Identifier: GPL-3.0-or-later
//! Loads the pictures on the screen beside the commands of the account. All
//! answers come through the line of the person, so a command can wait for the
//! parts on their way, and only for these. No trouble with a picture ends the
//! connection. One which is kept in another data centre is asked for there.
use super::{
    MAX_PICTURE_FILE, PhotoId, Picture, PictureFile,
    shares::{Share, Shares},
};
use crate::{
    Event, Failure, MessageId, PeerId, chats,
    guest::{Guests, Refusal, Shut},
    wire::{Courier, FileRefusal, RpcFailure},
};
use grammers_client::tl::{Identifiable, enums as e, functions as f, types as t};
use grammers_session::{
    Session,
    types::{PeerAuth, PeerKind, PeerRef},
};
use std::{
    cell::Cell,
    future::{Future, pending, poll_fn},
    ops::Deref,
    pin::Pin,
    rc::Rc,
    sync::Arc,
    task::Poll,
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch},
    time::{Instant, sleep_until},
};
use zeroize::Zeroizing;

/// At a time from home. An answer to a command waits for at most this many
/// parts, and for as many others, see `lost` and `Shares`.
pub(super) const LOADING: usize = 2;
/// Loaded or being loaded, and not yet taken by the window. From home, and once
/// more from all other data centres.
const AHEAD: usize = 4;
/// As in MawGram. Offsets and lengths are multiples of it.
const PART: usize = 128 * 1024;
/// Until the connection has shown that it is fast enough: with 64 kbit/s two
/// parts of the usual size take longer than the account waits for an answer.
const FIRST: usize = 32 * 1024;
/// A whole part within this time lets the parts grow.
const QUICK: Duration = Duration::from_secs(1);
/// A part which takes longer makes them small again.
pub(super) const SLOW: Duration = Duration::from_secs(5);
/// During a longer wait the window hears that it goes on later.
const LONG: Duration = Duration::from_secs(5);
/// What has been loaded already is worth a longer one, see `Order::part`.
const WORTH: Duration = Duration::from_secs(60);
/// So many waits in a row without an answer are a failure. The window
/// tries such a picture again a few times only, so this has an end.
const WAITS: usize = 5;
/// The seconds after which the window asks again at the latest.
const RARELY: u32 = 900;
/// After this time without an answer a picture which nobody sees loses its
/// place. Its answer can still come, so only `LOADING` places are given away.
pub(super) const LOST: Duration = Duration::from_secs(10);
/// After this time no answer is expected any more.
const GONE: Duration = Duration::from_secs(60);
const FILE: u32 = f::upload::GetFile::CONSTRUCTOR_ID;
/// The methods whose waits concern the pictures.
pub(crate) const METHODS: [u32; 3] = [
    FILE,
    f::messages::GetMessages::CONSTRUCTOR_ID,
    f::channels::GetMessages::CONSTRUCTOR_ID,
];
/// A window shows fewer. The rest of a longer list is not looked at.
const LIST: usize = 64;

/// A picture on the screen, and the message which shows it.
#[derive(Clone)]
pub struct WantedPicture {
    pub peer: PeerId,
    pub message: MessageId,
    pub picture: Arc<Picture>,
    pub file: PictureFile,
    /// How often the window has been told about this picture. It is loaded
    /// again only with another number.
    pub answers: u32,
}

impl WantedPicture {
    fn key(&self) -> Key {
        (self.picture.id(), self.file, self.answers)
    }
}

impl PartialEq for WantedPicture {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

pub(super) type Key = (PhotoId, PictureFile, u32);

/// A whole JPEG file. No other one is loaded in its place while it exists, so
/// take the bytes out of the event soon.
pub struct LoadedPicture {
    bytes: Zeroizing<Vec<u8>>,
    _room: Option<OwnedSemaphorePermit>,
}

impl LoadedPicture {
    #[cfg(feature = "lab")]
    pub fn lab(bytes: Vec<u8>) -> Self {
        Self {
            bytes: bytes.into(),
            _room: None,
        }
    }

    pub fn take(mut self) -> Zeroizing<Vec<u8>> {
        std::mem::take(&mut self.bytes)
    }
}

impl Deref for LoadedPicture {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureFailure {
    /// The network or the server. A later try can succeed.
    Later,
    /// Telegram demands a wait of so many seconds. Then it can be loaded.
    Wait(u32),
    /// Telegram does not give this file, or it is not what it should be.
    Gone,
    /// It is kept in another data centre, and nothing comes from there now. It
    /// is worth asking again after so many seconds.
    Elsewhere(u32),
}

enum Trouble {
    Failed(PictureFailure),
    Expired,
    /// Nothing may be asked there now.
    Paused,
    /// It has left the list, or it has to wait for long. Nobody is told here,
    /// see `Lane::start`.
    Stopped,
}

impl From<PictureFailure> for Trouble {
    fn from(failure: PictureFailure) -> Self {
        Self::Failed(failure)
    }
}

impl From<RpcFailure> for Trouble {
    fn from(error: RpcFailure) -> Self {
        Self::Failed(match error {
            RpcFailure::File(FileRefusal::Expired) => return Self::Expired,
            RpcFailure::File(FileRefusal::Elsewhere) => PictureFailure::Elsewhere(RARELY),
            RpcFailure::File(FileRefusal::Invalid) => PictureFailure::Gone,
            RpcFailure::Other(Failure::FloodWait(_)) => return Self::Paused,
            RpcFailure::Other(Failure::Denied) => PictureFailure::Gone,
            // A refused session: see `Shared::learn`.
            _ => PictureFailure::Later,
        })
    }
}

impl From<Refusal> for Trouble {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Rpc(error) => error.into(),
            Refusal::Shut => Self::Paused,
            Refusal::Unseen | Refusal::SignedOut | Refusal::Closed => Self::Stopped,
        }
    }
}

type Work = Pin<Box<dyn Future<Output = Result<Zeroizing<Vec<u8>>, Trouble>>>>;

struct Running {
    key: Key,
    far: Option<i32>,
    room: OwnedSemaphorePermit,
    work: Work,
    /// It has left the list. The request on its way keeps this place, because
    /// its answer still comes through the connection. No other one follows.
    stop: Rc<Cell<bool>>,
    /// When it has left the list.
    left: Option<Instant>,
}

pub(crate) struct Lane {
    wanted: watch::Receiver<Vec<WantedPicture>>,
    events: mpsc::Sender<Event>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    room: Arc<Semaphore>,
    far_room: Arc<Semaphore>,
    guests: Rc<Guests>,
    shares: Rc<Shares>,
    courier: Option<Courier>,
    running: Vec<Running>,
    /// Without a place, and since when. Their answers still take time on the
    /// connection, and one of them can demand a wait.
    lost: Vec<(Instant, Work)>,
    /// Told to the window, which has not yet taken them from its list.
    told: Vec<Key>,
    ready: Option<Event>,
    /// The size of the parts on this connection.
    pace: Rc<Cell<usize>>,
}

impl Lane {
    pub(crate) fn new(
        wanted: &watch::Sender<Vec<WantedPicture>>,
        events: mpsc::Sender<Event>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
        guests: Rc<Guests>,
    ) -> Self {
        Self {
            wanted: wanted.subscribe(),
            events,
            wake,
            room: Arc::new(Semaphore::new(AHEAD)),
            far_room: Arc::new(Semaphore::new(AHEAD)),
            guests,
            shares: Default::default(),
            courier: None,
            running: Vec::new(),
            lost: Vec::new(),
            told: Vec::new(),
            ready: None,
            pace: Default::default(),
        }
    }

    /// Before each round of the account. None without a signed-in connection:
    /// whatever has been begun on the last one is forgotten.
    pub(crate) fn attach(&mut self, courier: Option<Courier>) {
        match courier {
            Some(courier) if self.courier.is_none() => {
                self.courier = Some(courier);
                self.pace = Rc::new(Cell::new(FIRST));
                self.shares = Default::default();
            }
            Some(_) => (),
            None => {
                self.courier = None;
                self.running.clear();
                self.lost.clear();
                self.told.clear();
                self.ready = None;
            }
        }
    }

    /// Do `work`, and load pictures while it waits.
    pub(crate) async fn beside<T>(&mut self, work: impl Future<Output = T>) -> T {
        let mut work = std::pin::pin!(work);
        loop {
            tokio::select! {
                biased;
                done = &mut work => return done,
                _ = self.step() => (),
            }
        }
    }

    /// Everything begun here is kept in `self`, so it may be dropped halfway.
    async fn step(&mut self) {
        if self.ready.is_some() {
            let Ok(place) = self.events.reserve().await else {
                return pending().await;
            };
            place.send(self.ready.take().expect("checked above"));
            if let Some(wake) = &self.wake {
                wake();
            }
            return;
        }
        self.tidy();
        let Some(blocked) = self.start() else {
            return;
        };
        let (room, far_room) = (self.room.clone(), self.far_room.clone());
        let home = self.running.iter().filter(|one| one.far.is_none());
        let lost = home.filter_map(|one| one.left).min();
        let lost = lost.filter(|_| self.lost.len() < self.shares.left());
        let gone = self.lost.iter().map(|(since, _)| *since + GONE).min();
        tokio::select! {
            changed = self.wanted.changed() => if changed.is_err() {
                // The window has gone. The account ends in a moment.
                pending().await
            },
            (index, result) = finished(&mut self.running) => self.finish(index, result),
            _ = until(blocked.paused) => (),
            _ = until(lost.map(|left| left + LOST)) => (),
            _ = until(gone) => (),
            _ = answered(&mut self.lost) => (),
            _ = room.acquire(), if blocked.short => (),
            // The two sides are apart: the wrong one has room at once, again
            // and again.
            _ = far_room.acquire(), if blocked.far_short => (),
            _ = self.shares.changed.notified() => (),
            _ = until(self.shares.silent_at()) => (),
            _ = until(self.guests.idle_at()) => self.guests.sweep(),
        }
    }

    /// Whatever has left the list stops and loses its place in time.
    fn tidy(&mut self) {
        let wanted = self.wanted.borrow_and_update();
        let index = |key: &Key| wanted.iter().take(LIST).position(|w| w.key() == *key);
        let listed = |key: &Key| index(key).is_some();
        self.told.retain(listed);
        for one in &mut self.running {
            let stop = !listed(&one.key);
            one.stop.set(stop);
            one.left = one.left.filter(|_| stop).or(stop.then(Instant::now));
        }
        self.lost.retain(|(since, _)| since.elapsed() < GONE);
        // One of another data centre has a place of its own there.
        let lost = |one: &Running| {
            one.far.is_none() && one.left.is_some_and(|left| left.elapsed() >= LOST)
        };
        while self.lost.len() < self.shares.left()
            && let Some(index) = self.running.iter().position(lost)
        {
            // Whatever takes so long is not fast.
            self.pace.set(FIRST);
            let work = self.running.swap_remove(index).work;
            self.lost.push((Instant::now(), work));
        }
        self.shares.give(self.lost.len(), index);
    }

    /// Begin whatever can be loaded now, in the order of the list. None if the
    /// window has to be told something first.
    fn start(&mut self) -> Option<Blocked> {
        let mut blocked = Blocked::default();
        let Some(courier) = self.courier.clone() else {
            return Some(blocked);
        };
        for index in 0..LIST {
            let Some(want) = self.wanted.borrow().get(index).cloned() else {
                break;
            };
            let key = want.key();
            if self.told.contains(&key) || self.running.iter().any(|one| one.key == key) {
                continue;
            }
            let far = match place(&courier, &want) {
                Ok(far) => far,
                Err(failure) => {
                    self.tell(key, Err(failure));
                    return None;
                }
            };
            let shut = match far {
                Some(dc) => self.guests.shut(dc),
                None => courier.ready_at(FILE).map(|until| Shut {
                    until,
                    demanded: true,
                }),
            };
            if let Some(Shut { until, demanded }) = shut {
                let rest = until - Instant::now();
                if rest > LONG {
                    let rest = rest.as_secs().saturating_add(1);
                    let rest = rest.try_into().unwrap_or(u32::MAX);
                    let failure = match demanded {
                        true => PictureFailure::Wait(rest),
                        false => PictureFailure::Elsewhere(rest.min(RARELY)),
                    };
                    self.tell(key, Err(failure));
                    return None;
                }
                blocked.paused = Some(blocked.paused.map_or(until, |at| at.min(until)));
                continue;
            }
            let busy = self.running.iter().filter(|one| one.far == far).count();
            let (places, room, short) = match far {
                None => (LOADING, &self.room, &mut blocked.short),
                Some(_) => (1, &self.far_room, &mut blocked.far_short),
            };
            if busy >= places {
                continue;
            }
            match room.clone().try_acquire_owned() {
                Ok(room) => self.begin(courier.clone(), want, far, room),
                Err(_) => *short = true,
            }
        }
        Some(blocked)
    }

    fn begin(
        &mut self,
        courier: Courier,
        want: WantedPicture,
        far: Option<i32>,
        room: OwnedSemaphorePermit,
    ) {
        let stop = Rc::new(Cell::new(false));
        let order = Order {
            courier,
            guests: self.guests.clone(),
            shares: self.shares.clone(),
            want,
            far,
            stop: stop.clone(),
            pace: self.pace.clone(),
        };
        self.running.push(Running {
            key: order.want.key(),
            far,
            room,
            work: Box::pin(order.load()),
            stop,
            left: None,
        });
    }

    fn finish(&mut self, index: usize, result: Result<Zeroizing<Vec<u8>>, Trouble>) {
        let Running { key, room, .. } = self.running.swap_remove(index);
        let result = match result {
            Ok(bytes) => Ok(LoadedPicture {
                bytes,
                _room: Some(room),
            }),
            // If it is still in the list, it begins again.
            Err(Trouble::Stopped | Trouble::Paused) => return,
            Err(Trouble::Failed(failure)) => Err(failure),
            Err(Trouble::Expired) => Err(PictureFailure::Gone),
        };
        self.tell(key, result);
    }

    fn tell(&mut self, key: Key, result: Result<LoadedPicture, PictureFailure>) {
        self.told.push(key);
        let (photo, file, _) = key;
        self.ready = Some(Event::Picture {
            photo,
            file,
            result,
        });
    }
}

/// What has to happen before the next picture of the list can begin.
#[derive(Default)]
struct Blocked {
    /// A short wait ends.
    paused: Option<Instant>,
    /// The window takes one of those which are ready.
    short: bool,
    far_short: bool,
}

/// The data centre which keeps the picture. None for the one of the account.
fn place(courier: &Courier, want: &WantedPicture) -> Result<Option<i32>, PictureFailure> {
    let source = want.picture.source.as_ref().ok_or(PictureFailure::Gone)?;
    let home = courier.session.home_dc_id();
    if home.map_err(|_| PictureFailure::Later)? == source.dc {
        Ok(None)
    } else if courier.session.knows(source.dc) {
        Ok(Some(source.dc))
    } else {
        Err(PictureFailure::Elsewhere(RARELY))
    }
}

async fn until(deadline: Option<Instant>) {
    match deadline {
        Some(time) => sleep_until(time).await,
        None => pending().await,
    }
}

/// One of them has got its answer, or its request has failed.
async fn answered(lost: &mut Vec<(Instant, Work)>) {
    poll_fn(|cx| {
        let before = lost.len();
        lost.retain_mut(|(_, work)| work.as_mut().poll(cx).is_pending());
        match lost.len() < before {
            true => Poll::Ready(()),
            false => Poll::Pending,
        }
    })
    .await
}

async fn finished(running: &mut [Running]) -> (usize, Result<Zeroizing<Vec<u8>>, Trouble>) {
    poll_fn(|cx| {
        for (index, one) in running.iter_mut().enumerate() {
            if let Poll::Ready(result) = one.work.as_mut().poll(cx) {
                return Poll::Ready((index, result));
            }
        }
        Poll::Pending
    })
    .await
}

/// One picture to load.
struct Order {
    courier: Courier,
    guests: Rc<Guests>,
    shares: Rc<Shares>,
    want: WantedPicture,
    far: Option<i32>,
    stop: Rc<Cell<bool>>,
    pace: Rc<Cell<usize>>,
}

impl Order {
    async fn load(self) -> Result<Zeroizing<Vec<u8>>, Trouble> {
        match self.fetch().await {
            Err(Trouble::Expired) if self.stop.get() => Err(Trouble::Stopped),
            Err(Trouble::Expired) => {
                self.renew().await?;
                self.fetch().await
            }
            done => done,
        }
    }

    /// Room on the line of the person for an answer about a picture which is
    /// not at home.
    async fn share(&self) -> Result<Share, Trouble> {
        let share = self.shares.take(self.want.key()).await;
        share.filter(|_| !self.stop.get()).ok_or(Trouble::Stopped)
    }

    /// One part of the file. The others stay where they are during a wait:
    /// with one after every few parts a picture which begins anew would never
    /// come. Before the first part only a short one is waited for.
    async fn part(&self, request: &f::upload::GetFile) -> Result<e::upload::File, Trouble> {
        let most = if request.offset > 0 { WORTH } else { LONG };
        for _ in 0..WAITS {
            match self.ask(request).await {
                Err(Trouble::Paused) => (),
                answer => return answer,
            }
            let until = match self.far {
                Some(dc) => self.guests.shut(dc).map(|shut| shut.until),
                None => self.courier.ready_at(FILE),
            };
            let until = until.unwrap_or_else(Instant::now);
            if until - Instant::now() > most {
                return Err(Trouble::Stopped);
            }
            // Nobody is told when it leaves the list, and then it must not
            // keep its place.
            while Instant::now() < until {
                sleep_until(until.min(Instant::now() + QUICK)).await;
                if self.stop.get() {
                    return Err(Trouble::Stopped);
                }
            }
        }
        Err(PictureFailure::Later.into())
    }

    /// Wherever the picture is kept.
    async fn ask(&self, request: &f::upload::GetFile) -> Result<e::upload::File, Trouble> {
        let Some(dc) = self.far else {
            let start = Instant::now();
            let answer = self.courier.ask(request).await;
            let time = start.elapsed();
            let full = |file: &e::upload::File| match file {
                e::upload::File::File(file) => file.bytes.len() == request.limit as usize,
                _ => false,
            };
            if answer.is_ok() {
                self.shares.heard(start);
            }
            if time > SLOW {
                self.pace.set(FIRST);
            } else if time < QUICK && answer.as_ref().is_ok_and(full) {
                self.pace.set(PART);
            }
            return Ok(answer?);
        };
        let mut signed_out = false;
        loop {
            self.guests.enter(dc, &self.stop).await?;
            let share = self.share().await?;
            match self.guests.ask(dc, request).await {
                // Other pictures went first for so long that it was closed.
                Err(Refusal::Closed) => (),
                // Once more after a new authorization.
                Err(Refusal::SignedOut) if !signed_out => signed_out = true,
                answer => {
                    if let Ok(e::upload::File::File(file)) = &answer {
                        share.answered(file.bytes.len());
                    }
                    return Ok(answer?);
                }
            }
        }
    }

    async fn fetch(&self) -> Result<Zeroizing<Vec<u8>>, Trouble> {
        let Self { want, .. } = self;
        let source = want.picture.source.as_ref().ok_or(PictureFailure::Gone)?;
        let peer = match source.face {
            Some(owner) => Some(self.owner(owner).await?),
            None => None,
        };
        // The file of a face has the length which its last part gives it.
        let size = match want.file.size() {
            0 => MAX_PICTURE_FILE as usize,
            size => size,
        };
        let mut bytes = Zeroizing::new(Vec::new());
        let mut whole = false;
        while bytes.len() < size && !whole {
            if self.stop.get() {
                return Err(Trouble::Stopped);
            }
            // The offset has to be a multiple of the length. Large parts from
            // elsewhere would take the room which a command needs when the
            // line slows down.
            let part = match self.pace.get() {
                part if self.far.is_none() && bytes.len().is_multiple_of(part) => part,
                _ => FIRST,
            };
            let request = f::upload::GetFile {
                precise: false,
                // Then the server answers with the file and not with the
                // address of a cache for popular ones.
                cdn_supported: false,
                location: match &peer {
                    Some(peer) => t::InputPeerPhotoFileLocation {
                        big: false,
                        peer: peer.clone(),
                        photo_id: want.picture.id.0,
                    }
                    .into(),
                    None => t::InputPhotoFileLocation {
                        id: want.picture.id.0,
                        access_hash: source.access_hash,
                        file_reference: source.reference().clone(),
                        thumb_size: char::from(want.file.letter).into(),
                    }
                    .into(),
                },
                offset: bytes.len() as i64,
                limit: part as i32,
            };
            let e::upload::File::File(answer) = self.part(&request).await? else {
                return Err(PictureFailure::Gone.into());
            };
            let answer = Zeroizing::new(answer.bytes);
            whole = peer.is_some() && answer.len() < part;
            if !whole && answer.len() != part.min(size - bytes.len()) {
                return Err(PictureFailure::Gone.into());
            }
            bytes.extend_from_slice(&answer);
        }
        // Without its last part it is too long.
        if peer.is_some() && !whole {
            return Err(PictureFailure::Gone.into());
        }
        // The type which the server names is not looked at, as in MawGram.
        if !bytes.starts_with(b"\xff\xd8\xff") {
            return Err(PictureFailure::Gone.into());
        }
        Ok(bytes)
    }

    /// The person or the chat of a small photograph, by which it is asked for.
    async fn owner(&self, (peer, hash): (PeerId, Option<i64>)) -> Result<e::InputPeer, Trouble> {
        let id = grammers_session::types::PeerId::from_bot_api_dialog_id(peer.0);
        let id = id.ok_or(PictureFailure::Gone)?;
        let known = self.courier.session.peer_ref(id).await;
        let known = known.map_err(|_| PictureFailure::Later)?;
        let named = || {
            let auth = PeerAuth::from_hash(hash?);
            Some(PeerRef { id, auth })
        };
        Ok(known.or_else(named).ok_or(PictureFailure::Gone)?.into())
    }

    /// Read the message again. It must still show this photograph openly.
    async fn renew(&self) -> Result<(), Trouble> {
        let Self { courier, want, .. } = self;
        let source = want.picture.source.as_ref().ok_or(PictureFailure::Gone)?;
        // There is no message to read again.
        if source.face.is_some() {
            return Err(PictureFailure::Gone.into());
        }
        let peer = grammers_session::types::PeerId::from_bot_api_dialog_id(want.peer.0);
        let peer = peer.ok_or(PictureFailure::Gone)?;
        let channel = peer.kind() == PeerKind::Channel;
        let _share = match self.far {
            Some(_) => Some(self.share().await?),
            None => None,
        };
        let id = vec![t::InputMessageId { id: want.message.0 }.into()];
        let answer = if channel {
            let known = courier.session.peer_ref(peer).await;
            let known = known.map_err(|_| PictureFailure::Later)?;
            let channel = known.ok_or(PictureFailure::Gone)?.into();
            courier.ask(&f::channels::GetMessages { channel, id }).await
        } else {
            courier.ask(&f::messages::GetMessages { id }).await
        };
        let rows = match answer {
            Ok(e::messages::Messages::Messages(batch)) => batch.messages,
            Ok(e::messages::Messages::Slice(batch)) => batch.messages,
            Ok(e::messages::Messages::ChannelMessages(batch)) => batch.messages,
            Ok(e::messages::Messages::NotModified(_)) => Vec::new(),
            // This wait does not concern the pictures with a good reference.
            Err(RpcFailure::Other(Failure::FloodWait(seconds))) => {
                return Err(PictureFailure::Wait(seconds).into());
            }
            Err(error) => return Err(error.into()),
        };
        let fresh = rows
            .into_iter()
            .filter_map(|raw| chats::project(raw, None).ok()?)
            .find(|row| row.id == want.message && row.peer == want.peer)
            .and_then(|row| row.extra.picture.clone())
            .filter(|picture| picture.id == want.picture.id);
        let fresh = fresh.as_ref().and_then(|picture| picture.source.as_ref());
        let reference = fresh.ok_or(PictureFailure::Gone)?.reference().clone();
        let mut known = source.reference();
        if *known == reference {
            return Err(PictureFailure::Gone.into());
        }
        *known = reference;
        Ok(())
    }
}
