// SPDX-License-Identifier: GPL-3.0-or-later
//! Leave one group or channel, or delete one private chat for this account only
//! (OB-CHAT-MENU-01). MawGram 005e8da8, window/window_peer_menu.cpp and
//! apiwrap.cpp. Nothing here is repeated after an error.
use std::pin::Pin;
use std::sync::Weak;

use grammers_client::tl::types as t;
use grammers_session::types::{PeerInfo, PeerKind, PeerRef};

use super::*;
use crate::mute_change::read;
use crate::session::checked_id;
use crate::{ChatRemoval, GroupInfo, GroupKind, GroupRole};

/// A long history is deleted in parts, all of them one confirmed action. The
/// worker does nothing else meanwhile, so an endless answer has to stop.
const PARTS: usize = 100;

/// The last moment at which the user can still take the action back.
pub(super) async fn confirmed(ticket: &Weak<()>) -> Result<(), Failure> {
    tokio::task::yield_now().await;
    if ticket.strong_count() == 0 {
        return Err(Failure::Stale);
    }
    Ok(())
}

/// The one object about this very chat in an answer, if there is exactly one.
pub(super) fn only_chat(chats: &[e::Chat], id: Id) -> Option<&e::Chat> {
    let same = |chat: &&e::Chat| checked_id(&PeerInfo::from(*chat)) == Some(id);
    let mut found = chats.iter().filter(same);
    let chat = found.next()?;
    found.next().is_none().then_some(chat)
}

pub(super) fn only(chats: &[e::Chat], id: Id) -> Option<GroupInfo> {
    only_chat(chats, id).map(GroupInfo::project)
}

/// The number of an ordinary group. None for a channel.
fn ordinary(target: PeerRef) -> Result<Option<i64>, Failure> {
    (target.id.kind() == PeerKind::Chat)
        .then(|| target.id.bare_id().ok_or(Failure::UnknownPeer))
        .transpose()
}

