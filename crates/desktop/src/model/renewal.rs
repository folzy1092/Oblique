// SPDX-License-Identifier: GPL-3.0-or-later
//! After a break an open chat keeps its rows on the screen. New pages of the
//! history go over them from the end, and what they have covered is confirmed.
//! There is one store of rows, so a live edit, a deletion or a timer meets the
//! old ones as well.
use super::{Command, Message, MessageId, Model, PeerId, Timeline, content};
use std::time::{Duration, Instant};

/// Why nothing can be done with a message which nobody has told again.
pub(crate) const UNTOLD: &str = "Сообщение ещё не обновлено";
/// How many pages are asked without the person.
const PAGES: u8 = 8;
/// A shorter break mostly has nothing to tell.
pub(crate) const SOON: Duration = Duration::from_secs(1);

type Place = Option<(MessageId, f32)>;

pub(crate) struct Renewal {
    /// The newest row at the return. This connection has brought all later ones.
    kept: MessageId,
    /// The pages have covered everything from this number on. Zero stands for
    /// the beginning of the history.
    from: Option<i32>,
    left: u8,
    request: Option<u64>,
    /// The end was on the screen, and this was the first visible row.
    follow: Option<Place>,
    since: Instant,
}

impl Renewal {
    /// Messages between the old rows and the new ones may be missing.
    fn hole(&self) -> bool {
        self.from.is_none_or(|from| from > self.kept.0)
    }
}

fn same(a: Place, b: Place) -> bool {
    match (a, b) {
        (Some((a, from)), Some((b, to))) => a == b && (from - to).abs() < 1.,
        (a, b) => a.is_none() && b.is_none(),
    }
}

impl Timeline {
    /// Whether this connection has told how the message looks now.
    pub(crate) fn confirmed(&self, id: MessageId) -> bool {
        self.renewal.as_ref().is_none_or(|renewal| {
            id.0 > renewal.kept.0 || renewal.from.is_some_and(|from| id.0 >= from)
        })
    }

    /// The last old row above a visible hole, and what is known about the hole.
    pub(crate) fn missed(&self, now: Instant) -> Option<(MessageId, &'static str)> {
        let renewal = self.renewal.as_ref()?;
        let shown = renewal.from.is_some() || self.older.failed || now >= renewal.since + SOON;
        let text = if self.older.failed {
            "Пропущенные сообщения не загружены"
        } else {
            "Загружаем пропущенные сообщения…"
        };
        (shown && renewal.hole()).then_some((renewal.kept, text))
    }

    /// The requests of the last connection have no answer any more. With an
    /// open hole only the side stays which the person sees, because the next
    /// renewal knows nothing of the hole.
    pub(super) fn interrupt(&mut self) {
        self.loading = false;
        self.history_followups = 0;
        self.interrupt_search();
        self.answers.interrupt();
        let Some(renewal) = self.renewal.take() else {
            return;
        };
        self.older.failed = false;
        if !renewal.hole() {
            return;
        }
        let seen = self.anchor.map_or(i32::MAX, |(id, _)| id.0);
        let old = self.rows.partition_point(|row| row.id.0 <= renewal.kept.0);
        let from = renewal.from.unwrap_or(i32::MAX);
        let new = self.rows.partition_point(|row| row.id.0 < from);
        let (first, last) = if seen <= renewal.kept.0 || old == self.rows.len() {
            (0, old)
        } else if seen < from && old < new {
            (old, new)
        } else {
            let new = if new < self.rows.len() { new } else { old };
            (new, self.rows.len())
        };
        let anchor = self.anchor_index();
        self.drain_rows(last..self.rows.len());
        self.reindex(anchor);
        self.drop_older(first);
        if first > 0 {
            self.before = self.rows.front().map(|row| row.id);
            self.end = false;
        }
    }

    fn drop_older(&mut self, count: usize) {
        self.drain_rows(0..count);
        self.heights.discard_prefix(count);
    }

    pub(super) fn begin_renewal(&mut self) {
        self.renewal = self.rows.back().map(|row| Renewal {
            kept: row.id,
            from: None,
            left: PAGES,
            request: None,
            follow: self.at_bottom.then_some(self.anchor),
            since: Instant::now(),
        });
    }

    /// Takes the answer to a request of the renewal. Returns whether this was
    /// the first page.
    pub(super) fn renews(&mut self, request: u64) -> Option<bool> {
        let renewal = self.renewal.as_mut()?;
        renewal.request.take_if(|asked| *asked == request)?;
        Some(renewal.from.is_none())
    }

