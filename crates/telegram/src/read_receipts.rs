// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-READ-TICKS-01: isolated outgoing-read watermark, without network or storage.
//!
//! The trusted adapter must verify the Telegram peer kind and account scope,
//! project dialog.read_outbox_max_id and the two outbox updates through its
//! existing ordered update/recovery path, and discard this state on logout,
//! account/generation changes, lost rights or HistoryReset. Invalidate before
//! applying any new history; a snapshot or event from the previous lifetime
//! must retain its old ticket. One instance per admitted peer, bounded by the
//! existing dialog cache. A missing field is not a zero watermark. This model
//! does not send ReadHistory, infer read status from the incoming watermark,
//! or claim that all members of a group have read anything.

use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_LIFETIME: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerKind {
    User,
    BasicGroup,
    Supergroup,
    Broadcast,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    account: u64,
    generation: u64,
    peer: i64,
    kind: PeerKind,
}

impl Key {
    pub fn new(account: u64, generation: u64, peer: i64, kind: PeerKind) -> Option<Self> {
        // Peer kind is supplied by the authoritative adapter. Signed Bot API
        // identifiers distinguish users, ordinary groups and channel spaces.
        let valid_peer = match kind {
            PeerKind::User => (1..=0xff_ffff_ffff).contains(&peer),
            PeerKind::BasicGroup => (-999_999_999_999..=-1).contains(&peer),
            PeerKind::Supergroup | PeerKind::Broadcast => {
                (-1_997_852_516_352..=-1_000_000_000_001).contains(&peer)
            }
        };
        (matches!(account, 1..=100) && generation != 0 && valid_peer).then_some(Self {
            account,
            generation,
            peer,
            kind,
        })
    }
}

/// A ticket is minted only by an admitted receipt state. Its unique lifetime
/// cannot be reused when the same peer is evicted or reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    key: Key,
    lifetime: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    DialogSnapshot,
    HistoryOutbox,
    ChannelOutbox,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Unknown,
    NotReached,
    Read,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Advanced,
    Unchanged,
    Rejected,
}

pub struct Receipt {
    ticket: Ticket,
    max: Option<i32>,
}

fn ticket(key: Key) -> Option<Ticket> {
    let lifetime = NEXT_LIFETIME
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .ok()?;
    Some(Ticket { key, lifetime })
}

impl Receipt {
    pub fn new(key: Key) -> Option<Self> {
        Some(Self {
            ticket: ticket(key)?,
            max: None,
        })
    }

    pub fn ticket(&self) -> Ticket {
        self.ticket
    }

    /// Apply only trusted ordered evidence. Zero is authoritative only for a
    /// dialog snapshot; an outbox update needs a positive message ID.
    pub fn observe(&mut self, ticket: Ticket, source: Source, max: i32) -> Change {
        let kind = self.ticket.key.kind;
        let allowed = match source {
            Source::DialogSnapshot => max >= 0,
            Source::HistoryOutbox => {
                max > 0 && matches!(kind, PeerKind::User | PeerKind::BasicGroup)
            }
            Source::ChannelOutbox => {
                max > 0 && matches!(kind, PeerKind::Supergroup | PeerKind::Broadcast)
            }
        };
        if self.ticket.lifetime == 0 || ticket != self.ticket || !allowed {
            return Change::Rejected;
        }
        if self.max.is_some_and(|previous| max <= previous) {
            return Change::Unchanged;
        }
        self.max = Some(max);
        Change::Advanced
    }

    /// Mark only a confirmed outgoing row in the same scope and peer. Pass
    /// false for scheduled, pending, incoming, non-admitted or protected
    /// rows, and whenever the real display policy denies a read tick. The
    /// adapter is responsible for Saved Messages and other special chats.
    pub fn mark(&self, key: Key, message: i32, eligible: bool) -> Mark {
        if self.ticket.lifetime == 0
            || key != self.ticket.key
            || !eligible
            || message <= 0
            || key.kind == PeerKind::Broadcast
        {
            return Mark::Unknown;
        }
        match self.max {
            Some(max) if message <= max => Mark::Read,
            Some(_) => Mark::NotReached,
            None => Mark::Unknown,
        }
    }

    /// Drop all evidence and retire outstanding admissions when access or
    /// authoritative peer kind changes. A zero lifetime permanently rejects
    /// observations if allocation is exhausted.
    pub fn revoke(&mut self) {
        self.max = None;
        self.ticket = ticket(self.ticket.key).unwrap_or(Ticket {
            key: self.ticket.key,
            lifetime: 0,
        });
    }

