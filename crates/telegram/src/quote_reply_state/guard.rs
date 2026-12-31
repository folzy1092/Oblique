// SPDX-License-Identifier: GPL-3.0-or-later
//! Durable metadata for an explicit quote retry. The encrypted outbox keeps
//! only a per-intent salted SHA-256 witness and UTF-16 range; never the
//! third-party source message, its quote text, hidden URLs or author.

use crate::{Failure, MessageId, PeerId, quote_reply_state::MAX_QUOTE_UTF16};
use grammers_client::tl::{Serializable, enums as e, types as t};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Guard {
    offset: i32,
    length: i32,
    salt: [u8; 32],
    digest: [u8; 32],
}

fn fingerprint(
    salt: &[u8; 32],
    peer: PeerId,
    row: &t::Message,
    offset: i32,
    length: i32,
) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"oblique-quote-v1\0");
    hash.update(salt);
    hash.update(offset.to_le_bytes());
    hash.update(length.to_le_bytes());
    hash.update(peer.0.to_le_bytes());
    hash.update(row.id.to_le_bytes());
    hash.update(row.date.to_le_bytes());
    hash.update(row.edit_date.unwrap_or(0).to_le_bytes());
    hash.update([
        u8::from(row.edit_date.is_some()),
        u8::from(row.edit_hide),
        u8::from(row.out),
    ]);
    let sender = Zeroizing::new(
        row.from_id
            .as_ref()
            .map(Serializable::to_bytes)
            .unwrap_or_default(),
    );
    hash.update([u8::from(row.from_id.is_some())]);
    hash.update((sender.len() as u64).to_le_bytes());
    hash.update(sender.as_slice());
    hash.update((row.message.len() as u64).to_le_bytes());
    hash.update(row.message.as_bytes());
    let entities = Zeroizing::new(
        row.entities
            .as_ref()
            .map(Serializable::to_bytes)
            .unwrap_or_default(),
    );
    hash.update([u8::from(row.entities.is_some())]);
    hash.update((entities.len() as u64).to_le_bytes());
    hash.update(entities.as_slice());
    hash.finalize().into()
}

// Byte boundaries are derived from UTF-16 again on every explicit retry.
// A split surrogate or truncated range can never become a different quote.
fn slice(text: &str, offset: i32, length: i32) -> Option<&str> {
    let start = usize::try_from(offset).ok()?;
    let end = start.checked_add(usize::try_from(length).ok()?)?;
    let mut units = 0usize;
    let mut from = None;
    for (byte, ch) in text.char_indices() {
        if units == start {
            from = Some(byte);
        }
        if units == end {
            return text.get(from?..byte);
        }
        units += ch.len_utf16();
    }
    (units == end).then(|| text.get(from?..)).flatten()
}

impl Guard {
    pub(crate) fn new(
        peer: PeerId,
        row: &t::Message,
        offset: i32,
        length: i32,
    ) -> Result<Self, Failure> {
        let mut salt = [0; 32];
        getrandom::fill(&mut salt).map_err(|_| Failure::Stopped)?;
        let guard = Self {
            offset,
            length,
            salt,
            digest: fingerprint(&salt, peer, row, offset, length),
        };
        if !guard.valid() || slice(&row.message, offset, length).is_none_or(|s| s.trim().is_empty())
        {
            return Err(Failure::Input);
        }
        Ok(guard)
    }

    pub(crate) fn valid(&self) -> bool {
        self.offset >= 0
            && self.length > 0
            && self.length as usize <= MAX_QUOTE_UTF16
            && self
                .offset
                .checked_add(self.length)
                .is_some_and(|end| end <= 64 * 1024)
            && self.salt != [0; 32]
            && self.digest != [0; 32]
    }

    /// The caller already proved this exact fresh ordinary row and rights.
    /// No fallback to a normal reply if the source changed.
    pub(crate) fn reply(
        &self,
        peer: PeerId,
        id: MessageId,
        row: &t::Message,
    ) -> Result<e::InputReplyTo, Failure> {
        if !self.valid()
            || row.id != id.0
            || fingerprint(&self.salt, peer, row, self.offset, self.length) != self.digest
        {
            return Err(Failure::Changed);
        }
        let text = slice(&row.message, self.offset, self.length)
            .filter(|s| !s.trim().is_empty())
            .ok_or(Failure::Changed)?;
        Ok(super::wire::fields(id, text, self.offset))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use grammers_client::tl::Deserializable;
    #[test]
    fn valid_but_altered_durable_range_cannot_change_quote() {
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&9i32.to_le_bytes());
        let peer: e::Peer = t::PeerUser { user_id: 42 }.into();
        bare.extend_from_slice(&peer.to_bytes());
        bare.extend_from_slice(&123i32.to_le_bytes());
        bare.extend_from_slice(&"😀 abc".to_owned().to_bytes());
        let row = t::Message::from_bytes(&bare).unwrap();
        let original = Guard::new(PeerId(42), &row, 3, 3).unwrap();
        assert!(original.reply(PeerId(42), MessageId(9), &row).is_ok());
        let changed = Guard {
            offset: 4,
            length: 2,
            ..original
        };
        assert!(changed.valid());
        assert!(matches!(
            changed.reply(PeerId(42), MessageId(9), &row),
            Err(Failure::Changed)
        ));
        let changed = Guard {
            offset: 3,
            length: 2,
            ..original
        };
        assert!(changed.valid());
        assert!(matches!(
            changed.reply(PeerId(42), MessageId(9), &row),
            Err(Failure::Changed)
        ));
    }
}
