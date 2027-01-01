// SPDX-License-Identifier: GPL-3.0-or-later
//! Grammers 0.12 stops checking possible gaps while any difference is open.
//! Hold only stream IDs and positions here, never a second copy of the rows.
use super::*;
use grammers_client::tl::types as t;
use grammers_session::updates::MessageBox;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const WAIT: Duration = Duration::from_millis(500);
// Promote between batches, in addition to the per-packet protocol bound.
// These counters cover common pts and channel pts, not secondary qts.
const MAX_HELD: usize = 128;
const MAX_STREAMS: usize = 40_001;

// Grammers installs these cursors before it projects the rows. Reject
// invalid checkpoints while both the live state and the vault are intact.
pub(super) fn check_common(
    request: &f::updates::GetDifference,
    current_seq: i32,
    response: &mut e::updates::Difference,
) -> Result<(), Failure> {
    use e::updates::Difference::*;
    // Compare with the exact request, not the wall clock or a message date.
    // An empty reply also replaces the date in Grammers.
    let earliest = request.date.max(1);
    let floor = current_seq.max(0);
    let (e::updates::State::State(state), partial) = match response {
        Difference(d) => (&mut d.state, false),
        Slice(d) => (&mut d.intermediate_state, true),
        Empty(d) if d.date < earliest || d.seq < floor => return Err(Failure::Protocol),
        Empty(_) | TooLong(_) => return Ok(()),
    };
    if state.pts <= 0
        || state.pts < request.pts
        || state.qts < request.qts.max(0)
        || state.seq < 0
        || (!partial && state.seq < floor)
        || state.date < earliest
        || state.unread_count < 0
    {
        return Err(Failure::Protocol);
    }
    // Grammers 0.12 installs even an intermediate seq verbatim. Keep
    // paging by the server's pts/qts/date without reopening a sequence
    // already delivered before this slice. GetDifference omits seq.
    if partial {
        state.seq = state.seq.max(floor);
    }
    Ok(())
}

