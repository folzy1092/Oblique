// SPDX-License-Identifier: GPL-3.0-or-later
//! Account-wide mute settings for chats without their own (OB-MUTE-03).
//! MawGram 005e8da8, data/notify/data_notify_settings.cpp. Read-only, and
//! never saved. Nothing here changes what the server delivers.
use grammers_client::tl::{enums as e, functions as f};
use grammers_session::updates::UpdateAndPeers;
use std::time::{Instant, SystemTime};

use crate::dialog_mute::{DialogMute, MuteSetting};
use crate::mute::{self, Stamp};
use crate::sounds::Whose;
use crate::wire::Wire;
use crate::{Event, Failure, GroupInfo, GroupKind, PeerId};

/// What a chat inherits. `None` is not known, never "audible". After an update
/// which contradicts the known value it asks for a new `Command::NotifyDefaults`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NotifyDefaults {
    pub users: Option<MuteSetting>,
    pub groups: Option<MuteSetting>,
    pub channels: Option<MuteSetting>,
    /// The person who signed in, whose own chat is Saved Messages.
    pub owner: Option<PeerId>,
}

/// Replies in production and in the test environment, Verification Codes.
pub(crate) const SERVICE_CHATS: [PeerId; 3] = [PeerId(1271266957), PeerId(708513), PeerId(489000)];

impl NotifyDefaults {
    /// The category of one chat, as in `DefaultNotifyType`. A community and
    /// its chats first follow settings which are not read yet, and an
    /// unavailable group has none.
    pub fn of(&self, peer: PeerId, group: Option<&GroupInfo>) -> Option<MuteSetting> {
        match group {
            None if peer.0 > 0 => self.users,
            Some(GroupInfo::Active(group)) if !group.community => match group.kind {
                GroupKind::Broadcast => self.channels,
                GroupKind::Community => None,
                _ => self.groups,
            },
            _ => None,
        }
    }

    /// MawGram never marks these chats as muted, whatever their setting is.
    pub fn without_badge(&self, peer: PeerId) -> bool {
        self.owner == Some(peer) || SERVICE_CHATS.contains(&peer)
    }
}

/// Longer than a slow answer, much shorter than an ordinary request, because
/// the user's next command waits for it.
pub(crate) const PATIENCE: std::time::Duration = std::time::Duration::from_secs(8);

/// `Unknown` stands for a value that two sources contradict.
fn project(settings: &e::PeerNotifySettings) -> DialogMute {
    match crate::mute::project(settings) {
        // MawGram treats a category without a value as muted.
        DialogMute::Inherit => DialogMute::Explicit(MuteSetting::Forever),
        known => known,
    }
}

/// Three categories in the order of `NotifyDefaults`. Empty until the server
/// has answered for all of them.
#[derive(Default)]
pub(crate) struct Loaded {
    rows: Option<[(DialogMute, Stamp); 3]>,
    owner: Option<PeerId>,
}

impl Loaded {
    fn event(&self) -> Event {
        let [users, groups, channels] = match &self.rows {
            Some(rows) => rows.each_ref().map(|(mute, _)| match mute {
                DialogMute::Explicit(setting) => Some(*setting),
                _ => None,
            }),
            None => [None; 3],
        };
        Event::NotifyDefaults(NotifyDefaults {
            users,
            groups,
            channels,
            owner: self.owner,
        })
    }

    #[cfg(test)]
    pub(crate) fn known(&self) -> [Option<MuteSetting>; 3] {
        let Event::NotifyDefaults(d) = self.event() else {
            unreachable!()
        };
        [d.users, d.groups, d.channels]
    }

    pub(crate) async fn load(
        &mut self,
        wire: &Wire,
        clock: &mute::Loaded,
    ) -> Result<Event, Failure> {
        let ask = async |peer, whose| {
            let request = f::account::GetNotifySettings { peer };
            wire.invoke(&request).await.map(|reply| {
                wire.sounds.learn(whose, &reply);
                project(&reply)
            })
        };
        // Together they hold up the next command for one round trip, not three.
        let answers = async {
            tokio::try_join!(
                ask(e::InputNotifyPeer::InputNotifyUsers, Whose::People),
                ask(e::InputNotifyPeer::InputNotifyChats, Whose::Groups),
                ask(e::InputNotifyPeer::InputNotifyBroadcasts, Whose::Channels),
            )
        };
        let (users, groups, channels) = tokio::time::timeout(PATIENCE, answers)
            .await
            .map_err(|_| Failure::Timeout)??;
        // The replies have no date. Take the server's clock as for a page of
        // chats: an update from the same second wins only when it agrees.
        let stamp = clock.stamp(SystemTime::now(), Instant::now());
        self.rows = Some([users, groups, channels].map(|mute| (mute, stamp)));
        self.owner = wire.session.owner()?.map(PeerId);
        Ok(self.event())
    }

    /// A later change on any device. Nothing before the first answer, which
    /// is newer than such an update anyway.
    pub(crate) fn changes(&mut self, batch: &UpdateAndPeers, stamp: Stamp) -> Option<Event> {
        let rows = self.rows.as_mut()?;
        let before = rows.map(|(mute, _)| mute);
        for (update, _) in &batch.0 {
            let e::Update::NotifySettings(update) = update else {
                continue;
            };
            let row = match update.peer {
                e::NotifyPeer::NotifyUsers => &mut rows[0],
                e::NotifyPeer::NotifyChats => &mut rows[1],
                e::NotifyPeer::NotifyBroadcasts => &mut rows[2],
                _ => continue,
            };
            row.0 = row.1.reconcile(
                stamp,
                row.0,
                project(&update.notify_settings),
                DialogMute::Unknown,
            );
        }
        (rows.map(|(mute, _)| mute) != before).then(|| self.event())
    }
}
