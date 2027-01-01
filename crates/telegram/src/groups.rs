//! Group details from dialogs and accepted updates. These snapshots never
//! authorize a later action. No access hashes, invite
//! links, restriction text, member identities or raw TL objects cross into UI.
mod updates;
use crate::PeerId;
use grammers_client::tl::enums as e;
pub(crate) use updates::Loaded;

#[derive(Clone, PartialEq, Eq)]
pub enum GroupInfo {
    Partial,
    Unavailable,
    Inactive,
    Migrated,
    Left,
    Active(GroupDetails),
}

impl GroupInfo {
    /// Whether `Command::Mute` suits this group. A forum notifies by topic and
    /// a community has a request of its own, so an uncertain kind is refused.
    pub fn can_mute(&self) -> bool {
        matches!(self, Self::Active(group)
            if !matches!(group.kind, GroupKind::Forum | GroupKind::Community))
    }

    /// Whether `Command::MarkUnread` suits this group. As with mutes, a forum
    /// keeps marks in its topics. An ordinary group stays in the list after the
    /// account has left it, and its marks can only be cleared there.
    pub fn can_mark(&self, peer: PeerId, unread: bool) -> bool {
        self.can_mute() || !unread && *self == Self::Left && peer.0 > -1_000_000_000_000
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct GroupDetails {
    pub kind: GroupKind,
    pub members: Option<u32>,
    pub role: Option<GroupRole>,
    pub protected: bool,
    pub admin: Box<[GroupAction]>,
    pub personal: Option<Limits>,
    pub defaults: Option<Limits>,
    /// Part of a community, whose settings come before the account's.
    pub community: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GroupKind {
    Group,
    Supergroup,
    Forum,
    Gigagroup,
    Broadcast,
    Community,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GroupRole {
    Owner,
    Admin,
    Member,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Limits {
    pub actions: Box<[GroupAction]>,
    pub until_date: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupAction {
    ChangeInfo,
    PostMessages,
    EditMessages,
    DeleteMessages,
    BanUsers,
    InviteUsers,
    PinMessages,
    AddAdmins,
    ManageCall,
    ManageTopics,
    PostStories,
    EditStories,
    DeleteStories,
    ManageDirectMessages,
    ManageRanks,
    ManageLinkedPeers,
    ManageWelcomeMessages,
    ViewMessages,
    SendMessages,
    SendMedia,
    SendStickers,
    SendGifs,
    SendGames,
    SendInline,
    EmbedLinks,
    SendPolls,
    SendPhotos,
    SendVideos,
    SendRoundVideos,
    SendAudios,
    SendVoices,
    SendDocs,
    SendPlain,
    EditRank,
    SendReactions,
}

/// A chat without members cannot be on the screen, so zero is no answer either.
pub(crate) fn members(count: i32) -> Option<u32> {
    u32::try_from(count).ok().filter(|n| *n > 0)
}

fn actions<const N: usize>(flags: [(bool, GroupAction); N]) -> Box<[GroupAction]> {
    flags
        .into_iter()
        .filter_map(|(set, action)| set.then_some(action))
        .collect()
}

fn admin_actions(rights: &e::ChatAdminRights) -> Box<[GroupAction]> {
    use GroupAction::*;
    let e::ChatAdminRights::Rights(r) = rights;
    // anonymous and other are not individual administrative actions.
    actions([
        (r.change_info, ChangeInfo),
        (r.post_messages, PostMessages),
        (r.edit_messages, EditMessages),
        (r.delete_messages, DeleteMessages),
        (r.ban_users, BanUsers),
        (r.invite_users, InviteUsers),
        (r.pin_messages, PinMessages),
        (r.add_admins, AddAdmins),
        (r.manage_call, ManageCall),
        (r.manage_topics, ManageTopics),
        (r.post_stories, PostStories),
        (r.edit_stories, EditStories),
        (r.delete_stories, DeleteStories),
        (r.manage_direct_messages, ManageDirectMessages),
        (r.manage_ranks, ManageRanks),
        (r.manage_linked_peers, ManageLinkedPeers),
        (r.manage_welcome_messages, ManageWelcomeMessages),
    ])
}

fn limits(rights: &e::ChatBannedRights) -> Option<Limits> {
    use GroupAction::*;
    let e::ChatBannedRights::Rights(r) = rights;
    let actions = actions([
        (r.view_messages, ViewMessages),
        (r.send_messages, SendMessages),
        (r.send_plain, SendPlain),
        (r.send_media, SendMedia),
        (r.send_photos, SendPhotos),
        (r.send_videos, SendVideos),
        (r.send_roundvideos, SendRoundVideos),
        (r.send_audios, SendAudios),
        (r.send_voices, SendVoices),
        (r.send_docs, SendDocs),
        (r.send_stickers, SendStickers),
        (r.send_gifs, SendGifs),
        (r.send_games, SendGames),
        (r.send_inline, SendInline),
        (r.embed_links, EmbedLinks),
        (r.send_polls, SendPolls),
        (r.send_reactions, SendReactions),
        (r.change_info, ChangeInfo),
        (r.invite_users, InviteUsers),
        (r.pin_messages, PinMessages),
        (r.manage_topics, ManageTopics),
        (r.edit_rank, EditRank),
        (r.manage_linked_peers, ManageLinkedPeers),
    ]);
    (!actions.is_empty()).then_some(Limits {
        actions,
        until_date: r.until_date,
    })
}

impl GroupInfo {
    // Duplicate objects for one peer in a single reply cannot establish
    // conflicting privileges. An explicit denial takes precedence.
    pub(crate) fn reconcile(&mut self, next: Self) {
        if *self != next {
            *self = if matches!(self, Self::Unavailable) || matches!(next, Self::Unavailable) {
                Self::Unavailable
            } else {
                Self::Partial
            };
        }
    }

    /// What the account may not read now has no line in the chat list either.
    pub fn hide_preview(&self) -> bool {
        !matches!(self, Self::Active(_))
    }

    /// Whether nothing of this chat can be read any more. An ordinary group
    /// stays in the list with its messages after the account has left it.
    pub fn lost(&self, peer: PeerId) -> bool {
        *self == Self::Unavailable || *self == Self::Left && peer.0 < -1_000_000_000_000
    }

    /// A protected group shows its messages, but nothing of them may leave it.
    pub fn may_copy(&self) -> bool {
        matches!(self, Self::Active(details) if !details.protected)
    }

    pub(crate) fn project(chat: &e::Chat) -> Self {
        use GroupKind::*;
        let (kind, members, owner, protected, rights, personal, defaults) = match chat {
            e::Chat::Chat(c) => {
                if c.migrated_to.is_some() {
                    return Self::Migrated;
                }
                if c.deactivated {
                    return Self::Inactive;
                }
                if c.left {
                    return Self::Left;
                }
                (
                    Group,
                    Some(c.participants_count),
                    c.creator,
                    c.noforwards,
                    &c.admin_rights,
                    &None,
                    &c.default_banned_rights,
                )
            }
            e::Chat::Channel(c) => {
                if c.restricted
                    || c.restriction_reason.is_some()
                    || matches!(&c.banned_rights, Some(e::ChatBannedRights::Rights(r)) if r.view_messages)
                {
                    return Self::Unavailable;
                }
                // A min object is not a statement about the current user's role.
                // Channel direct-message inboxes are not ordinary groups either.
                if c.min || c.monoforum {
                    return Self::Partial;
                }
                if c.left {
                    return Self::Left;
                }
                let kind = match (c.broadcast, c.megagroup, c.gigagroup, c.forum) {
                    (true, false, false, false) => Broadcast,
                    (false, true, false, true) => Forum,
                    (false, true, false, false) => Supergroup,
                    (false, _, true, false) => Gigagroup,
                    _ => return Self::Partial,
                };
                (
                    kind,
                    c.participants_count,
                    c.creator,
                    c.noforwards,
                    &c.admin_rights,
                    &c.banned_rights,
                    &c.default_banned_rights,
                )
            }
            e::Chat::Community(c) => {
                if c.min {
                    return Self::Partial;
                }
                if c.left {
                    return Self::Left;
                }
                (
                    Community,
                    None,
                    c.creator,
                    false,
                    &c.admin_rights,
                    &None,
                    &c.default_banned_rights,
                )
            }
            e::Chat::Empty(_) => return Self::Partial,
            e::Chat::Forbidden(_)
            | e::Chat::ChannelForbidden(_)
            | e::Chat::CommunityForbidden(_) => return Self::Unavailable,
        };
        for e::ChatBannedRights::Rights(r) in [personal, defaults].into_iter().flatten() {
            if r.until_date < 0 {
                return Self::Partial;
            }
        }
        let personal = personal.as_ref().and_then(limits);
        if personal.is_some() && (owner || rights.is_some()) {
            return Self::Partial;
        }
        let admin = rights.as_ref().map(admin_actions).unwrap_or_default();
        let role = if owner {
            Some(GroupRole::Owner)
        } else if let Some(e::ChatAdminRights::Rights(r)) = rights {
            (!admin.is_empty() || r.other || r.anonymous).then_some(GroupRole::Admin)
        } else {
            // Community membership is not equivalent to group membership.
            (kind != Community).then_some(GroupRole::Member)
        };
        Self::Active(GroupDetails {
            kind,
            members: members.and_then(self::members),
            role,
            protected,
            admin,
            personal,
            defaults: defaults.as_ref().and_then(limits),
            community: matches!(chat, e::Chat::Channel(c) if c.linked_community_id.is_some()),
        })
    }
}
