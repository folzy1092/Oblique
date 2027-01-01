// SPDX-License-Identifier: GPL-3.0-or-later
//! Preserve the local channel cursor and deliver changes before committing
//! the final page. These adaptations are specific to Grammers 0.12.
use super::{Failure, MessageBoxes, UpdateAndPeers, UpdatesLike, channel_id, chats, e};
use grammers_client::tl::types as t;
use grammers_session::updates::MessageBox;
use std::collections::{BTreeMap, HashMap, HashSet};

// A channel inbox update has pts_count=0. It can expose a gap, but Grammers
// drops the buffered receipt when starting recovery. Keep just the newest
// numbers per channel, scoped to this connection. Never issue a read RPC.
#[derive(Default)]
pub(super) struct Inboxes {
    waiting: HashMap<i64, t::UpdateReadChannelInbox>,
    sent: HashMap<i64, t::UpdateReadChannelInbox>,
}

impl Inboxes {
    // A reset contains its own authoritative inbox. A partial reset cannot
    // supersede a later receipt that belongs to a subsequent page.
    pub(super) fn reset(&mut self, channel: i64, pts: i32) {
        if self.waiting.get(&channel).is_some_and(|r| r.pts <= pts) {
            self.waiting.remove(&channel);
        }
        self.sent.remove(&channel);
    }

    pub(super) fn discard(&mut self, channel: i64) {
        self.waiting.remove(&channel);
        self.sent.remove(&channel);
    }

    fn observe(&mut self, read: &t::UpdateReadChannelInbox) -> Result<(), Failure> {
        let channel = read.channel_id;
        if channel_id(channel).is_none()
            || read.pts < 0
            || read.max_id < 0
            || read.still_unread_count < 0
        {
            return Err(Failure::Protocol);
        }
        let previous = self
            .waiting
            .get(&channel)
            .or_else(|| self.sent.get(&channel));
        if previous.is_some_and(|old| {
            old.max_id > read.max_id
                || old.pts > read.pts
                || (old.max_id, old.pts, old.still_unread_count)
                    == (read.max_id, read.pts, read.still_unread_count)
        }) {
            return Ok(());
        }
        if self.waiting.len() >= 40_000 && !self.waiting.contains_key(&channel) {
            return Err(Failure::Protocol);
        }
        self.waiting.insert(channel, read.clone());
        Ok(())
    }

    pub(super) fn capture(
        &mut self,
        boxes: &MessageBoxes,
        updates: &[e::Update],
        seq_start: i32,
    ) -> Result<(), Failure> {
        if !updates
            .iter()
            .any(|u| matches!(u, e::Update::ReadChannelInbox(_)))
        {
            return Ok(());
        }
        let state = boxes.session_state();
        if seq_start != 0 && state.seq.checked_add(1) != Some(seq_start) {
            return Ok(());
        }
        let positions: HashMap<_, _> = state.channels.into_iter().map(|c| (c.id, c.pts)).collect();
        for update in updates {
            if let e::Update::ReadChannelInbox(read) = update
                && positions
                    .get(&read.channel_id)
                    .is_some_and(|pts| read.pts >= *pts)
            {
                self.observe(read)?;
            }
        }
        Ok(())
    }

    pub(super) fn take_ready(
        &mut self,
        boxes: &MessageBoxes,
        updates: &mut UpdateAndPeers,
        recovered: Option<i64>,
    ) -> Result<BTreeMap<i64, t::UpdateReadChannelInbox>, Failure> {
        let mut touched = HashSet::new();
        if let Some(id) = recovered
            && self.waiting.contains_key(&id)
        {
            touched.insert(id);
        }
        for (update, state) in &updates.0 {
            if let e::Update::ReadChannelInbox(read) = update {
                self.observe(read)?;
                touched.insert(read.channel_id);
            } else if let Some(MessageBox::Channel { channel_id, pts }) = state.message_box
                && self.waiting.get(&channel_id).is_some_and(|r| r.pts <= pts)
            {
                touched.insert(channel_id);
            }
        }
        if touched.is_empty() {
            return Ok(BTreeMap::new());
        }
        let positions: HashMap<_, _> = boxes
            .session_state()
            .channels
            .into_iter()
            .map(|c| (c.id, c.pts))
            .collect();
        let mut ready = BTreeMap::new();
        for id in touched {
            let pts = positions.get(&id).copied().unwrap_or_default();
            if self.waiting.get(&id).is_some_and(|r| r.pts <= pts)
                && let Some(read) = self.waiting.remove(&id)
            {
                if self.sent.len() >= 40_000 && !self.sent.contains_key(&id) {
                    return Err(Failure::Protocol);
                }
                self.sent.insert(id, read.clone());
                ready.insert(id, read);
            }
        }
        // Preserve the position of a native live receipt. A later socket post
        // can legitimately increment its count. Only append missing receipts.
        updates.0.retain(|(update, _)| match update {
            e::Update::ReadChannelInbox(read) => {
                recovered != Some(read.channel_id)
                    && ready.get(&read.channel_id) == Some(read)
                    && ready.remove(&read.channel_id).is_some()
            }
            _ => true,
        });
        if recovered.is_some() && !ready.is_empty() {
            // Grammers appends synthetic new_messages (no individual pts).
            // Keep posts with a proven later position behind those messages.
            updates.0.sort_by_key(|(update, state)| {
                later_post(&ready, update, state.message_box).is_some()
            });
        }
        Ok(ready)
    }
}

