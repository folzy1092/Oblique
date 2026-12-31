// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-FOLDER-BADGES-01: bounded, incremental unread aggregation for loaded chats.
//!
//! The integration must supply membership from the current FolderBook (not
//! the selected tab or an inferred chat type), apply the current streamer and
//! access policy BEFORE supplying rows, and rebuild after account, folder
//! rules, membership policy, clock expiry, or access/history invalidation.
//! A partial snapshot is never a server total. This module sends no RPC,
//! persists nothing and does not change read state.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_TABS: usize = 100;
const MAX_PEERS: usize = 10_000;
static NEXT_LIFETIME: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub account: u64,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    All,
    Folder(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Membership {
    Included,
    Unknown,
}

/// Missing membership in the sparse list means Excluded, not Unknown.
/// Hidden or inadmissible peers must not enter this projection.
#[derive(Clone, Debug)]
pub struct Row {
    pub peer: i64,
    pub count: Option<u32>,
    pub manual_mark: Option<bool>,
    pub muted: Option<bool>,
    pub tabs: Vec<(Tab, Membership)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabSpec {
    pub tab: Tab,
    /// True only when the adapter knows that all relevant dialogs are loaded.
    pub complete: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    scope: Scope,
    lifetime: u64,
    revision: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub messages: u64,
    pub chats: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Badge {
    /// Known lower bounds; a manual unread mark counts as a chat, not a message.
    pub total: Counts,
    pub unmuted: Counts,
    pub complete: bool,
    pub unmuted_complete: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    Budget,
    Malformed,
    Stale,
}

#[derive(Default)]
struct Tally {
    total: Counts,
    unmuted: Counts,
    unknown: u32,
    unknown_unmuted: u32,
}

struct Bucket {
    complete: bool,
    tally: Tally,
}

pub struct Badges {
    ticket: Ticket,
    tabs: HashMap<Tab, Bucket>,
    rows: HashMap<i64, Row>,
}

fn valid_tab(tab: Tab) -> bool {
    match tab {
        Tab::All => true,
        Tab::Folder(id) => id > 0,
    }
}

impl Badges {
    /// Construct a fresh lifetime. Duplicate rows or memberships are invalid;
    /// do not arbitrarily choose between conflicting authoritative facts.
    pub fn snapshot(
        scope: Scope,
        revision: u64,
        tabs: Vec<TabSpec>,
        rows: Vec<Row>,
    ) -> Result<Self, Invalid> {
        if !(1..=100).contains(&scope.account) || scope.generation == 0 || revision == 0 {
            return Err(Invalid::Malformed);
        }
        if tabs.len() > MAX_TABS || rows.len() > MAX_PEERS {
            return Err(Invalid::Budget);
        }
        let lifetime = NEXT_LIFETIME
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| Invalid::Budget)?;
        let mut result = Self {
            ticket: Ticket {
                scope,
                lifetime,
                revision,
            },
            tabs: HashMap::new(),
            rows: HashMap::new(),
        };
        for spec in tabs {
            if !valid_tab(spec.tab)
                || result
                    .tabs
                    .insert(
                        spec.tab,
                        Bucket {
                            complete: spec.complete,
                            tally: Tally::default(),
                        },
                    )
                    .is_some()
            {
                return Err(Invalid::Malformed);
            }
        }
        for row in rows {
            result.validate(&row)?;
            if result.rows.contains_key(&row.peer) {
                return Err(Invalid::Malformed);
            }
            result.apply(&row, true);
            result.rows.insert(row.peer, row);
        }
        Ok(result)
    }

    pub fn ticket(&self) -> Ticket {
        self.ticket
    }

    fn validate(&self, row: &Row) -> Result<(), Invalid> {
        if row.tabs.len() > MAX_TABS {
            return Err(Invalid::Budget);
        }
        // The adapter must also establish that this is a valid, admitted
        // signed Bot API peer. The projection rejects nonsensical sentinels.
        if row.peer == 0 || row.peer == i64::MIN {
            return Err(Invalid::Malformed);
        }
        let mut seen = HashSet::new();
        if row
            .tabs
            .iter()
            .any(|(tab, _)| !self.tabs.contains_key(tab) || !seen.insert(*tab))
        {
            return Err(Invalid::Malformed);
        }
        Ok(())
    }

    /// Replace or remove precisely one peer. The caller must pass the ticket
    /// preceding this authoritative ordered change; gaps or configuration
    /// changes require a fresh snapshot. Work is bounded by the changed
    /// peer's old and new memberships, not by the size of the dialog list.
    pub fn replace(
        &mut self,
        ticket: Ticket,
        revision: u64,
        peer: i64,
        row: Option<Row>,
    ) -> Result<Ticket, Invalid> {
        if ticket != self.ticket || ticket.revision.checked_add(1) != Some(revision) {
            return Err(Invalid::Stale);
        }
        if peer == 0 || peer == i64::MIN {
            return Err(Invalid::Malformed);
        }
        if let Some(row) = &row {
            if row.peer != peer {
                return Err(Invalid::Malformed);
            }
            self.validate(row)?;
            if !self.rows.contains_key(&peer) && self.rows.len() == MAX_PEERS {
                return Err(Invalid::Budget);
            }
        }
        // Validation precedes all mutations, including the revision.
        if let Some(old) = self.rows.remove(&peer) {
            self.apply(&old, false);
        }
        if let Some(row) = row {
            self.apply(&row, true);
            self.rows.insert(peer, row);
        }
        self.ticket.revision = revision;
        Ok(self.ticket)
    }

    fn apply(&mut self, row: &Row, add: bool) {
        for &(tab, membership) in &row.tabs {
            let tally = &mut self.tabs.get_mut(&tab).unwrap().tally;
            let known_read = row.count == Some(0) && row.manual_mark == Some(false);
            if known_read {
                continue;
            }
            if membership == Membership::Unknown
                || row.count.is_none()
                || row.count == Some(0) && row.manual_mark.is_none()
            {
                change(&mut tally.unknown, 1, add);
                if row.muted != Some(true) {
                    change(&mut tally.unknown_unmuted, 1, add);
                }
                continue;
            }
            // Positive count overrides any explicit mark, and count zero
            // with a confirmed mark means one unread chat.
            let count = u64::from(row.count.unwrap());
            change(&mut tally.total.messages, count, add);
            change(&mut tally.total.chats, 1, add);
            match row.muted {
                Some(false) => {
                    change(&mut tally.unmuted.messages, count, add);
                    change(&mut tally.unmuted.chats, 1, add);
                }
                Some(true) => {}
                None => change(&mut tally.unknown_unmuted, 1, add),
            }
        }
    }

    /// Ask only with the current ticket after applying the current display
    /// policy. A denied feature or scope returns no badge, not a hidden count.
    pub fn badge(&self, ticket: Ticket, tab: Tab, permitted: bool) -> Option<Badge> {
        if ticket != self.ticket || !permitted {
            return None;
        }
        let bucket = self.tabs.get(&tab)?;
        let t = &bucket.tally;
        Some(Badge {
            total: t.total,
            unmuted: t.unmuted,
            complete: bucket.complete && t.unknown == 0,
            unmuted_complete: bucket.complete && t.unknown_unmuted == 0,
        })
    }
}

/// Exact reversible arithmetic: at most 10,000 rows, each up to u32::MAX.
/// Using u64 avoids saturation losing information when a row is removed.
fn change<T: std::ops::AddAssign + std::ops::SubAssign>(value: &mut T, amount: T, add: bool) {
    if add {
        *value += amount;
    } else {
        *value -= amount;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const S: Scope = Scope {
        account: 1,
        generation: 1,
    };
    const A: Tab = Tab::All;
    const B: Tab = Tab::Folder(2);

    fn row(
        peer: i64,
        count: Option<u32>,
        mark: Option<bool>,
        muted: Option<bool>,
        membership: Membership,
    ) -> Row {
        Row {
            peer,
            count,
            manual_mark: mark,
            muted,
            tabs: vec![(A, membership), (B, membership)],
        }
    }

    fn snapshot(rows: Vec<Row>, complete: bool) -> Badges {
        Badges::snapshot(
            S,
            1,
            vec![TabSpec { tab: A, complete }, TabSpec { tab: B, complete }],
            rows,
        )
        .unwrap()
    }

    #[test]
    fn counts_marks_mute_and_uncertainty_remain_distinct() {
        let b = snapshot(
            vec![
                row(1, Some(4), Some(false), Some(false), Membership::Included),
                row(2, Some(0), Some(true), Some(true), Membership::Included),
                row(3, None, Some(true), Some(false), Membership::Included),
                row(4, Some(3), None, None, Membership::Included),
                row(5, Some(7), None, Some(false), Membership::Unknown),
                row(6, Some(0), Some(false), None, Membership::Unknown),
            ],
            true,
        );
        let got = b.badge(b.ticket(), A, true).unwrap();
        assert_eq!(
            got.total,
            Counts {
                messages: 7,
                chats: 3
            }
        );
        assert_eq!(
            got.unmuted,
            Counts {
                messages: 4,
                chats: 1
            }
        );
        assert!(!got.complete && !got.unmuted_complete);
        assert_eq!(b.badge(b.ticket(), B, true), Some(got));
    }

    #[test]
    fn muted_unknowns_do_not_make_unmuted_total_incomplete() {
        let b = snapshot(
            vec![row(1, None, None, Some(true), Membership::Unknown)],
            true,
        );
        let got = b.badge(b.ticket(), A, true).unwrap();
        assert!(!got.complete && got.unmuted_complete);
        assert_eq!(got.unmuted, Counts::default());
    }

    #[test]
    fn replacement_removal_and_membership_change_are_exact() {
        let mut b = snapshot(
            vec![
                row(1, Some(u32::MAX), None, Some(false), Membership::Included),
                row(2, Some(u32::MAX), None, Some(true), Membership::Included),
            ],
            true,
        );
        let old = b.ticket();
        assert_eq!(
            b.badge(old, B, true).unwrap().total.messages,
            2 * u64::from(u32::MAX)
        );
        let mut new = row(1, Some(3), Some(false), Some(false), Membership::Included);
        new.tabs.pop();
        let t = b.replace(old, 2, 1, Some(new)).unwrap();
        assert_eq!(
            b.badge(t, B, true).unwrap().total.messages,
            u64::from(u32::MAX)
        );
        assert_eq!(
            b.badge(t, A, true).unwrap().total.messages,
            u64::from(u32::MAX) + 3
        );
        let t = b.replace(t, 3, 2, None).unwrap();
        assert_eq!(b.badge(t, A, true).unwrap().total.messages, 3);
        assert_eq!(b.badge(t, B, true).unwrap().total, Counts::default());
        assert_eq!(b.replace(old, 4, 1, None), Err(Invalid::Stale));
        assert_eq!(b.replace(t, 5, 1, None), Err(Invalid::Stale));
    }

    #[test]
    fn privacy_partial_and_lifetime_are_explicit() {
        let b = snapshot(vec![], false);
        let t = b.ticket();
        let fresh = snapshot(vec![], true);
        assert_eq!(b.badge(t, A, false), None);
        assert_eq!(fresh.badge(t, A, true), None);
        assert!(!b.badge(t, A, true).unwrap().complete);
        assert!(fresh.badge(fresh.ticket(), A, true).unwrap().complete);
    }

    #[test]
    fn malformed_duplicates_rejected_without_changing_live_state() {
        let r = row(1, Some(2), None, Some(false), Membership::Included);
        let mut b = snapshot(vec![r.clone()], true);
        let mut bad = r.clone();
        bad.tabs.push((B, Membership::Unknown));
        let t = b.ticket();
        assert_eq!(b.replace(t, 2, 1, Some(bad)), Err(Invalid::Malformed));
        assert_eq!(b.ticket(), t);
        assert_eq!(b.badge(t, A, true).unwrap().total.messages, 2);
        assert_eq!(
            Badges::snapshot(
                S,
                1,
                vec![
                    TabSpec {
                        tab: A,
                        complete: true
                    },
                    TabSpec {
                        tab: B,
                        complete: true
                    }
                ],
                vec![r.clone(), r]
            )
            .err(),
            Some(Invalid::Malformed)
        );
        assert_eq!(
            Badges::snapshot(
                S,
                1,
                vec![
                    TabSpec {
                        tab: A,
                        complete: true
                    };
                    MAX_TABS + 1
                ],
                vec![]
            )
            .err(),
            Some(Invalid::Budget)
        );
    }
}
