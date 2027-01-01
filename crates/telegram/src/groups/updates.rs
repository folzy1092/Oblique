//! Share immutable snapshots with the active view. An update for an unrelated
//! peer must not expose its metadata or produce a separate UI notification.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use grammers_client::tl::enums as e;
use grammers_session::types::PeerInfo;
use grammers_session::updates::UpdateAndPeers;

use super::GroupInfo;
use crate::session::{channel_id, chat_id};
use crate::{Dialog, Event, PeerId};

#[derive(Default)]
pub(crate) struct Loaded {
    full: HashMap<PeerId, Arc<GroupInfo>>,
    // Search-only observations may tighten a record, never grant forum access.
    found_lost: HashMap<PeerId, bool>,
    dialog_groups: HashSet<PeerId>,
    forums: HashSet<PeerId>,
}

fn changed_peer(update: &e::Update, owner: i64) -> Option<PeerId> {
    use e::Update::*;
    let id = match update {
        Chat(u) => chat_id(u.chat_id),
        Channel(u) => channel_id(u.channel_id),
        ChatDefaultBannedRights(u) => return crate::chats::peer_id(&u.peer).ok(),
        ChatParticipantAdmin(u) if u.user_id == owner => chat_id(u.chat_id),
        ChatParticipantDelete(u) if u.user_id == owner => chat_id(u.chat_id),
        ChatParticipantAdd(u) if u.user_id == owner => chat_id(u.chat_id),
        ChatParticipant(u) if u.user_id == owner => chat_id(u.chat_id),
        ChannelParticipant(u) if u.user_id == owner => channel_id(u.channel_id),
        _ => return None,
    }?;
    id.bot_api_dialog_id().map(PeerId)
}

/// None for a number which no chat can have.
fn dialog_of(chat: &e::Chat) -> Option<PeerId> {
    let id = crate::session::checked_id(&PeerInfo::from(chat))?;
    id.bot_api_dialog_id().map(PeerId)
}

fn snapshot(chat: &e::Chat) -> Option<GroupInfo> {
    let next = GroupInfo::project(chat);
    // An incidental min object does not invalidate a full record unless it
    // explicitly reports a restriction.
    if matches!(next, GroupInfo::Partial)
        && (matches!(chat, e::Chat::Channel(c) if c.min && !c.noforwards)
            || matches!(chat, e::Chat::Community(c) if c.min))
    {
        return None;
    }
    Some(next)
}

impl Loaded {
    /// The details told a newer size. Without it, a return to the size of the
    /// chat list would not look like a change.
    pub(crate) fn counted(&mut self, peer: PeerId, size: u32) {
        if let Some(info) = self.full.get_mut(&peer)
            && let GroupInfo::Active(details) = Arc::make_mut(info)
        {
            details.members = Some(size);
        }
    }

    // A page can carry fresher restrictions than the original dialog. It
    // cannot grant a role, restore access or turn protection off. Nor can it
    // bring `can_mute` back, only take it away. An incomplete object says
    // nothing about the kind of the group.
    fn tighten(current: &mut Arc<GroupInfo>, next: &GroupInfo) -> bool {
        let hidden = if current.may_copy() {
            !next.may_copy()
        } else {
            // An incomplete object adds nothing to what is protected already.
            let partial = matches!(next, GroupInfo::Partial);
            !current.hide_preview() && next.hide_preview() && !partial
        };
        let fixed = current.can_mute() && !next.can_mute() && !matches!(next, GroupInfo::Partial);
        if matches!(next, GroupInfo::Unavailable) && **current != *next {
            *current = Arc::new(GroupInfo::Unavailable);
        } else if hidden || fixed {
            if let (GroupInfo::Active(old), GroupInfo::Active(new)) = (Arc::make_mut(current), next)
            {
                old.protected |= new.protected;
                if fixed {
                    old.kind = new.kind;
                }
            } else {
                *current = Arc::new(next.clone());
            }
        } else {
            return false;
        }
        true
    }

    pub(crate) fn watch(&mut self, page: &[Dialog]) -> Option<Event> {
        // Only a positively observed dialog (or fresh member update below)
        // may restore directory eligibility. On overlapping rows denial wins.
        for dialog in page.iter().filter(|d| {
            d.group
                .as_deref()
                .is_some_and(crate::forum_topics_wire::allowed)
        }) {
            self.forums.insert(dialog.peer);
        }
        for dialog in page.iter().filter(|d| {
            !d.group
                .as_deref()
                .is_some_and(crate::forum_topics_wire::allowed)
        }) {
            self.forums.remove(&dialog.peer);
        }
        // Match the desktop's first occurrence rule for overlapping pages,
        // except a fresh denial must immediately hide earlier grants.
        let mut changes = Vec::new();
        for d in page {
            if let Some(group) = &d.group {
                self.dialog_groups.insert(d.peer);
                let current = self.full.entry(d.peer).or_insert_with(|| group.clone());
                if Self::tighten(current, group) {
                    changes.push((d.peer, current.clone()));
                }
            }
        }
        (!changes.is_empty()).then_some(Event::Groups(changes))
    }