    fn finish_renewal(&mut self) {
        let Some(renewal) = self.renewal.take() else {
            return;
        };
        let from = renewal.from.unwrap_or_default();
        self.drop_older(self.rows.partition_point(|row| row.id.0 < from));
        self.end = from == 0;
        self.before = if self.end {
            self.rows.front().map(|row| row.id)
        } else {
            Some(MessageId(from))
        };
        self.older.failed = false;
        self.restore = true;
        let new = self.rows.partition_point(|row| row.id.0 <= renewal.kept.0);
        if renewal.follow.is_some_and(|place| same(place, self.anchor))
            && let Some(first) = self.rows.get(new).map(|row| row.id)
        {
            // Whoever was at the end begins with what was missed.
            self.begin_at(first);
        } else {
            self.land();
        }
    }
}

impl Model {
    /// Whether the message may be acted on. Before this connection has told it
    /// again, it can have been changed or deleted.
    pub(crate) fn confirmed(&self, peer: PeerId, id: MessageId) -> bool {
        !self.untold.contains(&peer) && self.timelines.get(&peer).is_some_and(|t| t.confirmed(id))
    }

    /// The person wants the messages of a chat which is being renewed.
    pub(super) fn renew_more(&mut self, peer: PeerId) {
        if let Some(t) = self.timelines.get_mut(&peer)
            && let Some(renewal) = &mut t.renewal
        {
            renewal.left = PAGES;
            t.older.failed = false;
            self.settle_renewal(peer);
        }
    }

    /// Ends the renewal once everything on the screen is confirmed, or asks for
    /// the next page. The person can scroll meanwhile, so each frame looks.
    /// Returns whether the view has to be drawn again.
    pub(crate) fn settle_renewal(&mut self, peer: PeerId) -> bool {
        if !self.online() || self.untold.contains(&peer) || !self.is_open(peer) {
            return false;
        }
        let Some(t) = self.timelines.get_mut(&peer) else {
            return false;
        };
        let Some(renewal) = &mut t.renewal else {
            return false;
        };
        if renewal.request.is_some() {
            return false;
        }
        let seen = t.anchor.map_or(i32::MAX, |(id, _)| id.0);
        let over = renewal.left == 0 || t.older.failed;
        let covered = renewal.from.is_some_and(|from| {
            // Nobody has to wait for a hole above the view.
            from == 0 || seen >= from && (over || from <= renewal.kept.0)
        });
        if covered {
            t.finish_renewal();
            return true;
        }
        if over {
            return !std::mem::replace(&mut t.older.failed, true);
        }
        self.next_history_request += 1;
        renewal.left -= 1;
        renewal.request = Some(self.next_history_request);
        self.commands.push(Command::History {
            peer,
            request: self.next_history_request,
            before: renewal.from.map(MessageId),
        });
        false
    }

    /// A page covers the numbers from `next` up to the page before it.
    pub(super) fn renew_page(
        &mut self,
        peer: PeerId,
        next: Option<MessageId>,
        mut messages: Vec<Message>,
    ) {
        let Some(t) = self.timelines.get_mut(&peer) else {
            return;
        };
        let Some(renewal) = &mut t.renewal else {
            return;
        };
        let above = renewal.from.unwrap_or(i32::MAX);
        let from = next.filter(|id| id.0 > 1 && id.0 < above);
        let from = from.map_or(0, |id| id.0);
        renewal.from = Some(from);
        let kept = renewal.kept.0;
        let follows = renewal.follow.is_some_and(|place| same(place, t.anchor));
        t.older.failed = false;
        t.arrange(peer, &mut messages);
        // They were deleted while there was no connection.
        let gone = t.rows.iter().map(|row| row.id);
        let gone = gone.filter(|id| (from..above).contains(&id.0) && id.0 <= kept);
        let gone = gone.filter(|id| {
            let told = messages.binary_search_by_key(&id.0, |row| row.id.0);
            told.is_err()
        });
        let gone: Vec<_> = gone.collect();
        t.lose_answered(&gone);
        t.remove_rows(&gone, None, &mut self.recent);
        for mut row in messages {
            // An equal row is replaced too: the access to its photograph is new.
            // A timer which has started here still counts.
            if let Ok(i) = t.rows.binary_search_by_key(&row.id.0, |old| old.id.0) {
                row.extra.expires = content::sooner(row.extra.expires, t.rows[i].extra.expires);
            }
            t.renew_answered(&row);
            t.upsert(row);
        }
        t.restore = true;
        if follows && let Some(renewal) = &mut t.renewal {
            renewal.follow = Some(t.anchor);
        }
    }
}

#[cfg(all(test, feature = "lab"))]
mod tests;
