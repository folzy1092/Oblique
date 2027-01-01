// SPDX-License-Identifier: GPL-3.0-or-later
//! Native draft-codec boundary for explicitly accepting a fresh cloud draft.
//! No storage writes, network calls, retry, or model mutation. The owning UI
//! must drain prior snapshots and verify an ordinary live editor before
//! preparing a one-shot exact record replacement for Store's durable CAS.

use super::{
    DraftRecord, Drafts, MAX_DRAFT_BYTES, MAX_DRAFT_PEERS, MAX_DRAFT_RECORD, View, encode_drafts,
};
use oblique_telegram::{PeerId, Scope};
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::HashSet;
use std::fmt;
use zeroize::{Zeroize, Zeroizing};

/// Bind the exact authorized owner and live editor. A fresh mark_request is
/// reserved by Model's existing monotonic request counter before preparation.
/// DraftMark stays private to Store; its peer, slot and monotonic request are
/// checked in the durable transaction. The caller must create that mark for
/// this precise request using the current per-peer DraftVersion.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Context {
    pub(crate) scope: Scope,
    pub(crate) peer: PeerId,
    pub(crate) owner: i64,
    pub(crate) revision: u64,
    pub(crate) mark_request: u64,
    pub(crate) ordinary: bool,
}

impl Context {
    fn valid(self) -> bool {
        (1..=100).contains(&self.scope.account.0)
            && self.scope.generation > 0
            && (1..=0xff_ffff_ffff).contains(&self.peer.0)
            && (1..=0xff_ffff_ffff).contains(&self.owner)
            && self.peer.0 != self.owner
            && self.revision > 0
            && self.mark_request > 0
            && self.ordinary
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Error {
    Invalid,
    Stale,
    Changed,
    Storage(oblique_store::Error),
}

impl From<oblique_store::Error> for Error {
    fn from(error: oblique_store::Error) -> Self {
        Self::Storage(error)
    }
}

/// Clear every temporary decoded primary draft even on early rejection.
/// View's existing Second owns and zeroizes each paired draft separately.
#[derive(Default)]
struct WipedDrafts(Drafts);

impl Drop for WipedDrafts {
    fn drop(&mut self) {
        for text in self.0.values_mut() {
            text.zeroize();
        }
    }
}

impl<'de> Deserialize<'de> for WipedDrafts {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct DraftMap;
        impl<'de> Visitor<'de> for DraftMap {
            type Value = WipedDrafts;
            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("bounded unique local drafts")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut source: M) -> Result<Self::Value, M::Error> {
                let mut drafts = WipedDrafts::default();
                while let Some(peer) = source.next_key::<i64>()? {
                    if peer == 0
                        || drafts.0.len() == MAX_DRAFT_PEERS
                        || drafts.0.contains_key(&peer)
                    {
                        return Err(de::Error::custom("invalid draft identity"));
                    }
                    let mut text = Zeroizing::new(source.next_value::<String>()?);
                    if text.len() > MAX_DRAFT_BYTES {
                        return Err(de::Error::custom("invalid draft size"));
                    }
                    drafts.0.insert(peer, std::mem::take(&mut *text));
                }
                Ok(drafts)
            }
        }
        input.deserialize_map(DraftMap)
    }
}

#[derive(Default)]
struct WipedKeys(HashSet<String>);

impl Drop for WipedKeys {
    fn drop(&mut self) {
        for mut key in self.0.drain() {
            key.zeroize();
        }
    }
}

/// The ordinary codec intentionally accepts a HashMap for draft/cursor keys.
/// Do not rewrite an ambiguous record as though one of two equal keys won.
/// Inspect all JSON maps without keeping any text value, checking canonical
/// numeric keys (so e.g. 01 and 1 cannot describe the same cursor).
struct Unique;

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Check;
        impl<'de> Visitor<'de> for Check {
            type Value = Unique;
            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("unambiguous draft record")
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Unique, E> {
                Ok(Unique)
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Unique, E> {
                Ok(Unique)
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Unique, E> {
                Ok(Unique)
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Unique, E> {
                Ok(Unique)
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Unique, E> {
                Ok(Unique)
            }
            fn visit_unit<E: de::Error>(self) -> Result<Unique, E> {
                Ok(Unique)
            }
            fn visit_seq<S: SeqAccess<'de>>(self, mut source: S) -> Result<Unique, S::Error> {
                let mut count = 0;
                while source.next_element::<Unique>()?.is_some() {
                    count += 1;
                    if count > MAX_DRAFT_PEERS {
                        return Err(de::Error::custom("invalid draft sequence"));
                    }
                }
                Ok(Unique)
            }
            fn visit_map<M: MapAccess<'de>>(self, mut source: M) -> Result<Unique, M::Error> {
                let mut keys = WipedKeys::default();
                while let Some(key) = source.next_key::<String>()? {
                    let mut key = Zeroizing::new(key);
                    if keys.0.len() == MAX_DRAFT_PEERS
                        || key
                            .parse::<i64>()
                            .is_ok_and(|n| n.to_string() != key.as_str())
                        || keys.0.contains(key.as_str())
                    {
                        return Err(de::Error::custom("ambiguous draft record"));
                    }
                    keys.0.insert(std::mem::take(&mut *key));
                    source.next_value::<Unique>()?;
                }
                Ok(Unique)
            }
        }
        input.deserialize_any(Check)
    }
}

