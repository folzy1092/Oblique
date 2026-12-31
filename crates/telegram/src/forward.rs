// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit forward of up to a hundred messages (OB-FORWARD-01). MawGram
//! 005e8da8, `ApiWrap::forwardMessages` in apiwrap.cpp. No text fallback. The
//! outbox keeps what is not confirmed, and only the person repeats it. Leave the
//! copies themselves to the updates of the server.
use std::collections::{HashMap, HashSet};

use grammers_client::InvocationError;
use grammers_client::tl::{Identifiable, enums as e, functions as f};
use serde::{Deserialize, Serialize};

use crate::outbox::Forwarding;
use crate::wire::RpcFailure;
use crate::{Failure, Kind, MessageId, PeerId, SendOptions};

pub(crate) mod source;
pub(crate) mod target;
use source::{Fresh, Known};
pub use source::{Seen, SourceBar};
pub use target::TargetBar;

/// As many as can be chosen in MawGram.
pub(crate) const FORWARDED_AT_ONCE: usize = 100;

/// What a copy leaves out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
pub(crate) struct Order {
    pub(crate) source: PeerId,
    pub(crate) rows: Vec<(MessageId, Known)>,
    pub(crate) destination: PeerId,
    pub(crate) hide: Hide,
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
    /// Telegram wants a pause of so many seconds. The forward stays stored.
    Waits(u32),
    /// Telegram knows these random ids already, so it has taken them before.
    Known,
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
pub(crate) fn after_sending(error: &RpcFailure) -> ForwardOutcome {
    use Failure::*;
    match error {
        RpcFailure::Forward(reason) => ForwardOutcome::Refused(*reason),
        RpcFailure::Other(Denied) => ForwardOutcome::Refused(ForwardRefusal::Other),
        RpcFailure::SlowMode(seconds) | RpcFailure::Other(FloodWait(seconds)) => {
            ForwardOutcome::Waits(*seconds)
        }
        // Only `RANDOM_ID_DUPLICATE` has this name.
        RpcFailure::Other(Unconfirmed) => ForwardOutcome::Known,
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
            | Protocol | Partly(_) | Pending | Server,
        ) => ForwardOutcome::Unknown,
    }
}

/// Ascending and each one once, so that albums keep their order.
pub(crate) fn valid(ids: impl ExactSizeIterator<Item = MessageId>) -> bool {
    (1..=FORWARDED_AT_ONCE).contains(&ids.len())
        && std::iter::once(0)
            .chain(ids.map(|id| id.0))
            .is_sorted_by(|a, b| a < b)
}

/// Whether the copies can leave this out. MawGram does not offer it for dice
/// alone, where it has no effect.
pub(crate) fn hides(rows: &[Fresh], hide: Hide) -> bool {
    let dice = |row: &Fresh| matches!(row.extra.kind, Kind::Dice { .. });
    hide == Hide::Nothing || rows.iter().all(Fresh::hides) && !rows.iter().all(dice)
}

/// The request for what is stored, the same at every attempt.
pub(crate) fn request(
    from_peer: e::InputPeer,
    to_peer: e::InputPeer,
    options: SendOptions,
    stored: &Forwarding,
) -> f::messages::ForwardMessages {
    f::messages::ForwardMessages {
        silent: options.silent,
        background: false,
        with_my_score: false,
        drop_author: stored.hide != Hide::Nothing,
        drop_media_captions: stored.hide == Hide::Captions,
        noforwards: false,
        allow_paid_floodskip: false,
        from_ephemeral: false,
        from_peer,
        id: stored.rows.iter().map(|row| row.id.0).collect(),
        random_id: stored.rows.iter().map(|row| row.random_id).collect(),
        to_peer,
        top_msg_id: None,
        reply_to: None,
        schedule_date: options.schedule_date,
        schedule_repeat_period: None,
        send_as: None,
        quick_reply_shortcut: None,
        effect: None,
        video_timestamp: None,
        allow_paid_stars: None,
        suggested_post: None,
    }
}

/// The outcome for the window. The error beside it is the original one, because
/// a wait has to be stored and a lost connection has to end.
pub(crate) type Ended = (ForwardOutcome, Result<(), Failure>);

/// The updates of an answer.
pub(crate) fn news(answer: &e::Updates) -> &[e::Update] {
    match answer {
        e::Updates::UpdateShort(u) => std::slice::from_ref(&u.update),
        e::Updates::Updates(u) => &u.updates,
        e::Updates::Combined(u) => &u.updates,
        _ => &[],
    }
}

/// The random ids with exactly one receipt.
pub(crate) fn receipts<'a>(updates: impl Iterator<Item = &'a e::Update>) -> HashSet<i64> {
    let mut found = HashMap::new();
    for update in updates {
        if let e::Update::MessageId(m) = update {
            let valid = m.id > 0;
            let once = |known: &mut bool| *known = false;
            found.entry(m.random_id).and_modify(once).or_insert(valid);
        }
    }
    found.retain(|_, valid| *valid);
    found.into_keys().collect()
}
