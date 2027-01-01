// SPDX-License-Identifier: GPL-3.0-or-later
use grammers_client::tl::{enums as e, types as t};
use oblique_telegram::{AccountId, PeerId, Scope};

#[path = "../src/folder_projection.rs"]
mod folder_projection;
use folder_projection::*;

fn scope(slot: u64, generation: u64) -> Scope {
    Scope {
        account: AccountId(slot),
        generation,
    }
}
fn peer(id: i64) -> e::InputPeer {
    e::InputPeer::User(t::InputPeerUser {
        user_id: id,
        access_hash: 0,
    })
}
fn title(name: &str) -> e::TextWithEntities {
    e::TextWithEntities::Entities(t::TextWithEntities {
        text: name.into(),
        entities: Vec::new(),
    })
}
fn filter(id: i32) -> t::DialogFilter {
    t::DialogFilter {
        id,
        title: title("Синтетическая папка"),
        title_noanimate: false,
        contacts: true,
        non_contacts: false,
        groups: true,
        broadcasts: false,
        bots: false,
        exclude_muted: true,
        exclude_read: true,
        exclude_archived: true,
        emoticon: None,
        color: None,
        pinned_peers: Vec::new(),
        include_peers: Vec::new(),
        exclude_peers: Vec::new(),
    }
}
fn response(filters: Vec<e::DialogFilter>) -> e::messages::DialogFilters {
    e::messages::DialogFilters::Filters(t::messages::DialogFilters {
        tags_enabled: false,
        filters,
    })
}
fn facts(id: i64, kind: Kind) -> DialogFacts {
    DialogFacts {
        peer: PeerId(id),
        kind,
        archived: Some(false),
        muted: Some(false),
        read: Some(false),
        has_unread_mention: Some(false),
        activity_date: None,
    }
}
fn project(filters: Vec<e::DialogFilter>) -> FolderSet {
    FolderSet::from_tl(response(filters), PeerId(81)).unwrap()
}
fn folder(set: &FolderSet, id: i32) -> &Folder {
    set.tabs()
        .iter()
        .find_map(|tab| match tab {
            Tab::Folder(f) if f.id() == id => Some(f),
            _ => None,
        })
        .unwrap()
}

#[test]
fn explicit_exclude_wins_then_pin_include_then_authoritative_rules() {
    let mut f = filter(2);
    f.pinned_peers = vec![peer(3), peer(2), peer(3), peer(9)];
    f.include_peers = vec![peer(5), peer(9)];
    f.exclude_peers = vec![peer(9), peer(10)];
    let set = project(vec![e::DialogFilter::Filter(f)]);
    let row = folder(&set, 2);
    assert_eq!(row.pinned(), &[PeerId(3), PeerId(2), PeerId(9)]);
    assert_eq!(row.title(), "Синтетическая папка");
    let muted_unknown = DialogFacts {
        muted: Some(true),
        archived: None,
        read: None,
        ..facts(3, Kind::Unknown)
    };
    assert_eq!(row.membership(muted_unknown), Membership::Included);
    assert_eq!(
        row.membership(facts(5, Kind::Unknown)),
        Membership::Included
    );
    assert_eq!(
        row.membership(facts(9, Kind::Contact)),
        Membership::Excluded
    );
    assert_eq!(row.membership(facts(10, Kind::Group)), Membership::Excluded);
    assert_eq!(
        row.membership(facts(11, Kind::Contact)),
        Membership::Included
    );
    assert_eq!(
        row.membership(facts(12, Kind::NonContact)),
        Membership::Excluded
    );
    assert_eq!(row.membership(facts(13, Kind::Bot)), Membership::Excluded);
    assert_eq!(
        row.membership(facts(14, Kind::Channel)),
        Membership::Excluded
    );
    assert_eq!(row.membership(facts(15, Kind::Group)), Membership::Included);
    assert_eq!(
        row.membership(facts(16, Kind::Unknown)),
        Membership::Unknown
    );
    // A group is no person, and its type will not become known either.
    assert_eq!(
        row.membership(facts(-16, Kind::Unknown)),
        Membership::Excluded
    );
}

