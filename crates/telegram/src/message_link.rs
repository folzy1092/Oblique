// SPDX-License-Identifier: GPL-3.0-or-later
//! The link to one message of a channel or supergroup. One request for one
//! press, and the only place which decides what such a link may look like.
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

use crate::{Failure, MessageId, PeerId, chats, people_search::Username, wire::Wire};
use grammers_client::tl::{enums as e, functions as f};
use grammers_session::types::{PeerId as Id, PeerKind};
use std::sync::Weak;

const SITE: &str = "https://t.me/";

/// Only `private` and `parse` make one, so it needs no other check before the
/// clipboard. Intentionally no Debug.
#[derive(Clone, PartialEq, Eq)]
pub struct MessageLink(String);

fn channel(peer: PeerId) -> Option<i64> {
    Id::from_bot_api_dialog_id(peer.0)
        .filter(|id| id.kind() == PeerKind::Channel)?
        .bare_id()
}

/// Exactly as Telegram writes it, without a sign or leading zeros.
fn number(text: &str) -> Option<i32> {
    let number = text.parse().ok().filter(|n: &i32| *n > 0)?;
    (number.to_string() == text).then_some(number)
}

impl MessageLink {
    /// The form which only members can open. It needs no request. None for
    /// private chats, ordinary groups and rows without a server ID.
    pub fn private(peer: PeerId, id: MessageId) -> Option<Self> {
        let channel = channel(peer)?;
        (id.0 > 0).then(|| Self(format!("{SITE}c/{channel}/{}", id.0)))
    }

    /// A public name or this very channel, the topic if it is a forum, this
    /// very message and the mark for one part of an album. Nothing else.
    pub fn parse(link: &str, peer: PeerId, id: MessageId) -> Option<Self> {
        let own = channel(peer)?.to_string();
        let path = link.strip_prefix(SITE)?;
        let path = path.strip_suffix("?single").unwrap_or(path);
        let parts: Vec<_> = path.split('/').collect();
        let place = match parts.as_slice() {
            ["c", channel, place @ ..] if *channel == own => place,
            [name, place @ ..] if Username::parse(name).is_some_and(|n| n.as_str() == *name) => {
                place
            }
            _ => return None,
        };
        let message = match place {
            [message] => message,
            [topic, message] if number(topic).is_some() => message,
            _ => return None,
        };
        (number(message)? == id.0).then(|| Self(link.to_owned()))
    }

    pub fn is_public(&self) -> bool {
        !self.0.starts_with("https://t.me/c/")
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

pub(crate) async fn export(
    wire: &Wire,
    peer: PeerId,
    id: MessageId,
    ticket: &Weak<()>,
) -> Result<MessageLink, Failure> {
    // The press may have been taken back while the command was waiting.
    if ticket.strong_count() == 0 {
        return Err(Failure::Stale);
    }
    let channel = chats::resolve(wire, peer).await?.into();
    // As in MawGram outside a thread. The server marks a part of an album.
    let request = f::channels::ExportMessageLink {
        grouped: false,
        thread: false,
        channel,
        id: id.0,
    };
    let e::ExportedMessageLink::Link(reply) = wire.checked(&request).await?;
    // A strange link is no reason to give up the connection.
    MessageLink::parse(&reply.link, peer, id).ok_or(Failure::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEER: PeerId = PeerId(-1_000_000_000_073);
    const ID: MessageId = MessageId(42);

    #[test]
    fn only_a_link_to_this_very_message_passes() {
        for (link, public) in [
            ("https://t.me/Public_Name/42", true),
            ("https://t.me/name/42?single", true),
            ("https://t.me/forum/7/42", true),
            ("https://t.me/forum/7/42?single", true),
            ("https://t.me/c/73/42", false),
            ("https://t.me/c/73/42?single", false),
            ("https://t.me/c/73/7/42", false),
        ] {
            let parsed = MessageLink::parse(link, PEER, ID).expect(link);
            assert!(parsed.as_str() == link && parsed.is_public() == public);
        }
        for link in [
            "",
            "http://t.me/name/42",
            "HTTPS://t.me/name/42",
            "https://telegram.me/name/42",
            "https://t.me.evil/name/42",
            "https://evil@t.me/name/42",
            "https://t.me:443/name/42",
            "https://t.me//name/42",
            "https://t.me/name",
            "https://t.me/name/",
            "https://t.me/name/42/",
            "https://t.me/name/43",
            "https://t.me/name/042",
            "https://t.me/name/+42",
            "https://t.me/name/42/43",
            "https://t.me/name/42#part",
            "https://t.me/name/42?comment=5",
            "https://t.me/name/42?single&t=5",
            "https://t.me/name/42?single?single",
            "https://t.me/name/42?Single",
            "https://t.me/name/42?",
            "https://t.me/name/42 ",
            "https://t.me/name/42\n",
            "https://t.me/ name/42",
            "https://t.me/@name/42",
            "https://t.me/%6eame/42",
            "https://t.me/na\u{200d}me/42",
            "https://t.me/7name/42",
            "https://t.me/bot/42",
            "https://t.me/name/0/42",
            "https://t.me/name/07/42",
            "https://t.me/name/topic/42",
            "https://t.me/name/7/8/42",
            // Another channel must not pass for a chat named `c` with a topic.
            "https://t.me/c/74/42",
            "https://t.me/c/073/42",
            "https://t.me/c/74/7/42",
            "https://t.me/c/42",
            "https://t.me/C/73/42",
            "https://t.me/c/73/43",
            "https://t.me/c/73",
        ] {
            assert!(MessageLink::parse(link, PEER, ID).is_none(), "{link}");
        }
    }

    #[test]
    fn a_link_exists_only_in_channels_and_for_server_ids() {
        let own = MessageLink::private(PEER, ID).unwrap();
        assert!(own.as_str() == "https://t.me/c/73/42" && !own.is_public());
        assert!(MessageLink::parse(own.as_str(), PEER, ID) == Some(own));
        for (peer, id) in [
            (PeerId(73), ID),
            (PeerId(-73), ID),
            (PeerId(0), ID),
            (PEER, MessageId(0)),
            (PEER, MessageId(-42)),
        ] {
            assert!(MessageLink::private(peer, id).is_none(), "{peer:?} {id:?}");
            for link in ["https://t.me/name/42", "https://t.me/name/0"] {
                assert!(MessageLink::parse(link, peer, id).is_none());
            }
        }
    }
}
