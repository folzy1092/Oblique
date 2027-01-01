//! A persisted intent is never replayed by startup or reconnection. Only an
//! explicit retry may reuse its original Telegram random_id and destination.
use std::collections::HashSet;
use std::sync::Arc;

use grammers_client::tl::{Identifiable, functions as f};
use grammers_session::types::PeerId as Id;
use oblique_store::{DraftMark, PruneDrafts};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::session::MAX_RECORD;
use crate::{
    AccountId, Event, Failure, MessageId, PeerId, Record, SendOptions, Vault, VaultError,
    valid_text,
};

const LIMIT: usize = 128;
mod copies;
mod limits;
pub(crate) use copies::{Copied, Forwarding};
pub(crate) use limits::Limits;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Intent {
    pub(crate) peer: PeerId,
    pub(crate) random_id: i64,
    pub(crate) text: String,
    pub(crate) reply_to: Option<MessageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) quote_guard: Option<crate::quote_reply_state::guard::Guard>,
    // Original v1 journals have neither flag. Keep their shape for ordinary sends.
    #[serde(default, skip_serializing_if = "SendOptions::is_default")]
    pub(crate) options: SendOptions,
    // Nor do they know forwards. Then the text is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) forward: Option<Forwarding>,
}

impl SendOptions {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Drop for Intent {
    fn drop(&mut self) {
        self.text.zeroize();
    }
}

impl Intent {
    /// The request which sends it.
    pub(crate) fn method(&self) -> u32 {
        match self.forward {
            Some(_) => f::messages::ForwardMessages::CONSTRUCTOR_ID,
            None => f::messages::SendMessage::CONSTRUCTOR_ID,
        }
    }

