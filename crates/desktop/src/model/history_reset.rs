// SPDX-License-Identifier: GPL-3.0-or-later
//! A difference gap invalidates the entire loaded interval, even in a hidden pane.
use super::{Command, Message, MessageId, Model, PeerId, Timeline, content};

impl Timeline {
    // A snapshot edit supersedes an unedited row. Two edits have no comparable
    // revision timestamp, so prefer the live edit on an otherwise equal row.
    pub(super) fn preserve_live_edits(&self, peer: PeerId, page: &mut [Message]) {
        for row in page {
            if row.peer == peer
                && let Ok(i) = self.rows.binary_search_by_key(&row.id.0, |m| m.id.0)
                && self.rows[i].edited
            {
                // The edit can also carry a limit that the page does not know.
                content::tighten(row, &self.rows[i]);
                // An edit can bring another photograph. A page which knows no
                // edit is older. Between two edits the page decides.
                if self.rows[i].outgoing != row.outgoing
                    || self.rows[i].text_kind != row.text_kind
                    || self.rows[i].extra != row.extra && row.edited
                    || self.rows[i].document.is_some()
                    || row.document.is_some()
                {
                    continue;
                }
                let mut live = self.rows[i].clone();
                content::tighten(&mut live, row);
                // The edit may have come without its author's name.
                super::keep_names(&mut live.byline, std::mem::take(&mut row.byline));
                *row = live;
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
            crate::actions::lost(self);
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
            | Command::Answered { peer, .. }
            | Command::Read { peer, .. }
            | Command::Edit { peer, .. }
            | Command::CheckEdit { peer, .. }
            | Command::CheckDeletion { peer, .. } => !affected(*peer),
            Command::Download { document, .. } => !affected(document.message().0),
            Command::CheckShot { rows, .. } => !rows.iter().any(|row| affected(row.peer)),
            // A confirmed deletion keeps its numbers, and it needs an answer.
            // The worker reads the messages of a confirmed forward again.
            _ => true,
        });

        // Dialogs outlive their timelines. Mark the gap even if no pane was
        // ever opened, so a later first page can supply the missing preview.
        self.next_history_epoch += 1;
        if let Some(p) = peer {
            let i = self.indices[&p];
            self.live_heads.insert(p, false);
            self.dialogs[i].preview.clear();
            // The message can have gone during the gap, with its unit.
            self.dialogs[i].head = Default::default();
            if !self.filter_lower.is_empty() {
                self.refresh_filter_row(i);
            }
        } else {
            for dialog in &mut self.dialogs {
                self.live_heads.insert(dialog.peer, false);
                dialog.preview.clear();
                dialog.head = Default::default();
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
        let source = self.forward.as_ref().map(|f| f.source());
        let closed = source.is_some_and(affected) && crate::chats::forward::close(self);
        crate::chats::shot::revoke(self);
        let mut requested = false;
        for p in [self.primary, self.secondary].into_iter().flatten() {
            if affected(p) && !self.group_unavailable(p) {
                self.request_history(p);
                requested = true;
            }
        }
        let mut notice = String::from(if requested {
            "Часть обновлений пропущена. Загружаем историю заново."
        } else {
            "Часть обновлений пропущена. История обновится при открытии чата."
        });
        if closed {
            notice += " ";
            notice += crate::chats::forward::CLOSED;
        }
        self.fail_notice(notice);
    }

    // A snapshot is not a new incoming message. Update the preview and the
    // known head only, without deriving any read or unread count from IDs.
    pub(super) fn refresh_preview(&mut self, peer: PeerId, head: MessageId, visible: bool) {
        let Some(live) = self.live_heads.remove(&peer) else {
            return;
        };
        let index = self.indices[&peer];
        let dialog = &mut self.dialogs[index];
        // The pre-gap top was only an unread-count watermark. It may have
        // been deleted, even leaving the dialog empty. Protect a newer live
        // head regardless of whether its timeline was since evicted.
        if live && head.0 < dialog.top_message.0 {
            return;
        }
        dialog.top_message = head;
        dialog.preview.clear();
        dialog.head = Default::default();
        // The worker emits history before processing updates queued during
        // its RPC. At equal IDs use the merged row: a preview from an evicted
        // pane predates this request and cannot reconstruct a full revision.
        if visible
            && let Some(latest) = self.timelines[&peer].rows.back()
            && latest.id == head
        {
            let (preview, head) = (latest.preview(), latest.head());
            self.describe(index, preview, head);
        }
        if !self.filter_lower.is_empty() {
            self.refresh_filter_row(index);
        }
    }
}

#[cfg(test)]
mod tests;