// A newer pin or webpage carries pts too, but cannot increment unread.
pub(super) fn later_post(
    ready: &BTreeMap<i64, t::UpdateReadChannelInbox>,
    update: &e::Update,
    position: Option<MessageBox>,
) -> Option<i64> {
    let MessageBox::Channel { channel_id, .. } = position? else {
        return None;
    };
    let e::Update::NewChannelMessage(post) = update else {
        return None;
    };
    ready
        .get(&channel_id)
        .filter(|r| r.pts < post.pts)
        .map(|_| channel_id)
}

// A recovered count already covers the incoming messages from this page.
// Keep one final dialog-wide receipt per peer, after all recovered posts.
pub(super) fn order_inboxes(batch: &mut UpdateAndPeers) -> Result<(), Failure> {
    let mut latest = HashMap::new();
    for (index, (update, _)) in batch.0.iter().enumerate() {
        if let e::Update::ReadHistoryInbox(r) = update
            && r.top_msg_id.is_none()
        {
            if r.max_id < 0 || r.still_unread_count < 0 || r.pts < 0 {
                return Err(Failure::Protocol);
            }
            let rank = (r.max_id, r.pts, index);
            let last = latest.entry(chats::peer_id(&r.peer)?).or_insert(rank);
            *last = (*last).max(rank);
        }
    }
    if !latest.is_empty() {
        let mut index = 0;
        let keep: HashSet<_> = latest.values().map(|v| v.2).collect();
        batch.0.retain(|(u, _)| {
            let selected = !matches!(u, e::Update::ReadHistoryInbox(_)) || keep.contains(&index);
            index += 1;
            selected
        });
    }
    batch
        .0
        .sort_by_key(|(u, _)| matches!(u, e::Update::ReadHistoryInbox(_)));
    Ok(())
}

pub(super) fn socket(
    boxes: &MessageBoxes,
    input: &mut UpdatesLike,
    inboxes: &mut Inboxes,
) -> Result<(), Failure> {
    let packet = match input {
        UpdatesLike::Updates(u) => u,
        UpdatesLike::InvitedUsers(u) => &mut u.updates,
        UpdatesLike::ChatInviteJoinResult(u) => &mut u.updates,
        // Grammers puts the numbers of the request here, whatever Telegram has
        // really deleted. Only the command knows what is gone.
        UpdatesLike::AffectedChannelMessages { message_ids, .. } => {
            message_ids.clear();
            return Ok(());
        }
        _ => return Ok(()),
    };
    let (updates, seq_start) = match packet {
        e::Updates::UpdateShort(u) => (std::slice::from_mut(&mut u.update), 0),
        e::Updates::Updates(u) => (&mut u.updates[..], u.seq),
        e::Updates::Combined(u) => (&mut u.updates[..], u.seq_start),
        _ => return Ok(()),
    };
    preserve_cursor(boxes, updates)?;
    inboxes.capture(boxes, updates, seq_start)
}

pub(super) fn check(boxes: &MessageBoxes, updates: &mut [e::Update]) -> Result<(), Failure> {
    chats::check_update_peers(updates)?;
    preserve_cursor(boxes, updates)
}