#[test]
fn unknown_is_not_false_and_known_exclusion_takes_precedence() {
    let set = project(vec![e::DialogFilter::Filter(filter(2))]);
    let row = folder(&set, 2);
    let known = facts(3, Kind::Contact);
    for f in [
        DialogFacts {
            muted: None,
            ..known
        },
        DialogFacts {
            read: None,
            ..known
        },
        DialogFacts {
            archived: None,
            ..known
        },
    ] {
        assert_eq!(row.membership(f), Membership::Unknown);
    }
    for f in [
        DialogFacts {
            muted: Some(true),
            read: None,
            ..known
        },
        DialogFacts {
            read: Some(true),
            archived: None,
            ..known
        },
        DialogFacts {
            archived: Some(true),
            muted: None,
            ..known
        },
    ] {
        assert_eq!(row.membership(f), Membership::Excluded);
    }
    assert_eq!(Kind::user(None, Some(false)), Kind::Unknown);
    assert_eq!(Kind::user(Some(true), Some(true)), Kind::Bot);
    assert_eq!(Kind::user(Some(false), Some(false)), Kind::NonContact);
}

#[test]
fn chatlist_only_explicit_and_default_tab_keeps_server_order() {
    let shared = t::DialogFilterChatlist {
        id: 11,
        title: title("Shared"),
        title_noanimate: false,
        has_my_invites: false,
        emoticon: None,
        color: None,
        pinned_peers: vec![e::InputPeer::PeerSelf],
        include_peers: vec![peer(7)],
    };
    let set = project(vec![
        e::DialogFilter::Filter(filter(2)),
        e::DialogFilter::Default,
        e::DialogFilter::Chatlist(shared),
    ]);
    let ids: Vec<_> = set.tabs().iter().map(Tab::id).collect();
    assert_eq!(ids, vec![TabId::Folder(2), TabId::All, TabId::Folder(11)]);
    let shared = folder(&set, 11);
    assert_eq!(shared.pinned(), &[PeerId(81)]);
    assert_eq!(
        shared.membership(facts(7, Kind::Unknown)),
        Membership::Included
    );
    assert_eq!(
        shared.membership(facts(8, Kind::Contact)),
        Membership::Excluded
    );
    assert_eq!(
        shared.membership(facts(9, Kind::Unknown)),
        Membership::Excluded
    );
    let mut set = set;
    set.all_first();
    let ids: Vec<_> = set.tabs().iter().map(Tab::id).collect();
    assert_eq!(ids, vec![TabId::All, TabId::Folder(2), TabId::Folder(11)]);
    assert_eq!(project(Vec::new()).tabs()[0].id(), TabId::All);
    let _: grammers_client::tl::functions::messages::GetDialogFilters = request();
}

#[test]
fn ordered_loaded_pages_only_missing_pins_do_not_invent_dialogs() {
    let mut f = filter(2);
    f.pinned_peers = vec![peer(8), peer(4), peer(2), peer(19)];
    let set = project(vec![e::DialogFilter::Filter(f)]);
    let loaded = [
        facts(1, Kind::Contact),
        facts(2, Kind::Group),
        facts(3, Kind::Contact),
        facts(4, Kind::Unknown),
        facts(5, Kind::Unknown),
        facts(8, Kind::Unknown),
        facts(9, Kind::Channel),
    ];
    let visible = set.select(TabId::Folder(2), &loaded).unwrap();
    assert_eq!(
        visible.peers,
        vec![PeerId(8), PeerId(4), PeerId(2), PeerId(1), PeerId(3)]
    );
    assert_eq!(visible.unknown, [PeerId(5)]);
    let all = set.select(TabId::All, &loaded).unwrap();
    assert_eq!(all.peers.len(), 7);
    assert!(all.unknown.is_empty());
    assert_eq!(
        set.select(
            TabId::All,
            &[DialogFacts {
                archived: None,
                ..loaded[0]
            }]
        )
        .unwrap()
        .unknown,
        [PeerId(1)]
    );
    assert!(matches!(
        set.select(TabId::All, &[loaded[0], loaded[0]]),
        Err(Invalid::Malformed)
    ));
}

