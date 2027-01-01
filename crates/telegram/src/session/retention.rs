// SPDX-License-Identifier: GPL-3.0-or-later
//! Volatile retention for the v1 peer map. Persist at most MAX_PEERS.
//! A large loaded dialog list may outlive that map, but never the connection.
use std::collections::{HashMap, HashSet, VecDeque};

use super::{AccountSession, Id, MAX_PEERS, PeerInfo, Snapshot, VaultError, checked_id};
use crate::{PeerId, Vault};

#[cfg(test)]
mod tests;

// Match desktop dialog and timeline limits and the durable outbox capacity. A
// forward there names two chats.
const DIALOGS: usize = 100_000;
const OPEN: usize = 12;
const PENDING: usize = 256;

#[derive(Default)]
pub(super) struct Retention {
    // One FIFO entry per persisted peer. Classify lazily when a candidate
    // becomes a loaded dialog, rather than searching the queue for each row.
    ordinary: VecDeque<Id>,
    visible: VecDeque<Id>,
    channels: VecDeque<Id>,
    // None while resident in the snapshot. Only an overflow dialog owns
    // a PeerInfo here; never keep two versions of an access reference.
    dialogs: HashMap<Id, Option<PeerInfo>>,
    open: VecDeque<Id>,
    pending: HashSet<Id>,
    // Only resident IDs with a new or changed reference since the last
    // successful checkpoint. Never serialized or larger than the peer map.
    unsaved: HashSet<Id>,
    pub(super) revision: u64,
}

// A channel cursor may still be in MessageBoxes until the next flush.
// Match Session::peer_ref rather than consulting only the saved positions.
fn recoverable(peer: &PeerInfo) -> bool {
    matches!(peer, PeerInfo::Channel { auth: Some(_), .. })
}

impl Retention {
    pub(super) fn restore(&mut self, peers: impl Iterator<Item = Id>) {
        self.ordinary.extend(peers);
    }

    fn changed(&mut self, id: Id) {
        self.unsaved.insert(id);
        self.revision = self.revision.wrapping_add(1);
    }

    pub(super) fn committed(&mut self, revision: u64) {
        // Vault I/O runs without the session lock. A newer reference may
        // have arrived while the snapshot was being written.
        if self.revision == revision {
            self.unsaved.clear();
        }
    }

    pub(super) fn dialog(&self, id: Id) -> Option<&PeerInfo> {
        self.dialogs.get(&id)?.as_ref()
    }

    fn required(&self, owner: Option<Id>, id: Id) -> bool {
        owner == Some(id) || self.pending.contains(&id) || self.open.contains(&id)
    }

    fn victim(
        &mut self,
        peers: &HashMap<Id, PeerInfo>,
        owner: Option<Id>,
        incoming: Id,
        channel: bool,
    ) -> Option<Id> {
        // Classify each resident at most once per queue, including after a
        // v1 restore or a min channel acquiring a reference. Never walk the
        // channel queue for every participant in a large batch.
        for _ in 0..self.ordinary.len() {
            let id = self.ordinary.pop_front()?;
            if peers.get(&id).is_some_and(recoverable) {
                self.channels.push_back(id);
            } else if self.dialogs.contains_key(&id) {
                self.visible.push_back(id);
            } else if self.required(owner, id) {
                self.ordinary.push_back(id);
            } else {
                return Some(id);
            }
        }
        // An ordinary displayed dialog remains usable in memory when a
        // channel or required peer needs a place in the disk snapshot.
        let required = self.required(owner, incoming);
        if required || channel {
            for _ in 0..self.visible.len() {
                let id = self.visible.pop_front()?;
                if peers.get(&id).is_some_and(recoverable) {
                    self.channels.push_back(id);
                } else if !self.required(owner, id) {
                    return Some(id);
                } else {
                    self.visible.push_back(id);
                }
            }
        }
        // Only mandatory references may displace a usable channel when
        // all 40,000 slots are otherwise protected.
        if required {
            for _ in 0..self.channels.len() {
                let id = self.channels.pop_front()?;
                if !self.required(owner, id) {
                    return Some(id);
                }
                self.channels.push_back(id);
            }
        }
        None
    }

