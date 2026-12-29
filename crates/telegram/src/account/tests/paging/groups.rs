//! Encoded, local messages.getDialogs results. The worker's scripted endpoint
//! rejects any RPC beyond the single page request.
use super::*;
use crate::{GroupAction, GroupInfo, GroupKind, GroupRole};

fn group(id: i64) -> t::Chat {
    t::Chat {
        creator: true,
        left: false,
        deactivated: false,
        call_active: false,
        call_not_empty: false,
        noforwards: false,
        id,
        title: "Local group".into(),
        photo: e::ChatPhoto::Empty,
        participants_count: 12,
        date: 1,
        version: 1,
        migrated_to: None,
        admin_rights: None,
        default_banned_rights: None,
    }
}

fn channel(id: i64) -> t::Channel {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&id.to_le_bytes());
    bare.extend_from_slice(&"Local channel".to_owned().to_bytes());
    bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
    bare.extend_from_slice(&1_i32.to_le_bytes());
    let mut c = t::Channel::from_bytes(&bare).unwrap();
    c.access_hash = Some(0);
    c.megagroup = true;
    c
}

fn admin() -> e::ChatAdminRights {
    let mut rights = t::ChatAdminRights::from_bytes(&[0; 4]).unwrap();
    rights.ban_users = true;
    rights.manage_topics = true;
    rights.into()
}

fn limits() -> t::ChatBannedRights {
    t::ChatBannedRights::from_bytes(&[0; 8]).unwrap()
}

#[tokio::test]
async fn same_bare_id_keeps_user_group_and_forum_rights_separate() {
    let id = user_id(1);
    let mut page = slice(1..=5);
    let mut forum = channel(id);
    forum.forum = true;
    forum.admin_rights = Some(admin());
    forum.participants_count = Some(529);
    let mut defaults = limits();
    defaults.send_polls = true;
    forum.default_banned_rights = Some(defaults.into());
    let mut protected = channel(id + 1);
    protected.noforwards = true;
    let mut partial = channel(id + 2);
    partial.min = true;
    partial.creator = true;
    partial.admin_rights = Some(admin());
    page.chats = vec![
        partial.into(),
        forum.into(),
        group(id).into(),
        protected.into(),
    ];
    for (index, peer) in [
        (1, e::Peer::Chat(t::PeerChat { chat_id: id })),
        (2, t::PeerChannel { channel_id: id }.into()),
        (3, t::PeerChannel { channel_id: id + 1 }.into()),
        (4, t::PeerChannel { channel_id: id + 2 }.into()),
    ] {
        let e::Dialog::Dialog(d) = &mut page.dialogs[index] else {
            unreachable!()
        };
        let e::Message::Message(m) = &mut page.messages[index] else {
            unreachable!()
        };
        m.peer_id = peer.clone();
        d.peer = peer;
    }
    let vault = Arc::new(TestVault::default());
    let (account, mut events) = account(vault.clone());
    let script = scripted(vec![(
        f::messages::GetDialogs::CONSTRUCTOR_ID,
        Ok(e::messages::Dialogs::Slice(page).to_bytes()),
    )]);
    let mut c = authorized_fixture(&account, script).await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    let Event::Dialogs { dialogs, .. } = events.try_recv().unwrap() else {
        panic!()
    };
    assert!(events.try_recv().is_err());
    assert_eq!(dialogs.len(), 5);
    assert!(dialogs[0].group.is_none());
    let Some(GroupInfo::Active(g)) = dialogs[1].group.as_deref() else {
        panic!()
    };
    assert!(g.role == Some(GroupRole::Owner) && g.kind == GroupKind::Group);
    assert!(g.admin.is_empty() && g.personal.is_none());
    assert_eq!(g.members, Some(12));
    let Some(GroupInfo::Active(f)) = dialogs[2].group.as_deref() else {
        panic!()
    };
    assert!(f.role == Some(GroupRole::Admin) && f.kind == GroupKind::Forum);
    assert_eq!(f.members, Some(529));
    assert!(*f.admin == [GroupAction::BanUsers, GroupAction::ManageTopics]);
    assert!(*f.defaults.as_ref().unwrap().actions == [GroupAction::SendPolls]);
    assert!(f.personal.is_none());
    assert!(!dialogs[2].preview.is_empty());
    assert!(matches!(dialogs[3].group.as_deref(), Some(GroupInfo::Active(g)) if g.protected));
    assert!(matches!(
        dialogs[4].group.as_deref(),
        Some(GroupInfo::Partial)
    ));
    assert!(dialogs[3].preview.is_empty() && dialogs[4].preview.is_empty());
    let record = vault.load(account.id, Record::Session).unwrap().unwrap();
    let encoded = std::str::from_utf8(&record).unwrap();
    for value in [
        "Local group",
        "Local channel",
        "admin_rights",
        "banned_rights",
    ] {
        assert!(!encoded.contains(value));
    }
}

