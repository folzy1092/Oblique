// SPDX-License-Identifier: GPL-3.0-or-later
//! The first draft owns the store mark until staging. New input has its own
//! text and cursor in View. Only an explicit choice can discard either one
//! after rejection or a restart.
use super::{Auth, HashMap, MessageId, Model, PeerId, SendOptions, Sending};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Pairs {
    first: HashMap<PeerId, Choices>,
    pub(super) snapshotted: HashSet<PeerId>,
    saving: HashSet<PeerId>,
}

struct Choices {
    selected: SendOptions,
    reply: Option<MessageId>,
    check_reply: bool,
}

impl From<&Sending> for Choices {
    fn from(s: &Sending) -> Self {
        Self {
            selected: s.selected,
            reply: s.reply,
            check_reply: s.restored_reply,
        }
    }
}

impl Pairs {
    pub(super) fn revoke(&mut self, peer: Option<PeerId>, ids: Option<&[MessageId]>) {
        if self.first.is_empty() {
            return;
        }
        let removed = ids.map(|ids| ids.iter().map(|id| id.0).collect::<HashSet<_>>());
        for (&p, choices) in &mut self.first {
            let affected = peer.map_or(ids.is_none() || p.0 > -1_000_000_000_000, |q| q == p);
            if affected
                && choices
                    .reply
                    .is_some_and(|id| removed.as_ref().is_none_or(|set| set.contains(&id.0)))
            {
                choices.reply = None;
                choices.check_reply = true;
            }
        }
    }
}

impl Model {
    pub(crate) fn saved_composer(&self, peer: PeerId) -> Option<&str> {
        let first = self.drafts.get(&peer.0)?;
        Some(self.resume.view.second(peer).unwrap_or(first))
    }

    pub(crate) fn draft_pair(&self, peer: PeerId) -> Option<(&str, &str)> {
        if !self.shows_chats()
            || self.send_requested.contains_key(&peer)
            || self.guard.transient(peer)
        {
            return None;
        }
        Some((self.drafts.get(&peer.0)?, self.resume.view.second(peer)?))
    }

    pub(super) fn pair_is_being_saved(&self, peer: PeerId) -> bool {
        self.pairs.saving.contains(&peer) && self.resume.view.second(peer).is_none()
    }

    pub(super) fn pair_allows_send(&mut self, peer: PeerId) -> bool {
        let warning = if self.resume.view.second(peer).is_some() {
            "В этом чате два черновика. Перед отправкой выберите, какой оставить."
        } else if self.pairs.saving.contains(&peer) {
            "Дождитесь сохранения выбранного черновика и повторите отправку."
        } else {
            return true;
        };
        self.warn(warning);
        false
    }

    fn wait_for_pair_save(&mut self, peer: PeerId) {
        self.draft_changed = true;
        self.pairs.snapshotted.remove(&peer);
        #[cfg(feature = "lab")]
        if self.offline_fixture {
            return;
        }
        self.pairs.saving.insert(peer);
    }

    // Only the last successful snapshot can release the barrier. A delayed
    // pair would otherwise let a later prune promote the second draft twice.
    pub(crate) fn confirm_saved_pairs(&mut self) {
        if !self.pairs.saving.is_empty() {
            self.cloud_draft_bump();
        }
        self.pairs.saving.clear();
    }

    pub(super) fn retire_sent_draft(&mut self, peer: PeerId) {
        self.cloud_draft_bump();
        self.resume.view.promote_second(peer, &mut self.drafts);
        self.draft_changed = true;
        if self.pairs.snapshotted.contains(&peer) {
            self.wait_for_pair_save(peer);
        }
    }

    pub(crate) fn erase_next_during_submission(&mut self, peer: PeerId) {
        self.cloud_draft_bump();
        self.resume.view.drop_second(peer);
        self.draft_changed = true;
        if self.pairs.snapshotted.contains(&peer) {
            self.wait_for_pair_save(peer);
        }
    }

    /// Neither draft is wanted any more, because their chat is gone.
    pub(super) fn erase_pair(&mut self, peer: PeerId) {
        self.pairs.first.remove(&peer);
        self.erase_next_during_submission(peer);
    }

    fn restore_choices_for_first(&mut self, peer: PeerId, choices: Choices) {
        // These are the saved draft's own choices, not a change made by
        // the transient editor that may still cover it.
        self.send_options.remove(&peer);
        if choices.selected != SendOptions::default() {
            self.send_options.insert(peer, choices.selected);
        }
        self.replaced_covered_draft(peer);
        self.replies.remove(&peer);
        self.reconnect.take_review(peer);
        if let Some(id) = choices.reply
            && !self.group_unavailable(peer)
        {
            self.replies.insert(peer, id);
        }
        if choices.check_reply {
            self.reconnect.require_reply(peer);
        }
    }

    pub(super) fn restore_submission(&mut self, peer: PeerId, s: Sending) {
        self.cloud_draft_bump();
        if s.persistent && self.resume.view.second(peer).is_some() {
            let mut first = Choices::from(&s);
            first.check_reply |= s.was_reply && s.reply.is_none();
            self.pairs.first.insert(peer, first);
        } else if !s.replaced && (s.persistent || self.guard.transient(peer)) {
            self.restore_choices_for_first(peer, Choices::from(&s));
            if s.persistent && self.guard.transient(peer) {
                self.reconnect.review_temporary_edit(peer);
            }
            if let Some(t) = self.timelines.get_mut(&peer) {
                let saved = s
                    .persistent
                    .then(|| self.resume.view.cursor(peer))
                    .flatten();
                t.restore_cursor = saved.or_else(|| Some(s.text.chars().count()));
            }
        }
    }

    pub(super) fn suspend_pairs(&mut self, next: Auth) {
        self.cloud_draft_bump();
        if next != Auth::Offline {
            self.pairs.first.clear();
            return;
        }
        for (&p, s) in &self.send_requested {
            if s.persistent && self.resume.view.second(p).is_some() {
                let mut first = Choices::from(s);
                first.check_reply |= s.was_reply;
                self.pairs.first.insert(p, first);
            }
        }
        for choices in self.pairs.first.values_mut() {
            choices.check_reply |= choices.reply.is_some();
        }
    }

    pub(crate) fn keep_saved_draft(&mut self, peer: PeerId) {
        if self.draft_pair(peer).is_none() {
            return;
        }
        self.resume.view.drop_second(peer);
        if let Some(choices) = self.pairs.first.remove(&peer) {
            self.restore_choices_for_first(peer, choices);
        } else {
            self.replies.remove(&peer);
            self.set_send_options(peer, SendOptions::default());
            self.reconnect.require_options(peer);
        }
        self.finish_pair(peer);
    }

    pub(crate) fn keep_next_draft(&mut self, peer: PeerId) {
        if self.draft_pair(peer).is_none() {
            return;
        }
        self.resume.view.promote_second(peer, &mut self.drafts);
        if self.pairs.first.remove(&peer).is_none() {
            self.reconnect.require_options(peer);
        }
        self.finish_pair(peer);
    }

    fn finish_pair(&mut self, peer: PeerId) {
        self.cloud_draft_bump();
        self.guard.forget(peer);
        self.wait_for_pair_save(peer);
        if let Some(t) = self.timelines.get_mut(&peer) {
            t.restore_cursor = self
                .resume
                .view
                .cursor(peer)
                .or_else(|| self.drafts.get(&peer.0).map(|s| s.chars().count()));
        }
    }
}
