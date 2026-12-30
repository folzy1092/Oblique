// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only dialog overrides for one connection. No category defaults, sound
//! settings, message previews or system notification policy are inferred here.
use std::collections::{BTreeMap, HashMap};
use std::time::SystemTime;

use grammers_client::tl::enums as e;
use grammers_session::updates::{UpdateAndPeers, UpdatesLike};

use crate::dialog_mute::{DialogMute, MuteSetting};
use crate::{Dialog, Event, PeerId, chats};

pub(crate) fn project(settings: &e::PeerNotifySettings) -> DialogMute {
    let e::PeerNotifySettings::Settings(settings) = settings;
    match settings.mute_until {
        None => DialogMute::Inherit,
        Some(value) => MuteSetting::from_protocol(i64::from(value))
            .map(DialogMute::Explicit)
            .unwrap_or(DialogMute::Unknown),
    }
}

// NotifySettings has no pts. GetDialogs has no server timestamp, so use the
// local response second as a conservative floor. Never use a message's date.
fn second(wall: SystemTime) -> i32 {
    wall.duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .and_then(|d| d.as_secs().try_into().ok())
        .unwrap_or(i32::MAX)
}

#[derive(Clone, Copy)]
pub(crate) struct Stamp {
    pub(crate) date: i32,
    live: bool,
}

impl Stamp {
    // Only two live timestamps share a clock. A page may be dated ahead
    // of the server. An older, conflicting packet cannot establish a value
    // over a page, but must revoke the possibly stale hint. Keep the floor
    // until a newer packet arrives, including after a no-op or a tie.
    pub(crate) fn reconcile<T: Copy + Eq>(
        &mut self,
        packet: Self,
        previous: T,
        incoming: T,
        unknown: T,
    ) -> T {
        if packet.date > self.date {
            *self = packet;
            if packet.live {
                return incoming;
            }
        } else if packet.live && ((self.live && packet.date < self.date) || incoming == previous) {
            return previous;
        }
        unknown
    }

    pub(crate) fn live(packet: &UpdatesLike, wall: SystemTime) -> Self {
        let date = match packet {
            UpdatesLike::Updates(e::Updates::UpdateShort(u)) => u.date,
            UpdatesLike::Updates(e::Updates::Updates(u)) => u.date,
            UpdatesLike::Updates(e::Updates::Combined(u)) => u.date,
            _ => return Self::uncertain(wall),
        };
        let now = second(wall);
        if now == i32::MAX || date <= 0 || date > now.saturating_add(1) {
            return Self::uncertain(wall);
        }
        Self { date, live: true }
    }

    // A replayed difference or an untrusted date may revoke a displayed hint,
    // but must never assert a new setting or advance the clock into the future.
    pub(crate) fn uncertain(wall: SystemTime) -> Self {
        Self {
            date: second(wall),
            live: false,
        }
    }
}

struct Snapshot {
    unavailable: bool,
    stamp: Stamp,
    mute: DialogMute,
}

#[derive(Default)]
pub(crate) struct Loaded(HashMap<PeerId, Snapshot>);

impl Loaded {
    pub(crate) fn watch(&mut self, dialogs: &mut [Dialog], wall: SystemTime) {
        let stamp = Stamp::uncertain(wall);
        for dialog in dialogs {
            // The desktop keeps the first row across overlapping pages.
            if let Some(current) = self.0.get(&dialog.peer) {
                dialog.mute = current.mute;
            } else if self.0.len() < 40_000 {
                let unavailable =
                    matches!(dialog.group.as_deref(), Some(crate::GroupInfo::Unavailable));
                if unavailable {
                    dialog.mute = DialogMute::Unknown;
                }
                self.0.insert(
                    dialog.peer,
                    Snapshot {
                        unavailable,
                        stamp,
                        mute: dialog.mute,
                    },
                );
            } else {
                // Match the session peer bound. No badge without a watch.
                dialog.mute = DialogMute::Unknown;
            }
        }
    }

    // Loss of access also clears the desktop badge. Keep both sides in
    // sync so a later identical setting can be delivered after rejoining.
    pub(crate) fn groups(&mut self, event: &Event, stamp: Stamp) {
        let Event::Groups(groups) = event else { return };
        for (peer, info) in groups {
            let Some(current) = self.0.get_mut(peer) else {
                continue;
            };
            let unavailable = matches!(info.as_ref(), crate::GroupInfo::Unavailable);
            if unavailable != current.unavailable {
                current.unavailable = unavailable;
                current.mute = DialogMute::Unknown;
                if stamp.date > current.stamp.date {
                    current.stamp = stamp;
                }
            }
        }
    }

    pub(crate) fn changes(&mut self, batch: &UpdateAndPeers, stamp: Stamp) -> Vec<Event> {
        let mut changes = BTreeMap::new();
        for (update, _) in &batch.0 {
            let e::Update::NotifySettings(update) = update else {
                continue;
            };
            // Topics, communities and category-wide settings are not dialogs.
            let e::NotifyPeer::Peer(target) = &update.peer else {
                continue;
            };
            let Ok(peer) = chats::peer_id(&target.peer) else {
                continue;
            };
            let Some(current) = self.0.get_mut(&peer) else {
                continue;
            };
            if current.unavailable {
                continue;
            }
            let mute = current.stamp.reconcile(
                stamp,
                current.mute,
                project(&update.notify_settings),
                DialogMute::Unknown,
            );
            if mute != current.mute {
                changes.entry(peer.0).or_insert(current.mute);
                current.mute = mute;
            }
        }
        // Never expose conflicting intermediate states, even if the UI wakes
        // between two sends. At most one replacement per affected dialog.
        changes
            .into_iter()
            .filter_map(|(id, previous)| {
                let peer = PeerId(id);
                let mute = self.0[&peer].mute;
                (mute != previous).then_some(Event::DialogMute { peer, mute })
            })
            .collect()
    }
}
