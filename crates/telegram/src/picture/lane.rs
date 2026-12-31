// SPDX-License-Identifier: GPL-3.0-or-later
//! Loads the pictures on the screen beside the commands of the account. No
//! command waits for a picture, and no trouble with one ends the connection.
//! Only from the home data centre: another one needs an authorization there.
use super::{PhotoId, Picture, PictureFile};
use crate::{
    Event, Failure, MessageId, PeerId, chats,
    wire::{Courier, FileRefusal, RpcFailure},
};
use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::{Session, types::PeerKind};
use std::{
    future::{Future, pending, poll_fn},
    ops::Deref,
    pin::Pin,
    sync::Arc,
    task::Poll,
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch},
    time::{Instant, sleep_until},
};
use zeroize::Zeroizing;

/// At a time. An answer to a command waits for at most this many parts.
const LOADING: usize = 2;
/// Loaded or being loaded, and not yet taken by the window.
const AHEAD: usize = 4;
/// As in MawGram. Offsets and lengths are multiples of it.
const PART: usize = 128 * 1024;
/// A window shows fewer. The rest of a longer list is not looked at.
const LIST: usize = 64;

/// A picture on the screen, and the message which shows it.
#[derive(Clone)]
pub struct WantedPicture {
    pub peer: PeerId,
    pub message: MessageId,
    pub picture: Arc<Picture>,
    pub file: PictureFile,
}

impl WantedPicture {
    fn key(&self) -> Key {
        (self.picture.id(), self.file)
    }
}

impl PartialEq for WantedPicture {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

type Key = (PhotoId, PictureFile);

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
    /// Telegram does not give this file, or it is not what it should be.
    Gone,
    /// It is kept in another data centre, where Oblique does not sign in.
    Elsewhere,
}

enum Trouble {
    Failed(PictureFailure),
    Expired,
    Wait(u32),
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
            RpcFailure::File(FileRefusal::Elsewhere) => PictureFailure::Elsewhere,
            RpcFailure::Other(Failure::FloodWait(seconds)) => return Self::Wait(seconds),
            RpcFailure::Other(Failure::Denied | Failure::Protocol) => PictureFailure::Gone,
            // A refused session is noticed by the account itself.
            _ => PictureFailure::Later,
        })
    }
}

type Work = Pin<Box<dyn Future<Output = Result<Zeroizing<Vec<u8>>, Trouble>>>>;

struct Running {
    key: Key,
    room: OwnedSemaphorePermit,
    work: Work,
}

pub(crate) struct Lane {
    wanted: watch::Receiver<Vec<WantedPicture>>,
    events: mpsc::Sender<Event>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    room: Arc<Semaphore>,
    courier: Option<Courier>,
    running: Vec<Running>,
    /// Told to the window, which has not yet taken them from its list.
    told: Vec<Key>,
    ready: Option<Event>,
    paused: Option<Instant>,
}

impl Lane {
    pub(crate) fn new(
        wanted: &watch::Sender<Vec<WantedPicture>>,
        events: mpsc::Sender<Event>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self {
            wanted: wanted.subscribe(),
            events,
            wake,
            room: Arc::new(Semaphore::new(AHEAD)),
            courier: None,
            running: Vec::new(),
            told: Vec::new(),
            ready: None,
            paused: None,
        }
    }

    /// Before each round of the account. None without a signed-in connection:
    /// whatever has been begun on the last one is forgotten.
    pub(crate) fn attach(&mut self, courier: Option<impl FnOnce() -> Courier>) {
        match courier {
            Some(courier) if self.courier.is_none() => self.courier = Some(courier()),
            Some(_) => (),
            None => {
                self.courier = None;
                self.running.clear();
                self.told.clear();
                self.ready = None;
            }
        }
    }

    /// The server has demanded a wait for files.
    pub(crate) fn wait_until(&mut self, ready: Option<std::time::Instant>) {
        self.paused = self.paused.max(ready.map(Instant::from_std));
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
        if self.paused.is_some_and(|until| until <= Instant::now()) {
            self.paused = None;
        }
        self.start();
        let open = self.next().is_some();
        // Something could be loaded if the window took what is ready.
        let short = open && self.running.len() < LOADING;
        let (paused, room) = (self.paused, self.room.clone());
        tokio::select! {
            changed = self.wanted.changed() => if changed.is_err() {
                // The window has gone. The account ends in a moment.
                pending().await
            },
            (index, result) = finished(&mut self.running) => self.finish(index, result),
            _ = until(paused), if open && paused.is_some() => (),
            _ = room.acquire(), if short && paused.is_none() => (),
        }
    }

    fn next(&self) -> Option<WantedPicture> {
        self.courier.as_ref()?;
        let busy = |key: Key| self.told.contains(&key) || self.running.iter().any(|r| r.key == key);
        let wanted = self.wanted.borrow();
        let next = wanted.iter().take(LIST).find(|w| !busy(w.key()));
        next.cloned()
    }

