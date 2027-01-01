// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-SEND-FILE-02: immutable in-memory stage for the small-file plan.
//! No filesystem or network access. The caller must stage an explicitly
//! selected regular file from the same authorized handle, check its identity
//! and lease, and provide a vetted SHA-256/MD5 implementation. No crypto
//! implementation is supplied here; MD5 is Telegram interoperability metadata,
//! not the integrity boundary. All permission arguments are trusted adapter
//! decisions, not values supplied by the UI. Do not reopen a path after staging.

use super::{Ack, Consent, MAX_BYTES, Part, Plan, Scope, Stage, State, Ticket, UploadedFile};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use zeroize::Zeroizing;

static NEXT_STAGE: AtomicU64 = AtomicU64::new(1);

/// Computed from the exact immutable input, by the trusted digest adapter.
#[derive(Clone, Copy)]
pub struct Digests {
    pub sha256: [u8; 32],
    pub md5: [u8; 16],
}

/// Strict filename subset matching the currently accepted document kinds.
/// Display metadata only: never join this string onto a filesystem path.
fn safe_name(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty()
        || stem.len() > 96
        || stem.trim() != stem
        || !stem
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
        || !matches!(ext, "txt" | "png" | "jpg" | "jpeg")
    {
        return false;
    }
    // Windows device aliases are not safe display names for a transferable
    // file, even with an extension.
    let upper = stem.to_ascii_uppercase();
    !matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !(upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && matches!(upper.as_bytes()[3], b'1'..=b'9'))
}

fn accepts(name: &str, bytes: &[u8]) -> bool {
    match name.rsplit_once('.').map(|(_, ext)| ext) {
        Some("txt") => std::str::from_utf8(bytes).is_ok() && !bytes.contains(&0),
        Some("png") => {
            bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82")
        }
        Some("jpg" | "jpeg") => bytes.starts_with(b"\xff\xd8\xff") && bytes.ends_with(b"\xff\xd9"),
        _ => false,
    }
}

fn md5_hex(value: [u8; 16]) -> String {
    let mut result = String::with_capacity(32);
    for byte in value {
        // Writing to a String is infallible.
        write!(&mut result, "{byte:02x}").expect("String formatting");
    }
    result
}

/// Owns the sole immutable staged byte buffer. No Clone, no path and no
/// mutable access. Dropping it zeroizes the buffer via the existing crate.
pub struct Prepared {
    scope: Scope,
    token: Stage,
    name: String,
    bytes: Zeroizing<Vec<u8>>,
    md5: [u8; 16],
}

impl Prepared {
    /// Caller supplies bounded bytes obtained from an explicitly selected
    /// handle; buffer is moved, not copied. The digest backend must compute
    /// both hashes from this slice; a missing result fails closed.
    pub fn new(
        scope: Scope,
        name: String,
        bytes: Vec<u8>,
        selected: bool,
        digest: impl FnOnce(&[u8]) -> Option<Digests>,
    ) -> Option<Self> {
        Self::from_selected_buffer(scope, name, Zeroizing::new(bytes), || selected, digest)
    }

    /// Take ownership of a selected, already zeroizing buffer. The trusted
    /// adapter computes both digests from this allocation, which remains the
    /// backing store for every part. Never unwrap it into an ordinary Vec or
    /// reopen the source. A revoked selection is rejected before or after
    /// digesting; confirming and sending still have their separate gates.
    pub fn from_selected_buffer(
        scope: Scope,
        name: String,
        bytes: Zeroizing<Vec<u8>>,
        mut permitted: impl FnMut() -> bool,
        digest: impl FnOnce(&[u8]) -> Option<Digests>,
    ) -> Option<Self> {
        let len = u64::try_from(bytes.len()).ok()?;
        if !permitted()
            || !(1..=MAX_BYTES).contains(&len)
            || !scope.valid()
            || !safe_name(&name)
            || !accepts(&name, &bytes)
        {
            return None;
        }
        let hash = digest(&bytes)?;
        if !permitted() {
            return None;
        }
        let identity = NEXT_STAGE
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .ok()?;
        Some(Self {
            scope,
            token: Stage {
                identity,
                bytes: len,
                digest: hash.sha256,
            },
            name,
            bytes,
            md5: hash.md5,
        })
    }

    /// Show selected name/size to the owner before confirmation.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn size(&self) -> u64 {
        self.token.bytes
    }

    /// Consume the immutable stage and the explicit confirmation. No caller
    /// can replace the bytes or reissue the same confirmation afterwards.
    pub fn confirm(self, scope: Scope, allowed: bool, file_id: i64) -> Option<Upload> {
        if scope != self.scope || !allowed {
            return None;
        }
        let consent = Consent::confirm(scope, self.token, true)?;
        Some(Upload {
            plan: Plan::begin(consent, file_id)?,
            prepared: self,
        })
    }
}

/// Exactly one pending part. The borrowed view cannot outlive this stage.
/// The network adapter must retain the ticket across await, recheck current
/// scope/lease/rights before issuing and after receiving, and never retry an
/// uncertain acknowledgement. No message dispatch here.
pub struct PartView<'a> {
    pub ticket: Ticket,
    pub part: Part,
    pub bytes: &'a [u8],
}

