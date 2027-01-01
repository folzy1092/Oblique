// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-QUOTE-SEND-01: isolated authoritative preflight for an ordinary
//! one-to-one quote. The pure proof adapter has no side effects; the narrow
//! read lane obtains fresh full-rights -> exact row -> fresh full-rights
//! from the ordered worker's authenticated Wire, never learning peers or
//! marking history. The caller still fences the immediate send.

use super::{Context, Error, Request, Selection, guard::Guard, wire};
use crate::wire::{CheckedReadError, Wire};
use crate::{
    Failure, Kind, Message, MessageId, PeerId, actions, chats, content::Restriction, entities,
};
use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::types::{PeerId as TelegramPeer, PeerRef};
use std::{sync::Weak, time::Duration};
use zeroize::Zeroize;

const MAX_PEERS: usize = 10_000;

/// The worker supplies its actual current scope, session owner, weak
/// explicit composer intent and ordered update/recovery gate. A visible
/// local row or an earlier permission fact never provides admission alone.
#[derive(Clone, Copy)]
pub struct Live<'a> {
    pub context: Context,
    pub owner: i64,
    pub ticket: &'a Weak<()>,
    pub ordered: bool,
}

fn local_error(error: Error) -> Failure {
    match error {
        Error::Unauthorized => Failure::Denied,
        Error::Stale => Failure::Stale,
        Error::Unsupported => Failure::Unsupported,
        Error::InvalidRange | Error::TooLong => Failure::Input,
    }
}

/// A short-lived borrowed preflight. It is not a persisted outbox item and
/// does not keep a strong lease alive. On retry the future worker must
/// reconstruct authorization from a fresh explicitly approved binding;
/// never silently downgrade an invalid quote to a plain reply.
pub struct Preflight<'a> {
    selection: &'a Selection,
    expected: &'a Message,
    initial: Live<'a>,
}

impl<'a> Preflight<'a> {
    pub fn new(
        selection: &'a Selection,
        expected: &'a Message,
        live: Live<'a>,
    ) -> Result<Self, Failure> {
        if TelegramPeer::user(live.owner).is_none()
            || TelegramPeer::user(live.context.peer.0).is_none()
            || live.context.peer.0 == live.owner
            || !live.ordered
            || live.ticket.strong_count() == 0
        {
            return Err(Failure::Stale);
        }
        selection
            .revalidate(live.context, expected)
            .map_err(local_error)?;
        Ok(Self {
            selection,
            expected,
            initial: live,
        })
    }

    fn active(&self, current: Live<'_>) -> Result<(), Failure> {
        if current.context != self.initial.context
            || current.owner != self.initial.owner
            || !current.ordered
            || !current.ticket.ptr_eq(self.initial.ticket)
            || current.ticket.strong_count() == 0
        {
            return Err(Failure::Stale);
        }
        self.selection
            .revalidate(current.context, self.expected)
            .map_err(local_error)?;
        Ok(())
    }

    /// The caller resolves the verified direct peer first. This request is
    /// read-only and carries one exact ordinary message ID, never a search.
    pub fn row_request(&self, current: Live<'_>) -> Result<f::messages::GetMessages, Failure> {
        self.active(current)?;
        Ok(f::messages::GetMessages {
            id: vec![
                t::InputMessageId {
                    id: self.expected.id.0,
                }
                .into(),
            ],
        })
    }

    /// The caller is responsible for obtaining these typed responses from
    /// this exact authenticated session, in order, within its bounded budget.
    /// No arbitrary raw/transport error is transformed into an access proof.
    /// Return the typed reply only for immediate use behind a final worker
    /// gate. Never log the returned TL object: it owns selected quote text.
    pub fn verify(
        &self,
        current: Live<'_>,
        before: &e::users::UserFull,
        rows: &e::messages::Messages,
        after: &e::users::UserFull,
    ) -> Result<e::InputReplyTo, Failure> {
        self.active(current)?;
        direct_rights(before, current.context.peer)?;
        exact_row(rows, self.expected, current.owner)?;
        direct_rights(after, current.context.peer)?;
        self.active(current)?;
        wire::reply(self.selection, current.context, self.expected).map_err(local_error)
    }
}