fn decode(slot: u64, bytes: &[u8]) -> Result<(WipedDrafts, View), Error> {
    use oblique_store::Error::Corrupt;
    if bytes.is_empty() || bytes.len() > MAX_DRAFT_RECORD {
        return Err(Corrupt.into());
    }
    // Same envelope/version and legacy rules as profile::decode_drafts,
    // with stronger duplicate checks and primary-text wipe on rejection.
    serde_json::from_slice::<Unique>(bytes).map_err(|_| Corrupt)?;
    let (drafts, view) = match serde_json::from_slice::<DraftRecord<WipedDrafts, View>>(bytes) {
        Ok(record) if record.version == record.view.draft_version() && record.slot == slot => {
            (record.drafts, record.view)
        }
        Ok(_) => return Err(Corrupt.into()),
        Err(_) => (
            serde_json::from_slice::<WipedDrafts>(bytes).map_err(|_| Corrupt)?,
            View::default(),
        ),
    };
    if !view.valid(&drafts.0) {
        return Err(Corrupt.into());
    }
    Ok((drafts, view))
}

/// Ordinary plain cloud/local text only, not a way around Paste Guard or a
/// larger/specially-formatted editor. An intentional clear uses empty text;
/// its encoded native record is always a nonempty envelope.
fn ordinary_body(text: &str) -> bool {
    text.len() <= MAX_DRAFT_BYTES
        && text.encode_utf16().count() <= 4096
        && !text.chars().any(|c| {
            (c.is_control() && c != '\n' && c != '\t')
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        && !crate::paste_guard::looks_like_secret(text)
}

pub(crate) struct RecordChange {
    context: Context,
    expected: Option<Zeroizing<Vec<u8>>>,
    replacement: Zeroizing<Vec<u8>>,
}

impl RecordChange {
    pub(crate) fn context(&self) -> Context {
        self.context
    }
    pub(crate) fn expected(&self) -> Option<&[u8]> {
        self.expected.as_deref().map(Vec::as_slice)
    }
    pub(crate) fn replacement(&self) -> &[u8] {
        &self.replacement
    }
}

/// Non-Clone, one-shot, no Debug or Serialize. The exact record read from
/// encrypted storage, not a reserialized copy, is used as the CAS witness.
pub(crate) struct Prepared {
    bound: Context,
    local: Zeroizing<String>,
    change: RecordChange,
}

impl Prepared {
    /// Recheck the real current editor and scope again immediately before
    /// calling Store::compare_write_draft_record. Keep all uncommitted text
    /// intact on any rejection; only after Store confirms a durable write
    /// may the caller update its admitted editor and cursor.
    pub(crate) fn take(self, current: Context, local: &str) -> Result<RecordChange, Error> {
        if current != self.bound || !current.valid() || local != self.local.as_str() {
            return Err(Error::Stale);
        }
        Ok(self.change)
    }
}

/// `loaded` is the exact current decoded bytes read by Store::read on the
/// drained snapshot writer: None only for an absent record. No alternative
/// view, stale model snapshot, pending pair or draft of another peer is used.
pub(crate) fn prepare(
    bound: Context,
    current: Context,
    expected_local: &str,
    actual_local: &str,
    cloud: &str,
    loaded: Option<Zeroizing<Vec<u8>>>,
) -> Result<Prepared, Error> {
    if !bound.valid() || !current.valid() || bound != current || expected_local != actual_local {
        return Err(Error::Stale);
    }
    if expected_local == cloud || !ordinary_body(expected_local) || !ordinary_body(cloud) {
        return Err(Error::Invalid);
    }
    let slot = current.scope.account.0;
    let (mut drafts, mut view) = match &loaded {
        Some(bytes) => decode(slot, bytes)?,
        None => (WipedDrafts::default(), View::default()),
    };
    let peer = current.peer;
    if view.second(peer).is_some() {
        return Err(Error::Stale);
    }
    // The canonical encoder omits empty map entries. Do not silently drop
    // an unrelated legacy placeholder while replacing only the chosen peer.
    if drafts
        .0
        .iter()
        .any(|(&id, text)| id != peer.0 && text.is_empty())
    {
        return Err(Error::Invalid);
    }
    if drafts
        .0
        .get(&peer.0)
        .map(String::as_str)
        .unwrap_or_default()
        != expected_local
    {
        return Err(Error::Changed);
    }
    if let Some(mut old) = drafts.0.remove(&peer.0) {
        old.zeroize();
    }
    if !cloud.is_empty() {
        drafts.0.insert(peer.0, cloud.to_owned());
    }
    view.set_cursor(peer, (!cloud.is_empty()).then(|| cloud.chars().count()));
    let replacement = encode_drafts(slot, &drafts.0, &view)?;
    if replacement.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(Prepared {
        bound,
        local: Zeroizing::new(expected_local.to_owned()),
        change: RecordChange {
            context: bound,
            expected: loaded,
            replacement,
        },
    })
}

#[cfg(test)]
mod tests;
