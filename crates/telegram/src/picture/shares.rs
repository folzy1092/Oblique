// SPDX-License-Identifier: GPL-3.0-or-later
//! How many parts from other data centres are on their way. All answers come
//! through the line of the person, so they take from the two which may be on
//! their way for pictures without a place, see `Lane::lost`.
use super::lane::{Key, LOADING, LOST, SLOW};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
use tokio::{
    sync::{Notify, oneshot},
    time::Instant,
};

/// An answer which takes less than this and a second for each `RATE` shows a
/// fast line.
const FAST: Duration = Duration::from_millis(300);
const RATE: f64 = 32.0 * 1024.0;

#[derive(Default)]
pub(super) struct Shares {
    /// When each of them was sent.
    parts: RefCell<Vec<Rc<Instant>>>,
    waiting: RefCell<Vec<(Key, oneshot::Sender<Share>)>>,
    /// The line has shown that it is fast. See `weight`.
    fast: Cell<bool>,
    /// When the last part was sent whose answer came soon, from anywhere.
    alive: Cell<Option<Instant>>,
    /// Somebody waits, or a part has come.
    pub changed: Notify,
}

/// Until the answer has come.
pub(super) struct Share {
    shares: Rc<Shares>,
    sent: Rc<Instant>,
}

impl Share {
    pub fn answered(&self, bytes: usize) {
        let time = self.sent.elapsed();
        if time <= FAST + Duration::from_secs_f64(bytes as f64 / RATE) {
            self.shares.fast.set(true);
        }
        self.shares.heard(*self.sent);
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        if self.sent.elapsed() > SLOW {
            self.shares.fast.set(false);
        }
        let mut parts = self.shares.parts.borrow_mut();
        parts.retain(|sent| !Rc::ptr_eq(sent, &self.sent));
        self.shares.changed.notify_one();
    }
}

impl Shares {
    /// None if nobody sees the picture any more.
    pub async fn take(&self, picture: Key) -> Option<Share> {
        let (sender, share) = oneshot::channel();
        self.waiting.borrow_mut().push((picture, sender));
        self.changed.notify_one();
        share.await.ok()
    }

    /// An answer has come, here or from home.
    pub fn heard(&self, sent: Instant) {
        if sent.elapsed() < SLOW && self.alive.get() < Some(sent) {
            self.alive.set(Some(sent));
            self.changed.notify_one();
        }
    }

    /// One which is silent for long does not count if a later one was answered
    /// soon: the line has room, and only its data centre says nothing.
    fn parts(&self) -> usize {
        let silent = |sent: Instant| sent.elapsed() >= LOST && self.alive.get() > Some(sent);
        let parts = self.parts.borrow();
        parts.iter().filter(|sent| !silent(***sent)).count()
    }

    /// When the next of them is silent for long.
    pub fn silent_at(&self) -> Option<Instant> {
        let parts = self.parts.borrow();
        let late = parts.iter().map(|sent| **sent + LOST);
        late.filter(|at| *at > Instant::now()).min()
    }

    /// How many pictures of home may be without a place.
    pub fn left(&self) -> usize {
        LOADING.saturating_sub(self.parts() * self.weight())
    }

    /// How many of the two a part from elsewhere takes. On a line which may be
    /// slow it takes both, because home has two more on their way.
    fn weight(&self) -> usize {
        if self.fast.get() { 1 } else { LOADING }
    }

    /// The first picture in the list of the window goes first.
    pub fn give(self: &Rc<Self>, lost: usize, index: impl Fn(&Key) -> Option<usize>) {
        let mut waiting = self.waiting.borrow_mut();
        waiting.retain(|(picture, sender)| index(picture).is_some() && !sender.is_closed());
        waiting.sort_by_key(|(picture, _)| index(picture));
        while !waiting.is_empty() && lost + self.weight() <= self.left() {
            let sent = Rc::new(Instant::now());
            self.parts.borrow_mut().push(sent.clone());
            let shares = self.clone();
            // Without a receiver it comes back at once.
            let _ = waiting.remove(0).1.send(Share { shares, sent });
        }
    }
}
