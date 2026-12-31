// SPDX-License-Identifier: GPL-3.0-or-later
//! A press for sending behind a message which is still being prepared. It
//! belongs to one text with its choices, and it is used up or lost.
use super::{HashMap, Model, PeerId};
use crate::paste_guard::Prompt;

#[derive(Default)]
pub(super) struct NextSends(HashMap<PeerId, NextSend>);

struct NextSend {
    prompt: Prompt,
    /// The request before it, until that one is on its way.
    after: Option<u64>,
}

impl NextSends {
    pub(super) fn forget(&mut self, peer: PeerId) {
        self.0.remove(&peer);
    }

    pub(super) fn staged(&mut self, peer: PeerId, request: u64) {
        if let Some(next) = self.0.get_mut(&peer)
            && next.after == Some(request)
        {
            next.after = None;
        }
    }
}

impl Model {
    /// True if the press has to wait. Another one for the same text takes
    /// its place, so that both of them send it once.
    pub(super) fn send_later(&mut self, peer: PeerId, force_silent: bool) -> bool {
        let after = self.send_requested.get(&peer).map(|s| s.request);
        if after.is_none() && !self.pair_is_being_saved(peer) {
            return false;
        }
        // A blank field and a composition do not hold the next message yet.
        if !self.awaiting_submission(peer) {
            let prompt = Prompt::new(self, peer, force_silent);
            self.next_sends.0.insert(peer, NextSend { prompt, after });
        }
        true
    }

    pub(crate) fn sends_next(&self, peer: PeerId) -> bool {
        let next = self.next_sends.0.get(&peer);
        next.is_some_and(|next| next.prompt.unchanged(self))
    }

    pub(crate) fn forget_next_sends(&mut self) {
        self.next_sends.0.clear();
    }

    /// Runs after the events of every frame.
    pub(crate) fn send_next(&mut self) {
        for (peer, next) in std::mem::take(&mut self.next_sends.0) {
            // The message before has failed, or this is another text by now.
            if self.send_requested.get(&peer).map(|s| s.request) != next.after
                || !next.prompt.unchanged(self)
            {
                continue;
            }
            if next.after.is_some() {
                self.next_sends.0.insert(peer, next);
            } else {
                // While the disk is busy with the text, this remembers it again.
                self.begin_send(peer, next.prompt.force_silent);
            }
        }
    }
}