impl Connected<'_> {
    /// Returns whether the chat is gone from the account's list. An ordinary
    /// group stays there with its history after the account has left it.
    ///
    /// Boxed here, because it processes updates of its own and would otherwise
    /// double the stack which every other command needs.
    pub(super) fn remove_chat<'b>(
        &'b mut self,
        peer: PeerId,
        removal: ChatRemoval,
        ticket: &'b Weak<()>,
    ) -> Pin<Box<dyn Future<Output = Result<bool, Failure>> + 'b>> {
        Box::pin(self.remove(peer, removal, ticket))
    }

    async fn remove(
        &mut self,
        peer: PeerId,
        removal: ChatRemoval,
        ticket: &Weak<()>,
    ) -> Result<bool, Failure> {
        let kind = Id::from_bot_api_dialog_id(peer.0)
            .ok_or(Failure::UnknownPeer)?
            .kind();
        let write = match (removal, kind) {
            (ChatRemoval::Leave, PeerKind::Chat) => f::messages::DeleteChatUser::CONSTRUCTOR_ID,
            (ChatRemoval::Leave, PeerKind::Channel) => f::channels::LeaveChannel::CONSTRUCTOR_ID,
            (ChatRemoval::Delete, PeerKind::User) => f::messages::DeleteHistory::CONSTRUCTOR_ID,
            _ => return Err(Failure::Input),
        };
        self.wire.limits.check(write, None)?;
        // Deleting Saved Messages would destroy the only copy of them.
        if self.wire.session.owner()?.ok_or(Failure::Identity)? == peer.0 {
            return Err(Failure::Unsupported);
        }
        // A message that still waits for a retry could bring the chat back.
        if self.outbox.pending().iter().any(|item| item.peer == peer) {
            return Err(Failure::Pending);
        }
        confirmed(ticket).await?;
        let target = chats::resolve(&self.wire, peer).await?;
        let gone = match removal {
            ChatRemoval::Leave => self.leave(peer, target, ticket).await?,
            ChatRemoval::Delete => {
                self.delete_history(peer, target, ticket).await?;
                true
            }
        };
        if gone {
            // If the chat ever returns, its next row must not inherit any of this.
            self.groups.forget(peer);
            self.mutes.forget(peer);
            self.unread_marks.forget(peer);
            self.folder_metadata.forget(peer);
            self.targets.reset_history(Some(peer));
            self.reactions
                .retain(|p| p != peer, &mut Default::default());
        }
        Ok(gone)
    }

    /// What the server says about one group or channel right now, if it does.
    pub(super) async fn group_now(&self, target: PeerRef) -> Result<Option<GroupInfo>, Failure> {
        let answer = if let Some(id) = ordinary(target)? {
            read(&self.wire, &f::messages::GetChats { id: vec![id] }).await?
        } else {
            let id = vec![target.into()];
            read(&self.wire, &f::channels::GetChannels { id }).await?
        };
        let chats = match answer {
            e::messages::Chats::Chats(c) => c.chats,
            e::messages::Chats::Slice(c) => c.chats,
        };
        Ok(only(&chats, target.id))
    }

    async fn leave(
        &mut self,
        peer: PeerId,
        target: PeerRef,
        ticket: &Weak<()>,
    ) -> Result<bool, Failure> {
        let chat_id = ordinary(target)?;
        // The list can be older than a transfer of ownership, and an owner who
        // leaves loses the group to somebody else.
        let info = self.group_now(target).await?.ok_or(Failure::Server)?;
        let refused = match &info {
            GroupInfo::Active(d) if d.kind == GroupKind::Community || d.role.is_none() => {
                return Err(Failure::Unsupported);
            }
            GroupInfo::Active(d) => {
                (d.role == Some(GroupRole::Owner)).then_some(Failure::Unsupported)
            }
            GroupInfo::Partial => return Err(Failure::Changed),
            _ => Some(Failure::Changed),
        };
        if let Some(refused) = refused {
            // Show the same state in the list, or the user could only try again.
            self.settle_group(peer, info).await?;
            return Err(refused);
        }

        confirmed(ticket).await?;
        let answer = if let Some(chat_id) = chat_id {
            let request = f::messages::DeleteChatUser {
                revoke_history: false,
                chat_id,
                user_id: e::InputUser::UserSelf,
            };
            self.wire.invoke(&request).await
        } else {
            let channel = target.into();
            let request = f::channels::LeaveChannel { channel };
            self.wire.invoke(&request).await
        };
        // Grammers delivers these updates to the socket queue too, and that copy
        // alone moves the counters.
        let chats = match answer.map_err(Failure::from) {
            Ok(e::Updates::Updates(u)) => u.chats,
            Ok(e::Updates::Combined(u)) => u.chats,
            Ok(e::Updates::UpdateShort(_)) => Vec::new(),
            // An error of the server says nothing about what it had done before.
            Ok(_) | Err(Failure::Server) => return Err(Failure::Unconfirmed),
            Err(error) => return Err(error),
        };
        if matches!(only(&chats, target.id), Some(GroupInfo::Active(_))) {
            return Err(Failure::Unconfirmed);
        }
        if chat_id.is_some() {
            self.settle_group(peer, GroupInfo::Left).await?;
        }
        Ok(chat_id.is_none())
    }

    async fn settle_group(&mut self, peer: PeerId, info: GroupInfo) -> Result<(), Failure> {
        if let Some(event) = self.groups.settle(peer, info) {
            let stamp = self.mutes.stamp(SystemTime::now(), Instant::now());
            self.group_update(event, stamp).await?;
        }
        Ok(())
    }

    async fn delete_history(
        &mut self,
        peer: PeerId,
        target: PeerRef,
        ticket: &Weak<()>,
    ) -> Result<(), Failure> {
        let result = self.delete_parts(target, ticket).await;
        if let Err(Failure::Partly(_) | Failure::Unconfirmed) = result {
            // No update names the messages which are gone, so the window has to
            // load the chat again. Every other error either comes before the
            // first part or ends the connection with everything it has loaded.
            self.reset_history(Some(peer)).await?;
        }
        result
    }

    async fn delete_parts(&mut self, target: PeerRef, ticket: &Weak<()>) -> Result<(), Failure> {
        let request = f::messages::DeleteHistory {
            just_clear: false,
            revoke: false,
            peer: target.into(),
            max_id: 0,
            min_date: None,
            max_date: None,
        };
        for part in 0..PARTS {
            match self.delete_part(&request, ticket).await {
                Ok(true) => return Ok(()),
                Ok(false) => (),
                // Some of the messages are already gone. Only a lost connection
                // keeps its own name, because it also has to be opened again.
                Err(Failure::Unconfirmed) if part > 0 => return Err(Failure::Partly(false)),
                Err(error @ (Failure::Stale | Failure::Denied | Failure::FloodWait(_)))
                    if part > 0 =>
                {
                    if let Failure::FloodWait(seconds) = error {
                        self.scoped_wait(seconds, None)?;
                    }
                    return Err(Failure::Partly(true));
                }
                Err(error) => return Err(error),
            }
        }
        Err(Failure::Partly(true))
    }

    /// Returns whether nothing is left after it.
    async fn delete_part(
        &mut self,
        request: &f::messages::DeleteHistory,
        ticket: &Weak<()>,
    ) -> Result<bool, Failure> {
        confirmed(ticket).await?;
        let answer = self.wire.invoke(request).await.map_err(Failure::from);
        let e::messages::AffectedHistory::History(ack) = answer.map_err(|error| match error {
            // It says nothing about what the server had done before.
            Failure::Server => Failure::Unconfirmed,
            error => error,
        })?;
        if ack.pts <= 0 || !(0..=ack.pts).contains(&ack.pts_count) || ack.offset < 0 {
            return Err(Failure::Unconfirmed);
        }
        // Grammers 0.12 does not deliver this answer to the socket queue. Pass
        // the counters through the same check for gaps and for duplicates.
        let affected = t::messages::AffectedMessages {
            pts: ack.pts,
            pts_count: ack.pts_count,
        };
        let affected = Box::new(UpdatesLike::AffectedMessages(affected));
        self.update(affected).await?;
        Ok(ack.offset == 0)
    }
}
