// SPDX-License-Identifier: GPL-3.0-or-later
//! Forward up to a hundred messages of one chat with one request
//! (OB-FORWARD-01). Everything which allows it is read again right before.
use std::collections::HashSet;
use std::pin::Pin;
use std::sync::Weak;

use grammers_client::tl::types as t;
use grammers_session::types::{PeerKind, PeerRef};

use super::chat_removal::{confirmed, only_chat};
use super::message_delete::{Look, is_channel};
use super::*;
use crate::forward::source::{self, Fresh, Known};
use crate::forward::target::{self, Target};
use crate::forward::{
    Ended, ForwardStop, Order, TargetBar, after_sending, hides, news, receipts, request,
};
use crate::message_delete::person;
use crate::mute_change::read;
use crate::outbox::Copied;
use crate::{ForwardOutcome, SendOptions};

/// For all reads together. The write has its own limit.
const PATIENCE: Duration = Duration::from_secs(12);

/// What the checks have found.
struct Ready {
    from: e::InputPeer,
    to: e::InputPeer,
    rows: Vec<Fresh>,
}

type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

impl Connected<'_> {
    /// Boxed here to keep the stack small which every other command needs.
    pub(super) fn forward<'b>(
        &'b mut self,
        request: u64,
        order: Order,
        silent: bool,
        ticket: &'b Weak<()>,
    ) -> Boxed<'b, Result<(), Failure>> {
        Box::pin(async move {
            let stored = self.store_forward(request, order, silent, ticket).await;
            let (outcome, result) = match stored {
                Ok((line, request)) => self.write_forward(line, &request, true).await?,
                Err(stop) => (ForwardOutcome::NotSent(stop), Err(stop.into())),
            };
            // Before the error, which can end the connection.
            let event = Event::Forwarded { request, outcome };
            self.account.emit(event).await?;
            result
        })
    }

    /// Another attempt for what is left of a stored forward, with the same
    /// random ids. Everything is checked again, because this can be days later.
    pub(super) fn retry_forward(&mut self, line: i64) -> Boxed<'_, Result<(), Failure>> {
        Box::pin(async move {
            let (stop, result) = match self.repeat_forward(line).await {
                Ok(request) => return self.write_forward(line, &request, false).await?.1,
                Err(stop) => (stop, Err(stop.into())),
            };
            let outcome = ForwardOutcome::NotSent(stop);
            self.tell_line(line, None, outcome).await?;
            result
        })
    }

    async fn repeat_forward(&self, line: i64) -> Result<f::messages::ForwardMessages, ForwardStop> {
        let item = self.outbox.lookup(line).ok_or(Failure::State)?;
        let stored = item.forward.as_ref().ok_or(Failure::State)?;
        let options = item.options;
        options.check_schedule()?;
        let known = |row: &Copied| (row.id, Known::Stored(line, row.mark));
        let order = Order {
            source: stored.source,
            rows: stored.rows.iter().map(known).collect(),
            destination: item.peer,
            hide: stored.hide,
        };
        let Ready { from, to, .. } = self.check_forward(&order).await?;
        Ok(request(from, to, options, stored))
    }

    /// Everything before the first write. The forward is stored by then, and
    /// the window knows its line.
    async fn store_forward(
        &mut self,
        number: u64,
        order: Order,
        silent: bool,
        ticket: &Weak<()>,
    ) -> Result<(i64, f::messages::ForwardMessages), ForwardStop> {
        self.outbox.check_room()?;
        confirmed(ticket).await?;
        let Ready { from, to, rows } = self.check_forward(&order).await?;
        // Only here, because dice alone can be the rest of a stored forward.
        if !hides(&rows, order.hide) {
            return Err(Failure::Input.into());
        }
        confirmed(ticket).await?;
        // A retry after a crash has to address both chats.
        for peer in [order.source, order.destination] {
            let session = &self.wire.session;
            let ready = session.prepare_recipient(peer, self.account.vault.as_ref());
            ready.map_err(Failure::from)?;
        }
        let options = SendOptions {
            silent,
            ..Default::default()
        };
        let (source, hide) = (order.source, order.hide);
        let line = self
            .outbox
            .stage_forward(order.destination, options, source, hide, &rows)?;
        self.protect_pending()?;
        let item = self.outbox.lookup(line).ok_or(Failure::State)?;
        let stored = item.forward.as_ref().ok_or(Failure::State)?;
        let request = request(from, to, options, stored);
        self.account.emit(item.pending(Some(number))).await?;
        // The last moment to take it back.
        if let Err(stale) = confirmed(ticket).await {
            self.drop_line(line).await?;
            return Err(stale.into());
        }
        Ok((line, request))
    }

    /// The single irreversible write, and what its answer means for the line.
    async fn write_forward(
        &mut self,
        line: i64,
        request: &f::messages::ForwardMessages,
        first: bool,
    ) -> Result<Ended, Failure> {
        // The receipts are the random ids. A new flag elsewhere in the answer
        // says nothing against them.
        let (outcome, result) = match self.wire.invoke(request).await {
            Ok(answer) => match self.received(receipts(news(&answer).iter())).await {
                Ok(()) if self.outbox.lookup(line).is_none() => {
                    return Ok((ForwardOutcome::Sent, Ok(())));
                }
                Ok(()) => (ForwardOutcome::Unknown, Err(Failure::Unconfirmed)),
                Err(error) => (ForwardOutcome::Unknown, Err(error)),
            },
            Err(error) => (after_sending(&error), Err(error.into())),
        };
        // A refusal of a later attempt says nothing about the first one.
        if first && matches!(outcome, ForwardOutcome::Refused(_)) {
            self.drop_line(line).await?;
        } else {
            self.tell_line(line, None, outcome).await?;
        }
        Ok((outcome, result))
    }

    /// Receipts from an answer or from the updates, which can also come long
    /// after the forward. The copies themselves come as ordinary messages.
    pub(super) async fn received(&mut self, receipts: HashSet<i64>) -> Result<(), Failure> {
        let settled = self.outbox.receive(&receipts)?;
        if !settled.is_empty() {
            self.protect_pending()?;
        }
        for (line, left) in settled {
            let outcome = match left {
                0 => ForwardOutcome::Sent,
                _ => ForwardOutcome::Unknown,
            };
            self.tell_line(line, Some(left), outcome).await?;
        }
        Ok(())
    }

    async fn drop_line(&mut self, line: i64) -> Result<(), Failure> {
        self.outbox.finish(line)?;
        self.protect_pending()?;
        self.account.emit(Event::Aborted(line)).await
    }

    async fn tell_line(
        &self,
        random_id: i64,
        left: Option<usize>,
        outcome: ForwardOutcome,
    ) -> Result<(), Failure> {
        let event = Event::ForwardLine {
            random_id,
            left,
            outcome,
        };
        self.account.emit(event).await
    }

    async fn check_forward(&self, order: &Order) -> Result<Ready, ForwardStop> {
        let owner = self.wire.session.owner().map_err(Failure::from)?;
        let owner = owner.ok_or(Failure::Identity)?;
        let reads = async {
            let from = chats::resolve(&self.wire, order.source).await?;
            let to = chats::resolve(&self.wire, order.destination).await?;
            let target = self.target(order.destination, to, owner).await?;
            // The last read is the messages themselves.
            let rows = self.fresh(order.source, from, owner, &order.rows).await?;
            target.takes(&rows).map_err(ForwardStop::Target)?;
            Ok::<_, ForwardStop>((from, to, rows))
        };
        let (from, to, rows) = self.wire.within(PATIENCE, reads).await?;
        let input = |peer: PeerId, known: PeerRef| match peer.0 {
            id if id == owner => e::InputPeer::PeerSelf,
            _ => known.into(),
        };
        Ok(Ready {
            from: input(order.source, from),
            to: input(order.destination, to),
            rows,
        })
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
        rows: &[(MessageId, Known)],
    ) -> Result<Vec<Fresh>, ForwardStop> {
        let bar = ForwardStop::Source;
        let private = from.id.kind() == PeerKind::User;
        if private && peer.0 != owner {
            let (info, user) = self.person_now(peer, from).await?;
            source::private(&info, &user).map_err(bar)?;
        }
        let ids: Vec<_> = rows.iter().map(|(id, _)| id.0).collect();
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
        let fresh = look
            .messages
            .into_iter()
            .zip(rows)
            .map(|(raw, &(id, known))| {
                let known = match (&raw, known) {
                    // A reaction gives it a date of an edit too.
                    (e::Message::Message(m), Known::Mark(0))
                        if self.targets.holds(&(peer, id), &m.message) =>
                    {
                        Known::Sent
                    }
                    _ => known,
                };
                Fresh::new(raw, id, known).map_err(|bar| ForwardStop::Message(id, bar))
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
