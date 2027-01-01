// SPDX-License-Identifier: GPL-3.0-or-later
//! After a break an open chat keeps its rows on the screen. New pages of the
//! history go over them from the end, and what they have covered is confirmed.
//! There is one store of rows, so a live edit, a deletion or a timer meets the
//! old ones as well.
use super::{Command, Message, MessageId, Model, PeerId, Timeline, content, held::Waits};
use std::time::{Duration, Instant};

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
    /// So many pages have come. Then the view stood here, and only the person
    /// asks for more.
    spent: Option<Place>,
    since: Instant,
}

/// Between two rows of a chat, where messages of a break are not loaded yet.
/// They stay until pages have filled them, also over another break.
#[derive(Default)]
pub(crate) struct Holes {
    /// The newest row before each break, the oldest first.
    after: Vec<MessageId>,
    /// The person has gone past this one and all older ones with the button.
    passed: Option<MessageId>,
    /// The end was on the screen before the pages: the last row above anything
    /// missing, and the first visible one.
    end: Option<(MessageId, Place)>,
}

/// How the history was drawn in the last frame.
#[derive(Default)]
pub(crate) struct Drawn {
    height: f32,
    /// During a renewal the first visible row, and how far below its top the
    /// text began. The heading of a hole goes to another row when a page comes.
    text: Option<(MessageId, f32)>,
}

/// While an open photograph lies over the chat.
#[derive(Default)]
pub(crate) struct Covered {
    /// The row of the photograph. It is looked at, so it stays loaded.
    photo: Option<MessageId>,
    /// The end was on the screen: the last row above anything missing, and the
    /// newest one.
    end: Option<(MessageId, MessageId)>,
    /// It has just been closed, and the next frame shows what has come below.
    left: bool,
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

    /// Whether the pages after a break have come down to this message. Above
    /// them there can be a hole, and what is not there says nothing.
    pub(super) fn covered(&self, id: MessageId) -> bool {
        match &self.renewal {
            Some(renewal) => renewal.from.is_some_and(|from| id.0 >= from),
            // Another break leaves the holes of the last one.
            None => self.holes.after.is_empty(),
        }
    }

    /// As `Model::waits_for`, for a chat which waits for this.
    pub(crate) fn waits_for(&self, chat: Option<Waits>, id: MessageId) -> Option<Waits> {
        chat.or_else(|| (!self.confirmed(id)).then_some(Waits::Message))
    }

    /// Whether a receipt for this message would cover others which the person
    /// has neither seen nor passed by.
    pub(super) fn covers_missed(&self, through: MessageId) -> bool {
        let number = |id: Option<&MessageId>| id.map(|id| id.0);
        let last = number(self.holes.after.last());
        self.renewal.is_some()
            && (last.is_none()
                || last > number(self.holes.passed.as_ref())
                || !self.confirmed(through))
    }

    /// The first page after a short break mostly shows that nothing is missing.
    /// So long nobody has to hear of it.
    pub(crate) fn hole_waits(&self, now: Instant) -> Option<Duration> {
        let renewal = self.renewal.as_ref()?;
        let waits = (renewal.since + SOON).saturating_duration_since(now);
        (renewal.from.is_none() && !self.older.failed && !waits.is_zero()).then_some(waits)
    }

    fn shown_holes(&self, now: Instant) -> &[MessageId] {
        match (self.hole_waits(now), self.holes.after.split_last()) {
            (Some(_), Some((_, older))) => older,
            _ => &self.holes.after,
        }
    }

    /// The last old rows above the visible holes, and what is known about them.
    pub(crate) fn missed(&self, now: Instant) -> (Vec<MessageId>, &'static str) {
        let text = if self.renewal.is_none() || self.halted() {
            "Пропущенные сообщения не загружены"
        } else {
            "Загружаем пропущенные сообщения…"
        };
        (self.shown_holes(now).to_vec(), text)
    }

    /// No other page is asked for without the person.
    pub(crate) fn halted(&self) -> bool {
        let renewal = self.renewal.as_ref();
        renewal.is_some_and(|renewal| self.older.failed || renewal.spent.is_some())
    }