// Grammers sorts by pts - pts_count. A post may establish a channel's
// first position before a hint even when the hint arrived first on the wire.
// Ignore unordered updates and peerless messageEmpty for this purpose.
fn position(update: &e::Update) -> Option<(i64, i32)> {
    let message_channel = |message| match chats::row_key(message).0 {
        Some(e::Peer::Channel(p)) => Some(p.channel_id),
        _ => None,
    };
    let (id, pts, count) = match update {
        e::Update::ChannelTooLong(u) => (u.channel_id, u.pts?, 0),
        e::Update::NewChannelMessage(u) => (message_channel(&u.message)?, u.pts, u.pts_count),
        e::Update::EditChannelMessage(u) => (message_channel(&u.message)?, u.pts, u.pts_count),
        e::Update::DeleteChannelMessages(u) => (u.channel_id, u.pts, u.pts_count),
        e::Update::PinnedChannelMessages(u) => (u.channel_id, u.pts, u.pts_count),
        e::Update::ChannelWebPage(u) => (u.channel_id, u.pts, u.pts_count),
        e::Update::ReadChannelInbox(u) => (u.channel_id, u.pts, 0),
        _ => return None,
    };
    (pts > 0 && (0..=pts).contains(&count)).then_some((id, pts))
}

fn preserve_cursor(boxes: &MessageBoxes, updates: &mut [e::Update]) -> Result<(), Failure> {
    // Grammers replaces the entry with the hint's pts before requesting
    // its difference. Do not copy session state on ordinary packets.
    if !updates
        .iter()
        .any(|u| matches!(u, e::Update::ChannelTooLong(_)))
    {
        return Ok(());
    }
    let mut first = HashMap::<i64, i32>::new();
    for (channel, pts) in updates.iter().filter_map(position) {
        let entry = first.entry(channel).or_insert(pts);
        *entry = (*entry).min(pts);
    }
    if !first.is_empty() {
        for channel in boxes.session_state().channels {
            first.remove(&channel.id);
        }
    }
    for update in updates {
        if let e::Update::ChannelTooLong(u) = update {
            if channel_id(u.channel_id).is_none() || u.pts.is_some_and(|pts| pts < 0) {
                return Err(Failure::Protocol);
            }
            // A hint without pts sorts before posts and Grammers ignores it
            // for an unknown peer. Use the earliest confirmed position in
            // this packet, including all positive hints, exactly once.
            u.pts = first.remove(&u.channel_id);
        }
    }
    Ok(())
}

fn channel_row(channel: i64, raw: &mut e::Message) -> Result<i32, Failure> {
    let (peer, id) = chats::row_key(raw);
    if id <= 0 || !matches!(peer, Some(e::Peer::Channel(p)) if p.channel_id == channel) {
        return Err(Failure::Protocol);
    }
    // The two vectors can sample a post's statistics at different times.
    // Channel rows don't project these aggregates. Compare everything else,
    // including the sender, direction, body, media and access restrictions.
    if let e::Message::Message(m) = raw {
        m.views = None;
        m.forwards = None;
        m.replies = None;
        m.reactions = None;
    }
    Ok(id)
}

// An edit can revoke an earlier projection. An unversioned original with
// stricter restrictions must never be overridden by a less restricted copy.
fn check_edit(original: &e::Message, update: &e::Update) -> Result<(), Failure> {
    let e::Update::EditChannelMessage(edit) = update else {
        return Err(Failure::Protocol);
    };
    if matches!(&edit.message, e::Message::Message(m) if !chats::restricted(m))
        && !matches!(original, e::Message::Message(m) if !chats::restricted(m))
    {
        return Err(Failure::Protocol);
    }
    Ok(())
}

fn ids(messages: &[i32]) -> Result<(), Failure> {
    if messages.len() > 10_000 || messages.iter().any(|id| *id <= 0) {
        return Err(Failure::Protocol);
    }
    Ok(())
}