#[test]
fn malformed_filter_and_peer_fail_snapshot_not_partial() {
    let mut bad = filter(0);
    let valid = e::DialogFilter::Filter(filter(2));
    assert!(matches!(
        FolderSet::from_tl(
            response(vec![valid.clone(), e::DialogFilter::Filter(bad.clone())]),
            PeerId(81)
        ),
        Err(Invalid::Malformed)
    ));
    bad.id = 3;
    bad.exclude_peers = vec![peer(0)];
    assert!(matches!(
        FolderSet::from_tl(response(vec![e::DialogFilter::Filter(bad)]), PeerId(81)),
        Err(Invalid::Malformed)
    ));
    assert!(matches!(
        FolderSet::from_tl(response(vec![valid.clone(), valid]), PeerId(81)),
        Err(Invalid::Malformed)
    ));
    assert!(matches!(
        FolderSet::from_tl(
            response(vec![e::DialogFilter::Default, e::DialogFilter::Default]),
            PeerId(81)
        ),
        Err(Invalid::Malformed)
    ));
    assert!(matches!(
        FolderSet::from_tl(response(Vec::new()), PeerId(0)),
        Err(Invalid::Malformed)
    ));
}

#[test]
fn an_empty_peer_or_title_does_not_cost_the_other_folders() {
    let mut unusual = filter(3);
    unusual.pinned_peers = vec![e::InputPeer::Empty, peer(7)];
    unusual.title = title("\u{202e} ");
    let filters = response(vec![
        e::DialogFilter::Filter(filter(2)),
        e::DialogFilter::Filter(unusual),
    ]);
    let references = references(&filters, PeerId(81));
    assert_eq!(references.keys().collect::<Vec<_>>(), [&PeerId(7)]);
    let set = FolderSet::from_tl(filters, PeerId(81)).unwrap();
    assert_eq!(set.tabs().len(), 3);
    let row = folder(&set, 3);
    assert_eq!((row.title(), row.pinned()), ("Папка", &[PeerId(7)][..]));
}

#[test]
fn authority_budget_and_title_cleanup() {
    let mut f = filter(2);
    f.title = title("  \u{202e}Hello\u{2066}  ");
    assert_eq!(
        folder(&project(vec![e::DialogFilter::Filter(f)]), 2).title(),
        "Hello"
    );
    let mut f = filter(2);
    f.pinned_peers = vec![peer(1); MAX_REFS + 1];
    assert!(matches!(
        FolderSet::from_tl(response(vec![e::DialogFilter::Filter(f)]), PeerId(81)),
        Err(Invalid::Budget)
    ));
    let too_many = vec![e::DialogFilter::Default; MAX_FOLDERS + 1];
    assert!(matches!(
        FolderSet::from_tl(response(too_many), PeerId(81)),
        Err(Invalid::Budget)
    ));
    let set = project(Vec::new());
    let oversized = vec![facts(1, Kind::Contact); MAX_DIALOGS + 1];
    assert!(matches!(
        set.select(TabId::All, &oversized),
        Err(Invalid::Budget)
    ));
}

