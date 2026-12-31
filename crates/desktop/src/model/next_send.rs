// SPDX-License-Identifier: GPL-3.0-or-later
//! A press for sending behind a message which is still being prepared. It
//! belongs to one text with its choices, and it is used up or lost.
use super::{HashMap, HashSet, Model, PeerId};
use crate::paste_guard::Prompt;

#[derive(Default)]
pub(crate) struct NextSends(
    HashMap<PeerId, NextSend>,
    /// The chats whose texts have been left behind, by `LEFT`.
    HashSet<PeerId>,
);

struct NextSend {
    prompt: Prompt,
    /// The request before it, until that one is on its way.
    after: Option<u64>,
}

/// Told when the press is lost although the text and its choices are the same.
pub(super) const LEFT: &str =
    "Последнее сообщение не отправлено, потому что вы ушли из чата. Текст остался в его поле.";

impl NextSends {
    /// The first word after the press starts a line of its own, so that two
    /// messages do not become one word. A sign belongs to the text before it.
    pub(crate) fn next_line(&self, peer: PeerId, text: &str) -> Option<String> {
        let sent = self.0.get(&peer)?.prompt.text();
        let rest = text.strip_prefix(sent)?;
        let word = !sent.ends_with(char::is_whitespace) && rest.starts_with(char::is_alphanumeric);
        word.then(|| format!("{sent}\n{rest}"))
    }

    /// Whether somebody still counts on one of them.
    pub(super) fn promised(&self, m: &Model) -> bool {
        let same = |next: &NextSend| next.prompt.unchanged(m) || next.prompt.left(m);
        self.0.values().any(same)
    }

    pub(super) fn forget(&mut self, peer: PeerId) {
        self.0.remove(&peer);
    }

    #[cfg(test)]
    pub(crate) fn lab_left(&mut self, peer: PeerId) {
        self.1.insert(peer);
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
    /// The message which has been left behind is on its way now, or the person
    /// has taken it back.
    pub(super) fn made_up(&mut self, peer: PeerId) {
        let left = &mut self.next_sends.1;
        if left.remove(&peer) && left.is_empty() {
            self.drop_advice(LEFT);
        }
    }

    /// True if the press has to wait. Another one for the same text takes
    /// its place, so that both of them send it once.
    pub(super) fn send_later(&mut self, peer: PeerId, force_silent: bool) -> bool {
        let after = self.send_requested.get(&peer).map(|s| s.request);
        if after.is_none() && !self.pair_is_being_saved(peer) {
            return false;
        }
        // A blank field and a composition do not hold the next message yet.
        if !self.awaiting_submission(peer) {
            // Pressed twice, the message is silent if one of them was.
            let silent = |next: &NextSend| next.prompt.force_silent && next.prompt.unchanged(self);
            let force_silent = force_silent || self.next_sends.0.get(&peer).is_some_and(silent);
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
                if next.prompt.left(self) {
                    self.next_sends.1.insert(peer);
                    self.warn(LEFT);
                }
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
