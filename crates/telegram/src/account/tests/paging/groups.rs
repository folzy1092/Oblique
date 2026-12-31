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
async fn protected_pages_close_copying_before_history_and_protect_conflicting_rows() {
    let id = 73;
    let peer = PeerId(-id);
    let dialog_page = |protected| {
        let mut page = slice(1..=1);
        let mut chat = group(id);
        chat.creator = false;
        chat.noforwards = protected;
        page.chats.push(chat.into());
        let e::Dialog::Dialog(d) = &mut page.dialogs[0] else {
            unreachable!()
        };
        d.peer = t::PeerChat { chat_id: id }.into();
        let e::Message::Message(m) = &mut page.messages[0] else {
            unreachable!()
        };
        m.peer_id = d.peer.clone();
        e::messages::Dialogs::Slice(page).to_bytes()
    };
    let rows = |chats| {
        let mut original = text(1);
        original.peer_id = t::PeerChat { chat_id: id }.into();
        let mut protected = original.clone();
        protected.noforwards = true;
        let mut visible = original.clone();
        visible.id += 1;
        e::messages::Messages::Messages(t::messages::Messages {
            messages: vec![protected.into(), original.into(), visible.into()],
            chats,
            topics: vec![],
            users: vec![],
        })
        .to_bytes()
    };
    let mut protected = group(id);
    protected.noforwards = true;
    let denied = t::ChatForbidden {
        id,
        title: "Local".into(),
    };
    for overlap in [true, false] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut script = vec![(
            f::messages::GetDialogs::CONSTRUCTOR_ID,
            Ok(dialog_page(false)),
        )];
        if overlap {
            script.push((
                f::messages::GetDialogs::CONSTRUCTOR_ID,
                Ok(dialog_page(true)),
            ));
        }
        script.push((
            f::messages::GetHistory::CONSTRUCTOR_ID,
            Ok(rows(vec![protected.clone().into(), group(id).into()])),
        ));
        script.push((
            f::messages::Search::CONSTRUCTOR_ID,
            Ok(rows(vec![denied.clone().into(), group(id).into()])),
        ));
        let mut c = authorized_fixture(&a, scripted(script)).await;
        c.command(Command::Dialogs { archived: false })
            .await
            .unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
        if overlap {
            c.command(Command::Dialogs { archived: false })
                .await
                .unwrap();
        }
        c.command(Command::History {
            peer,
            request: 1,
            before: None,
        })
        .await
        .unwrap();
        let Event::Groups(changes) = events.try_recv().unwrap() else {
            panic!()
        };
        assert!(
            matches!(changes.as_slice(), [(p, detail)] if *p == peer && matches!(
                detail.as_ref(), GroupInfo::Active(g) if g.protected && g.role == Some(GroupRole::Member)
            ))
        );
        if overlap {
            assert!(matches!(events.try_recv(), Ok(Event::Dialogs { .. })));
        }
        assert!(
            matches!(events.try_recv(), Ok(Event::History { messages, .. })
            if messages.iter().map(|m| (m.id.0, m.extra.protected)).eq([(1, true), (2, false)]))
        );
        c.command(Command::Search {
            peer,
            request: 1,
            before: None,
            query: "test".into(),
        })
        .await
        .unwrap();
        let Event::Groups(changes) = events.try_recv().unwrap() else {
            panic!()
        };
        assert!(matches!(changes.as_slice(), [(p, detail)]
            if *p == peer && matches!(detail.as_ref(), GroupInfo::Unavailable)));
        assert!(
            matches!(events.try_recv(), Ok(Event::Search { messages, .. }) if messages.is_empty())
        );
        assert!(events.try_recv().is_err());
    }
}