#[test]
fn scope_switch_refresh_and_late_results() {
    let (a, b, a2) = (scope(1, 1), scope(2, 2), scope(1, 3));
    let mut book = FolderBook::default();
    assert_eq!(book.status(a), LoadStatus::Inactive);
    assert!(!book.activate(scope(0, 1)));
    assert!(book.activate(a));
    let old = book.begin(a).unwrap();
    assert_eq!(old.scope(), a);
    let new = book.begin(a).unwrap();
    assert!(new.request_id() > old.request_id());
    assert!(!book.complete(old, Ok(project(Vec::new()))));
    assert!(book.complete(new, Ok(project(vec![e::DialogFilter::Filter(filter(2))]))));
    assert!(book.choose(a, TabId::Folder(2)));
    assert_eq!(book.selected(a), Some(TabId::Folder(2)));
    assert_eq!(
        book.visible(a, &[facts(3, Kind::Contact)])
            .unwrap()
            .unwrap()
            .peers,
        vec![PeerId(3)]
    );
    // The last known folders stay until the next answer.
    let refreshing = book.begin(a).unwrap();
    assert!(book.loading(a) && !book.loading(b));
    assert_eq!(book.tabs(a).len(), 2);
    assert_eq!(book.selected(a), Some(TabId::Folder(2)));
    // An answer about chats leaves the folders alone.
    assert!(!book.finish(new) && book.finish(refreshing) && !book.loading(a));
    assert!(!book.complete(refreshing, Ok(project(Vec::new()))));
    assert_eq!(book.selected(a), Some(TabId::Folder(2)));
    let late = book.begin(a).unwrap();
    assert!(book.activate(b));
    assert!(!book.complete(late, Ok(project(Vec::new()))));
    assert!(!book.activate(a));
    assert!(book.tabs(a).is_empty());
    assert!(!book.choose(a, TabId::All));
    let bad = book.begin(b).unwrap();
    assert!(book.complete(bad, Err(Invalid::Malformed)));
    assert_eq!(book.status(b), LoadStatus::Failed);
    assert!(book.activate(a2));
    assert!(!book.complete(late, Ok(project(Vec::new()))));
    let ok = book.begin(a2).unwrap();
    assert!(book.complete(ok, Ok(project(Vec::new()))));
    assert_eq!(book.selected(a2), Some(TabId::All));
    book.deactivate();
    assert!(!book.activate(a2));
}

#[test]
fn refresh_preserves_selected_folder_only_if_still_authoritative() {
    let scope = scope(3, 10);
    let mut book = FolderBook::default();
    assert!(book.activate(scope));
    let first = book.begin(scope).unwrap();
    assert!(book.complete(first, Ok(project(vec![e::DialogFilter::Filter(filter(2))]))));
    assert!(book.choose(scope, TabId::Folder(2)));
    let refresh = book.begin(scope).unwrap();
    assert!(book.complete(
        refresh,
        Ok(project(vec![e::DialogFilter::Filter(filter(2))]))
    ));
    assert_eq!(book.selected(scope), Some(TabId::Folder(2)));
    // A refused refresh changes nothing.
    let refused = book.begin(scope).unwrap();
    assert!(book.complete(refused, Err(Invalid::Malformed)));
    assert_eq!(book.status(scope), LoadStatus::Ready);
    assert_eq!(book.selected(scope), Some(TabId::Folder(2)));
    let removed = book.begin(scope).unwrap();
    assert!(book.complete(removed, Ok(project(Vec::new()))));
    assert_eq!(book.selected(scope), Some(TabId::All));
    assert!(!book.choose(scope, TabId::Folder(2)));
}

#[test]
fn mention_exceptions_and_community_are_not_replaced_by_simple_type_flags() {
    let mut raw = filter(2);
    raw.exclude_archived = false;
    raw.include_peers = vec![peer(9)];
    let set = project(vec![e::DialogFilter::Filter(raw)]);
    let row = folder(&set, 2);
    let known = facts(8, Kind::Contact);
    let mention = DialogFacts {
        muted: Some(true),
        read: Some(true),
        has_unread_mention: Some(true),
        ..known
    };
    assert_eq!(row.membership(mention), Membership::Included);
    assert_eq!(
        row.membership(DialogFacts {
            archived: Some(true),
            ..mention
        }),
        Membership::Excluded
    );
    assert_eq!(
        row.membership(DialogFacts {
            archived: None,
            ..mention
        }),
        Membership::Unknown
    );
    assert_eq!(
        row.membership(DialogFacts {
            has_unread_mention: None,
            ..mention
        }),
        Membership::Unknown
    );
    assert_eq!(
        row.membership(DialogFacts {
            muted: Some(false),
            ..mention
        }),
        Membership::Included
    );
    assert_eq!(
        row.membership(DialogFacts {
            muted: None,
            ..mention
        }),
        Membership::Included
    );
    assert_eq!(
        row.membership(DialogFacts {
            muted: Some(false),
            has_unread_mention: None,
            ..mention
        }),
        Membership::Unknown
    );
    assert_eq!(
        row.membership(facts(8, Kind::Community)),
        Membership::Excluded
    );
    assert_eq!(
        row.membership(facts(9, Kind::Community)),
        Membership::Included
    );
}