    /// Replace the state on history invalidation, never recycle its ticket.
    /// A failed lifetime allocation must lead the adapter to remove this
    /// instance, not retain evidence.
    pub fn invalidate(self) -> Option<Self> {
        Self::new(self.ticket.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(account: u64, generation: u64, peer: i64, kind: PeerKind) -> Key {
        Key::new(account, generation, peer, kind).unwrap()
    }

    #[test]
    fn unknown_and_explicit_zero_are_distinct() {
        let k = key(1, 1, 42, PeerKind::User);
        let mut r = Receipt::new(k).unwrap();
        assert_eq!(r.mark(k, 1, true), Mark::Unknown);
        let t = r.ticket();
        assert_eq!(r.observe(t, Source::HistoryOutbox, 0), Change::Rejected);
        assert_eq!(r.mark(k, 1, true), Mark::Unknown);
        assert_eq!(r.observe(t, Source::DialogSnapshot, 0), Change::Advanced);
        assert_eq!(r.mark(k, 1, true), Mark::NotReached);
    }

    #[test]
    fn monotonic_outbox_never_rewinds_on_old_snapshot() {
        let k = key(2, 1, 42, PeerKind::User);
        let mut r = Receipt::new(k).unwrap();
        let t = r.ticket();
        assert_eq!(r.observe(t, Source::HistoryOutbox, 20), Change::Advanced);
        assert_eq!(r.observe(t, Source::DialogSnapshot, 8), Change::Unchanged);
        assert_eq!(r.observe(t, Source::HistoryOutbox, 20), Change::Unchanged);
        assert_eq!(r.mark(k, 20, true), Mark::Read);
        assert_eq!(r.mark(k, 21, true), Mark::NotReached);
    }

    #[test]
    fn scope_peer_and_row_admission_are_required() {
        let k = key(2, 1, 42, PeerKind::User);
        let mut r = Receipt::new(k).unwrap();
        let t = r.ticket();
        r.observe(t, Source::HistoryOutbox, 10);
        for bad in [
            key(1, 1, 42, PeerKind::User),
            key(2, 2, 42, PeerKind::User),
            key(2, 1, 43, PeerKind::User),
        ] {
            assert_eq!(r.mark(bad, 1, true), Mark::Unknown);
            let mut other = Receipt::new(bad).unwrap();
            assert_eq!(
                other.observe(t, Source::HistoryOutbox, 10),
                Change::Rejected
            );
        }
        assert_eq!(r.mark(k, 1, false), Mark::Unknown);
        assert_eq!(r.mark(k, 0, true), Mark::Unknown);
        assert_eq!(r.mark(k, -1, true), Mark::Unknown);
    }

    #[test]
    fn history_reset_and_recreated_peer_reject_old_tickets() {
        let k = key(1, 3, 42, PeerKind::User);
        let mut r = Receipt::new(k).unwrap();
        let old = r.ticket();
        r.observe(old, Source::HistoryOutbox, 40);
        let mut r = r.invalidate().unwrap();
        assert_eq!(r.mark(k, 10, true), Mark::Unknown);
        assert_eq!(r.observe(old, Source::HistoryOutbox, 40), Change::Rejected);
        let current = r.ticket();
        r.observe(current, Source::DialogSnapshot, 5);
        assert_eq!(r.mark(k, 10, true), Mark::NotReached);
        let mut recreated = Receipt::new(k).unwrap();
        assert_eq!(
            recreated.observe(current, Source::DialogSnapshot, 5),
            Change::Rejected
        );
    }

    #[test]
    fn source_kind_is_not_interchangeable() {
        for (peer, kind, wrong, right) in [
            (
                -4,
                PeerKind::BasicGroup,
                Source::ChannelOutbox,
                Source::HistoryOutbox,
            ),
            (
                -1_000_000_000_004,
                PeerKind::Supergroup,
                Source::HistoryOutbox,
                Source::ChannelOutbox,
            ),
        ] {
            let k = key(1, 1, peer, kind);
            let mut r = Receipt::new(k).unwrap();
            let t = r.ticket();
            assert_eq!(r.observe(t, wrong, 9), Change::Rejected);
            assert_eq!(r.observe(t, right, 9), Change::Advanced);
            assert_eq!(r.mark(k, 9, true), Mark::Read);
        }
        let k = key(1, 1, -1_000_000_000_005, PeerKind::Broadcast);
        let mut r = Receipt::new(k).unwrap();
        let t = r.ticket();
        assert_eq!(r.observe(t, Source::ChannelOutbox, 9), Change::Advanced);
        assert_eq!(r.mark(k, 9, true), Mark::Unknown);
    }

    #[test]
    fn invalid_scope_peer_kind_and_negative_watermark_are_rejected() {
        for peer in [0, 0x100_0000_0000, i64::MAX] {
            assert!(Key::new(1, 1, peer, PeerKind::User).is_none());
        }
        assert!(Key::new(1, 1, 0xff_ffff_ffff, PeerKind::User).is_some());
        assert!(Key::new(1, 1, -999_999_999_999, PeerKind::BasicGroup).is_some());
        assert!(Key::new(1, 1, -1_000_000_000_000, PeerKind::BasicGroup).is_none());
        for peer in [-1_000_000_000_001, -1_997_852_516_352] {
            assert!(Key::new(1, 1, peer, PeerKind::Supergroup).is_some());
        }
        for peer in [-1_000_000_000_000, -1_997_852_516_353, i64::MIN] {
            assert!(Key::new(1, 1, peer, PeerKind::Supergroup).is_none());
        }
        assert!(Key::new(0, 1, 42, PeerKind::User).is_none());
        assert!(Key::new(101, 1, 42, PeerKind::User).is_none());
        assert!(Key::new(1, 0, 42, PeerKind::User).is_none());
        assert!(Key::new(1, 1, -42, PeerKind::User).is_none());
        assert!(Key::new(1, 1, 42, PeerKind::BasicGroup).is_none());
        assert!(Key::new(1, 1, -42, PeerKind::Supergroup).is_none());
        let k = key(1, 1, 42, PeerKind::User);
        let mut r = Receipt::new(k).unwrap();
        assert_eq!(
            r.observe(r.ticket(), Source::DialogSnapshot, -1),
            Change::Rejected
        );
    }
}