/// The answer to a repeated page is newer than the row which is shown.
#[test]
fn a_later_page_takes_the_mute_away_and_never_gives_it_back() {
    let peer = PeerId(-1_000_000_000_073);
    let supergroup = channel(73);
    let mut forum = supergroup.clone();
    forum.forum = true;
    let mut left = supergroup.clone();
    left.left = true;
    let row = |c: &t::Channel| crate::Dialog {
        peer,
        group: Some(GroupInfo::project(&c.clone().into()).into()),
        title: String::new(),
        preview: String::new(),
        read_inbox_max_id: MessageId(0),
        top_message: MessageId(1),
        unread: 0,
        head: Default::default(),
        unread_mark: None,
        mute: crate::dialog_mute::DialogMute::Unknown,
        pinned: false,
        archived: false,
    };
    for protected in [false, true] {
        for (next, kind) in [(&forum, Some(GroupKind::Forum)), (&left, None)] {
            let mut first = supergroup.clone();
            first.noforwards = protected;
            let mut loaded = crate::groups::Loaded::default();
            assert!(loaded.watch(&[row(&first)]).is_none());
            assert!(loaded.can_mute(peer));
            let Some(Event::Groups(changes)) = loaded.watch(&[row(next)]) else {
                panic!("the change was not told");
            };
            let [(p, info)] = changes.as_slice() else {
                panic!("expected one group");
            };
            assert!(*p == peer && !info.can_mute() && !loaded.can_mute(peer));
            match (info.as_ref(), kind) {
                // What the page does not take away stays.
                (GroupInfo::Active(group), Some(kind)) => {
                    assert!(group.kind == kind && group.protected == protected);
                }
                (GroupInfo::Left, None) => (),
                _ => panic!("wrong state"),
            }
            // An overlapping page cannot say that this is over.
            assert!(loaded.watch(&[row(&first)]).is_none());
            let page = [first.clone().into()];
            assert!(loaded.restrict_page(peer, &page).is_none());
            assert!(!loaded.can_mute(peer));
        }
        // An incomplete object of a protected group is not such a statement.
        if protected {
            let mut loaded = crate::groups::Loaded::default();
            let mut first = supergroup.clone();
            first.noforwards = true;
            loaded.watch(&[row(&first)]);
            first.min = true;
            assert!(matches!(
                GroupInfo::project(&first.clone().into()),
                GroupInfo::Partial
            ));
            assert!(loaded.watch(&[row(&first)]).is_none());
            assert!(loaded.restrict_page(peer, &[first.into()]).is_none());
            assert!(loaded.can_mute(peer));
            // But the end of the access is one, although copying was closed.
            assert!(loaded.watch(&[row(&left)]).is_some());
            assert!(matches!(loaded.get(peer), Some(GroupInfo::Left)));
            // It is told as well for a group which could not be muted before.
            let mut loaded = crate::groups::Loaded::default();
            let mut first = forum.clone();
            first.noforwards = true;
            loaded.watch(&[row(&first)]);
            assert!(!loaded.can_mute(peer));
            assert!(loaded.watch(&[row(&left)]).is_some());
            assert!(matches!(loaded.get(peer), Some(GroupInfo::Left)));
        }
        // The objects of a history page say the same.
        let mut loaded = crate::groups::Loaded::default();
        let mut first = supergroup.clone();
        first.noforwards = protected;
        loaded.watch(&[row(&first)]);
        let page = [forum.clone().into()];
        assert!(loaded.restrict_page(peer, &page).is_some());
        assert!(!loaded.can_mute(peer));
    }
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
    // A protected group can be read, also in the list. An unclear one cannot.
    assert!(!dialogs[3].preview.is_empty() && dialogs[4].preview.is_empty());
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
    for count in [-1, 0] {
        c.participants_count = Some(count);
        let GroupInfo::Active(info) = GroupInfo::project(&c.clone().into()) else {
            panic!()
        };
        assert!(info.kind == GroupKind::Broadcast && info.role.is_none());
        assert!(info.admin.is_empty() && info.members.is_none());
    }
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

#[tokio::test]
async fn updates_refresh_only_loaded_groups_and_never_promote_from_min_objects() {
    let mut page = slice(1..=1);
    let mut initial = channel(71);
    initial.admin_rights = Some(admin());
    page.chats.push(initial.clone().into());
    let e::Dialog::Dialog(dialog) = &mut page.dialogs[0] else {
        unreachable!()
    };
    dialog.peer = t::PeerChannel { channel_id: 71 }.into();
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(
            f::messages::GetDialogs::CONSTRUCTOR_ID,
            Ok(e::messages::Dialogs::Slice(page).to_bytes()),
        )]),
    )
    .await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    let Event::Dialogs { dialogs, .. } = events.try_recv().unwrap() else {
        panic!()
    };
    let peer = dialogs[0].peer;
    let next = |events: &mut mpsc::Receiver<Event>| {
        let Event::Groups(mut changes) = events.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(changes.len(), 1);
        let (target, info) = changes.pop().unwrap();
        assert_eq!(target, peer);
        info
    };
    let incoming = |seq, channel_id, chats| {
        let raw = e::Updates::Updates(t::Updates {
            updates: vec![t::UpdateChannel { channel_id }.into()],
            chats,
            users: vec![],
            date: 10 + seq,
            seq,
        });
        Input::Update(Box::new(UpdatesLike::from_bytes(&raw.to_bytes()).unwrap()))
    };
    let mut partial = initial.clone();
    partial.creator = true;
    partial.min = true;
    // An unrelated peer's change cannot replace an existing record.
    c.process(incoming(
        4,
        72,
        vec![channel(71).into(), channel(72).into()],
    ))
    .await
    .unwrap();
    c.process(incoming(
        5,
        71,
        vec![initial.clone().into(), partial.clone().into()],
    ))
    .await
    .unwrap();
    assert!(events.try_recv().is_err());
    // An explicit change with no usable replacement invalidates stale rights.
    c.process(incoming(6, 71, vec![partial.into()]))
        .await
        .unwrap();
    assert!(matches!(*next(&mut events), GroupInfo::Partial));
    initial.admin_rights = None;
    c.process(incoming(7, 71, vec![initial.clone().into()]))
        .await
        .unwrap();
    assert!(
        matches!(next(&mut events).as_ref(), GroupInfo::Active(g) if g.role == Some(GroupRole::Member) && g.admin.is_empty())
    );
    initial.admin_rights = Some(admin());
    c.process(incoming(8, 71, vec![initial.clone().into()]))
        .await
        .unwrap();
    assert!(
        matches!(next(&mut events).as_ref(), GroupInfo::Active(g) if g.role == Some(GroupRole::Admin) && g.admin.contains(&GroupAction::ManageTopics))
    );
    let denied = t::ChannelForbidden {
        id: 71,
        access_hash: 0,
        title: "Local".into(),
        broadcast: false,
        megagroup: true,
        monoforum: false,
        until_date: None,
    };
    // Ambiguous batches must not reinstate privileges after a denial.
    c.process(incoming(9, 71, vec![denied.into(), initial.clone().into()]))
        .await
        .unwrap();
    assert!(matches!(*next(&mut events), GroupInfo::Unavailable));
    // The duplicate carries a full admin record even though its update is skipped.
    c.process(incoming(8, 71, vec![initial.clone().into()]))
        .await
        .unwrap();
    assert!(events.try_recv().is_err());
    c.transition(Auth::Login).await.unwrap();
    c.transition(Auth::Authorized).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Login))));
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Auth(Auth::Authorized))
    ));
    c.process(incoming(10, 71, vec![initial.into()]))
        .await
        .unwrap();
    assert!(events.try_recv().is_err());
}