#[test]
fn same_scope_reauthorization_does_not_reuse_old_request_and_invalidates() {
    let a = scope(1, 1);
    let mut book = FolderBook::default();
    assert!(book.activate(a));
    let old = book.begin(a).unwrap();
    book.suspend(a);
    assert_eq!(book.status(a), LoadStatus::Inactive);
    assert!(book.begin(a).is_none());
    assert!(book.activate(a));
    let new = book.begin(a).unwrap();
    assert!(new.request_id() > old.request_id());
    assert!(!book.complete(old, Ok(project(Vec::new()))));
    assert!(book.complete(new, Ok(project(vec![e::DialogFilter::Filter(filter(2))]))));
    assert!(book.choose(a, TabId::Folder(2)));
    assert!(!book.is_pinned(a, PeerId(3)));
}

#[test]
fn the_named_chats_need_no_pages_and_begin_with_the_pinned_ones() {
    let a = scope(1, 1);
    let mut raw = filter(2);
    (raw.contacts, raw.groups) = (false, false);
    raw.include_peers = vec![peer(5)];
    raw.pinned_peers = vec![peer(9), peer(3)];
    let mut book = FolderBook::default();
    book.activate(a);
    let ticket = book.begin(a).unwrap();
    assert!(book.complete(ticket, Ok(project(vec![e::DialogFilter::Filter(raw)]))));
    assert_eq!(book.named(a).count(), 0);
    assert!(book.choose(a, TabId::Folder(2)));
    let named: Vec<_> = book.named(a).collect();
    assert_eq!(named, [PeerId(9), PeerId(3), PeerId(5)]);
    assert!(!book.needs_pages(a, false) && !book.needs_pages(a, true));
}

#[test]
fn a_mention_matters_only_where_nothing_else_decides() {
    let a = scope(1, 1);
    let mut book = FolderBook::default();
    book.activate(a);
    let ticket = book.begin(a).unwrap();
    let mut unread = filter(2);
    unread.exclude_peers = vec![peer(9)];
    book.complete(ticket, Ok(project(vec![e::DialogFilter::Filter(unread)])));
    let read = |id| DialogFacts {
        read: Some(true),
        has_unread_mention: Some(true),
        ..facts(id, Kind::Contact)
    };
    assert!(!book.needs_mention(a, read(3)), "every chat is shown");
    assert!(book.choose(a, TabId::Folder(2)));
    assert!(book.needs_mention(a, read(3)));
    // It is unread anyway, of another kind or excluded by its name.
    assert!(!book.needs_mention(a, facts(3, Kind::Contact)));
    assert!(!book.needs_mention(
        a,
        DialogFacts {
            kind: Kind::Bot,
            ..read(3)
        }
    ));
    assert!(!book.needs_mention(a, read(9)));
}

#[test]
fn a_question_about_chats_says_nothing_about_the_folders() {
    let a = scope(1, 1);
    let mut book = FolderBook::default();
    book.activate(a);
    let ticket = book.begin(a).unwrap();
    assert!(book.complete(ticket, Err(Invalid::Malformed)));
    let failed = LoadStatus::Failed;
    assert_eq!(book.status(a), failed);
    let ticket = book.begin_chats(a).unwrap();
    assert!(book.loading(a) && book.status(a) == failed);
    assert!(book.finish(ticket) && !book.loading(a) && book.status(a) == failed);
}