    /// The chats of found messages need not be in the list. Losing one of them
    /// has to be told as well while its messages are on the screen.
    pub(crate) fn found(&mut self, chats: &[e::Chat]) -> (Vec<PeerId>, Option<Event>) {
        let mut revoked = Vec::new();
        let mut changes = Vec::new();
        for chat in chats {
            let Some(peer) = dialog_of(chat) else {
                continue;
            };
            // The search can tighten authority, not confer it. An incidental
            // min record alone cannot prove a previously known forum changed.
            let record = snapshot(chat);
            let denies_forum = match chat {
                e::Chat::Channel(c) if !c.min => record
                    .as_ref()
                    .is_some_and(|info| !crate::forum_topics_wire::allowed(info)),
                e::Chat::ChannelForbidden(_) => true,
                _ => false,
            };
            if denies_forum && self.forums.remove(&peer) {
                revoked.push(peer);
            }
            match (self.full.get_mut(&peer), record) {
                (Some(current), Some(next)) => {
                    if Self::tighten(current, &next) {
                        changes.push((peer, current.clone()));
                    }
                }
                (Some(_), None) => (),
                (None, Some(next @ GroupInfo::Active(_))) => {
                    self.full.insert(peer, Arc::new(next));
                }
                (None, Some(next)) if next.lost(peer) => {
                    if self.found_lost.insert(peer, true) == Some(false) {
                        changes.push((peer, Arc::new(next)));
                    }
                }
                (None, _) => {
                    self.found_lost.entry(peer).or_default();
                }
            }
        }
        (
            revoked,
            (!changes.is_empty()).then_some(Event::Groups(changes)),
        )
    }

    pub(crate) fn restrict_page(&mut self, peer: PeerId, chats: &[e::Chat]) -> Option<Event> {
        let current = self.full.get_mut(&peer)?;
        let mut changed = false;
        let mut revoked_forum = false;
        for chat in chats {
            if dialog_of(chat) != Some(peer) {
                continue;
            }
            if !crate::forum_topics_wire::allowed(&GroupInfo::project(chat)) {
                revoked_forum |= self.forums.remove(&peer);
            }
            if let Some(next) = snapshot(chat) {
                changed |= Self::tighten(current, &next);
            }
        }
        if changed {
            Some(Event::Groups(vec![(peer, current.clone())]))
        } else {
            revoked_forum.then_some(Event::ForumUnavailable(peer))
        }
    }

    pub(crate) fn get(&self, peer: PeerId) -> Option<&GroupInfo> {
        self.full.get(&peer).map(Arc::as_ref)
    }

    /// People of this account's own request have joined. Without a new total
    /// from Telegram, those it has named are added to the last one.
    pub(crate) fn joined(
        &mut self,
        peer: PeerId,
        joined: crate::group_invite::Joined,
    ) -> Option<Event> {
        let current = self.full.get_mut(&peer)?;
        let GroupInfo::Active(details) = current.as_ref() else {
            return None;
        };
        let counted = |known: u32| known.checked_add(joined.people);
        let members = joined.total.or_else(|| details.members.and_then(counted));
        if members == details.members {
            return None;
        }
        if let GroupInfo::Active(details) = Arc::make_mut(current) {
            details.members = members;
        }
        Some(Event::Groups(vec![(peer, current.clone())]))
    }

    /// What a direct answer of the server says about one chat right now.
    pub(crate) fn settle(&mut self, peer: PeerId, info: GroupInfo) -> Option<Event> {
        if !crate::forum_topics_wire::allowed(&info) {
            self.forums.remove(&peer);
        }
        let current = self.full.get_mut(&peer).filter(|old| ***old != info)?;
        *current = Arc::new(info);
        Some(Event::Groups(vec![(peer, current.clone())]))
    }

    pub(crate) fn forget(&mut self, peer: PeerId) {
        self.forums.remove(&peer);
        self.dialog_groups.remove(&peer);
        self.full.remove(&peer);
    }

    /// Whether nothing of a found chat can be read any more. A full record of
    /// the answer knows better than an older loss, a reduced one does not.
    pub(crate) fn closed(&self, peer: PeerId, chats: &[e::Chat]) -> bool {
        let active = |chat| matches!(snapshot(chat), Some(GroupInfo::Active(_)));
        let mut own = chats.iter().filter(|chat| dialog_of(chat) == Some(peer));
        let lost = match self.get(peer) {
            Some(group) => group.lost(peer),
            None => self.found_lost.get(&peer) == Some(&true),
        };
        lost && !own.any(active)
    }

