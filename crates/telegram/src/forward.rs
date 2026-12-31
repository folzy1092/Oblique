// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit, attributed forward. No text fallback, outbox replay or
//! automatic retry. Leave delivery and history projection to server updates.
use crate::wire::{RpcFailure, Wire};
use crate::{Failure, Message, PeerId, chats, documents, shot};
use grammers_client::InvocationError;
use grammers_client::tl::{Identifiable, enums as e, functions as f};
use std::{sync::Weak, time::Duration};

/// What became of one forward. Only the worker knows whether the request had
/// left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForwardOutcome {
    Sent,
    /// The request has not left.
    NotSent(Failure),
    /// Telegram has declined the request, so nothing was forwarded.
    Refused(ForwardRefusal),
    /// The request left, but nothing proves what became of it.
    Unknown,
}

/// The reasons which MawGram tells apart in ApiWrap::sendMessageFail and in its
/// share box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForwardRefusal {
    /// Nothing may be copied from this chat.
    Protected,
    /// This account may not write in public groups for now.
    Banned,
    /// Telegram limits this account, because others have complained.
    Flood,
    /// The chat takes money for messages.
    Paid,
    TopicClosed,
    /// The person takes neither voice nor video messages.
    Voice,
    /// For so many seconds.
    Wait(u32),
    Other,
}

/// The reason for a refusal of this one request. Other requests keep their
/// general error, because recovery decides by it. An inner server error is no
/// refusal, whatever it is called.
pub(crate) fn refusal(method: u32, error: &InvocationError) -> Option<ForwardRefusal> {
    let InvocationError::Rpc(error) = error else {
        return None;
    };
    if method != f::messages::ForwardMessages::CONSTRUCTOR_ID
        || !matches!(error.code, 400 | 403 | 406)
    {
        return None;
    }
    Some(match error.name.as_str() {
        "CHAT_FORWARDS_RESTRICTED" => ForwardRefusal::Protected,
        "USER_BANNED_IN_CHANNEL" => ForwardRefusal::Banned,
        "PEER_FLOOD" => ForwardRefusal::Flood,
        // Grammers keeps the price apart from the name.
        "ALLOW_PAYMENT_REQUIRED" => ForwardRefusal::Paid,
        "TOPIC_CLOSED" => ForwardRefusal::TopicClosed,
        "VOICE_MESSAGES_FORBIDDEN" => ForwardRefusal::Voice,
        _ => return None,
    })
}

/// What an error proves once the request has left. Without a wildcard, so that
/// nobody can take a new error for a refusal by accident.
fn after_sending(error: &RpcFailure) -> ForwardOutcome {
    use Failure::*;
    ForwardOutcome::Refused(match error {
        RpcFailure::Forward(reason) => *reason,
        RpcFailure::SlowMode(seconds) | RpcFailure::Other(FloodWait(seconds)) => {
            ForwardRefusal::Wait(*seconds)
        }
        RpcFailure::Other(Denied) => ForwardRefusal::Other,
        RpcFailure::Migrate(_)
        | RpcFailure::Password
        | RpcFailure::Invite(_)
        | RpcFailure::Channel(_)
        | RpcFailure::File(_)
        | RpcFailure::NotModified
        | RpcFailure::Other(
            Stale | Schedule | Busy | Stopped | Vault(_) | Credentials | Input | State | Offline
            | Proxy | Timeout | Slow | InvalidCode | Expired | InvalidPassword | LoginUnconfirmed
            | Revoked | ConflictingSession | Identity | Unsupported | UnknownPeer | Changed
            | Protocol | Unconfirmed | Partly(_) | Pending | Server,
        ) => return ForwardOutcome::Unknown,
    })
}

/// The outcome for the window. The error beside it is the original one, because
/// a wait has to be stored and a lost connection has to end.
pub(super) async fn send(
    wire: &Wire,
    source: &Message,
    destination: PeerId,
    silent: bool,
    ticket: &Weak<()>,
    random_id: i64,
) -> (ForwardOutcome, Result<(), Failure>) {
    let rpc = match prepare(wire, source, destination, silent, ticket, random_id).await {
        Ok(rpc) => rpc,
        Err(error) => return (ForwardOutcome::NotSent(error), Err(error)),
    };
    // The receipt is the random id. A new flag elsewhere in the answer says
    // nothing against it.
    match wire.invoke(&rpc).await {
        Ok(updates) if confirmed(&updates, random_id) => (ForwardOutcome::Sent, Ok(())),
        Ok(_) => (ForwardOutcome::Unknown, Err(Failure::Unconfirmed)),
        Err(error) => (after_sending(&error), Err(error.into())),
    }
}

/// Everything before the single irreversible write.
async fn prepare(
    wire: &Wire,
    source: &Message,
    destination: PeerId,
    silent: bool,
    ticket: &Weak<()>,
    random_id: i64,
) -> Result<f::messages::ForwardMessages, Failure> {
    let owner = wire.session.owner()?.ok_or(Failure::Identity)?;
    if source.peer.0 == owner || destination.0 == owner {
        return Err(Failure::Denied);
    }
    if ticket.strong_count() == 0 {
        return Err(Failure::Stale);
    }
    // Resolve the destination before checking the source so that the last
    // read before submission is always the exact selected message.
    let prepare = async {
        let from = chats::resolve(wire, source.peer).await?;
        let to = chats::resolve(wire, destination).await?;
        documents::check_direct(wire, destination, owner).await?;
        let checked = shot::check(wire, std::slice::from_ref(source), ticket).await?;
        if checked.has_reply {
            return Err(Failure::Denied);
        }
        Ok((from.into(), to.into()))
    };
    let (from_peer, to_peer) = wire.within(Duration::from_secs(12), prepare).await?;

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
    // Yield to pending shutdown before the write.
    tokio::task::yield_now().await;
    if ticket.strong_count() == 0 {
        return Err(Failure::Stale);
    }
    Ok(rpc)
}

/// Exactly one receipt for this one-shot request.
fn confirmed(answer: &e::Updates, random_id: i64) -> bool {
    let updates = match answer {
        e::Updates::UpdateShort(u) => std::slice::from_ref(&u.update),
        e::Updates::Updates(u) => &u.updates,
        e::Updates::Combined(u) => &u.updates,
        _ => return false,
    };
    let mut ids = updates.iter().filter_map(|update| match update {
        e::Update::MessageId(m) if m.random_id == random_id => Some(m.id),
        _ => None,
    });
    ids.next().is_some_and(|id| id > 0) && ids.next().is_none()
}