#[test]
fn the_open_folder_returns_after_a_lost_connection_unless_another_view_was_chosen() {
    let a = scope(1, 1);
    let folders = || Ok(project(vec![e::DialogFilter::Filter(filter(2))]));
    let load = |book: &mut FolderBook| {
        assert!(book.activate(a));
        let ticket = book.begin(a).unwrap();
        assert!(book.complete(ticket, folders()));
        book.selected(a)
    };
    let mut book = FolderBook::default();
    assert_eq!(load(&mut book), Some(TabId::All));
    assert!(book.choose(a, TabId::Folder(2)));
    // Twice: the second attempt to connect has failed as well.
    book.suspend(a);
    book.suspend(a);
    assert_eq!(book.selected(a), None);
    assert_eq!(load(&mut book), Some(TabId::Folder(2)));
    book.suspend(a);
    book.choose_standard(a);
    assert_eq!(load(&mut book), Some(TabId::All));
    assert!(book.choose(a, TabId::Folder(2)));
    book.suspend(a);
    book.forget_choice();
    assert_eq!(load(&mut book), Some(TabId::All));
    assert!(book.choose(a, TabId::Folder(2)));
    book.suspend(a);
    assert!(book.activate(scope(1, 2)));
    let ticket = book.begin(scope(1, 2)).unwrap();
    assert!(book.complete(ticket, folders()));
    assert_eq!(book.selected(scope(1, 2)), Some(TabId::All));
}

#[test]
fn a_repaired_connection_finds_its_folders_where_they_were() {
    let a = scope(1, 1);
    let mut book = FolderBook::default();
    book.activate(a);
    // The first answer never comes.
    let lost = book.begin(a).unwrap();
    book.interrupt(a);
    assert!(book.status(a) == LoadStatus::Idle && !book.loading(a));
    let ticket = book.begin(a).unwrap();
    let folders = || Ok(project(vec![e::DialogFilter::Filter(filter(2))]));
    assert!(!book.complete(lost, folders()) && book.complete(ticket, folders()));
    assert!(book.choose(a, TabId::Folder(2)));
    let refresh = book.begin(a).unwrap();
    book.interrupt(scope(1, 2));
    assert!(book.loading(a));
    book.interrupt(a);
    assert!(!book.loading(a) && !book.complete(refresh, folders()));
    assert_eq!(book.selected(a), Some(TabId::Folder(2)));
    assert_eq!(book.status(a), LoadStatus::Ready);
}

#[test]
fn metadata_page_overlap_and_live_invalidation_do_not_guess_mentions() {
    let mut cache = MetadataCache::default();
    let row = DialogMetadata {
        peer: PeerId(7),
        kind: Kind::Contact,
        has_unread_mention: Some(true),
        activity: Some((1, 100)),
    };
    assert_eq!(cache.page(vec![row]).len(), 1);
    assert!(
        cache
            .page(vec![DialogMetadata {
                has_unread_mention: Some(false),
                ..row
            }])
            .is_empty()
    );
    assert_eq!(cache.snapshot()[0].has_unread_mention, Some(true));
    let updates = [
        e::Update::ReadMessagesContents(t::UpdateReadMessagesContents {
            messages: vec![1],
            pts: 2,
            pts_count: 1,
            date: None,
        }),
        e::Update::DialogFilters,
    ];
    let (changes, invalidated) = cache.observe(&[], &updates);
    assert!(invalidated);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].has_unread_mention, None);
    assert_eq!(cache.snapshot()[0].kind, Kind::Contact);
    assert!(cache.deleted(PeerId(7), &[2]).is_none());
    assert_eq!(cache.deleted(PeerId(7), &[3, 1]).unwrap().activity, None);
    assert!(cache.take_unlisted().is_empty());
}

