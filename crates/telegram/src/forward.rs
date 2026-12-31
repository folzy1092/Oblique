// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit forward of up to a hundred messages (OB-FORWARD-01). MawGram
//! 005e8da8, `ApiWrap::forwardMessages` in apiwrap.cpp. No text fallback, outbox
//! replay or automatic retry. Leave delivery and history projection to server
//! updates.
use std::collections::HashMap;

use grammers_client::InvocationError;
use grammers_client::tl::{Identifiable, enums as e, functions as f};

use crate::wire::{RpcFailure, Wire};
use crate::{Failure, Kind, MessageId, PeerId};

pub(crate) mod source;
pub(crate) mod target;
use source::Fresh;
pub use source::{Seen, SourceBar};
pub use target::TargetBar;

/// As many as can be chosen in MawGram.
pub(crate) const FORWARDED_AT_ONCE: usize = 100;

/// What a copy leaves out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hide {
    #[default]
    Nothing,
    /// Whose message it was.
    Names,
    /// The words below a picture or file. As in MawGram, also the name.
    Captions,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ForwardOptions {
    pub silent: bool,
    pub hide: Hide,
}

/// What the person has confirmed.
pub(crate) struct Order<'a> {
    pub(crate) source: PeerId,
    pub(crate) rows: &'a [Seen],
    pub(crate) destination: PeerId,
    pub(crate) options: ForwardOptions,
}

/// Why a forward has not left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForwardStop {
    Failed(Failure),
    /// One message which may not go stops all of them.
    Message(MessageId, SourceBar),
    /// Nothing may be forwarded from the whole chat.
    Source(SourceBar),
    Target(TargetBar),
}

impl From<Failure> for ForwardStop {
    fn from(error: Failure) -> Self {
        Self::Failed(error)
    }
}

impl From<ForwardStop> for Failure {
    fn from(stop: ForwardStop) -> Self {
        match stop {
            ForwardStop::Failed(error) => error,
            ForwardStop::Message(_, SourceBar::Changed) => Self::Changed,
            _ => Self::Denied,
        }
    }
}

/// What became of one forward. Only the worker knows whether the request had
/// left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForwardOutcome {
    Sent,
    /// The request has not left.
    NotSent(ForwardStop),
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

/// Ascending and each one once, so that albums keep their order.
pub(crate) fn valid(rows: &[Seen]) -> bool {
    (1..=FORWARDED_AT_ONCE).contains(&rows.len())
        && rows[0].id.0 > 0
        && rows.is_sorted_by(|a, b| a.id.0 < b.id.0)
}

pub(crate) fn request(
    from_peer: e::InputPeer,
    to_peer: e::InputPeer,
    rows: &[Fresh],
    random_id: Vec<i64>,
    options: ForwardOptions,
) -> Result<f::messages::ForwardMessages, ForwardStop> {
    let drop_author = options.hide != Hide::Nothing;
    let dice = |row: &Fresh| matches!(row.extra.kind, Kind::Dice { .. });
    // MawGram does not offer it for them.
    if drop_author && (rows.iter().all(dice) || !rows.iter().all(Fresh::hides)) {
        return Err(Failure::Input.into());
    }
    Ok(f::messages::ForwardMessages {
        silent: options.silent,
        background: false,
        with_my_score: false,
        drop_author,
        drop_media_captions: options.hide == Hide::Captions,
        noforwards: false,
        allow_paid_floodskip: false,
        from_ephemeral: false,
        from_peer,
        id: rows.iter().map(|row| row.raw.id).collect(),
        random_id,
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
    })
}

/// The outcome for the window. The error beside it is the original one, because
/// a wait has to be stored and a lost connection has to end.
pub(crate) type Ended = (ForwardOutcome, Result<(), Failure>);

/// The single irreversible write.
pub(crate) async fn send(wire: &Wire, request: &f::messages::ForwardMessages) -> Ended {
    // The receipts are the random ids. A new flag elsewhere in the answer says
    // nothing against them.
    match wire.invoke(request).await {
        Ok(answer) if confirmed(&answer, &request.random_id) => (ForwardOutcome::Sent, Ok(())),
        Ok(_) => (ForwardOutcome::Unknown, Err(Failure::Unconfirmed)),
        Err(error) => (after_sending(&error), Err(error.into())),
    }
}

/// Exactly one receipt for each message.
fn confirmed(answer: &e::Updates, random_ids: &[i64]) -> bool {
    let updates = match answer {
        e::Updates::UpdateShort(u) => std::slice::from_ref(&u.update),
        e::Updates::Updates(u) => &u.updates,
        e::Updates::Combined(u) => &u.updates,
        _ => return false,
    };
    let mut receipts = HashMap::new();
    for update in updates {
        if let e::Update::MessageId(m) = update
            && receipts.insert(m.random_id, m.id).is_some()
        {
            return false;
        }
    }
    let received = |id| receipts.get(id).is_some_and(|message| *message > 0);
    random_ids.iter().all(received)
}
