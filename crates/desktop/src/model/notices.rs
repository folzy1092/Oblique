// SPDX-License-Identifier: GPL-3.0-or-later
//! What the chat list knows for a notification (OB-NOTIFY-01).
use super::{DialogPage, Model};
use crate::notification_policy::{Chat, Chats, Place};
use oblique_telegram::dialog_mute::{MuteSetting, MuteState, UnixTime};
use oblique_telegram::{Auth, Dialog, GroupInfo, GroupKind, MessageId, PeerId, Whose};
use std::time::{Duration, Instant};

/// The chat list for one look at the notifications, with the chats which are
/// in front of the person.
pub(crate) struct Seen<'a> {
    pub model: &'a Model,
    pub front: [Option<PeerId>; 2],
}

impl Chats for Seen<'_> {
    fn place(&self, peer: PeerId) -> Place<'_> {
        // It may have been muted while there was no connection.
        let told = !self.model.untold.contains(&peer);
        if let Some(dialog) = self.model.dialog(peer).filter(|_| told) {
            Place::Listed(
                self.model
                    .notice_chat(dialog, self.front.contains(&Some(peer))),
            )
        } else if self.model.folders.plan.given_up(peer) {
            Place::Lost(self.model.lost_muted(peer))
        } else {
            Place::Awaited
        }
    }

    fn muted(&self, person: PeerId, now: UnixTime) -> Option<bool> {
        let model = self.model;
        if model.untold.contains(&person) {
            return None;
        }
        if let Some(dialog) = model.dialog(person) {
            let mute = dialog.mute.effective(model.mute_default(dialog), now);
            return mute.is_muted();
        }
        // A group which speaks for its administrators has no setting here.
        let people = model.notify_defaults.users;
        (person.0 < 0)
            .then_some(true)
            .or_else(|| muted(people, now))
    }
}

fn muted(setting: Option<MuteSetting>, now: UnixTime) -> Option<bool> {
    setting.and_then(|setting| setting.effective(now).is_muted())
}

impl Model {
    fn notice_chat<'a>(&'a self, dialog: &'a Dialog, front: bool) -> Chat<'a> {
        let peer = dialog.peer;
        let read = if self.group_unavailable(peer) {
            // Nothing in it may be seen any more.
            MessageId(i32::MAX)
        } else {
            dialog.read_inbox_max_id
        };
        let newest = || self.timelines.get(&peer).is_some_and(|t| t.at_bottom);
        let open = dialog.group.as_deref().is_none_or(GroupInfo::may_copy);
        Chat {
            title: &dialog.title,
            mute: dialog.mute,
            inherited: self.mute_default(dialog),
            soundless: self.soundless(dialog),
            read,
            front: front && newest(),
            protected: !open || self.closed_sharing.contains(&peer),
        }
    }

    /// MawGram takes the chat's own choice, except for Saved Messages, and then
    /// the one for its category.
    fn soundless(&self, dialog: &Dialog) -> bool {
        let peer = dialog.peer;
        let category = match dialog.group.as_deref() {
            _ if peer.0 > 0 => Whose::People,
            Some(GroupInfo::Active(group)) if group.kind == GroupKind::Broadcast => Whose::Channels,
            _ => Whose::Groups,
        };
        let own = self.sounds.get(&Whose::Chat(peer));
        let own = own.filter(|_| self.notify_defaults.owner != Some(peer));
        own.or_else(|| self.sounds.get(&category)) == Some(&false)
    }

    /// Whether a chat which no answer describes is muted: as the person has set
    /// it before the break, or else by default. The number of a large group does
    /// not differ from that of a channel.
    fn lost_muted(&self, peer: PeerId) -> Option<bool> {
        let now = self.folder_time()?;
        let known = self.dialog(peer).and_then(|dialog| {
            let mute = dialog.mute.effective(self.mute_default(dialog), now);
            mute.is_muted()
        });
        if known.is_some() {
            return known;
        }
        let defaults = &self.notify_defaults;
        let groups = muted(defaults.groups, now);
        if peer.0 > 0 {
            muted(defaults.users, now)
        } else if peer.0 > -1_000_000_000_000 {
            groups
        } else {
            groups.filter(|_| groups == muted(defaults.channels, now))
        }
    }

    /// The number for the taskbar button, and whether all of it is muted. A
    /// marked chat counts as one message. The archive stays out: it is loaded
    /// only when the person opens it, and the number must not jump then.
    #[cfg(all(test, feature = "lab"))]
    pub(crate) fn unread_total(&self, now: UnixTime, with_muted: bool) -> (u32, bool) {
        Self::unread_sum(self.unread_chats(now), with_muted)
    }

    /// The chats with unread messages, their number and whether they are muted.
    pub(crate) fn unread_chats(&self, now: UnixTime) -> impl Iterator<Item = (PeerId, u32, bool)> {
        let open = self.dialogs.iter().filter(|dialog| !dialog.archived);
        open.filter_map(move |dialog| {
            let unread = match dialog.unread {
                0 => u32::from(dialog.unread_mark == Some(true)),
                count => count,
            };
            let gone = self.group_unavailable(dialog.peer) || self.moved(dialog.peer);
            if unread == 0 || gone {
                return None;
            }
            let mute = dialog.mute.effective(self.mute_default(dialog), now);
            Some((dialog.peer, unread, mute.is_muted() == Some(true)))
        })
    }

    /// How long until the first muted chat with unread messages gets its sound
    /// back.
    pub(crate) fn next_sound(&self, now: UnixTime) -> Option<Duration> {
        let counts = |d: &&Dialog| d.unread > 0 || d.unread_mark == Some(true);
        let unread = self.dialogs.iter().filter(|d| !d.archived && counts(d));
        let ends = unread.filter_map(|dialog| {
            match dialog.mute.effective(self.mute_default(dialog), now) {
                MuteState::MutedUntil(end) => Some(end.seconds() - now.seconds()),
                _ => None,
            }
        });
        u64::try_from(ends.min()?).ok().map(Duration::from_secs)
    }

    pub(crate) fn unread_sum(
        chats: impl Iterator<Item = (PeerId, u32, bool)>,
        with_muted: bool,
    ) -> (u32, bool) {
        let mut total = 0_u32;
        let mut loud = false;
        for (_, unread, muted) in chats {
            if with_muted || !muted {
                total = total.saturating_add(unread);
                loud |= !muted;
            }
        }
        (total, total > 0 && !loud)
    }

    pub(crate) fn withdrawn(&self, peer: PeerId, id: MessageId) -> bool {
        self.recent.removed(peer, id)
    }

    /// The first page is there, so a chat outside it has to be asked for.
    pub(crate) fn chats_listed(&self) -> bool {
        self.auth == Auth::Authorized
            && self.first_page
            && (!self.dialogs.is_empty() || self.pages[0] == DialogPage::End)
    }

    /// A message has come from a chat which no page has brought. The folders
    /// ask for such chats by themselves, but the first page of a connection
    /// lets them forget what was new before it.
    pub(crate) fn find_for_notice(&mut self, peer: PeerId) {
        self.want_chat(peer, None);
    }

    /// How long a window where nothing else happens may sleep, until something
    /// about the chats has to be asked again.
    pub(crate) fn chats_due(&self) -> Option<Duration> {
        let settings = self.notify_retry.0;
        let settings = settings.map(|at| at.saturating_duration_since(Instant::now()));
        let settings = settings.filter(|wait| !wait.is_zero());
        settings.into_iter().chain(self.folders_due()).min()
    }
}

#[cfg(test)]
mod tests;
