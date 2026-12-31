// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use oblique_telegram::{AccountId, GroupDetails, GroupInfo, GroupKind};
use std::sync::Arc;

const FORUM: PeerId = PeerId(-1_000_000_000_071);
const NEWS: PeerId = PeerId(-1_000_000_000_072);

fn active(kind: GroupKind) -> Arc<GroupInfo> {
    GroupInfo::Active(GroupDetails {
        kind,
        members: None,
        role: None,
        protected: false,
        admin: Box::new([]),
        personal: None,
        defaults: None,
        community: false,
    })
    .into()
}

fn model() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 1, 2);
    m.commands.clear();
    m
}

fn dialog(peer: PeerId, info: Arc<GroupInfo>) -> Dialog {
    Dialog {
        peer,
        title: format!("Редакция {}", peer.0),
        group: Some(info),
        preview: String::new(),
        unread: 2,
        head: Default::default(),
        unread_mark: None,
        mute: oblique_telegram::dialog_mute::DialogMute::Unknown,
        pinned: false,
        archived: false,
        top_message: MessageId(8),
        read_inbox_max_id: MessageId(6),
    }
}

fn visible(m: &Model) -> Vec<PeerId> {
    m.filtered.iter().map(|&i| m.dialogs[i].peer).collect()
}

#[test]
fn only_active_known_types_match_in_the_current_folder() {
    use GroupKind::*;
    let mut m = model();
    let mut dialogs = vec![
        dialog(PeerId(-5), active(Group)),
        dialog(FORUM, active(Forum)),
        dialog(NEWS, active(Broadcast)),
        dialog(PeerId(-1_000_000_000_073), active(Supergroup)),
        dialog(PeerId(-1_000_000_000_074), active(Gigagroup)),
        dialog(PeerId(-1_000_000_000_075), active(Community)),
    ];
    for (i, info) in [
        GroupInfo::Partial,
        GroupInfo::Unavailable,
        GroupInfo::Left,
        GroupInfo::Inactive,
        GroupInfo::Migrated,
    ]
    .into_iter()
    .enumerate()
    {
        dialogs.push(dialog(PeerId(-1_000_000_000_080 - i as i64), info.into()));
    }
    m.set_dialog_filter(DialogFilter::Groups);
    m.ingest(
        m.scope,
        Event::Dialogs {
            archived: false,
            dialogs,
            more: true,
        },
    );
    assert_eq!(
        visible(&m),
        [
            PeerId(-5),
            FORUM,
            PeerId(-1_000_000_000_073),
            PeerId(-1_000_000_000_074)
        ]
    );
    m.prefetch_dialogs(0..m.filtered.len());
    m.set_dialog_filter(DialogFilter::Channels);
    assert_eq!(visible(&m), [NEWS]);
    m.prefetch_dialogs(0..m.filtered.len());
    m.ingest(
        m.scope,
        Event::Archived {
            peer: NEWS,
            archived: true,
        },
    );
    assert!(m.filtered.is_empty());
    m.select_folder(true);
    assert_eq!(visible(&m), [NEWS]);
    m.set_dialog_filter(DialogFilter::Groups);
    assert!(m.filtered.is_empty() && m.commands.is_empty());
}

#[test]
fn group_updates_reclassify_even_without_a_preview_and_respect_search_and_scope() {
    let mut m = model();
    let mut news = dialog(NEWS, active(GroupKind::Broadcast));
    news.preview = "Репортаж".into();
    m.ingest(
        m.scope,
        Event::Dialogs {
            archived: false,
            dialogs: vec![dialog(FORUM, active(GroupKind::Forum)), news],
            more: false,
        },
    );
    let groups = |changes| Event::Groups(changes);
    m.set_dialog_filter(DialogFilter::Groups);
    assert_eq!(visible(&m), [FORUM]);
    m.ingest(
        Scope {
            generation: 0,
            ..m.scope
        },
        groups(vec![(FORUM, GroupInfo::Unavailable.into())]),
    );
    assert_eq!(visible(&m), [FORUM]);
    m.ingest(m.scope, groups(vec![(FORUM, active(GroupKind::Broadcast))]));
    assert!(m.filtered.is_empty());
    m.set_dialog_filter(DialogFilter::Channels);
    assert_eq!(visible(&m), [FORUM, NEWS]);
    m.filter = "рЕпОрТаЖ".into();
    m.edit_filter();
    assert_eq!(visible(&m), [NEWS]);
    m.ingest(m.scope, groups(vec![(NEWS, active(GroupKind::Forum))]));
    assert!(m.filtered.is_empty());
    m.set_dialog_filter(DialogFilter::Groups);
    assert_eq!(visible(&m), [NEWS]);
    let GroupInfo::Active(mut protected) = (*active(GroupKind::Forum)).clone() else {
        unreachable!()
    };
    protected.protected = true;
    m.ingest(
        m.scope,
        groups(vec![(NEWS, GroupInfo::Active(protected).into())]),
    );
    // Only copying is closed. The group can still be read, also in the list.
    assert_eq!(visible(&m), [NEWS]);
    m.ingest(m.scope, groups(vec![(NEWS, GroupInfo::Partial.into())]));
    assert!(m.filtered.is_empty() && m.dialog(NEWS).unwrap().preview.is_empty());
    m.ingest(m.scope, groups(vec![(NEWS, active(GroupKind::Forum))]));
    assert!(m.filtered.is_empty());
    m.filter = "редакция".into();
    m.edit_filter();
    assert_eq!(visible(&m), [NEWS]);
    m.ingest(
        m.scope,
        groups(vec![
            (NEWS, GroupInfo::Unavailable.into()),
            (FORUM, active(GroupKind::Supergroup)),
        ]),
    );
    assert_eq!(visible(&m), [FORUM]);
    m.ingest(m.scope, groups(vec![(FORUM, GroupInfo::Partial.into())]));
    assert!(m.filtered.is_empty());
    assert_eq!(m.dialog(NEWS).unwrap().unread, 2);
    assert_eq!(m.primary, Some(PeerId(1)));
    assert!(m.commands.is_empty());
    m.ingest(m.scope, Event::Auth(Auth::Offline));
    assert!(m.filtered.is_empty() && m.dialog_filter() == DialogFilter::All);
}

