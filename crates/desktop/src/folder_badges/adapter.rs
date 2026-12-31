// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-FOLDER-BADGES-02: adapter from current typed folder metadata.
//!
//! The caller supplies authoritative facts from the same model frame (the
//! existing folder projection), not the selected tab's visible rows. Before
//! caching, rebuild on any scope, membership, access, history-gap, mute-clock
//! or policy change; never preserve an old aggregate on projection failure.
//! This adapter deliberately hides the entire aggregate in streamer mode:
//! even a count with no title can disclose activity in hidden conversations.

use crate::folder_badges::{
    Badges, Invalid, Membership, Row, Scope as BadgeScope, Tab as BadgeTab, TabSpec,
};
use crate::streamer::Streamer;
use crate::unread_badge::UnreadState;
use oblique_telegram::folder_projection::{
    DialogFacts, FolderBook, LoadStatus, MAX_DIALOGS, Membership as TelegramMembership, Tab, TabId,
};
use oblique_telegram::{Dialog, Scope};

/// The model must establish admission and freshness for each row, and supply
/// the effective mute state at its authoritative clock in `facts.muted`.
/// The display hold of an open chat can affect membership but never its count.
#[derive(Clone, Copy)]
pub(crate) struct CurrentRow<'a> {
    pub scope: Scope,
    pub dialog: &'a Dialog,
    pub facts: DialogFacts,
    /// False for stale, inaccessible, or unconfirmed rows; they are excluded.
    pub admitted: bool,
    /// False when the worker cannot confirm the current unread count.
    pub unread_known: bool,
}

fn badge_tab(id: TabId) -> BadgeTab {
    match id {
        TabId::All => BadgeTab::All,
        TabId::Folder(id) => BadgeTab::Folder(id),
    }
}

fn memberships(tabs: &[Tab], facts: DialogFacts) -> Vec<(BadgeTab, Membership)> {
    tabs.iter()
        .filter_map(|tab| {
            let member = match tab {
                Tab::All => match facts.archived {
                    Some(false) => TelegramMembership::Included,
                    Some(true) => TelegramMembership::Excluded,
                    None => TelegramMembership::Unknown,
                },
                Tab::Folder(folder) => folder.membership(facts),
            };
            let member = match member {
                TelegramMembership::Included => Membership::Included,
                TelegramMembership::Unknown => Membership::Unknown,
                TelegramMembership::Excluded => return None,
            };
            Some((badge_tab(tab.id()), member))
        })
        .collect()
}

/// Project precisely one changed peer for `Badges::replace`. A returned
/// None is removal, not a row with inferred zero. A scope mismatch is an
/// error: it must invalidate the caller's cache, not remove another account's
/// row. Re-evaluate the entire projection after a change of folder definitions,
/// unknown pagination, clock, authorization, history or streamer mode.
pub(crate) fn project_row(
    book: &FolderBook,
    scope: Scope,
    streamer: Streamer,
    permitted: bool,
    current: CurrentRow<'_>,
) -> Result<Option<Row>, Invalid> {
    if current.scope != scope {
        return Err(Invalid::Stale);
    }
    if !permitted || streamer.on() {
        return Ok(None);
    }
    if book.status(scope) != LoadStatus::Ready {
        return Err(Invalid::Stale);
    }
    let d = current.dialog;
    if !current.admitted || crate::folder_view::closed(d) {
        return Ok(None);
    }
    let facts = current.facts;
    if facts.peer != d.peer
        || facts
            .archived
            .is_some_and(|archived| archived != d.archived)
    {
        return Err(Invalid::Malformed);
    }
    let count = current.unread_known.then_some(d.unread);
    let unread = UnreadState::new(count, d.unread_mark);
    Ok(Some(Row {
        peer: d.peer.0,
        count: unread.count(),
        manual_mark: d.unread_mark,
        muted: facts.muted,
        tabs: memberships(book.tabs(scope), facts),
    }))
}

