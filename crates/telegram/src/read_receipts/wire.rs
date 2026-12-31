// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-READ-TICKS-02: scoped projection of authoritative TL outbox receipts.
//!
//! Register this as a child of read_receipts. The worker must capture a ticket
//! before issuing a snapshot request or admitting an ordered update to a queue.
//! Never reconstruct a ticket from a delayed response. No RPC, read command,
//! queue, storage, or display policy is implemented here.

use grammers_client::tl::{enums as e, types as t};

use crate::{MessageId, PeerId, Scope};

use super::{Change, Key, PeerKind, Receipt, Source, Ticket};

pub(crate) struct Admission {
    key: Key,
    ticket: Ticket,
}

impl Admission {
    /// The caller confirms the current rights and actual peer kind. Do not
    /// admit Saved Messages, broadcasts or otherwise ineligible peers.
    pub(crate) fn new(
        scope: Scope,
        peer: PeerId,
        kind: PeerKind,
        ticket: Ticket,
        allowed: bool,
    ) -> Option<Self> {
        if !allowed || kind == PeerKind::Broadcast {
            return None;
        }
        let key = Key::new(scope.account.0, scope.generation, peer.0, kind)?;
        (ticket.key == key).then_some(Self { key, ticket })
    }

    fn accepts_peer(&self, raw: &e::Peer) -> bool {
        let kind_matches = matches!(
            (self.key.kind, raw),
            (PeerKind::User, e::Peer::User(_))
                | (PeerKind::BasicGroup, e::Peer::Chat(_))
                | (PeerKind::Supergroup, e::Peer::Channel(_))
        );
        kind_matches && crate::chats::peer_id(raw) == Ok(PeerId(self.key.peer))
    }

    fn apply(
        &self,
        receipt: &mut Receipt,
        raw: &e::Peer,
        source: Source,
        max: MessageId,
        still_allowed: bool,
    ) -> Change {
        if !still_allowed || !self.accepts_peer(raw) {
            return Change::Rejected;
        }
        receipt.observe(self.ticket, source, max.0)
    }

    /// Take only Dialog.read_outbox_max_id. Inbound read counts or absent
    /// snapshots are not evidence of outgoing reads.
    pub(crate) fn snapshot(
        &self,
        receipt: &mut Receipt,
        raw: &t::Dialog,
        still_allowed: bool,
    ) -> Change {
        self.apply(
            receipt,
            &raw.peer,
            Source::DialogSnapshot,
            MessageId(raw.read_outbox_max_id),
            still_allowed,
        )
    }