    fn start(&mut self) {
        {
            let wanted = self.wanted.borrow_and_update();
            let listed = |key: &Key| wanted.iter().take(LIST).any(|w| w.key() == *key);
            self.told.retain(listed);
            self.running.retain(|r| listed(&r.key));
        }
        while self.paused.is_none()
            && self.running.len() < LOADING
            && let Some(want) = self.next()
            && let Some(courier) = self.courier.clone()
            && let Ok(room) = self.room.clone().try_acquire_owned()
        {
            self.running.push(Running {
                key: want.key(),
                room,
                work: Box::pin(load(courier, want)),
            });
        }
    }

    fn finish(&mut self, index: usize, result: Result<Zeroizing<Vec<u8>>, Trouble>) {
        let Running { key, room, .. } = self.running.swap_remove(index);
        let result = match result {
            Ok(bytes) => Ok(LoadedPicture {
                bytes,
                _room: Some(room),
            }),
            // It stays in the list and is tried again after the wait.
            Err(Trouble::Wait(seconds)) => {
                let wait = Duration::from_secs(u64::from(seconds.max(1)));
                self.paused = self.paused.max(Instant::now().checked_add(wait));
                return;
            }
            Err(Trouble::Failed(failure)) => Err(failure),
            Err(Trouble::Expired) => Err(PictureFailure::Gone),
        };
        self.told.push(key);
        let (photo, file) = key;
        self.ready = Some(Event::Picture {
            photo,
            file,
            result,
        });
    }
}

async fn until(deadline: Option<Instant>) {
    match deadline {
        Some(time) => sleep_until(time).await,
        None => pending().await,
    }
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

async fn load(courier: Courier, want: WantedPicture) -> Result<Zeroizing<Vec<u8>>, Trouble> {
    match fetch(&courier, &want).await {
        Err(Trouble::Expired) => {
            renew(&courier, &want).await?;
            fetch(&courier, &want).await
        }
        done => done,
    }
}

async fn fetch(courier: &Courier, want: &WantedPicture) -> Result<Zeroizing<Vec<u8>>, Trouble> {
    let source = want.picture.source.as_ref().ok_or(PictureFailure::Gone)?;
    let home = courier.session.home_dc_id();
    if home.map_err(|_| PictureFailure::Later)? != source.dc {
        return Err(PictureFailure::Elsewhere.into());
    }
    let size = want.file.size();
    let mut bytes = Zeroizing::new(Vec::with_capacity(size));
    while bytes.len() < size {
        let request = f::upload::GetFile {
            precise: false,
            // Then the server answers with the file and not with the address
            // of a cache for popular ones.
            cdn_supported: false,
            location: t::InputPhotoFileLocation {
                id: want.picture.id.0,
                access_hash: source.access_hash,
                file_reference: source.reference().clone(),
                thumb_size: char::from(want.file.letter).into(),
            }
            .into(),
            offset: bytes.len() as i64,
            limit: PART as i32,
        };
        let e::upload::File::File(part) = courier.ask(&request).await? else {
            return Err(PictureFailure::Gone.into());
        };
        let part_bytes = Zeroizing::new(part.bytes);
        if !matches!(part.r#type, e::storage::FileType::FileJpeg)
            || part_bytes.len() != PART.min(size - bytes.len())
        {
            return Err(PictureFailure::Gone.into());
        }
        bytes.extend_from_slice(&part_bytes);
    }
    if !bytes.starts_with(b"\xff\xd8\xff") {
        return Err(PictureFailure::Gone.into());
    }
    Ok(bytes)
}

/// Read the message again. It must still show this photograph openly.
async fn renew(courier: &Courier, want: &WantedPicture) -> Result<(), Trouble> {
    let source = want.picture.source.as_ref().ok_or(PictureFailure::Gone)?;
    let peer = grammers_session::types::PeerId::from_bot_api_dialog_id(want.peer.0);
    let peer = peer.ok_or(PictureFailure::Gone)?;
    let channel = peer.kind() == PeerKind::Channel;
    let id = vec![t::InputMessageId { id: want.message.0 }.into()];
    let answer = if channel {
        let known = courier.session.peer_ref(peer).await;
        let known = known.map_err(|_| PictureFailure::Later)?;
        let channel = known.ok_or(PictureFailure::Gone)?.into();
        courier.ask(&f::channels::GetMessages { channel, id }).await
    } else {
        courier.ask(&f::messages::GetMessages { id }).await
    };
    let rows = match answer? {
        e::messages::Messages::Messages(batch) => batch.messages,
        e::messages::Messages::Slice(batch) => batch.messages,
        e::messages::Messages::ChannelMessages(batch) => batch.messages,
        e::messages::Messages::NotModified(_) => Vec::new(),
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
