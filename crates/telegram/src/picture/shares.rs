// SPDX-License-Identifier: GPL-3.0-or-later
//! How many parts from other data centres are on their way. All answers come
//! through the line of the person, so they take from the two which may be on
//! their way for pictures without a place, see `Lane::lost`.
use super::lane::{Key, LOADING};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use tokio::sync::{Notify, oneshot};

/// At a time, from all of them together.
const LIMIT: usize = 1;

#[derive(Default)]
pub(super) struct Shares {
    parts: Cell<usize>,
    waiting: RefCell<Vec<(Key, oneshot::Sender<Share>)>>,
    /// Somebody waits, or a part has come.
    pub changed: Notify,
}

/// Until the answer has come.
pub(super) struct Share(Rc<Shares>);

impl Drop for Share {
    fn drop(&mut self) {
        self.0.parts.set(self.0.parts.get() - 1);
        self.0.changed.notify_one();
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

    /// How many pictures of home may be without a place.
    pub fn left(&self) -> usize {
        LOADING.saturating_sub(self.parts.get())
    }

    pub fn give(self: &Rc<Self>, lost: usize, listed: impl Fn(&Key) -> bool) {
        let mut waiting = self.waiting.borrow_mut();
        waiting.retain(|(picture, sender)| listed(picture) && !sender.is_closed());
        while !waiting.is_empty() && self.parts.get() < LIMIT && lost < self.left() {
            self.parts.set(self.parts.get() + 1);
            // Without a receiver it comes back at once.
            let _ = waiting.remove(0).1.send(Share(self.clone()));
        }
    }
}
