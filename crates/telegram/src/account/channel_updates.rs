// SPDX-License-Identifier: GPL-3.0-or-later
//! Preserve the local channel cursor and deliver changes before committing
//! the final page. These adaptations are specific to Grammers 0.12.
use super::{Failure, MessageBoxes, UpdateAndPeers, UpdatesLike, channel_id, chats, e};
use grammers_client::tl::types as t;
use std::collections::{HashMap, HashSet};

pub(super) fn socket(boxes: &MessageBoxes, input: &mut UpdatesLike) -> Result<(), Failure> {
    let packet = match input {
        UpdatesLike::Updates(u) => u,
        UpdatesLike::InvitedUsers(u) => &mut u.updates,
        UpdatesLike::ChatInviteJoinResult(u) => &mut u.updates,
        _ => return Ok(()),
    };
    let updates = match packet {
        e::Updates::UpdateShort(u) => std::slice::from_mut(&mut u.update),
        e::Updates::Updates(u) => &mut u.updates[..],
        e::Updates::Combined(u) => &mut u.updates[..],
        _ => return Ok(()),
    };
    preserve_cursor(boxes, updates)
}

pub(super) fn check(boxes: &MessageBoxes, updates: &mut [e::Update]) -> Result<(), Failure> {
    chats::check_update_peers(updates)?;
    preserve_cursor(boxes, updates)
}

fn preserve_cursor(boxes: &MessageBoxes, updates: &mut [e::Update]) -> Result<(), Failure> {
    // Grammers replaces the entry with the server's pts before requesting
    // its difference. Only the first hint for an unknown channel can seed
    // an entry. Avoid copying session state on ordinary packets.
    let mut known = None;
    for update in updates {
        if let e::Update::ChannelTooLong(u) = update {
            if channel_id(u.channel_id).is_none() || u.pts.is_some_and(|pts| pts <= 0) {
                return Err(Failure::Protocol);
            }
            if u.pts.is_some() {
                let channels = known.get_or_insert_with(|| {
                    boxes
                        .session_state()
                        .channels
                        .into_iter()
                        .map(|c| c.id)
                        .collect::<HashSet<_>>()
                });
                if !channels.insert(u.channel_id) {
                    u.pts = None;
                }
            }
        }
    }
    Ok(())
}

fn row(channel: i64, raw: &e::Message) -> Result<i32, Failure> {
    let (peer, id) = chats::row_key(raw);
    if id <= 0 || !matches!(peer, Some(e::Peer::Channel(p)) if p.channel_id == channel) {
        return Err(Failure::Protocol);
    }
    Ok(id)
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
) -> Result<(), Failure> {
    if page.pts < from
        || page.pts <= 0
        || page.new_messages.len() + page.other_updates.len() > 10_000
    {
        return Err(Failure::Protocol);
    }
    let mut posted = HashMap::new();
    let mut edited = HashSet::new();
    let mut deleted = HashSet::new();
    let mut seen = HashMap::new();
    for update in std::mem::take(&mut page.other_updates) {
        // Never project an unscoped edit as an account-wide deletion.
        let change = match &update {
            e::Update::NewChannelMessage(u) => {
                if matches!(&u.message, e::Message::Empty(m) if m.peer_id.is_none()) {
                    continue;
                }
                Some((channel, u.pts, u.pts_count, row(channel, &u.message)?))
            }
            e::Update::EditChannelMessage(u) => {
                let id = row(channel, &u.message)?;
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
            if peer != channel || pts <= 0 || pts > page.pts || !(0..=pts).contains(&count) {
                return Err(Failure::Protocol);
            }
            if pts <= from {
                continue;
            }
            let key = (std::mem::discriminant(&update), pts, id);
            if let Some(&index) = seen.get(&key) {
                if page.other_updates[index] != update {
                    return Err(Failure::Protocol);
                }
                continue;
            }
            seen.insert(key, page.other_updates.len());
            match &update {
                e::Update::NewChannelMessage(_) => {
                    if posted.insert(id, page.other_updates.len()).is_some() {
                        return Err(Failure::Protocol);
                    }
                }
                e::Update::EditChannelMessage(_) => {
                    edited.insert(id);
                }
                e::Update::DeleteChannelMessages(u) => deleted.extend(u.messages.iter().copied()),
                _ => (),
            }
        }
        page.other_updates.push(update);
    }
    // New messages are appended last by Grammers. Do not let an older
    // version undo an edit or resurrect a deletion from the same page.
    let mut rows = HashMap::new();
    for raw in std::mem::take(&mut page.new_messages) {
        if matches!(&raw, e::Message::Empty(m) if m.peer_id.is_none()) {
            continue;
        }
        let id = row(channel, &raw)?;
        if edited.contains(&id) || deleted.contains(&id) {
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
    // Both vectors can include the original post. A stable pts sort alone
    // cannot resolve an edit or deletion with the same pts as the post.
    page.other_updates.retain(|update| match update {
        e::Update::EditChannelMessage(u) => !deleted.contains(&chats::row_key(&u.message).1),
        e::Update::NewChannelMessage(u) => {
            let id = chats::row_key(&u.message).1;
            !edited.contains(&id) && !deleted.contains(&id)
        }
        _ => true,
    });
    Ok(())
}

pub(super) fn apply(
    boxes: &mut MessageBoxes,
    channel: i64,
    from: i32,
    mut response: e::updates::ChannelDifference,
) -> Result<UpdateAndPeers, Failure> {
    let e::updates::ChannelDifference::Difference(page) = &mut response else {
        return Ok(boxes.apply_channel_difference(response));
    };
    check(boxes, &mut page.other_updates)?;
    validate_page(channel, from, page)?;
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
