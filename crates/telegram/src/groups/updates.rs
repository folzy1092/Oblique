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
pub(crate) struct Loaded(
    HashMap<PeerId, Arc<GroupInfo>>,
    // Directory eligibility is deliberately independent of the existing
    // group/history projection, which need not react to every forum-kind change.
    HashSet<PeerId>,
);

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
    // A page can carry fresher restrictions than the original dialog. It
    // cannot grant a role, restore access or turn protection off.
    fn tighten(current: &mut Arc<GroupInfo>, next: &GroupInfo) -> bool {
        if matches!(next, GroupInfo::Unavailable) && **current != *next {
            *current = Arc::new(GroupInfo::Unavailable);
        } else if !current.hide_preview() && next.hide_preview() {
            if let (GroupInfo::Active(old), GroupInfo::Active(_)) = (Arc::make_mut(current), next) {
                old.protected = true;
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
            self.1.insert(dialog.peer);
        }
        for dialog in page.iter().filter(|d| {
            !d.group
                .as_deref()
                .is_some_and(crate::forum_topics_wire::allowed)
        }) {
            self.1.remove(&dialog.peer);
        }
        // Match the desktop's first occurrence rule for overlapping pages,
        // except a fresh denial must immediately hide earlier grants.
        let mut changes = Vec::new();
        for d in page {
            if let Some(group) = &d.group {
                let current = self.0.entry(d.peer).or_insert_with(|| group.clone());
                if Self::tighten(current, group) {
                    changes.push((d.peer, current.clone()));
                }
            }
        }
        (!changes.is_empty()).then_some(Event::Groups(changes))
    }

    pub(crate) fn restrict_page(&mut self, peer: PeerId, chats: &[e::Chat]) -> Option<Event> {
        let current = self.0.get_mut(&peer)?;
        let mut changed = false;
        let mut revoked_forum = false;
        for chat in chats {
            if PeerInfo::from(chat).id().bot_api_dialog_id() != Some(peer.0) {
                continue;
            }
            // A history page never grants access. On an observed contradiction,
            // revoke the directory even if the generic history policy is unchanged.
            if !crate::forum_topics_wire::allowed(&GroupInfo::project(chat)) {
                revoked_forum |= self.1.remove(&peer);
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

    /// Only positively observed, permitted ordinary forums authorize a directory read.
    /// The caller cannot supply a presentation snapshot or infer access from absence.
    pub(crate) fn eligible_forum(&self, peer: PeerId) -> Option<(PeerId, &GroupInfo)> {
        if !self.1.contains(&peer) {
            return None;
        }
        let info = self.0.get(&peer)?.as_ref();
        crate::forum_topics_wire::allowed(info).then_some((peer, info))
    }

    pub(crate) fn disable_forum(&mut self, peer: PeerId) -> bool {
        self.1.remove(&peer)
    }

    pub(crate) fn unavailable(&self, peer: PeerId) -> bool {
        matches!(
            self.0.get(&peer).map(Arc::as_ref),
            Some(GroupInfo::Unavailable)
        )
    }

    pub(crate) fn changes(&mut self, batch: &UpdateAndPeers, owner: i64) -> Vec<Event> {
        if self.0.is_empty() {
            return Vec::new();
        }
        // Grammers can return chat objects even for skipped duplicate updates.
        // Only an accepted change referring to this peer can replace its role.
        let mut pending: HashMap<_, (Option<GroupInfo>, bool)> = batch
            .0
            .iter()
            .filter_map(|(u, _)| changed_peer(u, owner))
            .filter(|peer| self.0.contains_key(peer))
            .map(|peer| (peer, (None, false)))
            .collect();
        if pending.is_empty() {
            return Vec::new();
        }
        for chat in &batch.2 {
            let Some(peer) = PeerInfo::from(chat).id().bot_api_dialog_id().map(PeerId) else {
                continue;
            };
            let Some((record, veto_forum)) = pending.get_mut(&peer) else {
                continue;
            };
            // A min object does not refresh the general group role. Its
            // constructor can still *disprove* ordinary-forum identity. A
            // positive full duplicate must not erase that negative evidence.
            *veto_forum |= matches!(chat, e::Chat::Community(_) | e::Chat::CommunityForbidden(_))
                || matches!(chat, e::Chat::Channel(c) if c.monoforum || c.left || c.broadcast || c.gigagroup);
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
        let mut events = Vec::new();
        for (peer, (record, veto_forum)) in pending {
            let next = record.unwrap_or(GroupInfo::Partial);
            let generic_allows = crate::forum_topics_wire::allowed(&next);
            if generic_allows && !veto_forum {
                self.1.insert(peer);
            } else if self.1.remove(&peer) && generic_allows {
                // The ordinary group projection may stay unchanged/eligible.
                // Revoke only the topic feature before emitting generic updates.
                events.push(Event::ForumUnavailable(peer));
            }
            let Some(previous) = self.0.get_mut(&peer) else {
                continue;
            };
            if **previous == next
                || (matches!(next, GroupInfo::Partial)
                    && !matches!(previous.as_ref(), GroupInfo::Active(_)))
            {
                continue;
            }
            *previous = Arc::new(next);
            changes.push((peer, previous.clone()));
        }
        if !changes.is_empty() {
            events.push(Event::Groups(changes));
        }
        events
    }
}
