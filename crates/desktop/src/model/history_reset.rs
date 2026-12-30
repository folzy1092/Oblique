// SPDX-License-Identifier: GPL-3.0-or-later
//! A difference gap invalidates the entire loaded interval, even in a hidden pane.
use super::{Command, Message, MessageId, Model, PeerId, Timeline, text_prefix};

impl Timeline {
    // A snapshot edit supersedes an unedited row. Two edits have no comparable
    // revision timestamp, so prefer the live edit on an otherwise equal row.
    pub(super) fn preserve_live_edits(&self, peer: PeerId, page: &mut [Message]) {
        for row in page {
            if row.peer == peer
                && let Ok(i) = self.rows.binary_search_by_key(&row.id.0, |m| m.id.0)
                && self.rows[i].edited
                && self.rows[i].outgoing == row.outgoing
                && self.rows[i].text_kind == row.text_kind
                && self.rows[i].document.is_none()
                && row.document.is_none()
            {
                *row = self.rows[i].clone();
            }
        }
    }
}

impl Model {
    pub(super) fn reset_history(&mut self, peer: Option<PeerId>) {
        if peer.is_some_and(|p| !self.indices.contains_key(&p)) {
            return;
        }
        let affected = |p| peer.is_none_or(|target| target == p);
        // Keep the composer, selection cursor, staged sends and local drafts.
        // Old read acknowledgements no longer have a contiguous interval.
        self.replies.retain(|&p, _| !affected(p));
        // A pre-staging failure may restore the composer. That fallback must
        // not restore an invalid target; leave the submitted command intact.
        for (&p, submitted) in &mut self.send_requested {
            if affected(p) {
                submitted.reply = None;
            }
        }
        self.reads.retain(|&p, _| !affected(p));
        if self.change.as_ref().is_some_and(|c| affected(c.peer)) {
            self.change = None;
        }
        if self.details.is_some_and(|(p, _)| affected(p)) {
            self.details = None;
        }
        if self
            .guard
            .pending
            .as_ref()
            .is_some_and(|q| affected(q.peer))
        {
            self.guard.pending = None;
        }
        // Earlier events in this same frame can have queued more pages. The
        // new request ID also fences off commands already held by the worker.
        self.commands.retain(|command| match command {
            Command::History { peer, .. }
            | Command::Search { peer, .. }
            | Command::SearchContext { peer, .. }
            | Command::Read { peer, .. }
            | Command::Edit { peer, .. }
            | Command::CheckEdit { peer, .. }
            | Command::DeleteForMe { peer, .. } => !affected(*peer),
            Command::Download { document, .. } => !affected(document.message().0),
            Command::Forward { source, .. } => !affected(source.peer),
            Command::CheckShot { rows, .. } => !rows.iter().any(|row| affected(row.peer)),
            _ => true,
        });

        // Dialogs outlive their timelines. Mark the gap even if no pane was
        // ever opened, so a later first page can supply the missing preview.
        self.next_history_epoch += 1;
        if let Some(p) = peer {
            let i = self.indices[&p];
            self.dialogs[i].preview.clear();
            if !self.filter_lower.is_empty() {
                self.refresh_filter_row(i);
            }
        } else {
            for dialog in &mut self.dialogs {
                dialog.preview.clear();
            }
            if !self.filter_lower.is_empty() {
                self.refilter();
            }
        }
        for (&p, t) in &mut self.timelines {
            if !affected(p) {
                continue;
            }
            self.next_history_epoch += 1;
            debug_assert!(self.next_history_epoch > t.history_epoch);
            *t = Timeline {
                history_epoch: self.next_history_epoch,
                refreshing_head: true,
                shared_revision: t.shared_revision.wrapping_add(1),
                passive: true,
                restore_cursor: t.restore_cursor,
                ..Default::default()
            };
        }
        self.capture_view();
        crate::chats::forward::revoke(self);
        let mut requested = false;
        for p in [self.primary, self.secondary].into_iter().flatten() {
            if affected(p) && !self.group_unavailable(p) {
                self.request_history(p);
                requested = true;
            }
        }
        let mut notice = if requested {
            String::from("Часть обновлений пропущена. Загружаем историю заново.")
        } else {
            String::from("Часть обновлений пропущена. История обновится при открытии чата.")
        };
        let warning = crate::chats::forward::UNCERTAIN;
        if self.notice.as_deref().is_some_and(|s| s.ends_with(warning)) {
            notice.push(' ');
            notice.push_str(warning);
        }
        self.error = true;
        self.notice = Some(notice);
    }

    // A snapshot is not a new incoming message. Update the preview and the
    // known head only, without deriving any read or unread count from IDs.
    pub(super) fn refresh_preview(&mut self, peer: PeerId, live_head: Option<MessageId>) {
        let Some(&index) = self.indices.get(&peer) else {
            return;
        };
        let Some(latest) = self.timelines[&peer].rows.back() else {
            return;
        };
        let dialog = &mut self.dialogs[index];
        // Use the same revision as the merged timeline when both versions
        // were available. Keep a live preview received during eviction: the
        // original row was unavailable for comparison in that case.
        if latest.id.0 < dialog.top_message.0
            || (latest.id == dialog.top_message
                && live_head != Some(latest.id)
                && !dialog.preview.is_empty())
        {
            return;
        }
        dialog.top_message = latest.id;
        if !dialog
            .group
            .as_deref()
            .is_some_and(oblique_telegram::GroupInfo::hide_preview)
        {
            dialog.preview = text_prefix(&latest.text, 256).to_owned();
            if !self.filter_lower.is_empty() {
                self.refresh_filter_row(index);
            }
        }
    }
}

#[cfg(test)]
mod tests;