#[cfg(feature = "lab")]
#[test]
fn lab_ordered_fixture_is_scoped_and_keeps_pin_order() {
    let a = scope(1, 1);
    let mut book = FolderBook::default();
    book.activate(a);
    let ticket = book.begin(a).unwrap();
    book.complete(ticket, Ok(lab_ordered_folder(&[PeerId(7), PeerId(2)])));
    book.choose(a, TabId::Folder(2));
    assert!(book.is_pinned(a, PeerId(7)));
    assert_eq!(
        book.visible(a, &[facts(2, Kind::Unknown), facts(7, Kind::Unknown)])
            .unwrap()
            .unwrap()
            .peers,
        vec![PeerId(7), PeerId(2)]
    );
    let all = [
        ("Б", &[][..], Rules::default()),
        ("А", &[], Rules::default()),
    ];
    let tabs = lab_moved_to_front(lab_folders(&all), 3);
    let tabs: Vec<_> = tabs.tabs().iter().map(Tab::id).collect();
    assert_eq!(tabs, [TabId::All, TabId::Folder(3), TabId::Folder(2)]);
    let tabs = lab_all_at(lab_folders(&all), 1);
    let tabs: Vec<_> = tabs.tabs().iter().map(Tab::id).collect();
    assert_eq!(tabs, [TabId::Folder(2), TabId::All, TabId::Folder(3)]);
}

#[test]
fn explicit_standard_navigation_during_refresh_does_not_restore_old_folder() {
    let a = scope(1, 1);
    let mut book = FolderBook::default();
    book.activate(a);
    let initial = book.begin(a).unwrap();
    book.complete(
        initial,
        Ok(project(vec![e::DialogFilter::Filter(filter(2))])),
    );
    book.choose(a, TabId::Folder(2));
    let refresh = book.begin(a).unwrap();
    book.choose_standard(a);
    assert!(book.complete(
        refresh,
        Ok(project(vec![e::DialogFilter::Filter(filter(2))]))
    ));
    assert_eq!(book.selected(a), Some(TabId::All));
    assert!(!book.filters_muted(a) && !book.needs_pages(a, false));
    assert!(book.choose(a, TabId::Folder(2)));
    assert!(book.filters_muted(a));
    // Its rules leave out archived chats.
    assert!(book.needs_pages(a, false) && !book.needs_pages(a, true));
}

#[cfg(feature = "lab")]
#[test]
fn lab_rule_folder_respects_effective_mute() {
    let set = lab_rule_folder(Rules {
        contacts: true,
        exclude_muted: true,
        ..Default::default()
    });
    let row = facts(7, Kind::Contact);
    assert_eq!(
        set.select(
            TabId::Folder(2),
            &[DialogFacts {
                muted: Some(true),
                ..row
            }]
        )
        .unwrap()
        .peers
        .len(),
        0
    );
    assert_eq!(
        set.select(TabId::Folder(2), &[row]).unwrap().peers,
        vec![PeerId(7)]
    );
}

#[test]
fn global_pin_is_not_folder_pin_and_nonpins_follow_authoritative_date() {
    let mut raw = filter(2);
    raw.pinned_peers = vec![peer(3)];
    let set = project(vec![e::DialogFilter::Filter(raw)]);
    let loaded = [
        DialogFacts {
            activity_date: Some(5),
            ..facts(1, Kind::Contact)
        },
        DialogFacts {
            activity_date: Some(50),
            ..facts(2, Kind::Contact)
        },
        DialogFacts {
            activity_date: Some(1),
            ..facts(3, Kind::Contact)
        },
        DialogFacts {
            activity_date: None,
            ..facts(4, Kind::Contact)
        },
        DialogFacts {
            activity_date: Some(50),
            ..facts(5, Kind::Contact)
        },
    ];
    assert_eq!(
        set.select(TabId::Folder(2), &loaded).unwrap().peers,
        vec![PeerId(3), PeerId(2), PeerId(5), PeerId(1), PeerId(4)]
    );
    assert_eq!(
        set.select(TabId::All, &loaded).unwrap().peers,
        vec![PeerId(1), PeerId(2), PeerId(3), PeerId(4), PeerId(5)]
    );
}