    pub(crate) fn pending(&self, request: Option<u64>) -> Event {
        if let Some(forward) = &self.forward {
            return Event::ForwardPending {
                request,
                peer: self.peer,
                random_id: self.random_id,
                left: forward.rows.len(),
                options: self.options,
            };
        }
        Event::Pending {
            request,
            peer: self.peer,
            random_id: self.random_id,
            text: self.text.clone(),
            reply_to: self.reply_to,
            options: self.options,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    version: u8,
    account: AccountId,
    owner: Option<i64>,
    // Original v1 journals have only this whole-second deadline. New
    // account-wide waits carry the same precise metadata as scoped ones.
    retry_until: u64,
    #[serde(default, skip_serializing_if = "Limits::empty")]
    limits: Limits,
    pending: Vec<Intent>,
}

pub(crate) struct Outbox {
    vault: Arc<dyn Vault>,
    data: Journal,
    closed: bool,
}

impl Outbox {
    pub(crate) fn open(vault: Arc<dyn Vault>, account: AccountId) -> Result<Self, Failure> {
        let mut data = if let Some(bytes) = vault.load(account, Record::Outbox)? {
            if bytes.len() > MAX_RECORD {
                return Err(VaultError::Corrupt.into());
            }
            let data: Journal = serde_json::from_slice(&bytes).map_err(|_| VaultError::Corrupt)?;
            let mut ids = HashSet::new();
            if data.account != account
                || data.version != 1
                || data.pending.len() > LIMIT
                || (!data.pending.is_empty() && data.owner.and_then(Id::user).is_none())
                || data.pending.iter().any(|item| {
                    item.random_id == 0
                        || !ids.insert(item.random_id)
                        || Id::from_bot_api_dialog_id(item.peer.0).is_none()
                        // Expired dates remain visible for explicit local dismissal.
                        || item.options.schedule_date.is_some_and(|date| date <= 0 || date == i32::MAX)
                        || !match &item.forward {
                            Some(forward) => item.text.is_empty() && forward.valid(&mut ids),
                            None => valid_text(&item.text),
                        }
                        || item.reply_to.is_some_and(|id| id.0 <= 0)
                        || item.quote_guard.is_some_and(|guard| !guard.valid() || item.forward.is_some() || item.reply_to.is_none() || item.peer.0 <= 0 || item.options.schedule_date.is_some())
                })
            {
                return Err(VaultError::Corrupt.into());
            }
            data
        } else {
            Journal {
                version: 1,
                account,
                owner: None,
                retry_until: 0,
                limits: Limits::default(),
                pending: Vec::new(),
            }
        };
        let rebased = data.limits.restore(std::mem::take(&mut data.retry_until))?;
        let outbox = Self {
            vault,
            data,
            closed: false,
        };
        if rebased {
            outbox.persist()?;
        }
        Ok(outbox)
    }

    fn encoded(&self) -> Result<Zeroizing<Vec<u8>>, Failure> {
        let data = Zeroizing::new(serde_json::to_vec(&self.data).map_err(|_| VaultError::Corrupt)?);
        if data.len() > MAX_RECORD {
            return Err(VaultError::Unavailable.into());
        }
        Ok(data)
    }

    /// After a sign-out. A wait which comes later must not bring the record
    /// back.
    pub(crate) fn close(&mut self) {
        self.closed = true;
    }

    fn persist(&self) -> Result<(), Failure> {
        if self.closed {
            return Ok(());
        }
        self.vault
            .commit(self.data.account, Record::Outbox, &self.encoded()?)?;
        Ok(())
    }

    pub(crate) fn bind(&mut self, owner: Option<i64>) -> Result<(), Failure> {
        if !self.data.pending.is_empty() && self.data.owner != owner {
            return Err(Failure::Identity);
        }
        self.data.owner = owner;
        Ok(())
    }

    pub(crate) fn check_wait(&self) -> Result<(), Failure> {
        self.data.limits.check_account()
    }

    pub(crate) fn limits(&self) -> &Limits {
        &self.data.limits
    }

    pub(crate) fn defer_rpc(
        &mut self,
        method: u32,
        destination: Option<PeerId>,
        seconds: u32,
    ) -> Result<(), Failure> {
        self.data.limits.defer(method, destination, seconds)?;
        self.persist()
    }

    pub(crate) fn defer(&mut self, seconds: u32) -> Result<(), Failure> {
        // Keep the in-memory gate closed even when storage is unavailable.
        self.data.limits.defer_account(seconds)?;
        self.persist()
    }

    pub(crate) fn pending(&self) -> &[Intent] {
        &self.data.pending
    }

    pub(crate) fn lookup(&self, id: i64) -> Option<&Intent> {
        self.data.pending.iter().find(|item| item.random_id == id)
    }

    // Forward receipts must never retire a pending text message.
    pub(crate) fn fresh_id(&self) -> Result<i64, Failure> {
        let id = i64::from_ne_bytes(
            getrandom::u64()
                .map_err(|_| Failure::Stopped)?
                .to_ne_bytes(),
        );
        if id == 0 || self.lookup(id).is_some() || self.copies(id) {
            return Err(Failure::Stopped);
        }
        Ok(id)
    }

    /// One for each message of a forward, all different.
    pub(crate) fn fresh_ids(&self, count: usize) -> Result<Vec<i64>, Failure> {
        let mut ids = Vec::with_capacity(count);
        while ids.len() < count {
            let id = self.fresh_id()?;
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    pub(crate) fn stage(
        &mut self,
        peer: PeerId,
        text: String,
        reply_to: Option<MessageId>,
        options: SendOptions,
        draft: Option<(u64, (DraftMark, PruneDrafts))>,
    ) -> Result<i64, Failure> {
        self.stage_bound(peer, text, (reply_to, None), options, draft)
    }

    pub(crate) fn stage_quote(
        &mut self,
        peer: PeerId,
        text: String,
        id: MessageId,
        guard: crate::quote_reply_state::guard::Guard,
        options: SendOptions,
        draft: Option<(u64, (DraftMark, PruneDrafts))>,
    ) -> Result<i64, Failure> {
        if id.0 <= 0 || peer.0 <= 0 || !guard.valid() || options.schedule_date.is_some() {
            let _text = Zeroizing::new(text);
            return Err(Failure::Input);
        }
        self.stage_bound(peer, text, (Some(id), Some(guard)), options, draft)
    }

    fn stage_bound(
        &mut self,
        peer: PeerId,
        text: String,
        (reply_to, quote_guard): (
            Option<MessageId>,
            Option<crate::quote_reply_state::guard::Guard>,
        ),
        options: SendOptions,
        draft: Option<(u64, (DraftMark, PruneDrafts))>,
    ) -> Result<i64, Failure> {
        let mut text = Zeroizing::new(text);
        options.check_schedule()?;
        let owner = self.data.owner.ok_or(Failure::State)?;
        if self.data.pending.len() >= LIMIT {
            return Err(Failure::Busy);
        }
        let id = self.fresh_id()?;
        self.data.pending.push(Intent {
            peer,
            text: std::mem::take(&mut text),
            reply_to,
            quote_guard,
            options,
            random_id: id,
            forward: None,
        });
        // Only a fresh composer send has a draft. Never retain its mark or
        // invoke its callback when retrying, deferring or finishing an intent.
        let result = match draft {
            Some((request, draft)) => self.encoded().and_then(|bytes| {
                self.vault
                    .publish_intent(self.data.account, owner, peer, request, &bytes, &draft)
                    .map_err(Failure::from)
            }),
            None => self.persist(),
        };
        if let Err(err) = result {
            self.data.pending.pop();
            return Err(err);
        }
        Ok(id)
    }

    /// Duplicate or unrelated acknowledgements are harmless. Commit removal
    /// before the UI marks a message sent (or a local retry aborted).
    pub(crate) fn finish(&mut self, id: i64) -> Result<Option<Intent>, Failure> {
        let Some(index) = self
            .data
            .pending
            .iter()
            .position(|item| item.random_id == id)
        else {
            return Ok(None);
        };
        let item = self.data.pending.remove(index);
        if let Err(err) = self.persist() {
            self.data.pending.insert(index, item);
            return Err(err);
        }
        Ok(Some(item))
    }
}