    /// The row above the nearest hole which the person has left behind.
    pub(crate) fn hole_above(&self, now: Instant) -> Option<MessageId> {
        let first = |id: i32| self.rows.partition_point(|row| row.id.0 < id);
        let seen = self.anchor.map_or(self.rows.len(), |(id, _)| first(id.0));
        let holes = self.shown_holes(now).iter().rev();
        let new = holes
            .map(|after| first(after.0 + 1))
            .find(|&new| new < seen)?;
        Some(self.rows[new.checked_sub(1)?].id)
    }

    /// The view begins with the heading of the hole after this row. What fills
    /// it comes below.
    pub(crate) fn show_hole(&mut self, above: MessageId) {
        self.begin_at(above);
        self.anchor = Some((above, f32::MAX));
    }

    /// Whether a hole lies between these two rows.
    fn torn(&self, above: MessageId, below: MessageId) -> bool {
        let mut holes = self.holes.after.iter();
        holes.any(|after| (above.0..below.0).contains(&after.0))
    }

    fn above(&self, id: MessageId) -> Option<MessageId> {
        let before = self.rows.partition_point(|row| row.id.0 < id.0);
        before.checked_sub(1).map(|i| self.rows[i].id)
    }

    /// Whether something between these rows or right beside them may not be
    /// loaded.
    pub(crate) fn gap_beside(&self, rows: &[Message]) -> bool {
        let [Some(first), Some(last)] = [rows.first(), rows.last()].map(|r| r.map(|r| r.id)) else {
            return false;
        };
        let above = self.above(first);
        let below = self.rows.partition_point(|row| row.id.0 <= last.0);
        let below = self.rows.get(below).map_or(MessageId(i32::MAX), |r| r.id);
        above.is_none() && !self.end || self.torn(above.unwrap_or(first), below)
    }

    /// The view goes to this new message, or to the hole right above it.
    pub(crate) fn begin_at_new(&mut self, id: MessageId) {
        match self.above(id).filter(|above| self.torn(*above, id)) {
            Some(above) => self.show_hole(above),
            None => self.begin_at(id),
        }
    }

    /// A photograph is open, perhaps one of this chat.
    pub(crate) fn cover(&mut self, photo: Option<MessageId>) {
        let last = self
            .rows
            .back()
            .filter(|_| self.at_bottom && !self.restoring_saved);
        let end = last.map(|row| (self.seen_to(row.id), row.id));
        self.covered = Covered {
            photo,
            end,
            left: false,
        };
    }

    /// It is closed. Nobody has seen what has come below the end meanwhile, so
    /// the view begins with that. If all of it fits, this is the end again.
    pub(crate) fn uncover(&mut self) {
        let Some((seen, newest)) = std::mem::take(&mut self.covered).end else {
            return;
        };
        let paged = self.renewal.as_ref().is_some_and(|r| r.from.is_some());
        let came = paged || self.rows.back().is_some_and(|row| row.id.0 > newest.0);
        if !came && self.holes.after.contains(&seen) {
            // What stands below the open hole has been on the screen before.
            return;
        }
        let new = self.rows.partition_point(|row| row.id.0 <= seen.0);
        if let Some(id) = self.rows.get(new).map(|row| row.id) {
            self.begin_at_new(id);
            self.covered.left = true;
        }
    }

    /// Whoever goes to the end with the button does not wait for the rest.
    pub(crate) fn pass_holes(&mut self) {
        self.holes.passed = self.holes.after.last().copied();
    }

    /// The end was on the screen before the break, and the view has stood there
    /// since. It must not run on over what was missed.
    pub(crate) fn at_old_end(&self) -> bool {
        self.renewal.is_some()
            && self
                .holes
                .end
                .is_some_and(|(_, place)| same(place, self.anchor))
    }

    /// Whether only the height of the view has changed since the last frame, or
    /// its width if `wider`. Whoever was at the end stays there then.
    pub(crate) fn resized(&mut self, height: f32, wider: bool) -> bool {
        let old = std::mem::replace(&mut self.drawn.height, height);
        !self.restore && self.at_bottom && (wider || old != 0. && old != height)
    }