fn validate_page(
    channel: i64,
    from: i32,
    page: &mut t::updates::ChannelDifference,
    inboxes: &mut Inboxes,
) -> Result<(), Failure> {
    if page.pts < from
        || page.pts <= 0
        || page.new_messages.len() + page.other_updates.len() > 10_000
    {
        return Err(Failure::Protocol);
    }
    let mut posted = HashMap::<i32, usize>::new();
    let mut edited = HashMap::<i32, (i32, usize)>::new();
    let mut unordered_edits = Vec::new();
    let mut deleted = HashMap::new();
    let mut seen = HashMap::new();
    for mut update in std::mem::take(&mut page.other_updates) {
        // Never project an unscoped edit as an account-wide deletion.
        let change = match &mut update {
            // order_inboxes runs after applying the page to MessageBoxes.
            // Reject malformed dialog-wide receipts before that checkpoint.
            e::Update::ReadHistoryInbox(u)
                if u.top_msg_id.is_none()
                    && (u.pts < 0 || u.max_id < 0 || u.still_unread_count < 0) =>
            {
                return Err(Failure::Protocol);
            }
            e::Update::ReadChannelInbox(u)
                if u.channel_id != channel
                    || u.pts > page.pts
                    || u.pts < 0
                    || u.max_id < 0
                    || u.still_unread_count < 0 =>
            {
                return Err(Failure::Protocol);
            }
            e::Update::ReadChannelInbox(u) => {
                if u.pts >= from {
                    inboxes.observe(u)?;
                }
                continue;
            }
            e::Update::NewChannelMessage(u) => {
                if matches!(&u.message, e::Message::Empty(m) if m.peer_id.is_none()) {
                    continue;
                }
                Some((
                    channel,
                    u.pts,
                    u.pts_count,
                    channel_row(channel, &mut u.message)?,
                ))
            }
            e::Update::EditChannelMessage(u) => {
                let id = channel_row(channel, &mut u.message)?;
                Some((channel, u.pts, u.pts_count, id))
            }
            e::Update::DeleteChannelMessages(u) => {
                ids(&u.messages)?;
                Some((u.channel_id, u.pts, u.pts_count, 0))
            }
            e::Update::PinnedChannelMessages(u) => {
                ids(&u.messages)?;
                Some((u.channel_id, u.pts, u.pts_count, 0))
            }
            e::Update::ChannelWebPage(u) => Some((u.channel_id, u.pts, u.pts_count, 0)),
            _ => None,
        };
        if let Some((peer, pts, count, id)) = change {
            // Grammers treats pts=0 as unordered. Permit it only on an
            // explicitly scoped edit, never as the page or deletion cursor.
            let unordered = pts == 0 && matches!(update, e::Update::EditChannelMessage(_));
            if peer != channel
                || pts > page.pts
                || count < 0
                || !unordered && (pts <= 0 || count > pts)
            {
                return Err(Failure::Protocol);
            }
            if !unordered && pts <= from {
                continue;
            }
            match &update {
                e::Update::NewChannelMessage(post) => {
                    if let Some(&index) = posted.get(&id) {
                        let e::Update::NewChannelMessage(first) = &mut page.other_updates[index]
                        else {
                            return Err(Failure::Protocol);
                        };
                        if first.message != post.message || first.pts_count != count {
                            return Err(Failure::Protocol);
                        }
                        // The earliest proven publication determines whether
                        // an inbox count already includes this post.
                        first.pts = first.pts.min(pts);
                        continue;
                    }
                    posted.insert(id, page.other_updates.len());
                }
                _ => {
                    let key = (std::mem::discriminant(&update), pts, id);
                    if let Some(&index) = seen.get(&key) {
                        if page.other_updates[index] != update {
                            return Err(Failure::Protocol);
                        }
                        continue;
                    }
                    let index = page.other_updates.len();
                    seen.insert(key, index);
                    if matches!(update, e::Update::EditChannelMessage(_)) {
                        let latest = edited.entry(id).or_insert((pts, index));
                        if pts > latest.0 {
                            *latest = (pts, index);
                        }
                        if unordered {
                            unordered_edits.push((id, index));
                        }
                    } else if let e::Update::DeleteChannelMessages(u) = &update {
                        for &id in &u.messages {
                            let first = deleted.entry(id).or_insert(u.pts);
                            *first = (*first).min(u.pts);
                        }
                    }
                }
            }
        }
        page.other_updates.push(update);
    }
    // An unordered edit may match an intermediate revision but disagree
    // with the last one. Check it against the winner after seeing the page.
    for (id, index) in unordered_edits {
        let (_, latest) = edited[&id];
        if latest != index
            && !deleted.contains_key(&id)
            && !matches!(
                (&page.other_updates[index], &page.other_updates[latest]),
                (e::Update::EditChannelMessage(a), e::Update::EditChannelMessage(b))
                    if a.message == b.message
            )
        {
            return Err(Failure::Protocol);
        }
    }
    // New messages are appended last by Grammers. Do not let an older
    // version undo an edit or resurrect a deletion from the same page.
    let mut rows = HashMap::new();
    for mut raw in std::mem::take(&mut page.new_messages) {
        if matches!(&raw, e::Message::Empty(m) if m.peer_id.is_none()) {
            continue;
        }
        let id = channel_row(channel, &mut raw)?;
        if deleted.contains_key(&id) {
            continue;
        }
        if let Some(&(_, index)) = edited.get(&id) {
            check_edit(&raw, &page.other_updates[index])?;
            continue;
        }
        if let Some(&index) = posted.get(&id) {
            if !matches!(&page.other_updates[index], e::Update::NewChannelMessage(u) if u.message == raw)
            {
                return Err(Failure::Protocol);
            }
            continue;
        }
        if let Some(&index) = rows.get(&id) {
            if page.new_messages[index] != raw {
                return Err(Failure::Protocol);
            }
            continue;
        }
        rows.insert(id, page.new_messages.len());
        page.new_messages.push(raw);
    }
    for (&id, &index) in &posted {
        if let Some(&(_, revision)) = edited.get(&id)
            && !deleted.contains_key(&id)
            && let e::Update::NewChannelMessage(post) = &page.other_updates[index]
        {
            check_edit(&post.message, &page.other_updates[revision])?;
        }
    }
    // The model never sees the original post if a deletion or edit
    // supersedes it. Adjust only when this page proves direction, ID and
    // position of the original. An edit or deletion by itself proves none.
    if let Some(read) = inboxes.waiting.get_mut(&channel) {
        let mut later = 0;
        for (&id, &index) in &posted {
            let e::Update::NewChannelMessage(post) = &page.other_updates[index] else {
                continue;
            };
            if id <= read.max_id || !crate::content::counts(&post.message) {
                continue;
            }
            if let Some(&removed) = deleted.get(&id) {
                if post.pts <= read.pts && read.pts < removed && read.still_unread_count > 0 {
                    read.still_unread_count -= 1;
                }
            } else if edited.contains_key(&id) && read.pts < post.pts {
                later += 1;
            }
        }
        read.still_unread_count = read
            .still_unread_count
            .checked_add(later)
            .ok_or(Failure::Protocol)?;
    }
    // Both vectors can include the original post. A stable pts sort alone
    // cannot resolve an edit or deletion with the same pts as the post.
    page.other_updates.retain(|update| match update {
        e::Update::EditChannelMessage(u) => {
            let id = chats::row_key(&u.message).1;
            !deleted.contains_key(&id) && edited.get(&id).is_some_and(|(pts, _)| *pts == u.pts)
        }
        e::Update::NewChannelMessage(u) => {
            let id = chats::row_key(&u.message).1;
            !edited.contains_key(&id) && !deleted.contains_key(&id)
        }
        _ => true,
    });
    Ok(())
}

