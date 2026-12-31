// SPDX-License-Identifier: GPL-3.0-or-later
//! Mute one chat or end its mute (OB-MUTE-04). MawGram 005e8da8, menu/menu_mute.cpp
//! and data/notify/data_peer_notify_settings.cpp.
use std::time::{Instant, SystemTime};

use grammers_client::tl::{
    Identifiable, RemoteCall, Serializable, enums as e, functions as f, types as t,
};
use grammers_session::Session;
use grammers_session::types::{ChannelKind, PeerInfo};

use crate::dialog_mute::{DialogMute, MuteSetting};
use crate::notify_defaults::PATIENCE;
use crate::wire::Wire;
use crate::{Failure, PeerId, chats, mute};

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
}

/// For the two reads before the change. Nothing has happened yet, so a slow or
/// odd answer refuses this one action instead of dropping the connection. A
/// setting unknown to this version is refused too, or the change would drop it.
pub(crate) async fn read<R: RemoteCall + Identifiable>(
    wire: &Wire,
    request: &R,
) -> Result<R::Return, Failure>
where
    R::Return: Serializable,
{
    match tokio::time::timeout(PATIENCE, wire.checked(request)).await {
        Err(_) | Ok(Err(Failure::Timeout | Failure::Protocol)) => Err(Failure::Server),
        Ok(reply) => reply,
    }
}

pub(crate) async fn set(
    wire: &Wire,
    clock: &mut mute::Loaded,
    peer: PeerId,
    change: MuteChange,
) -> Result<DialogMute, Failure> {
    let write = f::account::UpdateNotifySettings::CONSTRUCTOR_ID;
    wire.limits.check(write, None)?;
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
    // A period counted from a wrong clock could end before it starts.
    if matches!(change, MuteChange::For(_)) && clock.server(Instant::now()).is_none() {
        let e::updates::State::State(state) = read(wire, &f::updates::GetState {}).await?;
        clock.observe_server(state.date, Instant::now());
    }
    // The request replaces every setting of the chat, and an absent one falls
    // back to the account's. Read them right before, so that only the mute
    // changes. Another device could still change something in between.
    let request = f::account::GetNotifySettings {
        peer: notify.clone(),
    };
    let e::PeerNotifySettings::Settings(old) = read(wire, &request).await?;
    let until = match change {
        MuteChange::Off => 0,
        MuteChange::Forever => i32::MAX,
        // The maximum means forever, so no date may reach it.
        MuteChange::For(seconds) => clock
            .server(Instant::now())
            .zip(i32::try_from(seconds).ok())
            .and_then(|(now, period)| now.checked_add(period))
            .filter(|until| *until < i32::MAX)
            .ok_or(Failure::Server)?,
    };
    let mute = MuteSetting::from_protocol(i64::from(until)).map_err(|_| Failure::Server)?;
    let settings = t::InputPeerNotifySettings {
        show_previews: old.show_previews,
        silent: old.silent,
        mute_until: Some(until),
        sound: old.other_sound,
        stories_muted: old.stories_muted,
        stories_hide_sender: old.stories_hide_sender,
        stories_sound: old.stories_other_sound,
    };
    let request = f::account::UpdateNotifySettings {
        peer: notify,
        settings: settings.into(),
    };
    let answer = wire.invoke(&request).await.map_err(Failure::from);
    let (mute, outcome) = match answer {
        Ok(true) => (DialogMute::Explicit(mute), Ok(())),
        Ok(false) => return Err(Failure::Denied),
        // An error of the server says nothing about what it had done before.
        Err(Failure::Server) => (DialogMute::Unknown, Err(Failure::Unconfirmed)),
        Err(error) => return Err(error),
    };
    let stamp = clock.stamp(SystemTime::now(), Instant::now());
    clock.settle(peer, mute, stamp);
    outcome.map(|()| mute)
}