impl Connected<'_> {
    pub(super) async fn report_delay(&mut self, delayed: bool) -> Result<(), Failure> {
        if self.recovery.warned != delayed {
            if delayed {
                self.calls.revoke_offer();
            }
            self.account.emit(Event::SyncDelayed(delayed)).await?;
            self.recovery.warned = delayed;
        }
        Ok(())
    }

    pub(super) async fn common_refused(&mut self, reason: Failure) -> Result<(), Failure> {
        let retry = &self.account.common_retry;
        let failures = retry.get().map_or(0, |r| r.failures);
        retry.set(Some(CommonRetry {
            failures: failures.saturating_add(1),
            at: Instant::now() + reconnect_delay(failures),
        }));
        if reason != Failure::Denied {
            self.recovery.denied = 0;
            return Ok(());
        }
        self.recovery.denied += 1;
        if self.recovery.missing_seq || self.recovery.denied >= 3 {
            self.report_delay(true).await?;
        }
        if self.recovery.denied < 3 {
            return Ok(());
        }
        self.recovery.denied = 0;
        // Never skip an interval on a transient server error. A permanent
        // refusal may mean that the common timestamp is no longer usable.
        // A failed probe keeps the old position, warning and retry deadline.
        let e::updates::State::State(state) = match self.wire.invoke(&f::updates::GetState {}).await
        {
            Ok(state) => state,
            Err(RpcFailure::Other(Failure::Server | Failure::Denied)) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let old = self.boxes.session_state();
        if state.pts < old.pts
            || state.pts <= 0
            || state.qts < old.qts
            || state.seq < old.seq
            || state.date <= 0
            || state.date < old.date
            || state.unread_count < 0
        {
            return Ok(());
        }
        // The view must accept the read barrier before the checkpoint may
        // move. Apply just the common state; channel cursors remain intact.
        self.mutes.observe_server(state.date, Instant::now());
        self.reset_history(None).await?;
        self.boxes.apply_difference(
            t::updates::Difference {
                state: state.into(),
                new_messages: Vec::new(),
                new_encrypted_messages: Vec::new(),
                other_updates: Vec::new(),
                users: Vec::new(),
                chats: Vec::new(),
            }
            .into(),
        );
        self.dirty = true;
        self.account.common_retry.set(None);
        self.recovery.finish(None);
        self.recovery.missing_seq = false;
        self.report_delay(false).await
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Stream {
    Common,
    Channel(i64),
}

struct Gap {
    until: Instant,
    high: i32,
    held: usize,
}

// Keep a single record per channel, not a series of stale heap entries.
// The cursor stays in Grammers so contiguous updates can still advance it.
#[derive(Default)]
struct ChannelRetries {
    channels: HashMap<i64, Retry>,
    deadlines: BTreeSet<(Instant, i64)>,
}

#[derive(Default)]
struct Retry {
    failures: u8,
    // None between promotion and the result, including a method FloodWait.
    due: Option<Instant>,
}

impl ChannelRetries {
    fn schedule(&mut self, id: i64, now: Instant) -> Result<(), Failure> {
        if self.channels.len() >= MAX_STREAMS - 1 && !self.channels.contains_key(&id) {
            return Err(Failure::Protocol);
        }
        let retry = self.channels.entry(id).or_default();
        if let Some(old) = retry.due {
            self.deadlines.remove(&(old, id));
        }
        let seconds = (5u64 << retry.failures.min(6)).min(300);
        let due = now + Duration::from_secs(seconds);
        retry.failures = retry.failures.saturating_add(1);
        retry.due = Some(due);
        self.deadlines.insert((due, id));
        Ok(())
    }

    fn remove(&mut self, id: i64) {
        if let Some(retry) = self.channels.remove(&id)
            && let Some(due) = retry.due
        {
            self.deadlines.remove(&(due, id));
        }
    }

    fn suppress_hint(&self, update: &e::Update) -> bool {
        matches!(update, e::Update::ChannelTooLong(u)
            if u.pts.is_none_or(|pts| pts >= 0)
                && self.channels.get(&u.channel_id).is_some_and(|retry| retry.due.is_some()))
    }

    // Only the hint reopens a request unconditionally. Leave all messages,
    // receipts, peers and the enclosing seq intact for normal gap handling.
    fn filter(&self, updates: &mut Vec<e::Update>, rows: usize) {
        // Never shrink an oversized page past a later validation check.
        if !self.deadlines.is_empty() && updates.len().saturating_add(rows) <= 10_000 {
            updates.retain(|u| !self.suppress_hint(u));
        }
    }
}

#[derive(Default)]
pub(super) struct Recovery {
    retries: ChannelRetries,
    gaps: BTreeMap<Stream, Gap>,
    held: usize,
    // Grammers forwards new socket rows unconditionally while fetching.
    // For a promoted gap and after a lost connection, let the authoritative
    // pages supply those rows. Else they come twice and before the missed ones.
    fetching: HashSet<Stream>,
    pub(super) denied: u8,
    pub(super) warned: bool,
    pub(super) missing_seq: bool,
}

fn channel(raw: &e::Message) -> Option<Stream> {
    match chats::row_key(raw).0? {
        e::Peer::Channel(p) => Some(Stream::Channel(p.channel_id)),
        _ => None,
    }
}

fn position(update: &e::Update) -> Option<(Stream, i32)> {
    use Stream::{Channel, Common};
    use e::Update::*;
    Some(match update {
        NewChannelMessage(u) => (channel(&u.message)?, u.pts),
        EditChannelMessage(u) => (channel(&u.message)?, u.pts),
        ReadChannelInbox(u) => (Channel(u.channel_id), u.pts),
        DeleteChannelMessages(u) => (Channel(u.channel_id), u.pts),
        PinnedChannelMessages(u) => (Channel(u.channel_id), u.pts),
        ChannelWebPage(u) => (Channel(u.channel_id), u.pts),
        NewMessage(u) => (Common, u.pts),
        EditMessage(u) => (Common, u.pts),
        DeleteMessages(u) => (Common, u.pts),
        ReadHistoryInbox(u) => (Common, u.pts),
        ReadHistoryOutbox(u) => (Common, u.pts),
        ReadMessagesContents(u) => (Common, u.pts),
        WebPage(u) => (Common, u.pts),
        FolderPeers(u) => (Common, u.pts),
        PinnedMessages(u) => (Common, u.pts),
        _ => return None,
    })
}

impl Recovery {
    /// A queued native difference can be absent while the gap grace period
    /// or a refused channel request still hides updates from the projection.
    pub(super) fn search_uncertain(&self) -> bool {
        self.missing_seq
            || self.held != 0
            || !self.gaps.is_empty()
            || !self.fetching.is_empty()
            || !self.retries.channels.is_empty()
    }
    pub(super) fn retry_channel(
        &mut self,
        boxes: &mut MessageBoxes,
        id: i64,
        now: Instant,
    ) -> Result<(), Failure> {
        self.retries.schedule(id, now)?;
        self.release_channel(boxes, id);
        Ok(())
    }

    fn release_channel(&mut self, boxes: &mut MessageBoxes, id: i64) {
        boxes.end_channel_difference(PrematureEndReason::TemporaryServerIssues);
        self.fetching.remove(&Stream::Channel(id));
        self.clear(Stream::Channel(id));
    }

    pub(super) fn channel_succeeded(&mut self, id: i64) {
        self.retries.remove(id);
    }

    // A native gap timer can reopen a request before our retry. Grammers
    // exposes only the first channel; release just the early heads so a
    // different channel behind them remains immediately available.
    pub(super) fn defer_early(&mut self, boxes: &mut MessageBoxes, now: Instant) {
        while !self.retries.deadlines.is_empty() {
            let Some(request) = boxes.get_channel_difference() else {
                break;
            };
            let e::InputChannel::Channel(channel) = request.channel else {
                break;
            };
            let id = channel.channel_id;
            let Some(due) = self.retries.channels.get(&id).and_then(|r| r.due) else {
                break;
            };
            if due <= now {
                break;
            }
            self.release_channel(boxes, id);
        }
    }

    fn note(&mut self, stream: Stream, pts: i32, now: Instant) {
        if pts <= 0 || self.fetching.contains(&stream) {
            return;
        }
        let gap = self.gaps.entry(stream).or_insert(Gap {
            until: now + WAIT,
            high: pts,
            held: 0,
        });
        gap.high = gap.high.max(pts);
        gap.held += 1;
        self.held += 1;
    }

    fn observe(&mut self, input: &UpdatesLike, now: Instant) {
        use Stream::{Channel, Common};
        let packet = match input {
            UpdatesLike::Updates(u) => u,
            UpdatesLike::InvitedUsers(u) => &u.updates,
            UpdatesLike::ChatInviteJoinResult(u) => &u.updates,
            UpdatesLike::AffectedMessages(u) => return self.note(Common, u.pts, now),
            UpdatesLike::AffectedChannelMessages {
                affected,
                channel_id,
                ..
            } => return self.note(Channel(*channel_id), affected.pts, now),
            UpdatesLike::ShortSentMessage { update, .. } => {
                return self.note(Common, update.pts, now);
            }
            _ => return,
        };
        let updates = match packet {
            e::Updates::UpdateShort(u) => std::slice::from_ref(&u.update),
            e::Updates::Updates(u) => &u.updates[..],
            e::Updates::Combined(u) => &u.updates[..],
            e::Updates::UpdateShortMessage(u) => return self.note(Common, u.pts, now),
            e::Updates::UpdateShortSentMessage(u) => return self.note(Common, u.pts, now),
            e::Updates::UpdateShortChatMessage(u) => return self.note(Common, u.pts, now),
            _ => return,
        };
        for (stream, pts) in updates.iter().filter_map(position) {
            self.note(stream, pts, now);
        }
    }

    // Grammers also feeds channel updates from a common difference into
    // process_updates. A subsequent slice may be delayed independently.
    pub(super) fn observe_difference(&mut self, page: &mut e::updates::Difference) {
        let (updates, rows) = match page {
            e::updates::Difference::Difference(d) => (
                &mut d.other_updates,
                d.new_messages
                    .len()
                    .saturating_add(d.new_encrypted_messages.len()),
            ),
            e::updates::Difference::Slice(d) => (
                &mut d.other_updates,
                d.new_messages
                    .len()
                    .saturating_add(d.new_encrypted_messages.len()),
            ),
            _ => return,
        };
        self.retries.filter(updates, rows);
        let now = Instant::now();
        for (stream, pts) in updates.iter().filter_map(position) {
            if matches!(stream, Stream::Channel(_)) {
                self.note(stream, pts, now);
            }
        }
    }

    // A non-final channel page can also reveal a gap in private chats.
    // Keep its deadline independent of the next channel request.
    pub(super) fn observe_channel_difference(&mut self, page: &mut e::updates::ChannelDifference) {
        let e::updates::ChannelDifference::Difference(d) = page else {
            return;
        };
        self.retries
            .filter(&mut d.other_updates, d.new_messages.len());
        let now = Instant::now();
        for (stream, pts) in d.other_updates.iter().filter_map(position) {
            if matches!(stream, Stream::Common) {
                self.note(stream, pts, now);
            }
        }
    }

    fn clear(&mut self, stream: Stream) {
        if let Some(gap) = self.gaps.remove(&stream) {
            self.held -= gap.held;
        }
    }

    pub(super) fn finish(&mut self, channel: Option<i64>) {
        if let Some(id) = channel {
            self.retries.remove(id);
        }
        let stream = channel.map_or(Stream::Common, Stream::Channel);
        self.fetching.remove(&stream);
        self.clear(stream);
    }

    pub(super) fn process(
        &mut self,
        boxes: &mut MessageBoxes,
        mut input: UpdatesLike,
    ) -> Result<Option<UpdateAndPeers>, Failure> {
        let now = Instant::now();
        if !self.retries.deadlines.is_empty() {
            let packet = match &mut input {
                UpdatesLike::Updates(u) => Some(u),
                UpdatesLike::InvitedUsers(u) => Some(&mut u.updates),
                UpdatesLike::ChatInviteJoinResult(u) => Some(&mut u.updates),
                _ => None,
            };
            match packet {
                Some(e::Updates::UpdateShort(u)) if self.retries.suppress_hint(&u.update) => {
                    return Ok(None);
                }
                Some(e::Updates::Updates(u)) => self.retries.filter(&mut u.updates, 0),
                Some(e::Updates::Combined(u)) => self.retries.filter(&mut u.updates, 0),
                _ => {}
            }
        }
        let sequenced = matches!(&input, UpdatesLike::Updates(e::Updates::Updates(u)) if u.seq > 0)
            || matches!(&input, UpdatesLike::Updates(e::Updates::Combined(u)) if u.seq_start > 0);
        // A gap is not asked for at once, its packets can still come.
        let missing = boxes.get_difference().is_some() || self.gaps.contains_key(&Stream::Common);
        self.observe(&input, now);
        if missing {
            input = keep_date(input);
        }
        let Ok(mut batch) = boxes.process_updates(input) else {
            self.missing_seq |= sequenced;
            if boxes.get_difference().is_some() {
                self.clear(Stream::Common);
                self.fetching.insert(Stream::Common);
            }
            return Ok(None);
        };
        batch.0.retain(|(_, state)| {
            let (stream, pts) = match state.message_box {
                Some(MessageBox::Common { pts }) => (Stream::Common, pts),
                Some(MessageBox::Channel { channel_id, pts }) => (Stream::Channel(channel_id), pts),
                _ => return true,
            };
            if self.gaps.get(&stream).is_some_and(|g| g.high <= pts) {
                self.clear(stream);
            }
            !self.fetching.contains(&stream)
        });
        if self.held >= MAX_HELD {
            self.promote(boxes, now);
        }
        if self.fetching.len() > MAX_STREAMS {
            return Err(Failure::Protocol);
        }
        Ok(Some(batch))
    }

    pub(super) fn promote(&mut self, boxes: &mut MessageBoxes, now: Instant) -> Option<Instant> {
        let gap = self.promote_gaps(boxes, now);
        let Some(&(due, id)) = self.retries.deadlines.first() else {
            return gap;
        };
        if due > now {
            return Some(gap.map_or(due, |at| at.min(due)));
        }
        // Move at most one channel into the normal scheduler per pass. Do
        // not return an expired deadline: the method may have a FloodWait.
        self.retries.deadlines.pop_first();
        if let Some(retry) = self.retries.channels.get_mut(&id) {
            retry.due = None;
        }
        self.clear(Stream::Channel(id));
        self.fetching.insert(Stream::Channel(id));
        let _ = boxes.process_updates(channel_hint(id));
        gap
    }

    fn promote_gaps(&mut self, boxes: &mut MessageBoxes, now: Instant) -> Option<Instant> {
        let full = self.held >= MAX_HELD;
        let first = self.gaps.values().map(|g| g.until).min()?;
        if first > now && !full {
            return Some(first);
        }
        // A missing projection can also be an old duplicate. Recheck the
        // actual cursor once per expired group before requesting anything.
        let current = boxes.session_state();
        let channels: BTreeMap<_, _> = current
            .channels
            .into_iter()
            .map(|c| (c.id, c.pts))
            .collect();
        self.gaps.retain(|&stream, gap| {
            if !full && gap.until > now {
                return true;
            }
            self.held -= gap.held;
            let input = match stream {
                Stream::Common if current.pts < gap.high => UpdatesLike::ConnectionClosed,
                Stream::Channel(channel_id)
                    if channels.get(&channel_id).is_some_and(|&pts| pts < gap.high) =>
                {
                    channel_hint(channel_id)
                }
                _ => return false,
            };
            let _ = boxes.process_updates(input);
            self.fetching.insert(stream);
            false
        });
        self.gaps.values().map(|g| g.until).min()
    }
}

/// What has no pts is asked for by the date. While something is missing, a later
/// packet must not move that date on.
fn keep_date(mut input: UpdatesLike) -> UpdatesLike {
    let packet = match &mut input {
        UpdatesLike::Updates(u) => Some(u),
        UpdatesLike::InvitedUsers(u) => Some(&mut u.updates),
        UpdatesLike::ChatInviteJoinResult(u) => Some(&mut u.updates),
        UpdatesLike::ShortSentMessage { .. } => None,
        _ => return input,
    };
    // Grammers leaves its own date alone if there is none.
    match packet {
        Some(e::Updates::UpdateShort(u)) => u.date = 0,
        Some(e::Updates::Updates(u)) => u.date = 0,
        Some(e::Updates::Combined(u)) => u.date = 0,
        Some(e::Updates::TooLong) => (),
        // One message with a pts. Its date is also the one of the packet, so an
        // empty box of Grammers has to take the message out.
        _ => {
            let (rows, ..) = MessageBoxes::new()
                .process_updates(input)
                .unwrap_or_default();
            return UpdatesLike::Updates(e::Updates::Updates(t::Updates {
                updates: rows.into_iter().map(|(update, _)| update).collect(),
                users: Vec::new(),
                chats: Vec::new(),
                date: 0,
                seq: 0,
            }));
        }
    }
    input
}

fn channel_hint(channel_id: i64) -> UpdatesLike {
    UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort {
        update: t::UpdateChannelTooLong {
            channel_id,
            pts: None,
        }
        .into(),
        date: 0,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(boxes: &MessageBoxes) -> Option<(i64, i32)> {
        let request = boxes.get_channel_difference()?;
        let e::InputChannel::Channel(peer) = request.channel else {
            panic!()
        };
        Some((peer.channel_id, request.pts))
    }

    #[test]
    fn channel_retry_delays_grow_to_five_minutes_then_reset() {
        let mut now = Instant::now();
        let mut recovery = Recovery::default();
        let mut boxes = MessageBoxes::new();
        boxes.try_set_channel_state(42, 500);
        boxes.process_updates(channel_hint(42)).unwrap();
        for seconds in [5, 10, 20, 40, 80, 160, 300, 300] {
            let due = now + Duration::from_secs(seconds);
            recovery.retry_channel(&mut boxes, 42, now).unwrap();
            assert_eq!(recovery.promote(&mut boxes, now), Some(due));
            let before = due - Duration::from_nanos(1);
            assert_eq!(recovery.promote(&mut boxes, before), Some(due));
            assert_eq!(pending(&boxes), None);
            assert_eq!(recovery.promote(&mut boxes, due), None);
            // Once due, a method wait must not encounter an expired deadline.
            assert_eq!(recovery.promote(&mut boxes, due), None);
            recovery.defer_early(&mut boxes, now);
            assert_eq!(pending(&boxes), Some((42, 500)));
            now = due;
        }
        recovery.channel_succeeded(42);
        recovery.retry_channel(&mut boxes, 42, now).unwrap();
        assert_eq!(
            recovery.promote(&mut boxes, now),
            Some(now + Duration::from_secs(5))
        );
        recovery.finish(Some(42));
        assert_eq!(
            recovery.promote(&mut boxes, now + Duration::from_secs(6)),
            None
        );
        assert_eq!(pending(&boxes), None);
        assert!(recovery.retries.channels.is_empty());
    }

    #[test]
    fn early_native_gap_yields_the_queue_and_preserves_a_later_contiguous_update() {
        let now = Instant::now();
        let mut recovery = Recovery::default();
        let mut boxes = MessageBoxes::new();
        boxes.try_set_channel_state(42, 500);
        boxes.try_set_channel_state(43, 700);
        boxes.process_updates(channel_hint(42)).unwrap();
        recovery.retry_channel(&mut boxes, 42, now).unwrap();
        recovery.process(&mut boxes, channel_hint(42)).unwrap();
        assert_eq!(pending(&boxes), None);
        // Simulate Grammers reopening the deferred key ahead of a neighbour.
        boxes.process_updates(channel_hint(42)).unwrap();
        boxes.process_updates(channel_hint(43)).unwrap();
        recovery.defer_early(&mut boxes, now);
        assert_eq!(pending(&boxes), Some((43, 700)));
        recovery.retry_channel(&mut boxes, 43, now).unwrap();
        let next = t::UpdateDeleteChannelMessages {
            channel_id: 42,
            messages: vec![8],
            pts: 501,
            pts_count: 1,
        };
        let packet = UpdatesLike::Updates(
            t::Updates {
                updates: vec![
                    t::UpdateChannelTooLong {
                        channel_id: 42,
                        pts: None,
                    }
                    .into(),
                    next.into(),
                ],
                users: vec![],
                chats: vec![],
                date: 6,
                seq: 0,
            }
            .into(),
        );
        let batch = recovery.process(&mut boxes, packet).unwrap().unwrap();
        assert_eq!(batch.0.len(), 1);
        let due = now + Duration::from_secs(5);
        assert_eq!(recovery.promote(&mut boxes, now), Some(due));
        assert_eq!(recovery.promote(&mut boxes, due), None);
        assert_eq!(pending(&boxes), Some((42, 501)));
        recovery.retry_channel(&mut boxes, 42, due).unwrap();
        assert_eq!(recovery.promote(&mut boxes, due), None);
        assert_eq!(pending(&boxes), Some((43, 700)));
        assert_eq!(
            recovery.promote(&mut boxes, due),
            Some(due + Duration::from_secs(10))
        );
    }

    #[test]
    fn replacement_and_cancellation_never_accumulate_stale_deadlines() {
        let mut retries = ChannelRetries::default();
        let now = Instant::now();
        for _ in 0..300 {
            retries.schedule(42, now).unwrap();
        }
        assert_eq!(retries.channels.len(), 1);
        assert_eq!(retries.deadlines.len(), 1);
        assert_eq!(
            retries.deadlines.first().copied(),
            Some((now + Duration::from_secs(300), 42))
        );
        retries.remove(42);
        assert!(retries.deadlines.is_empty());
    }
}