#[test]
fn a_type_change_above_the_viewport_preserves_the_anchor_in_ten_thousand_dialogs() {
    let mut m = model();
    let kind = active(GroupKind::Broadcast);
    let dialogs = (1..10_000)
        .map(|i| dialog(PeerId(-1_000_000_000_000 - i), kind.clone()))
        .collect();
    m.ingest(
        m.scope,
        Event::Dialogs {
            archived: false,
            dialogs,
            more: true,
        },
    );
    m.set_dialog_filter(DialogFilter::Channels);
    assert_eq!(m.filtered.len(), 9999);
    let id = m.dialogs[m.filtered[6000]].peer;
    let top = m.dialogs[m.filtered[0]].peer;
    let offset = 6000. * 71. + 13.;
    m.capture_dialog_anchor(offset, 71.);
    m.ingest(
        m.scope,
        Event::Groups(vec![(top, active(GroupKind::Supergroup))]),
    );
    assert_eq!(m.shifted_dialog_offset(71.), Some(offset - 71.));
    assert_eq!(m.dialogs[m.filtered[5999]].peer, id);
    m.capture_dialog_anchor(offset - 71., 71.);
    m.ingest(m.scope, Event::Groups(vec![(top, kind)]));
    assert_eq!(m.shifted_dialog_offset(71.), Some(offset));
    assert_eq!(m.dialogs[m.filtered[6000]].peer, id);
    assert!(m.commands.is_empty());
}

#[cfg(feature = "lab")]
#[test]
fn standalone_lab_has_both_types_without_renumbering_imported_views() {
    let mut m = model();
    fixture::demo(&mut m, 20, 2);
    assert_eq!(m.dialogs.len(), 20);
    assert_eq!(m.primary, Some(PeerId(1)));
    m.set_dialog_filter(DialogFilter::Groups);
    assert_eq!(
        visible(&m),
        [
            PeerId(-3),
            PeerId(-1_000_000_000_005),
            PeerId(-1_000_000_000_009)
        ]
    );
    m.set_dialog_filter(DialogFilter::Channels);
    assert_eq!(visible(&m), [PeerId(-1_000_000_000_007)]);
    assert!(m.commands.is_empty());
    let mut imported = model();
    fixture::load_at(&mut imported, 20, 2, PeerId(7));
    assert_eq!(imported.primary, Some(PeerId(7)));
    assert!(
        imported
            .dialogs
            .iter()
            .all(|d| d.group.is_none() && d.peer.0 > 0)
    );
}

#[cfg(feature = "lab")]
#[test]
fn opening_each_typed_lab_chat_refreshes_the_search_preview() {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::demo(&mut m, 20, 2);
    for kind in [DialogFilter::Groups, DialogFilter::Channels] {
        m.set_dialog_filter(kind);
        let peers = visible(&m);
        assert!(!peers.is_empty());
        for peer in peers {
            m.filter = m.dialog(peer).unwrap().preview.clone();
            m.edit_filter();
            assert!(visible(&m).contains(&peer));
            m.open(peer);
            fixture::populate(&mut m, peer, 35);
            assert_eq!(m.timelines[&peer].rows.len(), 35);
            assert!(!visible(&m).contains(&peer));
            m.filter = m.dialog(peer).unwrap().preview.clone();
            m.edit_filter();
            assert!(visible(&m).contains(&peer));
            m.filter.clear();
            m.edit_filter();
        }
    }
}