// A partial page must move the cursor before another request can be made.
// The caller handles TooLong separately with its own dialog validation.
pub(super) fn stalled(
    response: &e::updates::ChannelDifference,
    from: i32,
) -> Result<bool, Failure> {
    use e::updates::ChannelDifference::*;
    let (pts, last) = match response {
        Difference(d) => (d.pts, d.r#final),
        Empty(d) => (d.pts, d.r#final),
        TooLong(_) => return Ok(false),
    };
    if pts <= 0 || pts < from {
        return Err(Failure::Protocol);
    }
    Ok(!last && pts == from)
}

pub(super) fn apply(
    boxes: &mut MessageBoxes,
    inboxes: &mut Inboxes,
    channel: i64,
    from: i32,
    mut response: e::updates::ChannelDifference,
) -> Result<UpdateAndPeers, Failure> {
    let e::updates::ChannelDifference::Difference(page) = &mut response else {
        return Ok(boxes.apply_channel_difference(response));
    };
    check(boxes, &mut page.other_updates)?;
    // A later malformed row must also roll back this page's provisional
    // receipt. Only the requested channel can be touched by validate_page.
    let previous = inboxes.waiting.get(&channel).cloned();
    if let Err(failure) = validate_page(channel, from, page, inboxes) {
        if let Some(read) = previous {
            inboxes.waiting.insert(channel, read);
        } else {
            inboxes.waiting.remove(&channel);
        }
        return Err(failure);
    }
    // On the final page Grammers ends the request and advances pts before
    // sorting other_updates, dropping the very changes we requested. Feed
    // them through the same sorter while the channel is still in recovery.
    // Like Grammers, use no outer date/seq and return one batch, with the
    // original users and chats, followed by its new messages.
    let packet = t::Updates {
        updates: std::mem::take(&mut page.other_updates),
        date: 0,
        seq: 0,
        chats: Vec::new(),
        users: Vec::new(),
    };
    let (mut updates, _, _) = boxes
        .process_updates(UpdatesLike::Updates(packet.into()))
        .map_err(|_| Failure::Protocol)?;
    let (messages, users, chats) = boxes.apply_channel_difference(response);
    updates.extend(messages);
    Ok((updates, users, chats))
}
