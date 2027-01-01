// SPDX-License-Identifier: GPL-3.0-or-later
//! Delete messages, also for the other side (OB-DELETE-BOTH-01). In private
//! chats and ordinary groups the request names only numbers and no chat, so every
//! message is read before and has to belong to the chat of the question.
use std::collections::{HashSet, VecDeque};
use std::pin::Pin;
use std::sync::Weak;

use grammers_client::tl::{RemoteCall, types as t};
use grammers_session::types::{PeerKind, PeerRef};
use grammers_session::updates::State;
use zeroize::Zeroize;

use super::chat_removal::{confirmed, only};
use super::*;
use crate::message_delete::{Place, Revocation, offer, until};
use crate::notify_defaults::PATIENCE;
use crate::reaction_counts::{self, Changes};
use crate::{Deletion, DeletionOffer, GroupInfo, Reach};

/// Far more than can go while an old edit still waits on the socket.
const REMEMBERED: usize = 1000;

#[derive(Default)]
pub(super) struct Deletions {
    /// Asked once for each connection.
    limits: Option<Revocation>,
    /// Only the last one can be confirmed, and only once.
    offer: Option<Kept>,
    /// The last messages which were told as gone, the oldest first.
    gone: VecDeque<(PeerId, i32)>,
}

struct Kept {
    request: u64,
    peer: PeerId,
    ids: Vec<i32>,
    /// The end of the choice for the other side, by Telegram's clock. None if
    /// there was no such choice.
    until: Option<i64>,
}

impl Deletions {
    /// An edit from before a deletion can wait on the socket behind the answer
    /// to it. It would bring the message back, and the copy of the answer names
    /// nothing which would take it away again. A number is never used twice, so
    /// every edit of a message which is gone is an old one.
    pub(super) fn drop_late_edits(&self, updates: &mut Vec<(e::Update, State)>) {
        updates.retain(|(update, _)| {
            let raw = match update {
                e::Update::EditMessage(u) => &u.message,
                e::Update::EditChannelMessage(u) => &u.message,
                _ => return true,
            };
            let (peer, id) = chats::row_key(raw);
            let peer = peer.and_then(|peer| chats::peer_id(peer).ok());
            peer.is_none_or(|peer| !self.gone.contains(&(peer, id)))
        });
    }
}

/// The messages as they are now, with the people and chats around them.
pub(super) struct Look {
    pub(super) messages: Vec<e::Message>,
    users: Vec<e::User>,
    pub(super) chats: Vec<e::Chat>,
}

/// Nothing depends on these answers yet, so a slow or odd one refuses only this
/// request instead of dropping the connection. Unlike `mute_change::read` this
/// accepts a flag which is unknown here: a message may have one.
async fn read<R: RemoteCall + Identifiable>(
    wire: &Wire,
    request: &R,
) -> Result<R::Return, Failure> {
    let answer = tokio::time::timeout(PATIENCE, wire.invoke(request)).await;
    match answer.map(|answer| answer.map_err(Failure::from)) {
        Err(_) | Ok(Err(Failure::Timeout | Failure::Protocol)) => Err(Failure::Server),
        Ok(answer) => answer,
    }
}

pub(super) fn is_channel(target: PeerRef) -> bool {
    target.id.kind() == PeerKind::Channel
}

