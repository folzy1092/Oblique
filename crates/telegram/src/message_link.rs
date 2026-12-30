// SPDX-License-Identifier: GPL-3.0-or-later
//! Public channel message-link export, as an explicit one-shot UI action.
//! No clipboard, URL launch, persistence, download, or automatic retry here.
//! The caller owns the live account-generation/request ticket and must
//! revalidate its current row and group permission before consuming the result.
//!
//! The ExportMessageLink request mapping is adapted from Oxigram
//! core/src/actions.rs:181-200 at 4c0445b14c6d3fb0b205690aef258637c3e23508.
//! Copyright (c) 2026 Timon2306; original MIT license notice follows.
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//! The above copyright notice and this permission notice shall be included in all
//! copies or substantial portions of the Software.
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE.

use crate::{
    Failure, GroupAction, GroupInfo, GroupKind, Message, TextKind, actions, chats, wire::Wire,
};
use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::types::{PeerId as Id, PeerKind, PeerRef};
use std::{sync::Weak, time::Duration};
use zeroize::{Zeroize, Zeroizing};

/// Reject credentials, private /c paths, query strings, percent-encoded text,
/// redirects, other hosts, unrelated usernames/IDs, and noncanonical numbers.
fn username(value: &str) -> bool {
    (1..=32).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
fn public_link(value: &str, name: &str, message: i32) -> bool {
    if message <= 0 || !username(name) || value.len() > 64 {
        return false;
    }
    let Some((user, id)) = value
        .strip_prefix("https://t.me/")
        .and_then(|path| path.split_once('/'))
    else {
        return false;
    };
    username(user) && user.eq_ignore_ascii_case(name) && id == message.to_string()
}

/// Local candidate only; the worker still requires an authoritative row and
/// public username in the exact response. Broadcast text posts are projected
/// as Other by the general-purpose Message model.
pub(crate) fn valid(source: &Message) -> bool {
    Id::from_bot_api_dialog_id(source.peer.0).is_some_and(|id| id.kind() == PeerKind::Channel)
        && source.id.0 > 0
        && source.date > 0
        && source.text_kind != TextKind::Acknowledged
        && source.document.is_none()
        && crate::valid_text(&source.text)
}

fn active(ticket: &Weak<()>) -> Result<(), Failure> {
    if ticket.strong_count() == 0 {
        Err(Failure::Stale)
    } else {
        Ok(())
    }
}

fn matching_row(raw: &t::Message, source: &Message, kind: GroupKind) -> bool {
    if raw.id != source.id.0
        || chats::peer_id(&raw.peer_id) != Ok(source.peer)
        || raw.date != source.date
        || raw.out != source.outgoing
        || (raw.edit_date.is_some() && !raw.edit_hide) != source.edited
        || raw.message != source.text
        || raw.from_scheduled
        || raw.offline
        || raw.media_unread
        || raw.report_delivery_until_date.is_some()
        || raw.reply_to.is_some()
        || (raw.post && kind != GroupKind::Broadcast)
    {
        return false;
    }
    // Existing ordinary-text predicate additionally rejects pinned, media,
    // forwarded, rich, paid and other special message variants. A normal
    // broadcast text post differs by the post flag alone.
    let mut ordinary = raw.clone();
    ordinary.post = false;
    let permitted = actions::plain_text(&ordinary);
    ordinary.message.zeroize();
    permitted
}

/// A single current read gives both exact selected row and authoritative
/// channel state. Minimal, missing, duplicate or protected channel metadata
/// cannot authorize export. Only public, ordinary broadcast/supergroup
/// messages are supported by this first route; forum/album/thread are not.
async fn preflight(
    wire: &Wire,
    peer: PeerRef,
    source: &Message,
    ticket: &Weak<()>,
) -> Result<String, Failure> {
    active(ticket)?;
    let response = wire
        .checked(&f::channels::GetMessages {
            channel: peer.into(),
            id: vec![t::InputMessageId { id: source.id.0 }.into()],
        })
        .await?;
    active(ticket)?;
    let (rows, groups) = match response {
        e::messages::Messages::Messages(batch) => (batch.messages, batch.chats),
        e::messages::Messages::ChannelMessages(batch) => (batch.messages, batch.chats),
        _ => return Err(Failure::Changed),
    };
    let [e::Chat::Channel(channel)] = groups.as_slice() else {
        return Err(Failure::Denied);
    };
    if crate::session::channel_id(channel.id) != Some(peer.id) {
        return Err(Failure::Changed);
    }
    let GroupInfo::Active(group) = GroupInfo::project(&groups[0]) else {
        return Err(Failure::Denied);
    };
    if group.protected
        || group.role.is_none()
        || [group.personal.as_ref(), group.defaults.as_ref()]
            .into_iter()
            .flatten()
            .any(|limits| limits.actions.contains(&GroupAction::ViewMessages))
        || !matches!(group.kind, GroupKind::Broadcast | GroupKind::Supergroup)
    {
        return Err(Failure::Denied);
    }
    let name = channel
        .username
        .as_ref()
        .filter(|s| username(s))
        .ok_or(Failure::Denied)?;
    let [e::Message::Message(raw)] = rows.as_slice() else {
        return Err(Failure::Changed);
    };
    if !matching_row(raw, source, group.kind) {
        return Err(Failure::Changed);
    }
    Ok(name.clone())
}

pub(crate) async fn export(
    wire: &Wire,
    source: &Message,
    ticket: &Weak<()>,
) -> Result<Zeroizing<String>, Failure> {
    active(ticket)?;
    if !valid(source) {
        return Err(Failure::Input);
    }
    wire.session.owner()?.ok_or(Failure::Identity)?;
    tokio::time::timeout(Duration::from_secs(20), async {
        let peer = chats::resolve(wire, source.peer).await?;
        if peer.id.kind() != PeerKind::Channel {
            return Err(Failure::Denied);
        }
        let name = preflight(wire, peer, source, ticket).await?;
        tokio::task::yield_now().await;
        active(ticket)?;
        let e::ExportedMessageLink::Link(mut reply) = wire
            .checked(&f::channels::ExportMessageLink {
                channel: peer.into(),
                grouped: false,
                thread: false,
                id: source.id.0,
            })
            .await?;
        reply.html.zeroize(); // Never render or expose Telegram's HTML response.
        let link = Zeroizing::new(reply.link);
        active(ticket)?;
        if !public_link(&link, &name, source.id.0) {
            // The row or public username may have changed concurrently.
            // Reject the result without treating the whole session as broken.
            return Err(Failure::Changed);
        }
        // Public status, permissions, username or the row may have changed
        // during the export RPC. Re-read before handing a link to the UI.
        let current_name = preflight(wire, peer, source, ticket).await?;
        if !current_name.eq_ignore_ascii_case(&name) {
            return Err(Failure::Changed);
        }
        active(ticket)?;
        Ok(link)
    })
    .await
    .map_err(|_| Failure::Timeout)?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_exact_link_only() {
        for good in ["https://t.me/Public_Name/42", "https://t.me/public_name/42"] {
            assert!(public_link(good, "Public_Name", 42));
        }
        for bad in [
            "http://t.me/Public_Name/42",
            "https://telegram.me/Public_Name/42",
            "https://t.me.evil/Public_Name/42",
            "https://evil@t.me/Public_Name/42",
            "https://t.me:443/Public_Name/42",
            "https://t.me/c/123/42",
            "https://t.me/Public_Name/042",
            "https://t.me/Public_Name/43",
            "https://t.me/Other_Name/42",
            "https://t.me/Public_Name/42?single",
            "https://t.me/Public_Name/42#anchor",
            "https://t.me/Public_Name/42/",
            "https://t.me/%50ublic_Name/42",
            "https://t.me/Public_Name/42\n",
            "https://t.me/Public_Name/42 ",
        ] {
            assert!(!public_link(bad, "Public_Name", 42), "{bad}");
        }
        assert!(!public_link("https://t.me/Public_Name/42", "", 42));
        assert!(!public_link("https://t.me/Public_Name/0", "Public_Name", 0));
        assert!(!username(&"a".repeat(33)));
        assert!(!username("name\u{200d}"));
    }
}