/// Mirrors the strict ordinary direct policy of documents::check_direct,
/// without granting cache authority or learning a full user from a response.
/// Wrong or ambiguous identities are unknown, not proof of a peer-wide refusal.
fn direct_rights(response: &e::users::UserFull, peer: PeerId) -> Result<(), Failure> {
    let e::users::UserFull::Full(full) = response;
    let e::UserFull::Full(info) = &full.full_user;
    if info.id != peer.0 || full.users.len().saturating_add(full.chats.len()) > MAX_PEERS {
        return Err(Failure::Unconfirmed);
    }
    let mut matched = full.users.iter().filter(|u| u.id() == peer.0);
    let Some(e::User::User(user)) = matched.next() else {
        return Err(Failure::Unconfirmed);
    };
    if matched.next().is_some() {
        return Err(Failure::Unconfirmed);
    }
    direct_user(user)?;
    let e::PeerSettings::Settings(settings) = &info.settings;
    if info.blocked
        || info.bot_info.is_some()
        || info.contact_require_premium
        || info.noforwards_my_enabled
        || info.noforwards_peer_enabled
        || info.ttl_period.is_some()
        || info.send_paid_messages_stars.is_some()
        || settings.charge_paid_message_stars.is_some()
    {
        return Err(Failure::Denied);
    }
    Ok(())
}

fn direct_user(user: &t::User) -> Result<(), Failure> {
    if user.min {
        return Err(Failure::Unconfirmed);
    }
    if user.is_self
        || user.bot
        || user.deleted
        || user.restricted
        || user.restriction_reason.is_some()
        || user.contact_require_premium
        || user.send_paid_messages_stars.is_some()
    {
        return Err(Failure::Denied);
    }
    Ok(())
}

fn raw_direct(
    response: &e::messages::Messages,
    peer: PeerId,
    id: MessageId,
    owner: i64,
) -> Result<&t::Message, Failure> {
    let e::messages::Messages::Messages(batch) = response else {
        return Err(Failure::Unconfirmed);
    };
    if batch
        .users
        .len()
        .saturating_add(batch.chats.len())
        .saturating_add(batch.topics.len())
        > MAX_PEERS
    {
        return Err(Failure::Unconfirmed);
    }
    // A row response can itself carry a newer contradictory account fact.
    // Do not ignore it simply because a full response looked open.
    let mut matching = batch.users.iter().filter(|u| u.id() == peer.0);
    if let Some(user) = matching.next() {
        if matching.next().is_some() {
            return Err(Failure::Unconfirmed);
        }
        let e::User::User(user) = user else {
            return Err(Failure::Unconfirmed);
        };
        direct_user(user)?;
    }
    let [raw] = batch.messages.as_slice() else {
        return Err(Failure::Unconfirmed);
    };
    let (raw_peer, raw_id) = chats::row_key(raw);
    if raw_id != id.0 || !matches!(raw_peer, Some(e::Peer::User(user)) if user.user_id == peer.0) {
        return Err(Failure::Unconfirmed);
    }
    let e::Message::Message(row) = raw else {
        return Err(Failure::Changed);
    };
    if Restriction::of(row).any()
        || row.entities.as_ref().is_some_and(|entities| {
            entities
                .iter()
                .any(|e| matches!(e, e::MessageEntity::Spoiler(_)))
        })
    {
        return Err(Failure::Denied);
    }
    let sender = if row.out { owner } else { peer.0 };
    if row
        .from_id
        .as_ref()
        .is_some_and(|peer| !matches!(peer, e::Peer::User(user) if user.user_id == sender))
        || row.from_scheduled
        || row.offline
        || row.media_unread
        || row.report_delivery_until_date.is_some()
        || row.date <= 0
        || !actions::text_kind(row).ordinary()
    {
        return Err(Failure::Changed);
    }
    Ok(row)
}

fn exact_row(
    response: &e::messages::Messages,
    expected: &Message,
    owner: i64,
) -> Result<(), Failure> {
    let row = raw_direct(response, expected.peer, expected.id, owner)?;
    if row.date != expected.date
        || row.out != expected.outgoing
        || (row.edit_date.is_some() && !row.edit_hide) != expected.edited
        || row.message != expected.text
        || actions::text_kind(row) != expected.text_kind
        || !expected.text_kind.ordinary()
        || !matches!(expected.extra.kind, Kind::Text)
        || entities::marks(&row.message, row.entities.as_ref()) != expected.extra.marks
    {
        return Err(Failure::Changed);
    }
    Ok(())
}

