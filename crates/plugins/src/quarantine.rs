// SPDX-License-Identifier: GPL-3.0-or-later
//! A single bounded, authenticated record. Body bytes are always data and
//! never assigned an executable filename, extracted, or returned to the UI.
use crate::{Error, Format, Metadata, manifest};
use oblique_store::PluginQuarantine;
use zeroize::Zeroizing;

const MAGIC: &[u8] = b"OBLQ\x01";
const MAX_ITEMS: usize = 32;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const HEADER: usize = 1 + 16 + 32 + 4; // format, generation, digest and body length

struct Entry<'a> {
    metadata: Metadata,
    body: &'a [u8],
}

fn take<'a>(data: &mut &'a [u8], count: usize) -> Result<&'a [u8], Error> {
    let (head, tail) = data.split_at_checked(count).ok_or(Error::Corrupt)?;
    *data = tail;
    Ok(head)
}

fn array<const N: usize>(data: &mut &[u8]) -> Result<[u8; N], Error> {
    take(data, N)?.try_into().map_err(|_| Error::Corrupt)
}

fn conflict(entries: &[Entry<'_>], new: &Metadata) -> bool {
    entries.iter().any(|e| {
        e.metadata.id.eq_ignore_ascii_case(&new.id) || e.metadata.generation == new.generation
    })
}

fn decode(data: Option<&[u8]>) -> Result<Vec<Entry<'_>>, Error> {
    let Some(mut data) = data else {
        return Ok(vec![]);
    };
    if data.len() > MAX_BYTES || take(&mut data, MAGIC.len())? != MAGIC {
        return Err(Error::Corrupt);
    }
    let count = usize::from(array::<1>(&mut data)?[0]);
    if !(1..=MAX_ITEMS).contains(&count) {
        return Err(Error::Corrupt);
    }
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let format = match array::<1>(&mut data)?[0] {
            1 => Format::Plugin,
            2 => Format::Python,
            3 => Format::ElyxMetadata,
            _ => return Err(Error::Corrupt),
        };
        let generation = array(&mut data)?;
        let digest = array::<32>(&mut data)?;
        let size = u32::from_le_bytes(array(&mut data)?) as usize;
        let body = take(&mut data, size)?;
        let metadata = manifest::parse(format, body, generation).map_err(|_| Error::Corrupt)?;
        if digest != metadata.digest || conflict(&entries, &metadata) {
            return Err(Error::Corrupt);
        }
        entries.push(Entry { metadata, body });
    }
    if !data.is_empty() {
        return Err(Error::Corrupt);
    }
    Ok(entries)
}

fn encode(entries: &[Entry<'_>]) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
    if entries.is_empty() {
        return Ok(None);
    }
    if entries.len() > MAX_ITEMS {
        return Err(Error::Full);
    }
    let size = entries
        .iter()
        .try_fold(MAGIC.len() + 1, |size, e| {
            size.checked_add(HEADER)?.checked_add(e.body.len())
        })
        .filter(|n| *n <= MAX_BYTES)
        .ok_or(Error::Full)?;
    let mut data = Zeroizing::new(Vec::with_capacity(size));
    data.extend_from_slice(MAGIC);
    data.push(entries.len() as u8);
    for entry in entries {
        data.push(match entry.metadata.format {
            Format::Plugin => 1,
            Format::Python => 2,
            Format::ElyxMetadata => 3,
        });
        data.extend_from_slice(&entry.metadata.generation);
        data.extend_from_slice(&entry.metadata.digest);
        data.extend_from_slice(&(entry.body.len() as u32).to_le_bytes());
        data.extend_from_slice(entry.body);
    }
    Ok(Some(data))
}

/// Explicit user request only. Opening the profile does not parse this record.
pub fn list(store: PluginQuarantine<'_>) -> Result<Vec<Metadata>, Error> {
    let bytes = store.read()?;
    let entries = decode(bytes.as_ref().map(|b| b.as_slice()))?;
    Ok(entries.into_iter().map(|e| e.metadata).collect())
}

pub(super) fn add(
    store: PluginQuarantine<'_>,
    metadata: Metadata,
    body: &[u8],
) -> Result<(), Error> {
    store.update(|previous| {
        let mut entries = decode(previous)?;
        if conflict(&entries, &metadata) {
            return Err(Error::Duplicate);
        }
        entries.push(Entry { metadata, body });
        encode(&entries)
    })
}

pub(super) fn remove(store: PluginQuarantine<'_>, selected: &Metadata) -> Result<(), Error> {
    store.update(|previous| {
        let mut entries = decode(previous)?;
        let i = entries
            .iter()
            .position(|e| e.metadata == *selected)
            .ok_or(Error::Stale)?;
        entries.remove(i);
        encode(&entries)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_digest_and_bounds_are_rechecked_on_reopen() {
        let body = b"__id__ = 'example'";
        let metadata = manifest::parse(Format::Plugin, body, [1; 16]).unwrap();
        let entry = Entry { metadata, body };
        let bytes = encode(&[entry]).unwrap().unwrap();
        assert_eq!(decode(Some(&bytes)).unwrap()[0].body, body);
        for end in 0..bytes.len() {
            assert!(matches!(decode(Some(&bytes[..end])), Err(Error::Corrupt)));
        }
        let mut damaged = bytes.clone();
        damaged[MAGIC.len() + 2 + 16] ^= 1;
        assert!(matches!(decode(Some(&damaged)), Err(Error::Corrupt)));
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(matches!(decode(Some(&trailing)), Err(Error::Corrupt)));
        let mut duplicate = bytes.clone();
        duplicate[MAGIC.len()] = 2;
        duplicate.extend_from_slice(&bytes[MAGIC.len() + 1..]);
        assert!(matches!(decode(Some(&duplicate)), Err(Error::Corrupt)));
    }

    #[test]
    fn storage_quota_counts_record_overhead_and_item_count() {
        let mut source = b"__id__='small'\n#".to_vec();
        source.resize(oblique_migration::plugin::MAX_SOURCE_BYTES, b' ');
        let meta = manifest::parse(Format::Plugin, &source, [1; 16]).unwrap();
        let large = (0..8)
            .map(|_| Entry {
                metadata: meta.clone(),
                body: &source,
            })
            .collect::<Vec<_>>();
        assert!(matches!(encode(&large), Err(Error::Full)));
        let many = (0..=MAX_ITEMS)
            .map(|_| Entry {
                metadata: meta.clone(),
                body: &source[..16],
            })
            .collect::<Vec<_>>();
        assert!(matches!(encode(&many), Err(Error::Full)));
    }
}