    fn insert(
        &mut self,
        peers: &mut HashMap<Id, PeerInfo>,
        owner: Option<Id>,
        id: Id,
        peer: PeerInfo,
    ) {
        if peers.len() == MAX_PEERS {
            let Some(victim) = self.victim(peers, owner, id, recoverable(&peer)) else {
                // All entries protected. Skip incidental participants without
                // turning cache pressure into a vault error or a disconnect.
                if let Some(slot) = self.dialogs.get_mut(&id) {
                    *slot = Some(peer);
                }
                return;
            };
            let old = peers.remove(&victim);
            self.unsaved.remove(&victim);
            if let Some(slot) = self.dialogs.get_mut(&victim) {
                *slot = old;
            }
        }
        peers.insert(id, peer);
        self.changed(id);
        self.ordinary.push_back(id);
    }

    pub(super) fn cache(
        &mut self,
        peers: &mut HashMap<Id, PeerInfo>,
        owner: Option<Id>,
        id: Id,
        peer: PeerInfo,
    ) -> Result<(), VaultError> {
        let old = peers
            .get_mut(&id)
            .or_else(|| self.dialogs.get_mut(&id)?.as_mut());
        if let Some(old) = old {
            let previous = old.auth();
            if !old.extend_info(&peer) {
                return Err(VaultError::Corrupt);
            }
            let promote = owner == Some(id) || recoverable(old);
            if old.auth() != previous && peers.contains_key(&id) {
                self.changed(id);
            }
            if promote {
                self.promote(peers, owner, id);
            }
        } else {
            self.insert(peers, owner, id, peer);
        }
        Ok(())
    }

    fn promote(&mut self, peers: &mut HashMap<Id, PeerInfo>, owner: Option<Id>, id: Id) {
        if let Some(info) = self.dialogs.get_mut(&id).and_then(Option::take) {
            self.insert(peers, owner, id, info);
        }
    }
}

fn id(peer: PeerId) -> Result<Id, VaultError> {
    Id::from_bot_api_dialog_id(peer.0).ok_or(VaultError::Corrupt)
}

impl AccountSession {
    // names() uses Grammers' unchecked ID projection. Preserve validation
    // before projecting any titles or reserving slots for a dialog page.
    pub(crate) fn validate_peers(&self, peers: &[PeerInfo]) -> Result<(), VaultError> {
        let mut owner = self.lock()?.owner;
        for peer in peers {
            let id = checked_id(peer).ok_or(VaultError::Corrupt)?;
            if matches!(
                peer,
                PeerInfo::User {
                    is_self: Some(true),
                    ..
                }
            ) && owner.replace(id).is_some_and(|previous| previous != id)
            {
                return Err(VaultError::Corrupt);
            }
        }
        Ok(())
    }

    pub(crate) fn cache_dialogs(
        &self,
        peers: Vec<PeerInfo>,
        dialogs: impl Iterator<Item = PeerId>,
    ) -> Result<(), VaultError> {
        let mut data = self.lock()?;
        for dialog in dialogs {
            if data.retention.dialogs.len() == DIALOGS {
                break;
            }
            data.retention.dialogs.entry(id(dialog)?).or_default();
        }
        for peer in peers {
            data.cache(peer)?;
        }
        Ok(())
    }

    pub(crate) fn protect_open(&self, peer: PeerId) -> Result<(), VaultError> {
        let id = id(peer)?;
        let mut data = self.lock()?;
        let Snapshot {
            retention,
            peers,
            owner,
            ..
        } = &mut *data;
        retention.open.retain(|p| *p != id);
        retention.open.push_back(id);
        if retention.open.len() > OPEN {
            retention.open.pop_front();
        }
        retention.promote(peers, *owner, id);
        Ok(())
    }

    // A timeout may drop the connection immediately after staging a send.
    // Persist a new, refreshed or promoted recipient before accepting the
    // intent. Changes to unrelated peers can wait for the normal flush.
    pub(crate) fn prepare_recipient(
        &self,
        peer: PeerId,
        vault: &dyn Vault,
    ) -> Result<(), VaultError> {
        self.protect_open(peer)?;
        let unsaved = self.lock()?.retention.unsaved.contains(&id(peer)?);
        if unsaved {
            self.checkpoint(vault)?;
        }
        Ok(())
    }

    pub(crate) fn protect_pending(
        &self,
        pending: impl Iterator<Item = PeerId>,
    ) -> Result<(), VaultError> {
        let pending = pending.map(id).collect::<Result<HashSet<_>, _>>()?;
        if pending.len() > PENDING {
            return Err(VaultError::Corrupt);
        }
        let mut data = self.lock()?;
        let Snapshot {
            retention,
            peers,
            owner,
            ..
        } = &mut *data;
        // Install the complete set before promoting any one of its members.
        retention.pending = pending;
        for id in retention.pending.clone() {
            retention.promote(peers, *owner, id);
        }
        Ok(())
    }
}
