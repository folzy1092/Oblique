// SPDX-License-Identifier: GPL-3.0-or-later
//! Sealed ordinary bot-button intent and bounded response. No raw callback
//! data in the intent, no credentials, no persistent queue or automatic retry.
use crate::{MessageId, PeerId, Scope};
use grammers_client::tl::{Serializable, enums as e, types as t};
use sha2::{Digest, Sha256};
use std::sync::{OnceLock, Weak};
use zeroize::{Zeroize, Zeroizing};

const MAX_PEER: i64 = 0xff_ffff_ffff;
const ROWS: usize = 8;
const COLUMNS: usize = 6;
const MAX_DATA: usize = 64;
const MAX_LABEL: usize = 512;
const MAX_ANSWER: usize = 2048;
const MAX_CHARS: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Key {
    pub scope: Scope,
    pub owner: i64,
    pub peer: PeerId,
    pub message: MessageId,
    pub secondary: bool,
    pub mark: u64,
}

impl Key {
    pub fn valid(self) -> bool {
        (1..=100).contains(&self.scope.account.0)
            && self.scope.generation > 0
            && (1..=MAX_PEER).contains(&self.owner)
            && (1..=MAX_PEER).contains(&self.peer.0)
            && self.owner != self.peer.0
            && self.message.0 > 0
            && self.mark != 0
    }
}

/// Regular incoming ordinary text of a direct peer. This is only shape;
/// authenticated full bot identity and current rights are proved by the actor.
/// Keep projection and fresh verification on the same narrow allow-list.
pub(crate) fn direct_row(row: &t::Message) -> Option<PeerId> {
    let e::Peer::User(peer) = &row.peer_id else {
        return None;
    };
    let peer = PeerId(peer.user_id);
    ((1..=MAX_PEER).contains(&peer.0)
        && row.id > 0
        && row.date > 0
        && row
            .from_id
            .as_ref()
            .is_none_or(|from| matches!(from,e::Peer::User(user) if user.user_id==peer.0))
        && !row.out
        && !row.post
        && !row.from_scheduled
        && !row.offline
        && !row.legacy
        && !row.media_unread
        && !row.video_processing_pending
        && !row.noforwards
        && !row.paid_suggested_post_stars
        && !row.paid_suggested_post_ton
        && row.paid_message_stars.is_none()
        && row.suggested_post.is_none()
        && row.ttl_period.is_none()
        && row.saved_peer_id.is_none()
        && row.fwd_from.is_none()
        && row.via_bot_id.is_none()
        && row.via_business_bot_id.is_none()
        && row.guestchat_via_from.is_none()
        && row.post_author.is_none()
        && row.quick_reply_shortcut_id.is_none()
        && row.schedule_repeat_period.is_none()
        && row.report_delivery_until_date.is_none()
        && row.rich_message.is_none()
        && row.grouped_id.is_none()
        && row.reply_to.is_none()
        && matches!(row.media, None | Some(e::MessageMedia::Empty))
        && row.restriction_reason.is_none()
        && !row.entities.as_ref().is_some_and(|entities| {
            entities
                .iter()
                .any(|e| matches!(e, e::MessageEntity::Spoiler(_)))
        })
        && !row.message.trim().is_empty()
        && row.message.len() <= 64 * 1024)
        .then_some(peer)
}

/// Private process-local witness for the exact typed raw button, including
/// exact source peer/message, original coordinates, label and callback bytes. Not Debug/Serde or a
/// raw callback destination. Empty/oversized/password actions have no seal.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Seal {
    peer: PeerId,
    message: MessageId,
    row: u8,
    column: u8,
    digest: [u8; 32],
}

fn secret() -> Option<&'static [u8; 32]> {
    static SECRET: OnceLock<Option<[u8; 32]>> = OnceLock::new();
    SECRET
        .get_or_init(|| {
            let mut key = [0; 32];
            getrandom::fill(&mut key).ok()?;
            Some(key)
        })
        .as_ref()
}

fn ordinary_data(button: &t::KeyboardInlineButton) -> Option<&[u8]> {
    let e::InlineButtonType::Callback(callback) = &button.r#type else {
        return None;
    };
    (!callback.requires_password
        && !callback.data.is_empty()
        && callback.data.len() <= MAX_DATA
        && !button.text.trim().is_empty()
        && button.text.len() <= MAX_LABEL)
        .then_some(callback.data.as_slice())
}

impl Seal {
    pub(crate) fn new(
        peer: PeerId,
        message: MessageId,
        row: usize,
        column: usize,
        button: &t::KeyboardInlineButton,
    ) -> Option<Self> {
        if !(1..=MAX_PEER).contains(&peer.0) || message.0 <= 0 || row >= ROWS || column >= COLUMNS {
            return None;
        }
        ordinary_data(button)?;
        let raw = Zeroizing::new(button.to_bytes());
        let (row, column) = (u8::try_from(row).ok()?, u8::try_from(column).ok()?);
        let key = secret()?;
        // Domain-separated, process-private exact match, not a public hash
        // that could be used to guess a short callback or an auth token.
        let mut hash = Sha256::new();
        hash.update(b"oblique/ordinary-inline-callback/v2\0");
        hash.update(key);
        hash.update(peer.0.to_le_bytes());
        hash.update(message.0.to_le_bytes());
        hash.update([row, column]);
        hash.update((raw.len() as u64).to_le_bytes());
        hash.update(&*raw);
        hash.update(key);
        Some(Self {
            peer,
            message,
            row,
            column,
            digest: hash.finalize().into(),
        })
    }

