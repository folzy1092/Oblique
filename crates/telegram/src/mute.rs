// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only dialog overrides for one connection. No category defaults, sound
//! settings, message previews or system notification policy are inferred here.
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Instant, SystemTime};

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

// NotifySettings has no pts. GetDialogs has no server timestamp, so fall
// back to the local response second until a fresh server state is available.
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
    reference: i32,
}

impl Stamp {
    // A page may predate the first trusted state (e.g. during restore).
    // That later sample bounds the page in server time. Never move an
    // actual live watermark: those dates already share the server clock.
    fn align(&mut self, packet: Self) {
        if !self.live && self.reference == 0 && packet.reference > 0 {
            self.date = packet.reference;
            self.reference = packet.reference;
        }
    }

    pub(crate) fn advance(&mut self, packet: Self) {
        self.align(packet);
        if packet.date > self.date {
            *self = packet;
        }
    }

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
        self.align(packet);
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

    pub(crate) fn live(self, packet: &UpdatesLike) -> Self {
        let date = match packet {
            UpdatesLike::Updates(e::Updates::UpdateShort(u)) => u.date,
            UpdatesLike::Updates(e::Updates::Updates(u)) => u.date,
            UpdatesLike::Updates(e::Updates::Combined(u)) => u.date,
            _ => return self,
        };
        if self.date == i32::MAX
            || !(1..i32::MAX).contains(&date)
            || date > self.date.saturating_add(1)
        {
            return self;
        }
        Self {
            date,
            live: true,
            ..self
        }
    }

    // A replayed difference or an untrusted date may revoke a displayed hint,
    // but must never assert a new setting or advance the clock into the future.
    pub(crate) fn uncertain(wall: SystemTime) -> Self {
        Self {
            date: second(wall),
            live: false,
            reference: 0,
        }
    }
}

struct Snapshot {
    unavailable: bool,
    stamp: Stamp,
    mute: DialogMute,
}

#[derive(Default)]
pub(crate) struct Loaded {
    rows: HashMap<PeerId, Snapshot>,
    reference: Option<(i32, Instant)>,
    /// How far ahead of this computer's clock it was, for the window.
    ahead: Arc<AtomicI64>,
}

impl Loaded {
    pub(crate) fn new(ahead: Arc<AtomicI64>) -> Self {
        Self {
            ahead,
            ..Default::default()
        }
    }

    // Only a fresh GetState or the terminal common difference may supply
    // this connection's clock. A socket packet cannot validate itself.
    pub(crate) fn observe_server(&mut self, date: i32, now: Instant) {
        if (1..i32::MAX).contains(&date)
            && self.reference.is_none_or(|(old, at)| {
                date > old && (date - old) as u64 > now.saturating_duration_since(at).as_secs()
            })
        {
            self.reference = Some((date, now));
            let wall = second(SystemTime::now());
            self.ahead
                .store(i64::from(date) - i64::from(wall), Ordering::Relaxed);
        }
    }

    pub(crate) fn stamp(&self, wall: SystemTime, now: Instant) -> Stamp {
        match (self.server(now), self.reference) {
            (Some(date), Some((reference, _))) => Stamp {
                date,
                live: false,
                reference,
            },
            _ => Stamp::uncertain(wall),
        }
    }

    /// The server's time, once it is known.
    pub(crate) fn server(&self, now: Instant) -> Option<i32> {
        let (reference, at) = self.reference?;
        let elapsed = now.saturating_duration_since(at).as_secs();
        Some(reference.saturating_add(elapsed.try_into().unwrap_or(i32::MAX)))
    }

    pub(crate) fn watch(&mut self, dialogs: &mut [Dialog], stamp: Stamp) {
        for dialog in dialogs {
            // The desktop keeps the first row across overlapping pages.
            if let Some(current) = self.rows.get(&dialog.peer) {
                dialog.mute = current.mute;
            } else if self.rows.len() < 40_000 {
                let unavailable =
                    matches!(dialog.group.as_deref(), Some(crate::GroupInfo::Unavailable));
                if unavailable {
                    dialog.mute = DialogMute::Unknown;
                }
                self.rows.insert(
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

    // The outcome of this account's own change, `Unknown` when the server may
    // or may not have made it. A delayed packet from before it can only make
    // the value doubtful, as after a page.
    pub(crate) fn settle(&mut self, peer: PeerId, mute: DialogMute, stamp: Stamp) {
        if let Some(current) = self.rows.get_mut(&peer)
            && !current.unavailable
        {
            current.mute = mute;
            current.stamp.advance(stamp);
        }
    }

    // Loss of access also clears the desktop badge. Keep both sides in
    // sync so a later identical setting can be delivered after rejoining.
    pub(crate) fn groups(&mut self, event: &Event, stamp: Stamp) {
        let Event::Groups(groups) = event else { return };
        for (peer, info) in groups {
            let Some(current) = self.rows.get_mut(peer) else {
                continue;
            };
            let unavailable = matches!(info.as_ref(), crate::GroupInfo::Unavailable);
            if unavailable != current.unavailable {
                current.unavailable = unavailable;
                current.mute = DialogMute::Unknown;
                current.stamp.advance(stamp);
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
            let Some(current) = self.rows.get_mut(&peer) else {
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
                let mute = self.rows[&peer].mute;
                (mute != previous).then_some(Event::DialogMute { peer, mute })
            })
            .collect()
    }
}