impl Connected<'_> {
    /// Boxed here to keep the stack small which every other command needs.
    pub(super) fn check_deletion<'b>(
        &'b mut self,
        request: u64,
        peer: PeerId,
        ids: &'b [MessageId],
        ticket: &'b Weak<()>,
    ) -> Pin<Box<dyn Future<Output = Result<DeletionOffer, Failure>> + 'b>> {
        Box::pin(self.check(request, peer, ids, ticket))
    }

    pub(super) fn delete_messages<'b>(
        &'b mut self,
        request: u64,
        peer: PeerId,
        others: bool,
        ticket: &'b Weak<()>,
    ) -> Pin<Box<dyn Future<Output = Result<Deletion, Failure>> + 'b>> {
        Box::pin(self.delete(request, peer, others, ticket))
    }

    async fn check(
        &mut self,
        request: u64,
        peer: PeerId,
        ids: &[MessageId],
        ticket: &Weak<()>,
    ) -> Result<DeletionOffer, Failure> {
        self.deletions.offer = None;
        if self.groups.unavailable(peer) {
            return Err(Failure::UnknownPeer);
        }
        let target = chats::resolve(&self.wire, peer).await?;
        // Tell a wait which is known already before the person decides.
        let write = if is_channel(target) {
            f::channels::DeleteMessages::CONSTRUCTOR_ID
        } else {
            f::messages::DeleteMessages::CONSTRUCTOR_ID
        };
        self.wire.limits.check(write, None)?;
        confirmed(ticket).await?;
        let limits = self.revocation().await?;
        let mut ids: Vec<_> = ids.iter().map(|id| id.0).collect();
        let mut look = self.look(peer, target, &ids).await?;
        // A row which is told below may already have lost its author. The other
        // posts of the channel hear of it at the end of the command, even if
        // this message is gone.
        self.wire.signed.learn(&look.chats);
        let gone = look.take_gone();
        ids.retain(|id| !gone.contains(id));
        self.gone(peer, gone).await?;
        if ids.is_empty() {
            return Err(Failure::Changed);
        }
        self.tell_edited(&look).await?;
        let place = self.place(peer, target, &look).await?;
        let now = self.mutes.server(Instant::now()).ok_or(Failure::Server)?;
        let offer = offer(&look.messages, place, limits, now);
        if !matches!(offer.reach, Reach::Unpaid | Reach::Refused) {
            self.deletions.offer = Some(Kept {
                request,
                peer,
                ids,
                until: until(&look.messages, place, limits, now),
            });
        }
        Ok(offer)
    }

    async fn delete(
        &mut self,
        request: u64,
        peer: PeerId,
        others: bool,
        ticket: &Weak<()>,
    ) -> Result<Deletion, Failure> {
        // Taken out first, so nothing can send the same deletion twice.
        let kept = self.deletions.offer.take();
        let kept = kept.filter(|kept| kept.request == request && kept.peer == peer);
        let Kept { ids, until, .. } = kept.ok_or(Failure::Changed)?;
        if others {
            let until = until.ok_or(Failure::Input)?;
            // The question may have been open for a long time.
            let now = self.mutes.server(Instant::now());
            if now.is_none_or(|now| i64::from(now) >= until) {
                return Err(Failure::Changed);
            }
        }
        let target = chats::resolve(&self.wire, peer).await?;
        confirmed(ticket).await?;
        let id = ids.clone();
        let answer = if is_channel(target) {
            let channel = target.into();
            let request = f::channels::DeleteMessages { channel, id };
            self.wire.invoke(&request).await
        } else {
            let revoke = others;
            let request = f::messages::DeleteMessages { revoke, id };
            self.wire.invoke(&request).await
        };
        let answer = match answer.map_err(Failure::from) {
            Ok(e::messages::AffectedMessages::Messages(ack)) => Some(ack),
            // It says nothing about what the server had done before.
            Err(Failure::Server) => None,
            Err(error) => return Err(error),
        };
        let answered = answer.is_some();
        let count = answer
            .filter(|ack| ack.pts > 0)
            .and_then(|ack| usize::try_from(ack.pts_count).ok())
            .filter(|&count| count <= ids.len());
        let total = ids.len();
        if count == Some(total) {
            self.gone(peer, ids).await?;
            return Ok(Deletion {
                gone: total as u16,
                left: 0,
                others_unknown: false,
            });
        }
        if let Some(gone) = self.look_after(peer, target, &ids).await? {
            let left = total - gone;
            // Without a count the rest can still be on its way.
            if count.map_or(left == 0, |count| count <= gone) {
                return Ok(Deletion {
                    gone: gone as u16,
                    left: left as u16,
                    // This request has not deleted all of them.
                    others_unknown: others,
                });
            }
        }
        if answered {
            // The copy of the answer on the socket has moved the position and
            // names no messages, so no later update will name them either.
            self.reset_history(Some(peer)).await?;
        }
        Err(Failure::Unconfirmed)
    }

    /// Tell which of them are gone, and return how many. None if nobody knows.
    async fn look_after(
        &mut self,
        peer: PeerId,
        target: PeerRef,
        ids: &[i32],
    ) -> Result<Option<usize>, Failure> {
        match self.look(peer, target, ids).await {
            Ok(mut look) => {
                let gone = look.take_gone();
                let count = gone.len();
                self.gone(peer, gone).await?;
                Ok(Some(count))
            }
            Err(error) => {
                // The person hears about the deletion, not about this wait.
                if let Failure::FloodWait(seconds) = error {
                    self.scoped_wait(seconds, None)?;
                }
                Ok(None)
            }
        }
    }

    /// The limits of Telegram, and its time in `mutes`.
    async fn revocation(&mut self) -> Result<Revocation, Failure> {
        if self.mutes.server(Instant::now()).is_none() {
            let state = read(&self.wire, &f::updates::GetState {}).await?;
            let e::updates::State::State(state) = state;
            self.mutes.observe_server(state.date, Instant::now());
        }
        if let Some(limits) = self.deletions.limits {
            return Ok(limits);
        }
        let config = read(&self.wire, &f::help::GetConfig {}).await?;
        let e::Config::Config(mut config) = config;
        config.autologin_token.zeroize();
        let limits = Revocation {
            private: config.revoke_pm_time_limit,
            group: config.revoke_time_limit,
            inbox: config.revoke_pm_inbox,
        };
        self.deletions.limits = Some(limits);
        Ok(limits)
    }

    async fn look(&self, peer: PeerId, target: PeerRef, ids: &[i32]) -> Result<Look, Failure> {
        let id = Look::numbers(ids);
        let answer = if is_channel(target) {
            let channel = target.into();
            read(&self.wire, &f::channels::GetMessages { channel, id }).await?
        } else {
            read(&self.wire, &f::messages::GetMessages { id }).await?
        };
        Look::exact(answer, peer, target, ids)
    }

    /// The question names the words which the window shows, and the update about
    /// an edit can still be on its way. Nobody here knows what the window was
    /// told, so it hears again of every message which was ever edited, and a
    /// question about other words closes. The date is there even if Telegram
    /// does not want the edit to be marked.
    async fn tell_edited(&mut self, look: &Look) -> Result<(), Failure> {
        let owner = self.wire.session.owner()?.ok_or(Failure::Identity)?;
        self.targets.names.learn(&look.users, &look.chats);
        let date = Some(reaction_counts::now());
        let mut counts = Changes::default();
        for raw in &look.messages {
            if !matches!(raw, e::Message::Message(m) if m.edit_date.is_some()) {
                continue;
            }
            let snapshot = reaction_counts::snapshot(raw, owner);
            let known = &self.restrictions;
            let row = chats::single(raw.clone(), &self.wire, &mut self.targets, known, owner);
            // Without its row the question would be about something unknown.
            let row = row.ok().flatten().ok_or(Failure::Server)?;
            // The window drops them with the old row.
            self.reactions.message(&row, snapshot, date, &mut counts);
            self.account.emit(Event::Message(row)).await?;
        }
        for event in counts.events(false) {
            self.account.emit(event).await?;
        }
        Ok(())
    }

    async fn place(&self, peer: PeerId, target: PeerRef, look: &Look) -> Result<Place, Failure> {
        if self.wire.session.owner()?.ok_or(Failure::Identity)? == peer.0 {
            return Ok(Place::Saved);
        }
        if target.id.kind() == PeerKind::User {
            if let Some(place) = Place::private(peer.0, &look.users) {
                return Ok(place);
            }
            let id = vec![target.into()];
            let users = read(&self.wire, &f::users::GetUsers { id }).await?;
            return Place::private(peer.0, &users).ok_or(Failure::Unsupported);
        }
        let info = self.described(target, &look.chats).await?;
        Place::group(&info, is_channel(target))
    }

    /// One group or channel as its own answer describes it, or else as the
    /// server does now.
    pub(super) async fn described(
        &self,
        target: PeerRef,
        chats: &[e::Chat],
    ) -> Result<GroupInfo, Failure> {
        match only(chats, target.id) {
            Some(info) if info != GroupInfo::Partial => Ok(info),
            _ => {
                let info = self.group_now(target).await?;
                info.ok_or(Failure::Unsupported)
            }
        }
    }

    /// These messages do not exist any more, whoever has deleted them.
    async fn gone(&mut self, peer: PeerId, ids: Vec<i32>) -> Result<(), Failure> {
        if ids.is_empty() {
            return Ok(());
        }
        if let Some(row) = self.folder_metadata.deleted(peer, &ids)
            && self.folders_requested
        {
            self.account.emit(Event::FolderMetadata(vec![row])).await?;
        }
        let gone = &mut self.deletions.gone;
        gone.extend(ids.iter().map(|&id| (peer, id)));
        gone.drain(..gone.len().saturating_sub(REMEMBERED));
        self.deleted(Some(peer), ids).await
    }
}