    /// The first visible row is another one, but it is still the same end.
    pub(super) fn keep_old_end(&mut self) {
        if let Some((_, place)) = &mut self.holes.end {
            *place = self.anchor;
        }
    }

    /// The frame is over, and the text of its first row begins there. The view
    /// has stood at the old end before it, and has got another size.
    pub(crate) fn drew(&mut self, text: Option<f32>, old_end: bool, resized: bool) {
        let first = self.anchor.zip(text).map(|((id, _), text)| (id, text));
        let last = std::mem::replace(&mut self.drawn.text, first);
        // The first row gets a name or a gap when the one above it goes.
        let grown = match (last, first) {
            (Some((old, from)), Some((new, to))) if old == new => (to - from).max(0.),
            _ => 0.,
        };
        // Rows which get lower, or go, pull the older ones down. The person can
        // only have gone the other way. Half a point comes from rounding.
        let key = |place: Place, more| place.map(|(id, y)| (id.0, y + more));
        let pulled = |place| self.at_bottom && key(self.anchor, 0.) <= key(place, grown + 0.5);
        if old_end && (resized || self.holes.end.is_some_and(|(_, place)| pulled(place))) {
            self.keep_old_end();
        }
        if std::mem::take(&mut self.covered.left) {
            // If all of it fits, this is the same end at another place.
            self.note_old_end();
        }
    }

    /// The view stands here from now on. Before the first page this is the old
    /// end if the end is on the screen.
    pub(super) fn note_old_end(&mut self) {
        if self.at_bottom
            && let Some(renewal) = &self.renewal
            && renewal.from.is_none()
        {
            self.holes.end = Some((self.seen_to(renewal.kept), self.anchor));
        }
    }

    /// The end is on the screen. Above the newest row there can be a hole of an
    /// earlier break, which the person has not gone past.
    fn seen_to(&self, newest: MessageId) -> MessageId {
        let first = self.anchor.map(|(id, _)| id.0);
        let passed = self.holes.passed.map(|id| id.0);
        let mut holes = self.holes.after.iter().copied();
        holes
            .find(|id| Some(id.0) >= first && Some(id.0) > passed)
            .unwrap_or(newest)
    }

    /// Where the text of this row began if it was the first one.
    pub(crate) fn drawn_text(&self, id: MessageId) -> Option<f32> {
        let drawn = self.drawn.text.filter(|(first, _)| *first == id);
        drawn.map(|(_, text)| text)
    }

    /// All pages without the person have come. Now the person has moved the
    /// view, and what is not renewed yet begins at most so far above it.
    pub(crate) fn asks_on(&self, reach: f32) -> bool {
        let Some(renewal) = &self.renewal else {
            return false;
        };
        let (Some(place), Some(from)) = (renewal.spent, renewal.from) else {
            return false;
        };
        let (Some(index), Some((_, offset))) = (self.anchor_index(), self.anchor) else {
            return false;
        };
        let edge = self.rows.partition_point(|row| row.id.0 < from);
        !self.at_bottom
            && !same(place, self.anchor)
            && self.heights.top(index) + offset <= self.heights.top(edge) + reach
    }

    /// Something above the history takes so much of its room. The text stays
    /// where it is on the screen.
    pub(crate) fn give_way(&mut self, by: f32) {
        let (Some(index), Some((_, offset))) = (self.anchor_index(), self.anchor) else {
            return;
        };
        let y = self.heights.top(index) + offset + by;
        let first = self.heights.row(y).min(self.rows.len() - 1);
        let place = Some((self.rows[first].id, y - self.heights.top(first)));
        let old = std::mem::replace(&mut self.anchor, place);
        let end = self.holes.end.as_mut().map(|(_, place)| place);
        let spent = self.renewal.as_mut().and_then(|r| r.spent.as_mut());
        for known in end.into_iter().chain(spent) {
            if same(*known, old) {
                *known = place;
            }
        }
        self.restore = true;
    }