#[test]
fn absent_counts_and_member_restrictions_do_not_grant_rights() {
    let mut c = channel(10);
    let mut personal = limits();
    personal.send_plain = true;
    personal.send_reactions = true;
    personal.until_date = 1_900_000_000;
    c.banned_rights = Some(personal.into());
    let mut defaults = limits();
    defaults.send_photos = true;
    c.default_banned_rights = Some(defaults.into());
    let GroupInfo::Active(info) = GroupInfo::project(&c.clone().into()) else {
        panic!()
    };
    assert!(info.kind == GroupKind::Supergroup && info.role == Some(GroupRole::Member));
    assert!(info.admin.is_empty() && info.members.is_none());
    let own = info.personal.unwrap();
    assert!(*own.actions == [GroupAction::SendPlain, GroupAction::SendReactions]);
    assert_eq!(own.until_date, 1_900_000_000);
    assert!(*info.defaults.unwrap().actions == [GroupAction::SendPhotos]);
    c.admin_rights = Some(admin());
    assert!(matches!(
        GroupInfo::project(&c.clone().into()),
        GroupInfo::Partial
    ));
    c.banned_rights = None;
    c.admin_rights = Some(t::ChatAdminRights::from_bytes(&[0; 4]).unwrap().into());
    c.broadcast = true;
    c.megagroup = false;
    c.participants_count = Some(-1);
    let GroupInfo::Active(info) = GroupInfo::project(&c.into()) else {
        panic!()
    };
    assert!(info.kind == GroupKind::Broadcast && info.role.is_none());
    assert!(info.admin.is_empty() && info.members.is_none());
}

#[test]
fn unavailable_or_incomplete_peers_have_no_role_or_permissions() {
    let mut c = channel(10);
    c.creator = true;
    c.admin_rights = Some(admin());
    c.participants_count = Some(123);
    c.left = true;
    assert!(matches!(
        GroupInfo::project(&c.clone().into()),
        GroupInfo::Left
    ));
    c.left = false;
    c.restricted = true;
    assert!(matches!(
        GroupInfo::project(&c.clone().into()),
        GroupInfo::Unavailable
    ));
    c.restricted = false;
    c.restriction_reason = Some(vec![]);
    assert!(matches!(
        GroupInfo::project(&c.clone().into()),
        GroupInfo::Unavailable
    ));
    c.restriction_reason = None;
    let mut ban = limits();
    ban.view_messages = true;
    c.banned_rights = Some(ban.into());
    for chat in [
        c.into(),
        t::ChatForbidden {
            id: 11,
            title: "Local".into(),
        }
        .into(),
        t::ChannelForbidden {
            id: 12,
            access_hash: 0,
            title: "Local".into(),
            broadcast: true,
            megagroup: false,
            monoforum: false,
            until_date: None,
        }
        .into(),
        t::CommunityForbidden {
            id: 13,
            access_hash: None,
            title: "Local".into(),
        }
        .into(),
    ] {
        assert!(matches!(GroupInfo::project(&chat), GroupInfo::Unavailable));
    }
    let mut old = group(14);
    old.deactivated = true;
    assert!(matches!(
        GroupInfo::project(&old.clone().into()),
        GroupInfo::Inactive
    ));
    old.migrated_to = Some(e::InputChannel::Empty);
    assert!(matches!(
        GroupInfo::project(&old.into()),
        GroupInfo::Migrated
    ));
    let mut community = t::Community {
        creator: false,
        left: false,
        min: false,
        collapsed_in_dialogs: false,
        id: 15,
        access_hash: Some(0),
        title: "Local".into(),
        photo: e::ChatPhoto::Empty,
        date: 1,
        admin_rights: None,
        default_banned_rights: None,
    };
    let GroupInfo::Active(info) = GroupInfo::project(&community.clone().into()) else {
        panic!()
    };
    assert!(info.kind == GroupKind::Community && info.role.is_none() && info.members.is_none());
    community.min = true;
    community.admin_rights = Some(admin());
    assert!(matches!(
        GroupInfo::project(&community.into()),
        GroupInfo::Partial
    ));
}
