// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-SEND-FILE-01: isolated small-file upload state, no IO, RPC or SendMedia.
//!
//! Adapter contract: use an explicitly selected regular file, stage immutable
//! bytes under the current account lease, check identity and content digest
//! before consent, and bind actual transmitted bytes to that immutable stage.
//! Do not re-open a path after consent. Never persist credentials or content
//! here. A missing ACK is terminal for this attempt; no automatic retry or
//! message dispatch. This deliberately does not implement large-file uploads.

use std::sync::atomic::{AtomicU64, Ordering};

pub const MAX_BYTES: u64 = 256 * 1024;
pub const PART_BYTES: u64 = 64 * 1024;
static NEXT_LIFETIME: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub account: u64,
    pub generation: u64,
    pub peer: i64,
}

impl Scope {
    fn valid(self) -> bool {
        (1..=100).contains(&self.account)
            && self.generation != 0
            && self.peer != 0
            && self.peer != i64::MIN
    }
}

/// Opaque identity of an immutable stage, not a path or a raw OS handle.
/// The adapter independently computes the SHA-256 digest and checks the
/// current handle/lease on each operation. File ID must be freshly generated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stage {
    pub identity: u64,
    pub bytes: u64,
    pub digest: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    pub index: i32,
    pub offset: u64,
    pub length: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    lifetime: u64,
    index: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ready,
    AwaitingAck,
    Uploaded,
    Cancelled,
    Failed,
    Uncertain,
    Consumed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ack {
    Accepted,
    Rejected,
    Unknown,
}

/// Not Clone: an explicit user confirmation produces one consumable grant.
/// Gate callers must still validate current chat permissions and protection.
pub struct Consent {
    scope: Scope,
    stage: Stage,
}

impl Consent {
    pub fn confirm(scope: Scope, stage: Stage, selected_and_confirmed: bool) -> Option<Self> {
        (selected_and_confirmed
            && scope.valid()
            && stage.identity != 0
            && (1..=MAX_BYTES).contains(&stage.bytes))
        .then_some(Self { scope, stage })
    }
}

/// Metadata for a completed upload, not a message-send authorization.
/// The adapter must supply the proper small-file checksum (MD5) from the
/// same immutable staged bytes, safe name, and separately verified consent
/// and current permissions before any eventual message submission.
#[derive(Debug, PartialEq, Eq)]
pub struct UploadedFile {
    pub file_id: i64,
    pub parts: i32,
    pub stage: Stage,
}

pub struct Plan {
    scope: Scope,
    stage: Stage,
    file_id: i64,
    lifetime: u64,
    parts: i32,
    next: i32,
    state: State,
}

impl Plan {
    pub fn begin(consent: Consent, file_id: i64) -> Option<Self> {
        if file_id == 0 {
            return None;
        }
        let lifetime = NEXT_LIFETIME
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .ok()?;
        let parts = i32::try_from(consent.stage.bytes.div_ceil(PART_BYTES)).ok()?;
        Some(Self {
            scope: consent.scope,
            stage: consent.stage,
            file_id,
            lifetime,
            parts,
            next: 0,
            state: State::Ready,
        })
    }

    pub fn state(&self) -> State {
        self.state
    }

    fn validate(&mut self, scope: Scope, stage: Stage) -> bool {
        if self.scope != scope || self.stage != stage {
            if matches!(
                self.state,
                State::Ready | State::AwaitingAck | State::Uploaded
            ) {
                self.state = State::Cancelled;
            }
            return false;
        }
        true
    }

    /// The caller checks scope/lease and immutable bytes just before sending
    /// exactly this length at this offset via upload.saveFilePart. Only one
    /// request may be outstanding. Ticket must travel with the response.
    pub fn next_part(&mut self, scope: Scope, stage: Stage) -> Option<(Ticket, Part)> {
        if !self.validate(scope, stage) || self.state != State::Ready || self.next >= self.parts {
            return None;
        }
        let offset = u64::try_from(self.next).ok()?.checked_mul(PART_BYTES)?;
        let length = self.stage.bytes.checked_sub(offset)?.min(PART_BYTES);
        if length == 0 {
            return None;
        }
        self.state = State::AwaitingAck;
        Some((
            Ticket {
                lifetime: self.lifetime,
                index: self.next,
            },
            Part {
                index: self.next,
                offset,
                length,
            },
        ))
    }

    pub fn acknowledge(&mut self, scope: Scope, stage: Stage, ticket: Ticket, ack: Ack) -> bool {
        if !self.validate(scope, stage)
            || self.state != State::AwaitingAck
            || ticket.lifetime != self.lifetime
            || ticket.index != self.next
        {
            return false;
        }
        self.state = match ack {
            Ack::Accepted => {
                self.next += 1;
                if self.next == self.parts {
                    State::Uploaded
                } else {
                    State::Ready
                }
            }
            Ack::Rejected => State::Failed,
            Ack::Unknown => State::Uncertain,
        };
        true
    }

