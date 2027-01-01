// SPDX-License-Identifier: GPL-3.0-or-later
//! The search over all chats in the account worker.
use super::Connected;
use crate::{Event, Failure, GlobalSearchCursor, global_search, notify_defaults::PATIENCE};
use std::{
    sync::Weak,
    time::{Instant, SystemTime},
};

impl Connected<'_> {
    /// The answer goes out before the updates which arrive meanwhile, so an
    /// edit or a deletion always finds the row it is about. They and the other
    /// commands of the account wait for it, but not for long.
    pub(super) async fn global_search(
        &mut self,
        request: u64,
        query: String,
        after: Option<GlobalSearchCursor>,
        archive: bool,
        ticket: &Weak<()>,
    ) -> Result<(), Failure> {
        // Without access the place in a channel cannot be named any more. A
        // group has no such secret.
        let last = after.map(|after| after.peer);
        let last = last.filter(|last| last.0 < -1_000_000_000_000);
        let lost = |last| self.groups.closed(last, &[]);
        let page = if let Some(peer) = last.filter(|peer| lost(*peer)) {
            Ok(global_search::Page::revoked(peer))
        } else {
            let names = &mut self.targets.names;
            let known = &self.restrictions;
            let page = global_search::page(&self.wire, names, known, query, after, archive);
            tokio::select! {
                biased;
                // Nobody wants the answer any more.
                () = crate::profile::closed(ticket) => Err(Failure::Stale),
                page = self.wire.within(PATIENCE, page) => page,
            }
        };
        self.visits().await?;
        let mut page = page.map_err(|error| match error {
            // This page can be asked for again. Whether the connection is dead
            // shows when the account asks for missed updates now.
            Failure::Timeout => {
                self.wire.doubt();
                Failure::Slow
            }
            error => error,
        })?;
        // The found chats can be opened after a break as well.
        self.dirty = true;
        let (revoked, changes) = self.groups.found(&page.chats);
        let stamp = self.mutes.stamp(SystemTime::now(), Instant::now());
        for peer in revoked {
            self.group_update(Event::ForumUnavailable(peer), stamp)
                .await?;
        }
        if let Some(event) = changes {
            self.group_update(event, stamp).await?;
        }
        // Telegram can still find what is in a chat the account has lost.
        let all = page.rows.len();
        let (groups, chats) = (&self.groups, &page.chats);
        page.rows.retain(|row| {
            let peer = row.message.peer;
            if groups.closed(peer, chats) {
                if !page.redactions.peers.contains(&peer) {
                    page.redactions.peers.push(peer);
                }
                false
            } else {
                true
            }
        });
        self.account
            .emit(Event::GlobalSearch {
                request,
                hidden: page.hidden || page.rows.len() < all,
                rows: page.rows,
                redactions: page.redactions,
                end: page.end,
                count: page.count,
            })
            .await
    }
}