/// Build a current-scope aggregate only from admitted rows. Each tab's
/// completeness must be decided by the actual model paging and known named
/// rows: the selected folder's `Plan.complete` is not a global proof.
/// A withheld row makes all tabs conservatively incomplete. Return None
/// when no authorized feature is visible, including streamer mode.
/// A caller must also recheck the same feature policy before rendering a
/// cached badge, and discard the cache whenever that policy changes.
pub(crate) fn snapshot(
    book: &FolderBook,
    scope: Scope,
    streamer: Streamer,
    permitted: bool,
    revision: u64,
    rows: &[CurrentRow<'_>],
    complete: impl Fn(TabId) -> bool,
) -> Result<Option<Badges>, Invalid> {
    if !permitted || streamer.on() {
        return Ok(None);
    }
    if book.status(scope) != LoadStatus::Ready {
        return Err(Invalid::Stale);
    }
    if rows.len() > MAX_DIALOGS || book.tabs(scope).len() > 100 {
        return Err(Invalid::Budget);
    }
    let mut projected = Vec::with_capacity(rows.len());
    let mut withheld = false;
    for row in rows {
        let row = *row;
        match project_row(book, scope, streamer, permitted, row)? {
            Some(row) => projected.push(row),
            None => withheld = true,
        }
    }
    let specs = book
        .tabs(scope)
        .iter()
        .map(|tab| TabSpec {
            tab: badge_tab(tab.id()),
            complete: !withheld && complete(tab.id()),
        })
        .collect();
    Badges::snapshot(
        BadgeScope {
            account: scope.account.0,
            generation: scope.generation,
        },
        revision,
        specs,
        projected,
    )
    .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::{PeerId, folder_projection::Kind};

    fn facts(archived: Option<bool>) -> DialogFacts {
        DialogFacts {
            peer: PeerId(17),
            kind: Kind::Contact,
            archived,
            muted: None,
            read: None,
            has_unread_mention: None,
            activity_date: None,
        }
    }

    #[test]
    fn ordinary_tab_is_unarchived_and_unknown_is_not_excluded() {
        assert_eq!(
            memberships(&[Tab::All], facts(Some(false))),
            vec![(BadgeTab::All, Membership::Included)]
        );
        assert!(memberships(&[Tab::All], facts(Some(true))).is_empty());
        assert_eq!(
            memberships(&[Tab::All], facts(None)),
            vec![(BadgeTab::All, Membership::Unknown)]
        );
    }

    #[cfg(feature = "lab")]
    #[test]
    fn real_folder_rule_keeps_uncertain_mute_and_explicit_pins() {
        use oblique_telegram::folder_projection::{Rules, lab_folders};
        let rules = Rules {
            contacts: true,
            exclude_muted: true,
            ..Rules::default()
        };
        let set = lab_folders(&[("filtered", &[], rules), ("pinned", &[PeerId(17)], rules)]);
        let f = facts(Some(false));
        assert_eq!(
            memberships(set.tabs(), f),
            vec![
                (BadgeTab::All, Membership::Included),
                (BadgeTab::Folder(2), Membership::Unknown),
                (BadgeTab::Folder(3), Membership::Included),
            ]
        );
        assert_eq!(
            memberships(
                set.tabs(),
                DialogFacts {
                    muted: Some(true),
                    has_unread_mention: Some(false),
                    ..f
                }
            ),
            vec![
                (BadgeTab::All, Membership::Included),
                (BadgeTab::Folder(3), Membership::Included),
            ]
        );
    }

    #[test]
    fn policy_gate_precedes_exposing_even_an_empty_aggregate() {
        use oblique_telegram::AccountId;
        let scope = Scope {
            account: AccountId(1),
            generation: 1,
        };
        let book = FolderBook::default();
        let hidden = Streamer::from(1);
        assert!(
            snapshot(&book, scope, hidden, true, 1, &[], |_| true)
                .unwrap()
                .is_none()
        );
        assert!(
            snapshot(&book, scope, Streamer::default(), false, 1, &[], |_| true)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            snapshot(&book, scope, Streamer::default(), true, 1, &[], |_| true),
            Err(Invalid::Stale)
        ));
    }
    #[cfg(feature = "lab")]
    #[test]
    fn actual_dialogs_project_into_each_tab_without_hidden_counts() {
        use oblique_telegram::folder_projection::{Rules, lab_folders};
        use oblique_telegram::{AccountId, MessageId, dialog_mute::DialogMute};
        let scope = Scope {
            account: AccountId(1),
            generation: 1,
        };
        let mut book = FolderBook::default();
        assert!(book.activate(scope));
        let ticket = book.begin(scope).unwrap();
        let folders = lab_folders(&[(
            "contacts",
            &[],
            Rules {
                contacts: true,
                ..Rules::default()
            },
        )]);
        assert!(book.complete(ticket, Ok(folders)));
        let row = Dialog {
            group: None,
            peer: PeerId(17),
            title: String::new(),
            preview: String::new(),
            head: Default::default(),
            top_message: MessageId(3),
            read_inbox_max_id: MessageId(1),
            unread: 2,
            unread_mark: Some(false),
            pinned: false,
            mute: DialogMute::Inherit,
            archived: false,
        };
        let input = CurrentRow {
            scope,
            dialog: &row,
            facts: DialogFacts {
                muted: Some(false),
                ..facts(Some(false))
            },
            admitted: true,
            unread_known: true,
        };
        let current = Streamer::default();
        let b = snapshot(&book, scope, current, true, 1, &[input], |id| {
            id == TabId::All
        })
        .unwrap()
        .unwrap();
        let all = b.badge(b.ticket(), BadgeTab::All, true).unwrap();
        let custom = b.badge(b.ticket(), BadgeTab::Folder(2), true).unwrap();
        assert_eq!(all.total.messages, 2);
        assert!(all.complete);
        assert_eq!(custom.total.messages, 2);
        assert!(!custom.complete);
        let b = snapshot(
            &book,
            scope,
            current,
            true,
            2,
            &[CurrentRow {
                admitted: false,
                ..input
            }],
            |_| true,
        )
        .unwrap()
        .unwrap();
        let all = b.badge(b.ticket(), BadgeTab::All, true).unwrap();
        assert_eq!(all.total.messages, 0);
        assert!(!all.complete);
        let b = snapshot(
            &book,
            scope,
            current,
            true,
            3,
            &[CurrentRow {
                unread_known: false,
                ..input
            }],
            |_| true,
        )
        .unwrap()
        .unwrap();
        assert!(!b.badge(b.ticket(), BadgeTab::All, true).unwrap().complete);
        assert!(matches!(
            project_row(
                &book,
                scope,
                current,
                true,
                CurrentRow {
                    scope: Scope {
                        generation: 2,
                        ..scope
                    },
                    ..input
                }
            ),
            Err(Invalid::Stale)
        ));
    }
}