/// A fresh exact quote prepared for the immediately following ordered send.
/// Drop clears its copied quote if dispatch is cancelled. Never serialize it.
pub(crate) struct Prepared {
    peer: PeerId,
    id: MessageId,
    reference: PeerRef,
    guard: Guard,
    reply: Option<e::InputReplyTo>,
}

impl Prepared {
    pub(crate) fn guard(&self) -> Guard {
        self.guard
    }
    pub(crate) fn into_reply(
        mut self,
        peer: PeerId,
        id: MessageId,
        guard: Guard,
    ) -> Result<(PeerRef, e::InputReplyTo), Failure> {
        if self.peer != peer
            || self.id != id
            || self.guard != guard
            || self.reference.id.bot_api_dialog_id() != Some(peer.0)
        {
            return Err(Failure::Changed);
        }
        Ok((self.reference, self.reply.take().ok_or(Failure::State)?))
    }
}
impl Drop for Prepared {
    fn drop(&mut self) {
        if let Some(e::InputReplyTo::Message(reply)) = &mut self.reply
            && let Some(text) = &mut reply.quote_text
        {
            text.zeroize();
        }
    }
}

struct ReadSet {
    reference: PeerRef,
    before: e::users::UserFull,
    rows: e::messages::Messages,
    after: e::users::UserFull,
}

fn read_error(error: CheckedReadError) -> Failure {
    match error {
        CheckedReadError::Transport(error) => error,
        CheckedReadError::Payload(Failure::Unsupported) => Failure::Unsupported,
        CheckedReadError::Payload(_) => Failure::Unconfirmed,
    }
}

/// Only an independently harmless packet may wait behind the send.
pub(crate) fn queued(
    packet: &grammers_session::updates::UpdatesLike,
    peer: PeerId,
    id: MessageId,
) -> Result<(), Failure> {
    use grammers_session::updates::UpdatesLike;
    let items = match packet {
        UpdatesLike::Updates(e::Updates::UpdateShort(short)) => std::slice::from_ref(&short.update),
        // A sequenced batch may indicate a gap; peer records can change
        // access independently of the visible update list.
        UpdatesLike::Updates(e::Updates::Updates(batch))
            if batch.seq == 0
                && batch.users.is_empty()
                && batch.chats.is_empty()
                && batch.updates.len() <= 16 =>
        {
            &batch.updates
        }
        _ => return Err(Failure::Stale),
    };
    for update in items {
        match update {
            e::Update::UserStatus(_) => (), // presence alone cannot change the quote
            e::Update::DeleteMessages(m)
                if m.messages.len() <= 10_000 && m.messages.contains(&id.0) =>
            {
                return Err(Failure::Changed);
            }
            e::Update::EditMessage(m)
                if matches!(chats::row_key(&m.message),
                (Some(e::Peer::User(user)), n) if user.user_id == peer.0 && n == id.0) =>
            {
                return Err(Failure::Changed);
            }
            e::Update::PeerBlocked(m)
                if m.blocked
                    && matches!(&m.peer_id,
                e::Peer::User(user) if user.user_id == peer.0) =>
            {
                return Err(Failure::Denied);
            }
            // Unknown rights, update continuity or account state: let the
            // actor apply it first. Never promote it into a proof of access.
            _ => return Err(Failure::Stale),
        }
    }
    Ok(())
}

fn active(wire: &Wire, owner: i64, ticket: Option<&Weak<()>>) -> Result<(), Failure> {
    if wire.session.owner()? != Some(owner)
        || ticket.is_some_and(|ticket| ticket.strong_count() == 0)
    {
        return Err(Failure::Stale);
    }
    Ok(())
}

async fn reads(
    wire: &Wire,
    peer: PeerId,
    id: MessageId,
    owner: i64,
    ticket: Option<&Weak<()>>,
) -> Result<ReadSet, Failure> {
    if TelegramPeer::user(peer.0).is_none()
        || TelegramPeer::user(owner).is_none()
        || peer.0 == owner
        || id.0 <= 0
    {
        return Err(Failure::Denied);
    }
    active(wire, owner, ticket)?;
    wire.within(Duration::from_secs(12), async {
        let reference = chats::resolve(wire, peer).await?;
        active(wire, owner, ticket)?;
        if reference.id.bot_api_dialog_id() != Some(peer.0) {
            return Err(Failure::Unconfirmed);
        }
        let request = f::users::GetFullUser {
            id: reference.into(),
        };
        let before = wire
            .checked_read_origin(&request)
            .await
            .map_err(read_error)?;
        active(wire, owner, ticket)?;
        direct_rights(&before, peer)?;
        let rows = wire
            .checked_read_origin(&f::messages::GetMessages {
                id: vec![t::InputMessageId { id: id.0 }.into()],
            })
            .await
            .map_err(read_error)?;
        active(wire, owner, ticket)?;
        raw_direct(&rows, peer, id, owner)?;
        let after = wire
            .checked_read_origin(&request)
            .await
            .map_err(read_error)?;
        active(wire, owner, ticket)?;
        direct_rights(&after, peer)?;
        Ok(ReadSet {
            reference,
            before,
            rows,
            after,
        })
    })
    .await
}

