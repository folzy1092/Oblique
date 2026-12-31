// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit `messages.getPeerDialogs` request for one private chat which no
//! loaded page contains (OB-CONTACT-03), after MawGram 0.7.0
//! data/data_histories.cpp. The row is the one the chat list would show.
//! Batches of chats for the folders (OB-FOLDERS-02) use the same request.
use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::Session;
use grammers_session::types::{PeerAuth, PeerInfo};
use grammers_session::updates::MessageBoxes;

use crate::contacts::References;
use crate::folder_projection::{self, DialogMetadata};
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
    let rows = chats::project_dialogs(wire, Some(archived), true, page, &mut MessageBoxes::new());
    let mut rows = match rows {
        // Impossible counters and IDs in a decoded reply.
        Err(Failure::Protocol) => return Err(Failure::Unsupported),
        rows => rows?,
    };
    let dialog = rows.dialogs.pop().ok_or(Failure::Unsupported)?;
    keep_reference(wire, peer, reference.auth).await?;
    Ok((dialog, rows.metadata))
}

/// Without a usable reference the chat could be shown but never read. An
/// incomplete person brings none, so keep the one which has just worked.
async fn keep_reference(wire: &Wire, peer: PeerId, auth: PeerAuth) -> Result<(), Failure> {
    match chats::resolve(wire, peer).await {
        Err(Failure::UnknownPeer) => {
            let person = PeerInfo::User {
                id: peer.0,
                auth: Some(auth),
                bot: None,
                is_self: None,
            };
            wire.session.cache_peer(person).await?;
        }
        known => {
            known?;
        }
    }
    Ok(())
}

/// The rows of several chats, as a page would bring them. A chat which nothing
/// can address, which Telegram leaves out or of which it says something
/// impossible is missing.
pub(crate) async fn load_batch(
    wire: &Wire,
    named: &folder_projection::References,
    requested: &[PeerId],
    boxes: &mut MessageBoxes,
) -> Result<(Vec<Dialog>, Vec<DialogMetadata>), Failure> {
    let mut peers = Vec::with_capacity(requested.len());
    let mut borrowed = Vec::new();
    for peer in requested {
        let peer = match (chats::resolve(wire, *peer).await, named.get(peer)) {
            (Err(Failure::UnknownPeer), Some(named)) => {
                if let e::InputPeer::User(person) = named {
                    borrowed.push((*peer, PeerAuth::from_hash(person.access_hash)));
                }
                named.clone()
            }
            (Err(Failure::UnknownPeer), None) => continue,
            (known, _) => known?.into(),
        };
        peers.push(t::InputDialogPeer { peer }.into());
    }
    if peers.is_empty() {
        return Ok(Default::default());
    }
    let e::messages::PeerDialogs::Dialogs(mut reply) =
        wire.invoke(&f::messages::GetPeerDialogs { peers }).await?;
    reply.dialogs.retain(|row| match row {
        e::Dialog::Dialog(row) => {
            let possible = row
                .unread_count
                .min(row.top_message)
                .min(row.read_inbox_max_id)
                .min(row.read_outbox_max_id)
                >= 0;
            possible && chats::peer_id(&row.peer).is_ok_and(|p| requested.contains(&p))
        }
        _ => false,
    });
    let page = t::messages::Dialogs {
        dialogs: reply.dialogs,
        messages: reply.messages,
        chats: reply.chats,
        users: reply.users,
    };
    let rows = chats::project_dialogs(wire, None, true, page, boxes)?;
    for (peer, auth) in borrowed {
        if rows.dialogs.iter().any(|row| row.peer == peer) {
            keep_reference(wire, peer, auth).await?;
        }
    }
    Ok((rows.dialogs, rows.metadata))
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