    pub(crate) fn data(&self, markup: &e::ReplyMarkup) -> Option<Zeroizing<Vec<u8>>> {
        let e::ReplyMarkup::ReplyInlineMarkup(markup) = markup else {
            return None;
        };
        if markup.force_reply {
            return None;
        }
        let e::KeyboardInlineButtonRow::Row(row) = markup.rows.get(usize::from(self.row))?;
        let e::KeyboardInlineButton::Button(button) = row.buttons.get(usize::from(self.column))?;
        let fresh = Self::new(
            self.peer,
            self.message,
            usize::from(self.row),
            usize::from(self.column),
            button,
        )?;
        if fresh != *self {
            return None;
        }
        Some(Zeroizing::new(ordinary_data(button)?.to_vec()))
    }
}

/// Unique explicit UI choice. The existing passive clipboard API can never
/// create this from text, coordinates alone or a forged raw callback string.
pub struct Intent {
    key: Key,
    seal: Seal,
}
impl Intent {
    pub(crate) fn new(key: Key, seal: &Seal) -> Option<Self> {
        (key.valid() && key.peer == seal.peer && key.message == seal.message).then(|| Self {
            key,
            seal: seal.clone(),
        })
    }
    pub fn key(&self) -> Key {
        self.key
    }
    /// Opaque exact selected action to retain across foreground admission.
    /// A matching key alone never authorizes another chip of this keyboard.
    pub fn witness(&self) -> IntentWitness {
        IntentWitness {
            key: self.key,
            seal: self.seal.clone(),
        }
    }
    pub(crate) fn data(&self, markup: &e::ReplyMarkup) -> Option<Zeroizing<Vec<u8>>> {
        self.seal.data(markup)
    }
}

/// Private typed-action witness, no raw bytes, debug or serialization.
pub struct IntentWitness {
    key: Key,
    seal: Seal,
}
impl IntentWitness {
    pub fn matches(&self, intent: &Intent) -> bool {
        self.key == intent.key && self.seal == intent.seal
    }
}

/// One actor-observed serial is never admitted twice, even if proof or the
/// mutation fails. Owner conflicts quarantine this generation. No body retained.
#[derive(Default)]
pub(crate) struct Sequence {
    identity: Option<(Scope, i64)>,
    last: u64,
    conflict: bool,
}
impl Sequence {
    pub(crate) fn admit(
        &mut self,
        serial: u64,
        intent: &Intent,
        scope: Scope,
        owner: i64,
        ticket: &Weak<()>,
    ) -> bool {
        let identity = (scope, owner);
        if self.identity.is_some_and(|known| known != identity) {
            self.conflict = true;
        }
        let key = intent.key();
        if self.conflict
            || !key.valid()
            || key.scope != scope
            || key.owner != owner
            || serial <= self.last
            || ticket.strong_count() == 0
        {
            return false;
        }
        self.identity = Some(identity);
        self.last = serial;
        true
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Silent,
    Text,
    Alert,
    /// A callback answer may request browser, game or native UI. Oblique
    /// intentionally never opens or executes it in this ordinary first slice.
    OmittedAction,
}

/// The response is plain, bounded, and neither Debug nor Serialize. No
/// caching (even if Telegram offers cache_time), URLs, or external actions.
pub struct Answer {
    kind: Kind,
    text: Zeroizing<String>,
}
impl Answer {
    pub fn kind(&self) -> Kind {
        self.kind
    }
    pub fn text(&self) -> &str {
        &self.text
    }
    /// Synthetic test/lab plain response. No network or raw callback data.
    #[cfg(feature = "lab")]
    pub fn lab_text(text: &str, alert: bool) -> Option<Self> {
        Self::from_wire(e::messages::BotCallbackAnswer::Answer(
            t::messages::BotCallbackAnswer {
                alert,
                has_url: false,
                native_ui: false,
                message: Some(text.to_owned()),
                url: None,
                cache_time: 0,
            },
        ))
    }
    pub(crate) fn from_wire(raw: e::messages::BotCallbackAnswer) -> Option<Self> {
        let e::messages::BotCallbackAnswer::Answer(mut raw) = raw;
        let text = Zeroizing::new(raw.message.take().unwrap_or_default());
        let url = raw.url.take().map(Zeroizing::new);
        if raw.cache_time < 0 {
            return None;
        }
        if raw.has_url || url.is_some() || raw.native_ui {
            return Some(Self {
                kind: Kind::OmittedAction,
                text: Zeroizing::new(String::new()),
            });
        }
        if text.len() > MAX_ANSWER || text.chars().count() > MAX_CHARS || text.chars().any(|c| {
            (c.is_control() && c != '\n' && c != '\t')
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        }) {
            return None;
        }
        let kind = if text.trim().is_empty() {
            Kind::Silent
        } else if raw.alert {
            Kind::Alert
        } else {
            Kind::Text
        };
        Some(Self { kind, text })
    }
}

impl Drop for Seal {
    fn drop(&mut self) {
        self.digest.zeroize();
    }
}