impl Look {
    fn new(messages: Vec<e::Message>, users: Vec<e::User>, chats: Vec<e::Chat>) -> Self {
        Self {
            messages,
            users,
            chats,
        }
    }

    pub(super) fn numbers(ids: &[i32]) -> Vec<e::InputMessage> {
        let id = ids.iter().map(|&id| t::InputMessageId { id }.into());
        id.collect()
    }

    /// Every message has to come back once and from this chat, or none counts.
    pub(super) fn exact(
        answer: e::messages::Messages,
        peer: PeerId,
        target: PeerRef,
        ids: &[i32],
    ) -> Result<Self, Failure> {
        let look = match answer {
            e::messages::Messages::Messages(m) => Self::new(m.messages, m.users, m.chats),
            e::messages::Messages::Slice(m) => Self::new(m.messages, m.users, m.chats),
            e::messages::Messages::ChannelMessages(m) if is_channel(target) => {
                Self::new(m.messages, m.users, m.chats)
            }
            _ => return Err(Failure::Changed),
        };
        let mut open: HashSet<_> = ids.iter().copied().collect();
        for row in &look.messages {
            let (owner, id) = chats::row_key(row);
            // Only an empty row may leave its chat out.
            let here = owner.is_none_or(|owner| chats::peer_id(owner) == Ok(peer));
            if !here || !open.remove(&id) {
                return Err(Failure::Changed);
            }
        }
        if open.is_empty() {
            Ok(look)
        } else {
            Err(Failure::Changed)
        }
    }

    /// Take out the numbers of the messages which do not exist any more.
    fn take_gone(&mut self) -> Vec<i32> {
        let empty = |row: &mut e::Message| matches!(row, e::Message::Empty(_));
        let gone = self.messages.extract_if(.., empty);
        gone.map(|row| chats::row_key(&row).1).collect()
    }
}
