// SPDX-License-Identifier: GPL-3.0-or-later
//! Account-wide mute settings for chats without their own (OB-MUTE-03).
//! MawGram 005e8da8, data/notify/data_notify_settings.cpp. Read-only, and
//! never saved. Nothing here changes what the server delivers.
use grammers_client::tl::{enums as e, functions as f};
use grammers_session::updates::UpdateAndPeers;

use crate::dialog_mute::{DialogMute, MuteSetting};
use crate::mute::Stamp;
use crate::wire::Wire;
use crate::{Event, Failure, GroupInfo, GroupKind, PeerId};

/// What a chat inherits. `None` is not known, never "audible". After an update
/// which contradicts the known value it asks for a new `Command::NotifyDefaults`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NotifyDefaults {
    pub users: Option<MuteSetting>,
    pub groups: Option<MuteSetting>,
    pub channels: Option<MuteSetting>,
}

impl NotifyDefaults {
    /// The category of one chat, as in `DefaultNotifyType`. A community has
    /// settings of another kind, and an unavailable group has none.
    pub fn of(&self, peer: PeerId, group: Option<&GroupInfo>) -> Option<MuteSetting> {
        match group {
            None if peer.0 > 0 => self.users,
            Some(GroupInfo::Active(group)) => match group.kind {
                GroupKind::Broadcast => self.channels,
                GroupKind::Community => None,
                _ => self.groups,
            },
            _ => None,
        }
    }
}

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
pub(crate) struct Loaded(Option<[(DialogMute, Stamp); 3]>);

impl Loaded {
    fn event(&self) -> Event {
        let [users, groups, channels] = match &self.0 {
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
        })
    }

    pub(crate) async fn load(&mut self, wire: &Wire) -> Result<Event, Failure> {
        let ask = async |peer| {
            let request = f::account::GetNotifySettings { peer };
            wire.invoke(&request).await.map(|reply| project(&reply))
        };
        // Together they hold up the next command for one round trip, not three.
        let (users, groups, channels) = tokio::try_join!(
            ask(e::InputNotifyPeer::InputNotifyUsers),
            ask(e::InputNotifyPeer::InputNotifyChats),
            ask(e::InputNotifyPeer::InputNotifyBroadcasts),
        )?;
        // The replies have no date. An update from the same second wins only
        // when it agrees, exactly as for a page of chats.
        let stamp = Stamp::uncertain(std::time::SystemTime::now());
        self.0 = Some([users, groups, channels].map(|mute| (mute, stamp)));
        Ok(self.event())
    }

    /// A later change on any device. Nothing before the first answer, which
    /// is newer than such an update anyway.
    pub(crate) fn changes(&mut self, batch: &UpdateAndPeers, stamp: Stamp) -> Option<Event> {
        let rows = self.0.as_mut()?;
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