pub struct Upload {
    plan: Plan,
    prepared: Prepared,
}

#[derive(Debug, PartialEq, Eq)]
pub struct InputFileMetadata {
    pub uploaded: UploadedFile,
    pub name: String,
    pub md5_checksum: String,
}

impl Upload {
    pub fn state(&self) -> State {
        self.plan.state()
    }

    fn gate(&mut self, scope: Scope, allowed: bool) -> bool {
        if scope != self.prepared.scope || !allowed {
            self.plan.cancel();
            return false;
        }
        true
    }

    pub fn next_part(&mut self, scope: Scope, allowed: bool) -> Option<PartView<'_>> {
        if !self.gate(scope, allowed) {
            return None;
        }
        let (ticket, part) = self.plan.next_part(scope, self.prepared.token)?;
        // The plan generates these positions from the very same immutable
        // length; still bound the range before exposing any byte.
        let range = usize::try_from(part.offset).ok().zip(
            part.offset
                .checked_add(part.length)
                .and_then(|end| usize::try_from(end).ok()),
        );
        let Some((start, end)) = range else {
            self.plan.cancel();
            return None;
        };
        let Some(bytes) = self.prepared.bytes.get(start..end) else {
            self.plan.cancel();
            return None;
        };
        Some(PartView {
            ticket,
            part,
            bytes,
        })
    }

    pub fn acknowledge(&mut self, scope: Scope, allowed: bool, ticket: Ticket, ack: Ack) -> bool {
        self.gate(scope, allowed)
            && self
                .plan
                .acknowledge(scope, self.prepared.token, ticket, ack)
    }

    pub fn cancel(&mut self) {
        self.plan.cancel();
    }

    /// Consume the uploaded metadata once. This does NOT authorize sendMedia.
    /// The caller needs a separate explicit message-send authorization and
    /// current peer/attachment permissions.
    pub fn take_uploaded(&mut self, scope: Scope, allowed: bool) -> Option<InputFileMetadata> {
        if !self.gate(scope, allowed) {
            return None;
        }
        let uploaded = self.plan.take_uploaded(scope, self.prepared.token)?;
        Some(InputFileMetadata {
            uploaded,
            name: self.prepared.name.clone(),
            md5_checksum: md5_hex(self.prepared.md5),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::upload_plan::PART_BYTES;
    fn scope() -> Scope {
        Scope {
            account: 1,
            generation: 1,
            peer: 5,
        }
    }
    // Deliberately fake digests: these tests exercise plumbing only, not
    // cryptography. Actual SHA-256 and MD5 must be tested at adapter integration.
    fn synthetic(bytes: &[u8]) -> Option<Digests> {
        let mut sha256 = [0; 32];
        sha256[0] = bytes[0];
        sha256[1] = *bytes.last().unwrap();
        Some(Digests {
            sha256,
            md5: [0xab; 16],
        })
    }
    fn text(size: usize) -> Prepared {
        Prepared::new(
            scope(),
            "safe.txt".into(),
            vec![b'a'; size],
            true,
            synthetic,
        )
        .unwrap()
    }
    #[test]
    fn rejects_invalid_names_lengths_and_payloads_before_digest() {
        for name in [
            "../safe.txt",
            "a.b.txt",
            "CON.txt",
            "com1.jpg",
            " a.txt",
            "a\u{202e}.txt",
            "a.exe",
        ] {
            assert!(Prepared::new(scope(), name.into(), vec![b'a'], true, |_| panic!()).is_none());
        }
        for bytes in [
            vec![],
            vec![0],
            vec![0xff],
            vec![b'a'; MAX_BYTES as usize + 1],
        ] {
            assert!(Prepared::new(scope(), "safe.txt".into(), bytes, true, |_| panic!()).is_none());
        }
        assert!(
            Prepared::new(scope(), "safe.png".into(), vec![b'a'], true, |_| panic!()).is_none()
        );
        assert!(
            Prepared::new(scope(), "safe.txt".into(), vec![b'a'], false, |_| panic!()).is_none()
        );
        assert!(Prepared::new(scope(), "safe.txt".into(), vec![b'a'], true, |_| None).is_none());
    }
    #[test]
    fn a_zeroizing_selection_remains_the_same_allocation_through_digest_and_parts() {
        let input = Zeroizing::new(vec![b'x'; PART_BYTES as usize + 1]);
        let address = input.as_ptr();
        let prepared = Prepared::from_selected_buffer(
            scope(),
            "x.txt".into(),
            input,
            || true,
            |bytes| {
                assert_eq!(bytes.as_ptr(), address);
                synthetic(bytes)
            },
        )
        .unwrap();
        assert_eq!(prepared.name(), "x.txt");
        assert_eq!(prepared.size(), PART_BYTES + 1);
        let mut upload = prepared.confirm(scope(), true, 11).unwrap();
        let part = upload.next_part(scope(), true).unwrap();
        assert_eq!(part.bytes.as_ptr(), address);
        let ticket = part.ticket;
        assert!(upload.acknowledge(scope(), true, ticket, Ack::Accepted));
        let part = upload.next_part(scope(), true).unwrap();
        assert_eq!(
            part.bytes.as_ptr(),
            address.wrapping_add(PART_BYTES as usize)
        );
        assert_eq!(part.bytes, b"x");
    }

    #[test]
    fn oversized_lease_mismatch_digest_failure_and_revocation_never_admit_a_selection() {
        for size in [0, MAX_BYTES as usize + 1] {
            assert!(
                Prepared::from_selected_buffer(
                    scope(),
                    "x.txt".into(),
                    Zeroizing::new(vec![b'x'; size]),
                    || true,
                    |_| panic!(),
                )
                .is_none()
            );
        }
        let buffered = || Zeroizing::new(vec![b'x']);
        let changed = Scope {
            generation: 2,
            ..scope()
        };
        let mut calls = 0;
        assert!(
            Prepared::from_selected_buffer(
                scope(),
                "x.txt".into(),
                buffered(),
                || {
                    calls += 1;
                    calls == 1
                },
                synthetic
            )
            .is_none()
        );
        assert_eq!(calls, 2);
        assert!(
            Prepared::from_selected_buffer(scope(), "x.txt".into(), buffered(), || true, |_| None)
                .is_none()
        );
        let prepared =
            Prepared::from_selected_buffer(scope(), "x.txt".into(), buffered(), || true, synthetic)
                .unwrap();
        assert!(prepared.confirm(changed, true, 11).is_none());
    }

    #[test]
    fn exact_parts_are_the_immutable_bytes_and_md5_descriptor_is_one_shot() {
        let mut bytes = vec![b'a'; PART_BYTES as usize + 1];
        bytes[PART_BYTES as usize] = b'z';
        let p = Prepared::new(scope(), "safe.txt".into(), bytes, true, synthetic).unwrap();
        assert_eq!(p.name(), "safe.txt");
        assert_eq!(p.size(), PART_BYTES + 1);
        let mut upload = p.confirm(scope(), true, 9).unwrap();
        let first = upload.next_part(scope(), true).unwrap();
        assert_eq!(first.part.offset, 0);
        assert!(first.bytes.iter().all(|b| *b == b'a'));
        assert_eq!(first.bytes.len(), PART_BYTES as usize);
        let ticket = first.ticket;
        assert!(upload.next_part(scope(), true).is_none());
        assert!(upload.acknowledge(scope(), true, ticket, Ack::Accepted));
        let tail = upload.next_part(scope(), true).unwrap();
        assert_eq!(tail.bytes, b"z");
        assert_eq!(tail.part.offset, PART_BYTES);
        let ticket = tail.ticket;
        assert!(upload.acknowledge(scope(), true, ticket, Ack::Accepted));
        let done = upload.take_uploaded(scope(), true).unwrap();
        assert_eq!(done.uploaded.stage.digest[..2], [b'a', b'z']);
        assert_eq!(done.uploaded.parts, 2);
        assert_eq!(done.name, "safe.txt");
        assert_eq!(done.md5_checksum, "ab".repeat(16));
        assert!(upload.take_uploaded(scope(), true).is_none());
    }
    #[test]
    fn wrong_generation_or_rights_loss_cancels_before_or_after_ack() {
        let wrong = Scope {
            generation: 2,
            ..scope()
        };
        assert!(text(1).confirm(wrong, true, 5).is_none());
        assert!(text(1).confirm(scope(), false, 5).is_none());
        let mut upload = text(1).confirm(scope(), true, 5).unwrap();
        let ticket = upload.next_part(scope(), true).unwrap().ticket;
        assert!(!upload.acknowledge(wrong, true, ticket, Ack::Accepted));
        assert_eq!(upload.state(), State::Cancelled);
        assert!(upload.next_part(scope(), true).is_none());
        let mut upload = text(1).confirm(scope(), true, 5).unwrap();
        let ticket = upload.next_part(scope(), true).unwrap().ticket;
        assert!(upload.acknowledge(scope(), true, ticket, Ack::Accepted));
        assert!(upload.take_uploaded(scope(), false).is_none());
        assert_eq!(upload.state(), State::Cancelled);
    }
    #[test]
    fn uncertainty_and_cancel_reject_late_ack() {
        let mut upload = text(1).confirm(scope(), true, 5).unwrap();
        let ticket = upload.next_part(scope(), true).unwrap().ticket;
        assert!(upload.acknowledge(scope(), true, ticket, Ack::Unknown));
        assert!(!upload.acknowledge(scope(), true, ticket, Ack::Accepted));
        assert!(upload.next_part(scope(), true).is_none());
        assert!(upload.take_uploaded(scope(), true).is_none());
        let mut upload = text(1).confirm(scope(), true, 6).unwrap();
        let ticket = upload.next_part(scope(), true).unwrap().ticket;
        upload.cancel();
        assert!(!upload.acknowledge(scope(), true, ticket, Ack::Accepted));
    }
}