    pub(crate) fn unavailable(&self, peer: PeerId) -> bool {
        matches!(
            self.full.get(&peer).map(Arc::as_ref),
            Some(GroupInfo::Unavailable)
        )
    }

    /// Private chats are not listed here and have no such limits.
    pub(crate) fn can_mute(&self, peer: PeerId) -> bool {
        peer.0 > 0 || self.full.get(&peer).is_some_and(|group| group.can_mute())
    }

    pub(crate) fn can_mark(&self, peer: PeerId, unread: bool) -> bool {
        let group = self.full.get(&peer);
        peer.0 > 0 || group.is_some_and(|group| group.can_mark(peer, unread))
    }

    pub(crate) fn eligible_forum(&self, peer: PeerId) -> Option<(PeerId, &GroupInfo)> {
        if !self.forums.contains(&peer) {
            return None;
        }
        let info = self.get(peer)?;
        crate::forum_topics_wire::allowed(info).then_some((peer, info))
    }
    pub(crate) fn disable_forum(&mut self, peer: PeerId) -> bool {
        self.forums.remove(&peer)
    }

    /// Reconcile permission only for already observed peers; a contradictory
    /// channel kind or missing authoritative replacement revokes directory access.
    pub(crate) fn forum_changes(&mut self, batch: &UpdateAndPeers, owner: i64) -> Vec<PeerId> {
        let mut pending: HashMap<_, (Option<GroupInfo>, bool)> = batch
            .0
            .iter()
            .filter_map(|(u, _)| changed_peer(u, owner))
            .filter(|peer| self.dialog_groups.contains(peer))
            .map(|peer| (peer, (None, false)))
            .collect();
        for chat in &batch.2 {
            let Some(peer) = dialog_of(chat) else {
                continue;
            };
            let Some((record, veto)) = pending.get_mut(&peer) else {
                continue;
            };
            *veto |= matches!(chat, e::Chat::Community(_) | e::Chat::CommunityForbidden(_))
                || matches!(chat, e::Chat::Channel(c) if c.monoforum || c.left || c.broadcast || c.gigagroup);
            let Some(next) = snapshot(chat) else {
                continue;
            };
            if let Some(current) = record {
                current.reconcile(next);
            } else {
                *record = Some(next);
            }
        }
        let mut removed = Vec::new();
        for (peer, (record, veto)) in pending {
            if !veto
                && record
                    .as_ref()
                    .is_some_and(crate::forum_topics_wire::allowed)
            {
                self.forums.insert(peer);
            } else if self.forums.remove(&peer) {
                removed.push(peer);
            }
        }
        removed
    }

    pub(crate) fn changes(&mut self, batch: &UpdateAndPeers, owner: i64) -> Option<Event> {
        if self.full.is_empty() && self.found_lost.is_empty() {
            return None;
        }
        // Grammers can return chat objects even for skipped duplicate updates.
        // Only an accepted change referring to this peer can replace its role.
        let mut pending: HashMap<_, Option<GroupInfo>> = batch
            .0
            .iter()
            .filter_map(|(u, _)| changed_peer(u, owner))
            .filter(|peer| self.full.contains_key(peer) || self.found_lost.contains_key(peer))
            .map(|peer| (peer, None))
            .collect();
        if pending.is_empty() {
            return None;
        }
        for chat in &batch.2 {
            let Some(peer) = dialog_of(chat) else {
                continue;
            };
            let Some(record) = pending.get_mut(&peer) else {
                continue;
            };
            // Incidental min objects cannot replace a full peer. Explicit
            // membership changes without a full replacement are handled below.
            let Some(next) = snapshot(chat) else {
                continue;
            };
            if let Some(current) = record {
                current.reconcile(next);
            } else {
                *record = Some(next);
            }
        }
        let mut changes = Vec::new();
        for (peer, record) in pending {
            let mut next = record.unwrap_or(GroupInfo::Partial);
            let Some(previous) = self.full.get_mut(&peer) else {
                if next.lost(peer) {
                    if self.found_lost.insert(peer, true) == Some(false) {
                        changes.push((peer, Arc::new(next)));
                    }
                } else if !matches!(next, GroupInfo::Partial) {
                    self.found_lost.insert(peer, false);
                }
                continue;
            };
            // Telegram often leaves the number out. MawGram keeps the last one.
            if let (GroupInfo::Active(next), GroupInfo::Active(known)) =
                (&mut next, previous.as_ref())
            {
                next.members = next.members.or(known.members);
            }
            if **previous == next
                || (matches!(next, GroupInfo::Partial)
                    && !matches!(previous.as_ref(), GroupInfo::Active(_)))
            {
                continue;
            }
            *previous = Arc::new(next);
            changes.push((peer, previous.clone()));
        }
        (!changes.is_empty()).then_some(Event::Groups(changes))
    }
}
