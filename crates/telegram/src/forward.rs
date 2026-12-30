// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit, attributed forward. No text fallback, outbox replay or
//! automatic retry. Leave delivery and history projection to server updates.
use crate::{Failure, Message, PeerId, chats, documents, shot, wire::Wire};
use grammers_client::tl::{enums as e, functions as f};
use std::{sync::Weak, time::Duration};

pub(super) async fn send(
    wire: &Wire,
    source: &Message,
    destination: PeerId,
    silent: bool,
    ticket: &Weak<()>,
    random_id: i64,
) -> Result<(), Failure> {
    let owner = wire.session.owner()?.ok_or(Failure::Identity)?;
    if source.peer.0 == owner || destination.0 == owner {
        return Err(Failure::Denied);
    }
    if ticket.strong_count() == 0 {
        return Err(Failure::Stale);
    }
    // Resolve the destination before checking the source so that the last
    // read before submission is always the exact selected message.
    let (from_peer, to_peer) = tokio::time::timeout(Duration::from_secs(12), async {
        let from = chats::resolve(wire, source.peer).await?;
        let to = chats::resolve(wire, destination).await?;
        documents::check_direct(wire, destination, owner).await?;
        let checked = shot::check(wire, std::slice::from_ref(source), ticket).await?;
        if checked.has_reply {
            return Err(Failure::Denied);
        }
        Ok((from.into(), to.into()))
    })
    .await
    .map_err(|_| Failure::Timeout)??;

    let rpc = f::messages::ForwardMessages {
        silent,
        background: false,
        with_my_score: false,
        drop_author: false,
        drop_media_captions: false,
        noforwards: false,
        allow_paid_floodskip: false,
        from_ephemeral: false,
        from_peer,
        id: vec![source.id.0],
        random_id: vec![random_id],
        to_peer,
        top_msg_id: None,
        reply_to: None,
        schedule_date: None,
        schedule_repeat_period: None,
        send_as: None,
        quick_reply_shortcut: None,
        effect: None,
        video_timestamp: None,
        allow_paid_stars: None,
        suggested_post: None,
    };
    // Yield to pending shutdown before the single irreversible write.
    tokio::task::yield_now().await;
    if ticket.strong_count() == 0 {
        return Err(Failure::Stale);
    }
    let updates = wire.checked(&rpc).await?;
    // Require one unambiguous correlation with this one-shot RPC.
    let mappings = |update: &e::Update| match update {
        e::Update::MessageId(m) if m.random_id == random_id => Some(m.id),
        _ => None,
    };
    let confirmed = |updates: &[e::Update]| {
        let mut ids = updates.iter().filter_map(mappings);
        ids.next().is_some_and(|id| id > 0) && ids.next().is_none()
    };
    match updates {
        e::Updates::UpdateShort(u) if confirmed(std::slice::from_ref(&u.update)) => Ok(()),
        e::Updates::Updates(u) if confirmed(&u.updates) => Ok(()),
        e::Updates::Combined(u) if confirmed(&u.updates) => Ok(()),
        _ => Err(Failure::Unconfirmed),
    }
}
