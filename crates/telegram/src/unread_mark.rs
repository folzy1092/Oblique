// SPDX-License-Identifier: GPL-3.0-or-later
//! Manual unread marks for this connection's loaded dialogs only. Neither a
//! read receipt nor an unread counter establishes or clears a manual mark.
use std::collections::{BTreeMap, HashMap};

use grammers_client::tl::enums as e;
use grammers_session::updates::UpdateAndPeers;

use crate::{Dialog, Event, GroupInfo, PeerId, chats, mute::Stamp};

// Match the session peer limit. Never evict a watch while its badge may
// still be visible. Additional dialogs retain their actual unread count.
const MAX_DIALOGS: usize = 40_000;

struct Snapshot {
    stamp: Stamp,
    marked: Option<bool>,
    unavailable: bool,
}

#[derive(Default)]
pub(crate) struct Loaded(HashMap<PeerId, Snapshot>);

impl Loaded {
    pub(crate) fn watch(&mut self, dialogs: &mut [Dialog], stamp: Stamp) {
        for dialog in dialogs {
            // Overlapping pages must not overwrite live changes. Group
            // revocations have already been applied before this page.
            if let Some(current) = self.0.get(&dialog.peer) {
                dialog.unread_mark = current.marked;
            } else if self.0.len() < MAX_DIALOGS {
                let unavailable = matches!(dialog.group.as_deref(), Some(GroupInfo::Unavailable));
                if unavailable {
                    dialog.unread_mark = None;
                }
                self.0.insert(
                    dialog.peer,
                    Snapshot {
                        stamp,
                        marked: dialog.unread_mark,
                        unavailable,
                    },
                );
            } else {
                dialog.unread_mark = None;
            }
        }
    }

    // The outcome of this account's own change, None when the server may or may
    // not have made it. See `mute::Loaded::settle`.
    pub(crate) fn settle(&mut self, peer: PeerId, marked: Option<bool>, stamp: Stamp) {
        if let Some(current) = self.0.get_mut(&peer)
            && !current.unavailable
        {
            current.marked = marked;
            current.stamp.advance(stamp);
        }
    }

    pub(crate) fn forget(&mut self, peer: PeerId) {
        self.0.remove(&peer);
    }

    pub(crate) fn groups(&mut self, event: &Event, stamp: Stamp) {
        let Event::Groups(groups) = event else { return };
        for (peer, info) in groups {
            let Some(current) = self.0.get_mut(peer) else {
                continue;
            };
            let unavailable = matches!(info.as_ref(), GroupInfo::Unavailable);
            if current.unavailable != unavailable {
                // The same Groups event clears the UI. After rejoining, even
                // the old value must be confirmed by a newer packet.
                current.unavailable = unavailable;
                current.marked = None;
                current.stamp.advance(stamp);
            }
        }
    }

    pub(crate) fn changes(&mut self, batch: &UpdateAndPeers, stamp: Stamp) -> Vec<Event> {
        let mut pending = BTreeMap::new();
        for (update, _) in &batch.0 {
            let e::Update::DialogUnreadMark(update) = update else {
                continue;
            };
            // Saved subdialogs, folder and community entries have other scopes.
            let e::DialogPeer::Peer(target) = &update.peer else {
                continue;
            };
            if update.saved_peer_id.is_some() {
                continue;
            }
            let Ok(peer) = chats::peer_id(&target.peer) else {
                continue;
            };
            let Some(current) = self.0.get_mut(&peer) else {
                continue;
            };
            if current.unavailable {
                continue;
            }
            let next = current
                .stamp
                .reconcile(stamp, current.marked, Some(update.unread), None);
            if next != current.marked {
                pending.entry(peer.0).or_insert(current.marked);
                current.marked = next;
            }
        }
        // A conflicting batch can only revoke a hint. Do not expose an
        // intermediate badge or enqueue repeated values for the same row.
        pending
            .into_iter()
            .filter_map(|(id, previous)| {
                let peer = PeerId(id);
                let marked = self.0[&peer].marked;
                (marked != previous).then_some(Event::DialogUnreadMark { peer, marked })
            })
            .collect()
    }
}
