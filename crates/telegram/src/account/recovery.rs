// SPDX-License-Identifier: GPL-3.0-or-later
//! Grammers 0.12 stops checking possible gaps while any difference is open.
//! Hold only stream IDs and positions here, never a second copy of the rows.
use super::*;
use grammers_client::tl::types as t;
use grammers_session::updates::MessageBox;
use std::collections::{BTreeMap, HashSet};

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

#[derive(Default)]
pub(super) struct Recovery {
    gaps: BTreeMap<Stream, Gap>,
    held: usize,
    // Grammers forwards new socket rows unconditionally while fetching.
    // For a promoted gap, let the authoritative pages supply those rows.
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
    pub(super) fn observe_difference(&mut self, page: &e::updates::Difference) {
        let updates = match page {
            e::updates::Difference::Difference(d) => &d.other_updates,
            e::updates::Difference::Slice(d) => &d.other_updates,
            _ => return,
        };
        let now = Instant::now();
        for (stream, pts) in updates.iter().filter_map(position) {
            if matches!(stream, Stream::Channel(_)) {
                self.note(stream, pts, now);
            }
        }
    }

    // A non-final channel page can also reveal a gap in private chats.
    // Keep its deadline independent of the next channel request.
    pub(super) fn observe_channel_difference(&mut self, page: &e::updates::ChannelDifference) {
        let e::updates::ChannelDifference::Difference(d) = page else {
            return;
        };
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
        let stream = channel.map_or(Stream::Common, Stream::Channel);
        self.fetching.remove(&stream);
        self.clear(stream);
    }

    pub(super) fn process(
        &mut self,
        boxes: &mut MessageBoxes,
        input: UpdatesLike,
    ) -> Result<Option<UpdateAndPeers>, Failure> {
        let now = Instant::now();
        let sequenced = matches!(&input, UpdatesLike::Updates(e::Updates::Updates(u)) if u.seq > 0)
            || matches!(&input, UpdatesLike::Updates(e::Updates::Combined(u)) if u.seq_start > 0);
        self.observe(&input, now);
        let Ok(mut batch) = boxes.process_updates(input) else {
            self.missing_seq |= sequenced;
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
                    UpdatesLike::Updates(e::Updates::UpdateShort(t::UpdateShort {
                        update: t::UpdateChannelTooLong {
                            channel_id,
                            pts: None,
                        }
                        .into(),
                        date: 0,
                    }))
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