    /// Only call from the existing ordered and validated update path.
    /// None means an unrelated update, not an accepted zero watermark.
    pub(crate) fn update(
        &self,
        receipt: &mut Receipt,
        raw: &e::Update,
        still_allowed: bool,
    ) -> Option<Change> {
        let (peer, source, max) = match raw {
            e::Update::ReadHistoryOutbox(u) => (u.peer.clone(), Source::HistoryOutbox, u.max_id),
            e::Update::ReadChannelOutbox(u) => (
                t::PeerChannel {
                    channel_id: u.channel_id,
                }
                .into(),
                Source::ChannelOutbox,
                u.max_id,
            ),
            _ => return None,
        };
        Some(self.apply(receipt, &peer, source, MessageId(max), still_allowed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AccountId;
    use crate::read_receipts::Mark;

    fn scope(generation: u64) -> Scope {
        Scope {
            account: AccountId(1),
            generation,
        }
    }

    fn history(peer: i64, max_id: i32) -> e::Update {
        t::UpdateReadHistoryOutbox {
            peer: t::PeerUser { user_id: peer }.into(),
            max_id,
            pts: 1,
            pts_count: 1,
        }
        .into()
    }

    fn channel(channel_id: i64, max_id: i32) -> e::Update {
        t::UpdateReadChannelOutbox { channel_id, max_id }.into()
    }

    #[test]
    fn actual_history_update_is_scoped_and_positive() {
        let k = Key::new(1, 1, 42, PeerKind::User).unwrap();
        let mut r = Receipt::new(k).unwrap();
        let a = Admission::new(scope(1), PeerId(42), PeerKind::User, r.ticket(), true).unwrap();
        assert_eq!(
            a.update(&mut r, &history(43, 9), true),
            Some(Change::Rejected)
        );
        assert_eq!(
            a.update(&mut r, &history(42, 0), true),
            Some(Change::Rejected)
        );
        assert_eq!(
            a.update(&mut r, &history(42, 9), false),
            Some(Change::Rejected)
        );
        assert_eq!(r.mark(k, 1, true), Mark::Unknown);
        assert_eq!(
            a.update(&mut r, &history(42, 9), true),
            Some(Change::Advanced)
        );
        assert_eq!(r.mark(k, 9, true), Mark::Read);
        assert_eq!(
            a.update(&mut r, &history(42, 8), true),
            Some(Change::Unchanged)
        );
    }

    #[test]
    fn channel_id_is_validated_through_existing_peer_helper() {
        let peer = PeerId(-1_000_000_000_004);
        let k = Key::new(1, 1, peer.0, PeerKind::Supergroup).unwrap();
        let mut r = Receipt::new(k).unwrap();
        let a = Admission::new(scope(1), peer, PeerKind::Supergroup, r.ticket(), true).unwrap();
        assert_eq!(
            a.update(&mut r, &channel(i64::MIN, 9), true),
            Some(Change::Rejected)
        );
        assert_eq!(
            a.update(&mut r, &channel(5, 9), true),
            Some(Change::Rejected)
        );
        assert_eq!(
            a.update(&mut r, &channel(4, 9), true),
            Some(Change::Advanced)
        );
        assert_eq!(r.mark(k, 9, true), Mark::Read);
    }

    #[test]
    fn captured_admission_cannot_be_reused_after_reset() {
        let k = Key::new(1, 1, 42, PeerKind::User).unwrap();
        let r = Receipt::new(k).unwrap();
        let a = Admission::new(scope(1), PeerId(42), PeerKind::User, r.ticket(), true).unwrap();
        assert!(Admission::new(scope(2), PeerId(42), PeerKind::User, r.ticket(), true).is_none());
        assert!(Admission::new(scope(1), PeerId(42), PeerKind::User, r.ticket(), false).is_none());
        let mut recreated = r.invalidate().unwrap();
        assert_eq!(
            a.update(&mut recreated, &history(42, 20), true),
            Some(Change::Rejected)
        );
        assert_eq!(recreated.mark(k, 1, true), Mark::Unknown);
    }

    #[test]
    fn snapshot_zero_is_distinct_from_unknown_and_negative() {
        let k = Key::new(1, 1, 42, PeerKind::User).unwrap();
        let mut r = Receipt::new(k).unwrap();
        let a = Admission::new(scope(1), PeerId(42), PeerKind::User, r.ticket(), true).unwrap();
        let raw = t::PeerUser { user_id: 42 }.into();
        assert_eq!(
            a.apply(&mut r, &raw, Source::DialogSnapshot, MessageId(-1), true),
            Change::Rejected
        );
        assert_eq!(r.mark(k, 1, true), Mark::Unknown);
        assert_eq!(
            a.apply(&mut r, &raw, Source::DialogSnapshot, MessageId(0), true),
            Change::Advanced
        );
        assert_eq!(r.mark(k, 1, true), Mark::NotReached);
    }

    #[test]
    fn broadcast_never_admitted() {
        let peer = PeerId(-1_000_000_000_004);
        let k = Key::new(1, 1, peer.0, PeerKind::Broadcast).unwrap();
        let r = Receipt::new(k).unwrap();
        assert!(Admission::new(scope(1), peer, PeerKind::Broadcast, r.ticket(), true).is_none());
    }
}
