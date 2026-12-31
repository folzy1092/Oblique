// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-READ-TICKS-02: scoped projection of authoritative TL outbox receipts.
//!
//! Register this as a child of read_receipts. The worker must capture a ticket
//! before issuing a snapshot request or admitting an ordered update to a queue.
//! Never reconstruct a ticket from a delayed response. No RPC, read command,
//! queue, storage, or display policy is implemented here.

use grammers_client::tl::{enums as e, types as t};

use crate::{GroupInfo, GroupKind, MessageId, PeerId, Scope};

use super::{Change, Key, Mark, PeerKind, Receipt, Source, Ticket};

/// This is authoritative peer metadata, never guessed from signed IDs.
/// User must explicitly exclude Saved Messages and other special chats.
#[derive(Clone, Copy)]
pub(crate) enum Eligibility<'a> {
    User { ordinary: bool },
    Group(&'a GroupInfo),
}

impl Eligibility<'_> {
    fn kind(self) -> Option<PeerKind> {
        match self {
            Self::User { ordinary: true } => Some(PeerKind::User),
            Self::Group(GroupInfo::Active(g))
                if !g.protected && !g.community && g.role.is_some() =>
            {
                match g.kind {
                    GroupKind::Group => Some(PeerKind::BasicGroup),
                    GroupKind::Supergroup => Some(PeerKind::Supergroup),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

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
        eligibility: Eligibility<'_>,
        ticket: Ticket,
    ) -> Option<Self> {
        let kind = eligibility.kind()?;
        if ticket.lifetime == 0 {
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
        current: Eligibility<'_>,
    ) -> Change {
        // Rights and peer-kind transitions must invalidate pending admissions,
        // even if access is restored before a queued response returns.
        if current.kind() != Some(self.key.kind) {
            if receipt.ticket() == self.ticket {
                receipt.revoke();
            }
            return Change::Rejected;
        }
        if !self.accepts_peer(raw) {
            return Change::Rejected;
        }
        receipt.observe(self.ticket, source, max.0)
    }

    /// Invoke on every authoritative metadata/rights change, even if no
    /// receipt update is pending. Never restore old state after a denial.
    pub(crate) fn revalidate(&self, receipt: &mut Receipt, current: Eligibility<'_>) {
        if current.kind() != Some(self.key.kind) && receipt.ticket() == self.ticket {
            receipt.revoke();
        }
    }

    /// Take only Dialog.read_outbox_max_id. Inbound read counts or absent
    /// snapshots are not evidence of outgoing reads.
    pub(crate) fn snapshot(
        &self,
        receipt: &mut Receipt,
        raw: &t::Dialog,
        current: Eligibility<'_>,
    ) -> Change {
        if !self.accepts_peer(&raw.peer) {
            return Change::Rejected;
        }
        if raw.view_forum_as_messages {
            if receipt.ticket() == self.ticket {
                receipt.revoke();
            }
            return Change::Rejected;
        }
        self.apply(
            receipt,
            &raw.peer,
            Source::DialogSnapshot,
            MessageId(raw.read_outbox_max_id),
            current,
        )
    }

    /// Display only an ordinary outgoing row. Topic-scoped rows never
    /// consume the dialog-wide watermark, even during metadata transitions.
    pub(crate) fn mark(
        &self,
        receipt: &Receipt,
        message: MessageId,
        current: Eligibility<'_>,
        eligible: bool,
        topic_scoped: bool,
    ) -> Mark {
        if receipt.ticket() != self.ticket || current.kind() != Some(self.key.kind) {
            return Mark::Unknown;
        }
        receipt.mark(self.key, message.0, eligible && !topic_scoped)
    }

    /// Only call from the existing ordered and validated update path.
    /// None means an unrelated update, not an accepted zero watermark.
    pub(crate) fn update(
        &self,
        receipt: &mut Receipt,
        raw: &e::Update,
        current: Eligibility<'_>,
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
        Some(self.apply(receipt, &peer, source, MessageId(max), current))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccountId, GroupDetails, GroupRole};

    const USER: Eligibility<'static> = Eligibility::User { ordinary: true };
    const DENIED: Eligibility<'static> = Eligibility::User { ordinary: false };

    fn group(kind: GroupKind) -> GroupInfo {
        GroupInfo::Active(GroupDetails {
            kind,
            members: Some(5),
            role: Some(GroupRole::Member),
            protected: false,
            admin: Box::new([]),
            personal: None,
            defaults: None,
            community: false,
        })
    }

    fn dialog(peer: e::Peer, inbox: i32, outbox: i32) -> t::Dialog {
        t::Dialog {
            pinned: false,
            unread_mark: false,
            view_forum_as_messages: false,
            peer,
            top_message: 99,
            read_inbox_max_id: inbox,
            read_outbox_max_id: outbox,
            unread_count: 0,
            unread_mentions_count: 0,
            unread_reactions_count: 0,
            unread_poll_votes_count: 0,
            notify_settings: t::PeerNotifySettings {
                show_previews: None,
                silent: None,
                mute_until: None,
                ios_sound: None,
                android_sound: None,
                other_sound: None,
                stories_muted: None,
                stories_hide_sender: None,
                stories_ios_sound: None,
                stories_android_sound: None,
                stories_other_sound: None,
            }
            .into(),
            pts: None,
            draft: None,
            folder_id: None,
            ttl_period: None,
        }
    }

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
        let a = Admission::new(scope(1), PeerId(42), USER, r.ticket()).unwrap();
        assert_eq!(
            a.update(&mut r, &history(43, 9), USER),
            Some(Change::Rejected)
        );
        assert_eq!(
            a.update(&mut r, &history(42, 0), USER),
            Some(Change::Rejected)
        );
        assert_eq!(r.mark(k, 1, true), Mark::Unknown);
        assert_eq!(
            a.update(&mut r, &history(42, 9), USER),
            Some(Change::Advanced)
        );
        assert_eq!(r.mark(k, 9, true), Mark::Read);
        assert_eq!(
            a.update(&mut r, &history(42, 8), USER),
            Some(Change::Unchanged)
        );
    }

    #[test]
    fn channel_id_is_validated_through_existing_peer_helper() {
        let peer = PeerId(-1_000_000_000_004);
        let k = Key::new(1, 1, peer.0, PeerKind::Supergroup).unwrap();
        let mut r = Receipt::new(k).unwrap();
        let g = group(GroupKind::Supergroup);
        let eligible = Eligibility::Group(&g);
        let a = Admission::new(scope(1), peer, eligible, r.ticket()).unwrap();
        assert_eq!(
            a.update(&mut r, &channel(i64::MIN, 9), eligible),
            Some(Change::Rejected)
        );
        assert_eq!(
            a.update(&mut r, &channel(5, 9), eligible),
            Some(Change::Rejected)
        );
        assert_eq!(
            a.update(&mut r, &channel(4, 9), eligible),
            Some(Change::Advanced)
        );
        assert_eq!(r.mark(k, 9, true), Mark::Read);
    }

    #[test]
    fn captured_admission_cannot_be_reused_after_reset() {
        let k = Key::new(1, 1, 42, PeerKind::User).unwrap();
        let r = Receipt::new(k).unwrap();
        let a = Admission::new(scope(1), PeerId(42), USER, r.ticket()).unwrap();
        assert!(Admission::new(scope(2), PeerId(42), USER, r.ticket()).is_none());
        assert!(Admission::new(scope(1), PeerId(42), DENIED, r.ticket()).is_none());
        let mut recreated = r.invalidate().unwrap();
        assert_eq!(
            a.update(&mut recreated, &history(42, 20), USER),
            Some(Change::Rejected)
        );
        assert_eq!(recreated.mark(k, 1, true), Mark::Unknown);
    }

    #[test]
    fn snapshot_zero_is_distinct_from_unknown_and_negative() {
        let k = Key::new(1, 1, 42, PeerKind::User).unwrap();
        let mut r = Receipt::new(k).unwrap();
        let a = Admission::new(scope(1), PeerId(42), USER, r.ticket()).unwrap();
        let raw: e::Peer = t::PeerUser { user_id: 42 }.into();
        assert_eq!(
            a.snapshot(&mut r, &dialog(raw.clone(), 99, -1), USER),
            Change::Rejected
        );
        assert_eq!(r.mark(k, 1, true), Mark::Unknown);
        assert_eq!(
            a.snapshot(&mut r, &dialog(raw, 99, 0), USER),
            Change::Advanced
        );
        assert_eq!(r.mark(k, 1, true), Mark::NotReached);
    }

    #[test]
    fn broadcast_never_admitted() {
        let peer = PeerId(-1_000_000_000_004);
        let k = Key::new(1, 1, peer.0, PeerKind::Supergroup).unwrap();
        let r = Receipt::new(k).unwrap();
        for kind in [
            GroupKind::Broadcast,
            GroupKind::Forum,
            GroupKind::Community,
            GroupKind::Gigagroup,
        ] {
            let g = group(kind);
            assert!(Admission::new(scope(1), peer, Eligibility::Group(&g), r.ticket()).is_none());
        }
    }
    #[test]
    fn protected_and_unknown_groups_are_denied() {
        let peer = PeerId(-1_000_000_000_004);
        let k = Key::new(1, 1, peer.0, PeerKind::Supergroup).unwrap();
        let r = Receipt::new(k).unwrap();
        let mut protected = group(GroupKind::Supergroup);
        if let GroupInfo::Active(g) = &mut protected {
            g.protected = true;
        }
        for g in [
            protected,
            GroupInfo::Partial,
            GroupInfo::Unavailable,
            GroupInfo::Left,
            GroupInfo::Inactive,
            GroupInfo::Migrated,
        ] {
            assert!(Admission::new(scope(1), peer, Eligibility::Group(&g), r.ticket()).is_none());
        }
    }

    #[test]
    fn forum_and_rights_transition_retires_group_watermark_and_old_ticket() {
        let peer = PeerId(-1_000_000_000_004);
        let k = Key::new(1, 1, peer.0, PeerKind::Supergroup).unwrap();
        let mut r = Receipt::new(k).unwrap();
        let ordinary = group(GroupKind::Supergroup);
        let allowed = Eligibility::Group(&ordinary);
        let forum = group(GroupKind::Forum);
        let a = Admission::new(scope(1), peer, allowed, r.ticket()).unwrap();
        assert_eq!(
            a.update(&mut r, &channel(4, 9), allowed),
            Some(Change::Advanced)
        );
        assert_eq!(a.mark(&r, MessageId(9), allowed, true, true), Mark::Unknown);
        assert_eq!(
            a.mark(&r, MessageId(9), Eligibility::Group(&forum), true, false),
            Mark::Unknown
        );
        a.revalidate(&mut r, Eligibility::Group(&forum));
        assert_eq!(r.mark(k, 9, true), Mark::Unknown);
        assert!(Admission::new(scope(1), peer, Eligibility::Group(&forum), r.ticket()).is_none());
        assert_eq!(
            a.update(&mut r, &channel(4, 12), allowed),
            Some(Change::Rejected)
        );
        let next = Admission::new(scope(1), peer, allowed, r.ticket()).unwrap();
        let discussion: e::Update = t::UpdateReadChannelDiscussionOutbox {
            channel_id: 4,
            top_msg_id: 1,
            read_max_id: 20,
        }
        .into();
        assert_eq!(next.update(&mut r, &discussion, allowed), None);
        let mut d = dialog(t::PeerChannel { channel_id: 4 }.into(), 99, 20);
        d.view_forum_as_messages = true;
        assert_eq!(next.snapshot(&mut r, &d, allowed), Change::Rejected);
        assert_eq!(r.mark(k, 9, true), Mark::Unknown);
        assert_eq!(
            next.update(&mut r, &channel(4, 30), allowed),
            Some(Change::Rejected)
        );
    }
}