    pub fn cancel(&mut self) {
        if matches!(
            self.state,
            State::Ready | State::AwaitingAck | State::Uploaded
        ) {
            self.state = State::Cancelled;
        }
    }

    pub fn take_uploaded(&mut self, scope: Scope, stage: Stage) -> Option<UploadedFile> {
        if !self.validate(scope, stage) || self.state != State::Uploaded {
            return None;
        }
        self.state = State::Consumed;
        Some(UploadedFile {
            file_id: self.file_id,
            parts: self.parts,
            stage,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scope() -> Scope {
        Scope {
            account: 1,
            generation: 1,
            peer: 5,
        }
    }
    fn stage(bytes: u64) -> Stage {
        Stage {
            identity: 7,
            bytes,
            digest: [3; 32],
        }
    }
    fn make(bytes: u64) -> Plan {
        Plan::begin(Consent::confirm(scope(), stage(bytes), true).unwrap(), 9).unwrap()
    }
    #[test]
    fn permission_limits_and_scope() {
        for bytes in [0, MAX_BYTES + 1, u64::MAX] {
            assert!(Consent::confirm(scope(), stage(bytes), true).is_none());
        }
        assert!(Consent::confirm(scope(), stage(1), false).is_none());
        assert!(
            Consent::confirm(
                Scope {
                    generation: 0,
                    ..scope()
                },
                stage(1),
                true
            )
            .is_none()
        );
        assert!(
            Consent::confirm(
                scope(),
                Stage {
                    identity: 0,
                    ..stage(1)
                },
                true
            )
            .is_none()
        );
        assert!(Plan::begin(Consent::confirm(scope(), stage(1), true).unwrap(), 0).is_none());
    }
    #[test]
    fn exact_parts_and_consumption() {
        for bytes in [1, PART_BYTES, PART_BYTES + 1, MAX_BYTES] {
            let mut p = make(bytes);
            let mut sum = 0;
            let mut index = 0;
            while let Some((t, part)) = p.next_part(scope(), stage(bytes)) {
                assert_eq!(part.offset, sum);
                assert_eq!(part.index, index);
                assert!(part.length > 0 && part.length <= PART_BYTES);
                assert!(p.next_part(scope(), stage(bytes)).is_none());
                assert!(p.take_uploaded(scope(), stage(bytes)).is_none());
                assert!(p.acknowledge(scope(), stage(bytes), t, Ack::Accepted));
                assert!(!p.acknowledge(scope(), stage(bytes), t, Ack::Accepted));
                sum += part.length;
                index += 1;
            }
            assert_eq!(sum, bytes);
            assert_eq!(p.take_uploaded(scope(), stage(bytes)).unwrap().parts, index);
            assert!(p.take_uploaded(scope(), stage(bytes)).is_none());
        }
    }
    #[test]
    fn uncertainty_and_rejection_are_terminal() {
        for ack in [Ack::Unknown, Ack::Rejected] {
            let mut p = make(1);
            let (t, _) = p.next_part(scope(), stage(1)).unwrap();
            assert!(p.acknowledge(scope(), stage(1), t, ack));
            assert!(p.next_part(scope(), stage(1)).is_none());
            assert!(p.take_uploaded(scope(), stage(1)).is_none());
            assert!(!p.acknowledge(scope(), stage(1), t, Ack::Accepted));
        }
    }
    #[test]
    fn cancellation_and_mutation_fence_late_ack() {
        let mut p = make(1);
        let (t, _) = p.next_part(scope(), stage(1)).unwrap();
        p.cancel();
        assert!(!p.acknowledge(scope(), stage(1), t, Ack::Accepted));
        let mut p = make(1);
        let (t, _) = p.next_part(scope(), stage(1)).unwrap();
        assert!(!p.acknowledge(
            scope(),
            Stage {
                digest: [8; 32],
                ..stage(1)
            },
            t,
            Ack::Accepted
        ));
        assert_eq!(p.state(), State::Cancelled);
        assert!(p.next_part(scope(), stage(1)).is_none());
    }
    #[test]
    fn wrong_generation_and_recreated_plan_never_accept_old_ticket() {
        let mut first = make(1);
        let (old, _) = first.next_part(scope(), stage(1)).unwrap();
        let mut second = make(1);
        let (current, _) = second.next_part(scope(), stage(1)).unwrap();
        assert!(!second.acknowledge(scope(), stage(1), old, Ack::Accepted));
        assert!(second.acknowledge(scope(), stage(1), current, Ack::Accepted));
        assert!(
            second
                .take_uploaded(
                    Scope {
                        generation: 2,
                        ..scope()
                    },
                    stage(1)
                )
                .is_none()
        );
        assert_eq!(second.state(), State::Cancelled);
    }
}