    /// The requests of the last connection have no answer any more. All rows
    /// stay, and so do the holes between them.
    pub(super) fn interrupt(&mut self) {
        self.loading = false;
        self.history_followups = 0;
        self.interrupt_search();
        self.answers.interrupt();
        if self.renewal.take().is_some() {
            self.older.failed = false;
        }
    }

    fn drop_older(&mut self, count: usize) {
        self.drain_rows(0..count);
        self.heights.discard_prefix(count);
    }

    pub(super) fn begin_renewal(&mut self) {
        let Some(kept) = self.rows.back().map(|row| row.id) else {
            // Something can have come into an empty chat. It is read anew.
            (self.before, self.end) = (None, false);
            self.holes = Default::default();
            return;
        };
        if self.at_bottom && !self.restoring_saved {
            self.holes.end = Some((self.seen_to(kept), self.anchor));
        }
        let mut older = self.holes.after.iter().rev();
        if older.next() != Some(&kept) {
            self.holes.after.push(kept);
        } else if self.holes.passed == Some(kept) {
            // More is missing there now than the person has gone past.
            self.holes.passed = older.next().copied();
        }
        self.renewal = Some(Renewal {
            kept,
            from: None,
            left: PAGES,
            request: None,
            spent: None,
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
        let begins = self.at_old_end();
        let Some(renewal) = self.renewal.take() else {
            return;
        };
        let holes = std::mem::take(&mut self.holes);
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
        let new = holes.end.filter(|_| begins).and_then(|(last, _)| {
            let new = self.rows.partition_point(|row| row.id.0 <= last.0);
            self.rows.get(new).map(|row| row.id)
        });
        if let Some(first) = new {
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
    pub(crate) fn renew_more(&mut self, peer: PeerId) {
        if let Some(t) = self.timelines.get_mut(&peer)
            && let Some(renewal) = &mut t.renewal
        {
            (renewal.left, renewal.spent) = (PAGES, None);
            t.older.failed = false;
            self.settle_renewal(peer);
        }
    }

    /// Ends the renewal once everything on the screen is confirmed, or asks for
    /// the next page. The person can scroll meanwhile, so each frame looks.
    /// Returns whether the view has to be drawn again.
    pub(crate) fn settle_renewal(&mut self, peer: PeerId) -> bool {
        if self.waits(peer).is_some() || !self.is_open(peer) {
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
        // Above the first row nothing is missing, it is only not loaded.
        let first = t.rows.front().map_or(i32::MAX, |row| row.id.0);
        t.holes.after.retain(|after| first <= after.0);
        let first = t.anchor.map(|(id, _)| id);
        let seen = first.into_iter().chain(t.covered.photo);
        let seen = seen.map(|id| id.0).min().unwrap_or(i32::MAX);
        let covered = |from| from == 0 || seen >= from && t.holes.after.is_empty();
        if renewal.from.is_some_and(covered) {
            t.finish_renewal();
            return true;
        }
        if t.older.failed || renewal.spent.is_some() {
            return false;
        }
        if renewal.left == 0 {
            renewal.spent = Some(t.anchor);
            return true;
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
        t.holes.after.retain(|after| from > after.0);
        t.older.failed = false;
        let follows = t.at_old_end();
        t.arrange(peer, &mut messages);
        // They were deleted while there was no connection.
        let gone = t.rows.iter().map(|row| row.id);
        let gone = gone.filter(|id| (from..above).contains(&id.0) && id.0 <= kept);
        let gone = gone.filter(|id| {
            let told = messages.binary_search_by_key(&id.0, |row| row.id.0);
            told.is_err()
        });
        let gone: Vec<_> = gone.collect();
        self.global_search.deleted(Some(peer), &gone);
        t.lose_answered(&gone);
        t.remove_rows(&gone, None, &mut self.recent);
        let closed = t.remove_matches(|hit| gone.contains(&hit.id));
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
        if follows {
            t.keep_old_end();
        }
        if closed {
            self.say_gone(peer);
        }
    }
}

#[cfg(all(test, feature = "lab"))]
mod tests;