#[test]
fn what_only_telegram_can_tell_again_is_lost_for_the_loaded_chat() {
    let row = |id| DialogMetadata {
        peer: PeerId(id),
        kind: Kind::Contact,
        has_unread_mention: Some(false),
        activity: Some((9, 100)),
    };
    let channel = -1_000_000_000_005;
    let gone = |messages| {
        e::Update::DeleteMessages(t::UpdateDeleteMessages {
            messages,
            pts: 2,
            pts_count: 1,
        })
    };
    let user = e::Update::User(t::UpdateUser { user_id: 7 });
    let deleted = e::Update::DeleteChannelMessages(t::UpdateDeleteChannelMessages {
        channel_id: 5,
        messages: vec![9],
        pts: 2,
        pts_count: 1,
    });
    for (update, kind, activity) in [
        (gone(vec![9]), Kind::Contact, None),
        (gone(vec![8]), Kind::Contact, Some((9, 100))),
        (user, Kind::Unknown, Some((9, 100))),
    ] {
        let mut cache = MetadataCache::default();
        cache.page(vec![row(7), row(channel)]);
        cache.observe(&[], [&update]);
        let known = cache.snapshot();
        let known = known.iter().find(|row| row.peer.0 == 7).unwrap();
        assert!((known.kind, known.activity) == (kind, activity));
        assert!(cache.snapshot().contains(&row(channel)));
    }
    let mut cache = MetadataCache::default();
    cache.page(vec![row(7), row(channel)]);
    let (changes, _) = cache.observe(&[], [&deleted]);
    let lost = DialogMetadata {
        activity: None,
        ..row(channel)
    };
    assert!(changes == [lost]);
    // Once the account has left the chat, a page tells about it anew.
    assert!(cache.page(vec![row(channel)]).is_empty());
    cache.forget(PeerId(channel));
    assert!(cache.snapshot() == [row(7)]);
    assert!(cache.page(vec![row(channel)]) == [row(channel)]);
}

#[test]
fn a_tab_counts_only_the_chats_it_has_for_certain() {
    let rules = |id| t::DialogFilter {
        exclude_muted: false,
        exclude_archived: false,
        ..filter(id)
    };
    let named = t::DialogFilter {
        include_peers: vec![peer(3), peer(9)],
        contacts: false,
        groups: false,
        ..rules(8)
    };
    let filters = vec![
        e::DialogFilter::Default,
        e::DialogFilter::Filter(rules(7)),
        e::DialogFilter::Filter(named),
    ];
    let home = scope(1, 1);
    let mut book = FolderBook::default();
    book.activate(home);
    let ticket = book.begin(home).unwrap();
    assert!(book.complete(ticket, Ok(project(filters))));
    let muted = DialogFacts {
        muted: Some(true),
        ..facts(2, Kind::Contact)
    };
    let archived = DialogFacts {
        archived: Some(true),
        muted: None,
        ..facts(3, Kind::Contact)
    };
    // Nobody knows yet whether it is a contact.
    let unknown = facts(4, Kind::Unknown);
    let chats = [facts(1, Kind::Contact), muted, archived, unknown];
    let count = |chats, muted| Count { chats, muted };
    assert_eq!(
        book.count(home, &chats, 4),
        [count(3, 1), count(3, 1), count(1, 0)]
    );
    // The chat which the last folder names is not among the first ones.
    assert_eq!(
        book.count(home, &chats, 1),
        [count(3, 1), count(1, 0), count(0, 0)]
    );
    assert_eq!(book.count(home, &[], 0), [Count::default(); 3]);
    // The account was changed.
    assert!(book.count(scope(2, 1), &chats, 4).is_empty());
}
