// SPDX-License-Identifier: GPL-3.0-or-later
//! Set or clear the manual unread mark of one chat (OB-CHAT-MENU-01).
//! MawGram 005e8da8, data/data_histories.cpp and window/window_peer_menu.cpp.
use std::time::{Instant, SystemTime};

use grammers_client::tl::{Identifiable, functions as f, types as t};

use crate::wire::Wire;
use crate::{Failure, PeerId, chats, mute, unread_mark};

/// Only the mark. Counters and the read position belong to `Command::Read`.
pub(crate) async fn set(
    wire: &Wire,
    clock: &mute::Loaded,
    marks: &mut unread_mark::Loaded,
    peer: PeerId,
    unread: bool,
) -> Result<bool, Failure> {
    let write = f::messages::MarkDialogUnread::CONSTRUCTOR_ID;
    wire.limits.check(write, None)?;
    let target = chats::resolve(wire, peer).await?;
    let request = f::messages::MarkDialogUnread {
        unread,
        parent_peer: None,
        peer: t::InputDialogPeer {
            peer: target.into(),
        }
        .into(),
    };
    let (marked, outcome) = match wire.invoke(&request).await.map_err(Failure::from) {
        Ok(true) => (Some(unread), Ok(())),
        Ok(false) => return Err(Failure::Denied),
        // An error of the server says nothing about what it had done before.
        Err(Failure::Server) => (None, Err(Failure::Unconfirmed)),
        Err(error) => return Err(error),
    };
    let stamp = clock.stamp(SystemTime::now(), Instant::now());
    marks.settle(peer, marked, stamp);
    outcome.map(|()| unread)
}
