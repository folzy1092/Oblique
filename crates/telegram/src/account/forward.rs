// SPDX-License-Identifier: GPL-3.0-or-later
//! Forward up to a hundred messages of one chat with one request
//! (OB-FORWARD-01). Everything which allows it is read again right before.
use std::pin::Pin;
use std::sync::Weak;

use grammers_client::tl::types as t;
use grammers_session::types::{PeerKind, PeerRef};

use super::chat_removal::{confirmed, only_chat};
use super::message_delete::{Look, is_channel};
use super::*;
use crate::forward::source::{self, Fresh};
use crate::forward::target::{self, Target};
use crate::forward::{Ended, ForwardStop, Order, TargetBar, request, send};
use crate::message_delete::person;
use crate::mute_change::read;
use crate::{ForwardOutcome, Seen};

/// For all reads together. The write has its own limit.
const PATIENCE: Duration = Duration::from_secs(12);

impl Connected<'_> {
    /// Boxed here to keep the stack small which every other command needs.
    pub(super) fn forward<'b>(
        &'b self,
        order: Order<'b>,
        ticket: &'b Weak<()>,
    ) -> Pin<Box<dyn Future<Output = Ended> + 'b>> {
        Box::pin(async move {
            match self.prepare_forward(order, ticket).await {
                Ok(request) => send(&self.wire, &request).await,
                Err(stop) => (ForwardOutcome::NotSent(stop), Err(stop.into())),
            }
        })
    }

    /// Everything before the single irreversible write.
    async fn prepare_forward(
        &self,
        order: Order<'_>,
        ticket: &Weak<()>,
    ) -> Result<f::messages::ForwardMessages, ForwardStop> {
        let owner = self.wire.session.owner().map_err(Failure::from)?;
        let owner = owner.ok_or(Failure::Identity)?;
        confirmed(ticket).await?;
        let reads = async {
            let from = chats::resolve(&self.wire, order.source).await?;
            let to = chats::resolve(&self.wire, order.destination).await?;
            let target = self.target(order.destination, to, owner).await?;
            // The last read is the messages themselves.
            let rows = self.fresh(order.source, from, owner, order.rows).await?;
            target.takes(&rows).map_err(ForwardStop::Target)?;
            Ok::<_, ForwardStop>((from, to, rows))
        };
        let (from, to, rows) = self.wire.within(PATIENCE, reads).await?;
        let input = |peer: PeerId, known: PeerRef| match peer.0 {
            id if id == owner => e::InputPeer::PeerSelf,
            _ => known.into(),
        };
        let (from, to) = (input(order.source, from), input(order.destination, to));
        let ids = self.outbox.fresh_ids(rows.len())?;
        let request = request(from, to, &rows, ids, order.options)?;
        confirmed(ticket).await?;
        Ok(request)
    }

    async fn target(&self, peer: PeerId, to: PeerRef, owner: i64) -> Result<Target, ForwardStop> {
        let bar = ForwardStop::Target;
        if peer.0 == owner {
            return Ok(Target::Saved);
        }
        if crate::notify_defaults::SERVICE_CHATS.contains(&peer) {
            return Err(bar(TargetBar::Closed));
        }
        if to.id.kind() == PeerKind::User {
            let (info, user) = self.person_now(peer, to).await?;
            return target::person(&info, &user, self.premium).map_err(bar);
        }
        let e::messages::ChatFull::Full(full) = if is_channel(to) {
            let channel = to.into();
            read(&self.wire, &f::channels::GetFullChannel { channel }).await?
        } else {
            let chat_id = to.id.bare_id().ok_or(Failure::UnknownPeer)?;
            read(&self.wire, &f::messages::GetFullChat { chat_id }).await?
        };
        let chat = only_chat(&full.chats, to.id).ok_or(Failure::Unsupported)?;
        let now = self.mutes.server(Instant::now());
        target::room(chat, &full.full_chat, now).map_err(bar)
    }

    /// The chosen messages as they are now, if every one of them may be copied.
    /// All these reads demand answers without unknown flags, because one of
    /// them could be a new protection.
    async fn fresh(
        &self,
        peer: PeerId,
        from: PeerRef,
        owner: i64,
        rows: &[Seen],
    ) -> Result<Vec<Fresh>, ForwardStop> {
        let bar = ForwardStop::Source;
        let private = from.id.kind() == PeerKind::User;
        if private && peer.0 != owner {
            let (info, user) = self.person_now(peer, from).await?;
            source::private(&info, &user).map_err(bar)?;
        }
        let ids: Vec<_> = rows.iter().map(|row| row.id.0).collect();
        let id = Look::numbers(&ids);
        let answer = if is_channel(from) {
            let channel = from.into();
            read(&self.wire, &f::channels::GetMessages { channel, id }).await?
        } else {
            read(&self.wire, &f::messages::GetMessages { id }).await?
        };
        let mut look = Look::exact(answer, peer, from, &ids)?;
        if !private {
            let info = self.described(from, &look.chats).await?;
            source::group(&info).map_err(bar)?;
        }
        // A stricter copy can still wait for an earlier update.
        chats::impose_known(&mut look.messages, &self.restrictions);
        look.messages.sort_by_key(|raw| chats::row_key(raw).1);
        let fresh = look.messages.into_iter().zip(rows).map(|(raw, seen)| {
            Fresh::new(raw, *seen).map_err(|bar| ForwardStop::Message(seen.id, bar))
        });
        fresh.collect()
    }

    /// The whole record of one person. The window hears too whether this chat
    /// lets its messages be copied.
    async fn person_now(
        &self,
        peer: PeerId,
        target: PeerRef,
    ) -> Result<(t::UserFull, t::User), Failure> {
        let request = f::users::GetFullUser { id: target.into() };
        let e::users::UserFull::Full(full) = read(&self.wire, &request).await?;
        let e::UserFull::Full(info) = full.full_user;
        let user = person(peer.0, &full.users).filter(|_| info.id == peer.0);
        let user = user.cloned().ok_or(Failure::Unsupported)?;
        self.wire.sharing.full(&info);
        Ok((info, user))
    }
}
