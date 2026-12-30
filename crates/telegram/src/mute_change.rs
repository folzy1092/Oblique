// SPDX-License-Identifier: GPL-3.0-or-later
//! Mute one chat or end its mute (OB-MUTE-04). MawGram 005e8da8, menu/menu_mute.cpp
//! and data/notify/data_peer_notify_settings.cpp.
use std::time::{Instant, SystemTime};

use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::Session;
use grammers_session::types::{ChannelKind, PeerInfo};

use crate::dialog_mute::{DialogMute, MuteSetting};
use crate::wire::Wire;
use crate::{Event, Failure, PeerId, chats, mute};

/// What the user chose for one chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuteChange {
    /// Seconds from now by the server's clock, not by this computer's.
    For(u32),
    Forever,
    Off,
}

/// The longest period in MawGram's list, three months of 31 days.
const LONGEST: u32 = 86_400 * 31 * 3;

impl MuteChange {
    pub(crate) fn valid(self) -> bool {
        !matches!(self, Self::For(seconds) if !(1..=LONGEST).contains(&seconds))
    }

    fn until(self, now: i32) -> Result<i32, Failure> {
        match self {
            Self::Off => Ok(0),
            Self::Forever => Ok(i32::MAX),
            // The maximum means forever, so no date may reach it.
            Self::For(seconds) => i32::try_from(seconds)
                .ok()
                .and_then(|period| now.checked_add(period))
                .filter(|until| *until < i32::MAX)
                .ok_or(Failure::State),
        }
    }
}

pub(crate) async fn set(
    wire: &Wire,
    clock: &mut mute::Loaded,
    peer: PeerId,
    change: MuteChange,
) -> Result<Event, Failure> {
    let target = chats::resolve(wire, peer).await?;
    let community = matches!(
        wire.session.peer(target.id).await?,
        Some(PeerInfo::Channel {
            kind: Some(ChannelKind::Community),
            ..
        })
    );
    // Saved Messages never notify, and a community has a request of its own.
    if community || wire.session.owner()? == Some(peer.0) {
        return Err(Failure::Unsupported);
    }
    let notify: e::InputNotifyPeer = t::InputNotifyPeer {
        peer: target.into(),
    }
    .into();
    // The request replaces every setting of the chat, and an absent one falls
    // back to the account's. Read them first so that only the mute changes.
    let e::PeerNotifySettings::Settings(old) = wire
        .invoke(&f::account::GetNotifySettings {
            peer: notify.clone(),
        })
        .await?;
    let until = change.until(clock.stamp(SystemTime::now(), Instant::now()).date)?;
    let settings = t::InputPeerNotifySettings {
        show_previews: old.show_previews,
        silent: old.silent,
        mute_until: Some(until),
        sound: old.other_sound,
        stories_muted: old.stories_muted,
        stories_hide_sender: old.stories_hide_sender,
        stories_sound: old.stories_other_sound,
    };
    if !wire
        .invoke(&f::account::UpdateNotifySettings {
            peer: notify,
            settings: settings.into(),
        })
        .await?
    {
        return Err(Failure::Denied);
    }
    let mute = MuteSetting::from_protocol(i64::from(until)).map_err(|_| Failure::Protocol)?;
    let mute = DialogMute::Explicit(mute);
    clock.confirm(peer, mute, clock.stamp(SystemTime::now(), Instant::now()));
    Ok(Event::DialogMute { peer, mute })
}