/// Initial explicit quote: raw exact source is compared to the bounded UI
/// witness, with current rights before and after the one read.
pub(crate) async fn prepare_initial(
    wire: &Wire,
    request: &Request,
    live: Live<'_>,
) -> Result<Prepared, Failure> {
    let check = Preflight::new(request.selection(), request.expected(), live)?;
    let peer = live.context.peer;
    let id = request.message_id();
    let data = reads(wire, peer, id, live.owner, Some(live.ticket)).await?;
    active(wire, live.owner, Some(live.ticket))?;
    let row = raw_direct(&data.rows, peer, id, live.owner)?;
    let quote = request
        .selection()
        .revalidate(live.context, request.expected())
        .map_err(local_error)?;
    let guard = Guard::new(peer, row, quote.offset_utf16(), quote.length_utf16())?;
    let reply = check.verify(live, &data.before, &data.rows, &data.after)?;
    Ok(Prepared {
        peer,
        id,
        reference: data.reference,
        guard,
        reply: Some(reply),
    })
}

/// Explicit outbox retry only. No raw third-party quote survives restart:
/// the persisted salted witness is rechecked against a fresh exact source.
/// A changed/deleted/protected source never turns into a plain reply.
pub(crate) async fn prepare_retry(
    wire: &Wire,
    peer: PeerId,
    id: MessageId,
    owner: i64,
    guard: Guard,
) -> Result<Prepared, Failure> {
    if !guard.valid() {
        return Err(Failure::Changed);
    }
    let data = reads(wire, peer, id, owner, None).await?;
    active(wire, owner, None)?;
    let row = raw_direct(&data.rows, peer, id, owner)?;
    let reply = guard.reply(peer, id, row)?;
    Ok(Prepared {
        peer,
        id,
        reference: data.reference,
        guard,
        reply: Some(reply),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccountId, Scope, quote_reply_state::tests::context};
    use grammers_client::tl::{Deserializable, Identifiable, Serializable};
    use std::sync::Arc;

    fn raw(text: &str) -> t::Message {
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&9i32.to_le_bytes());
        let peer: e::Peer = t::PeerUser { user_id: 42 }.into();
        bare.extend_from_slice(&peer.to_bytes());
        bare.extend_from_slice(&123i32.to_le_bytes());
        bare.extend_from_slice(&text.to_owned().to_bytes());
        t::Message::from_bytes(&bare).unwrap()
    }
    fn batch(messages: Vec<e::Message>) -> e::messages::Messages {
        t::messages::Messages {
            messages,
            chats: vec![],
            topics: vec![],
            users: vec![],
        }
        .into()
    }
    fn user(id: i64) -> t::User {
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&id.to_le_bytes());
        t::User::from_bytes(&bare).unwrap()
    }
    fn full() -> t::users::UserFull {
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&42i64.to_le_bytes());
        bare.extend_from_slice(&t::PeerSettings::CONSTRUCTOR_ID.to_le_bytes());
        bare.extend_from_slice(&[0; 4]);
        bare.extend_from_slice(&t::PeerNotifySettings::CONSTRUCTOR_ID.to_le_bytes());
        bare.extend_from_slice(&[0; 8]);
        t::users::UserFull {
            full_user: t::UserFull::from_bytes(&bare).unwrap().into(),
            chats: vec![],
            users: vec![user(42).into()],
        }
    }
    fn live(ticket: &Weak<()>) -> Live<'_> {
        Live {
            context: context(),
            owner: 77,
            ticket,
            ordered: true,
        }
    }
    fn expected(raw: &t::Message) -> Message {
        chats::project(raw.clone().into(), None).unwrap().unwrap()
    }

    #[test]
    fn read_origin_preserves_transport_and_scopes_unverified_payload() {
        assert_eq!(
            read_error(CheckedReadError::Transport(Failure::Protocol)),
            Failure::Protocol
        );
        assert_eq!(
            read_error(CheckedReadError::Payload(Failure::Protocol)),
            Failure::Unconfirmed
        );
        assert_eq!(
            read_error(CheckedReadError::Payload(Failure::Unsupported)),
            Failure::Unsupported
        );
    }

    #[test]
    fn exact_typed_direct_row_and_fresh_rights_before_after() {
        let raw = raw("😀 abc");
        let row = expected(&raw);
        let selected = Selection::new(context(), &row, 5..8).unwrap();
        let lease = Arc::new(());
        let ticket = Arc::downgrade(&lease);
        let check = Preflight::new(&selected, &row, live(&ticket)).unwrap();
        assert!(
            matches!(check.row_request(live(&ticket)).unwrap().id.as_slice(), [e::InputMessage::Id(id)] if id.id==9)
        );
        let reply = check
            .verify(
                live(&ticket),
                &full().into(),
                &batch(vec![raw.into()]),
                &full().into(),
            )
            .unwrap();
        let e::InputReplyTo::Message(reply) = reply else {
            panic!("ordinary direct quote")
        };
        assert_eq!(
            (
                reply.reply_to_msg_id,
                reply.quote_offset,
                reply.quote_text.as_deref()
            ),
            (9, Some(3), Some("abc"))
        );
        assert!(reply.reply_to_peer_id.is_none());
    }

    #[test]
    fn malformed_duplicate_nameless_foreign_and_deleted_rows_never_authorize() {
        let raw = raw("quote");
        let row = expected(&raw);
        let selected = Selection::new(context(), &row, 0..5).unwrap();
        let lease = Arc::new(());
        let ticket = Arc::downgrade(&lease);
        let check = Preflight::new(&selected, &row, live(&ticket)).unwrap();
        let allowed: e::users::UserFull = full().into();
        let mut foreign = raw.clone();
        foreign.peer_id = t::PeerUser { user_id: 43 }.into();
        let nameless: e::Message = t::MessageEmpty {
            id: 9,
            peer_id: None,
        }
        .into();
        let deleted: e::Message = t::MessageEmpty {
            id: 9,
            peer_id: Some(t::PeerUser { user_id: 42 }.into()),
        }
        .into();
        for malformed in [
            batch(vec![]),
            batch(vec![raw.clone().into(), raw.clone().into()]),
            batch(vec![nameless]),
            batch(vec![foreign.into()]),
        ] {
            assert!(matches!(
                check.verify(live(&ticket), &allowed, &malformed, &allowed),
                Err(Failure::Unconfirmed)
            ));
        }
        assert!(matches!(
            check.verify(live(&ticket), &allowed, &batch(vec![deleted]), &allowed),
            Err(Failure::Changed)
        ));
    }

    #[test]
    fn fresh_closed_ttl_paid_spoiler_and_edits_fail_closed() {
        let raw = raw("quote");
        let row = expected(&raw);
        let s = Selection::new(context(), &row, 0..5).unwrap();
        let lease = Arc::new(());
        let ticket = Arc::downgrade(&lease);
        let check = Preflight::new(&s, &row, live(&ticket)).unwrap();
        let allowed: e::users::UserFull = full().into();
        let mut closed = full();
        let e::UserFull::Full(info) = &mut closed.full_user;
        info.noforwards_peer_enabled = true;
        let closed: e::users::UserFull = closed.into();
        let rows = batch(vec![raw.clone().into()]);
        assert!(matches!(
            check.verify(live(&ticket), &closed, &rows, &allowed),
            Err(Failure::Denied)
        ));
        assert!(matches!(
            check.verify(live(&ticket), &allowed, &rows, &closed),
            Err(Failure::Denied)
        ));
        let mut duplicate = full();
        duplicate.users.push(t::UserEmpty { id: 42 }.into());
        assert!(matches!(
            check.verify(live(&ticket), &allowed, &rows, &duplicate.into()),
            Err(Failure::Unconfirmed)
        ));
        let mut hidden = raw.clone();
        hidden.noforwards = true;
        let mut ttl = raw.clone();
        ttl.ttl_period = Some(0);
        let mut spoiler = raw.clone();
        spoiler.entities = Some(vec![
            t::MessageEntitySpoiler {
                offset: 100,
                length: 5,
            }
            .into(),
        ]);
        let mut paid = raw.clone();
        paid.paid_message_stars = Some(1);
        for denied in [hidden, ttl, spoiler, paid] {
            assert!(
                check
                    .verify(
                        live(&ticket),
                        &allowed,
                        &batch(vec![denied.into()]),
                        &allowed
                    )
                    .is_err()
            );
        }
        let mut edited = raw;
        edited.message = "quoTe".into();
        edited.edit_date = Some(124);
        assert!(matches!(
            check.verify(
                live(&ticket),
                &allowed,
                &batch(vec![edited.into()]),
                &allowed
            ),
            Err(Failure::Changed)
        ));
    }

    #[test]
    fn known_send_constraints_and_contradictory_row_peers_deny() {
        let raw = raw("quote");
        let row = expected(&raw);
        let s = Selection::new(context(), &row, 0..5).unwrap();
        let lease = Arc::new(());
        let ticket = Arc::downgrade(&lease);
        let check = Preflight::new(&s, &row, live(&ticket)).unwrap();
        let allowed: e::users::UserFull = full().into();
        let rows = batch(vec![raw.clone().into()]);
        let mut premium_user = full();
        let e::User::User(premium_entry) = &mut premium_user.users[0] else {
            panic!("fixture user")
        };
        premium_entry.contact_require_premium = true;
        let mut premium_full = full();
        let e::UserFull::Full(info) = &mut premium_full.full_user;
        info.contact_require_premium = true;
        let mut bot_full = full();
        let e::UserFull::Full(info) = &mut bot_full.full_user;
        info.bot_info = Some(t::BotInfo::from_bytes(&[0; 4]).unwrap().into());
        for denied in [premium_user, premium_full, bot_full] {
            let denied: e::users::UserFull = denied.into();
            assert!(matches!(
                check.verify(live(&ticket), &denied, &rows, &allowed),
                Err(Failure::Denied)
            ));
            assert!(matches!(
                check.verify(live(&ticket), &allowed, &rows, &denied),
                Err(Failure::Denied)
            ));
        }
        let mut premium = user(42);
        premium.contact_require_premium = true;
        let mut deleted = user(42);
        deleted.deleted = true;
        let mut bot = user(42);
        bot.bot = true;
        let mut paid = user(42);
        paid.send_paid_messages_stars = Some(1);
        let mut min = user(42);
        min.min = true;
        for (users, error) in [
            (vec![premium.into()], Failure::Denied),
            (vec![deleted.into()], Failure::Denied),
            (vec![bot.into()], Failure::Denied),
            (vec![paid.into()], Failure::Denied),
            (vec![min.into()], Failure::Unconfirmed),
            (vec![t::UserEmpty { id: 42 }.into()], Failure::Unconfirmed),
            (
                vec![user(42).into(), t::UserEmpty { id: 42 }.into()],
                Failure::Unconfirmed,
            ),
        ] {
            let response = e::messages::Messages::Messages(t::messages::Messages {
                messages: vec![raw.clone().into()],
                users,
                chats: vec![],
                topics: vec![],
            });
            assert!(
                matches!(check.verify(live(&ticket),&allowed,&response,&allowed),Err(e) if e==error)
            );
        }
    }

    #[test]
    fn stale_scope_owner_recovery_and_weak_lease_never_make_request() {
        let raw = raw("quote");
        let row = expected(&raw);
        let s = Selection::new(context(), &row, 0..5).unwrap();
        let lease = Arc::new(());
        let ticket = Arc::downgrade(&lease);
        let check = Preflight::new(&s, &row, live(&ticket)).unwrap();
        let wrong = Arc::new(());
        let wrong_ticket = Arc::downgrade(&wrong);
        let stale = Context {
            scope: Scope {
                account: AccountId(2),
                generation: 2,
            },
            ..context()
        };
        for changed in [
            Live {
                context: stale,
                ..live(&ticket)
            },
            Live {
                owner: 78,
                ..live(&ticket)
            },
            Live {
                ordered: false,
                ..live(&ticket)
            },
            live(&wrong_ticket),
        ] {
            assert!(matches!(check.row_request(changed), Err(Failure::Stale)));
        }
        drop(lease);
        assert!(matches!(
            check.row_request(live(&ticket)),
            Err(Failure::Stale)
        ));
    }
}
