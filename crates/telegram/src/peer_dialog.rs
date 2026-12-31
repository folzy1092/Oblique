// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit `messages.getPeerDialogs` request for one private chat which no
//! loaded page contains (OB-CONTACT-03), after MawGram 0.7.0
//! data/data_histories.cpp. The row is the one the chat list would show.
use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::Session;
use grammers_session::types::PeerInfo;
use grammers_session::updates::MessageBoxes;

use crate::contacts::References;
use crate::folder_projection::DialogMetadata;
use crate::wire::Wire;
use crate::{Dialog, Failure, PeerId, chats};

/// People and channels mentioned by the only message, not a page of them.
const MAX_RELATED: usize = 1000;

/// A chat without any messages is an answer too: its `top_message` is zero.
/// A reply about anything else is `Unsupported`, which keeps the connection.
pub(crate) async fn load(
    wire: &Wire,
    contacts: &References,
    peer: PeerId,
) -> Result<(Dialog, Vec<DialogMetadata>), Failure> {
    let reference = match chats::resolve(wire, peer).await {
        Err(Failure::UnknownPeer) => contacts.get(peer).ok_or(Failure::UnknownPeer)?,
        known => known?,
    };
    let request = f::messages::GetPeerDialogs {
        peers: vec![
            t::InputDialogPeer {
                peer: reference.into(),
            }
            .into(),
        ],
    };
    // The reply's `state` is newer than the updates received so far. Taking it
    // would silently skip them, so only getDifference may move that cursor.
    let e::messages::PeerDialogs::Dialogs(reply) = wire.invoke(&request).await?;
    let owner = wire.session.owner()?;
    let page = only(peer, owner, reply).ok_or(Failure::Unsupported)?;
    let archived = match &page.dialogs[..] {
        [e::Dialog::Dialog(dialog)] => match dialog.folder_id {
            None | Some(0) => false,
            Some(1) => true,
            Some(_) => return Err(Failure::Unsupported),
        },
        _ => return Err(Failure::Unsupported),
    };
    // A private chat has no update box of its own, so none is passed on.
    let rows = chats::project_dialogs(wire, archived, true, page, &mut MessageBoxes::new());
    let mut rows = match rows {
        // Impossible counters and IDs in a decoded reply.
        Err(Failure::Protocol) => return Err(Failure::Unsupported),
        rows => rows?,
    };
    let dialog = rows.dialogs.pop().ok_or(Failure::Unsupported)?;
    // Without a usable reference the chat could be shown but never read. An
    // incomplete person brings none, so keep the one which has just worked.
    match chats::resolve(wire, peer).await {
        Err(Failure::UnknownPeer) => {
            let person = PeerInfo::User {
                id: peer.0,
                auth: Some(reference.auth),
                bot: None,
                is_self: None,
            };
            wire.session.cache_peer(person).await?;
        }
        known => {
            known?;
        }
    }
    Ok((dialog, rows.metadata))
}

/// Exactly the requested chat, its last message and its person. A forwarded or
/// linked message also names other peers, which this request must not cache.
fn only(
    peer: PeerId,
    owner: Option<i64>,
    reply: t::messages::PeerDialogs,
) -> Option<t::messages::Dialogs> {
    let t::messages::PeerDialogs {
        dialogs,
        messages,
        chats,
        mut users,
        state: _,
    } = reply;
    let [e::Dialog::Dialog(dialog)] = &dialogs[..] else {
        return None;
    };
    let own = |message: &e::Message| {
        let (source, id) = chats::row_key(message);
        id == dialog.top_message && source.is_none_or(|p| chats::peer_id(p) == Ok(peer))
    };
    if chats::peer_id(&dialog.peer) != Ok(peer)
        || messages.len() > 1
        || !messages.iter().all(own)
        || users.len().saturating_add(chats.len()) > MAX_RELATED
    {
        return None;
    }
    users.retain(|user| user.id() == peer.0);
    let [e::User::User(person)] = &users[..] else {
        return None;
    };
    // The session would take a second owner for a damaged record.
    (!person.is_self || owner == Some(peer.0)).then_some(t::messages::Dialogs {
        dialogs,
        messages,
        chats: Vec::new(),
        users,
    })
}
