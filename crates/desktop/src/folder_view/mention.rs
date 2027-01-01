// SPDX-License-Identifier: GPL-3.0-or-later
//! Freshness of an ordinary chat-list mention mark (OB-MENTION-BADGE-01).
//! Folder membership deliberately keeps the last known fact during a gap;
//! the new visual mark must not turn that old positive into a current claim.
//! No new metadata request, folder recalculation, read receipt or storage.
use super::{FolderState, closed};
use oblique_telegram::{Dialog, PeerId};

impl FolderState {
    /// A reset or interruption retires only existing metadata peers. This
    /// bounded display-only set never affects folder inclusion or refresh.
    pub(super) fn mention_badges_reset(&mut self, peer: Option<PeerId>) {
        if let Some(peer) = peer {
            if self.metadata.contains_key(&peer) {
                self.mention_badge_doubt.insert(peer);
            }
        } else {
            self.mention_badge_doubt
                .extend(self.metadata.keys().copied());
        }
    }

    /// The actor can announce recovery before emitting its recovered updates.
    /// A positive learned during the gap is not evidence that the final
    /// recovered batch still leaves an unread mention. Retire on entry and
    /// exit (but not an ordinary, repeated false notification).
    pub(crate) fn mention_badges_sync(&mut self, was_delayed: bool, delayed: bool) {
        if was_delayed || delayed {
            self.mention_badges_reset(None);
        }
    }

    /// Ordinary authentication or the new account scope clears FolderState.
    /// If identity nevertheless changes inside one scope, a later metadata
    /// event carries no owner with which to distinguish the old account.
    /// Quarantine only this visual badge until the real scope/auth reset.
    /// A missing notify-default owner is not a new identity.
    pub(crate) fn mention_badges_owner(&mut self, owner: Option<PeerId>) {
        if let Some(owner) = owner {
            if owner.0 <= 0 || self.mention_badge_owner.is_some_and(|old| old != owner) {
                self.mention_badge_owner_conflict = true;
                self.mention_badges_reset(None);
            }
            self.mention_badge_owner = Some(owner);
        }
    }

    /// Caller supplies the current authorized/confirmed dialog observation.
    /// Only a new accepted explicit metadata fact clears badge doubt; an
    /// unrelated activity date or a prior positive retained by the folder
    /// projection does not. A mention is independent of unread count/mute.
    pub(crate) fn current_mention(&self, dialog: &Dialog, live: bool) -> bool {
        live && !self.mention_badge_owner_conflict
            && !closed(dialog)
            && !self.mentions.contains(&dialog.peer)
            && !self.mention_badge_doubt.contains(&dialog.peer)
            && self
                .metadata
                .get(&dialog.peer)
                .is_some_and(|row| row.peer == dialog.peer && row.has_unread_mention == Some(true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Model, fixture};
    use oblique_telegram::{
        AccountId, Event, Scope,
        folder_projection::{DialogMetadata, Kind},
    };

    const A: PeerId = PeerId(1);
    const B: PeerId = PeerId(2);
    fn setup() -> Model {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 3, 5);
        m.commands.clear();
        m
    }
    fn fact(peer: PeerId, mention: Option<bool>) -> DialogMetadata {
        DialogMetadata {
            peer,
            kind: Kind::Contact,
            has_unread_mention: mention,
            activity: Some((5, 23)),
        }
    }
    fn tell(m: &mut Model, facts: Vec<DialogMetadata>) {
        m.ingest(m.scope, Event::FolderMetadata(facts));
    }
    fn shown(m: &Model, peer: PeerId) -> bool {
        m.folders.current_mention(
            m.dialog(peer).unwrap(),
            !m.sync_delayed && m.waits(peer).is_none(),
        )
    }

    #[test]
    fn mention_badges_are_independent_of_count_and_old_folder_membership() {
        let mut m = setup();
        assert!(!shown(&m, A));
        tell(&mut m, vec![fact(A, Some(true)), fact(B, Some(true))]);
        assert!(shown(&m, A) && shown(&m, B));
        tell(&mut m, vec![fact(A, None)]);
        // Existing folder rules intentionally retain the previous known fact.
        assert_eq!(m.folders.facts(A).unwrap().has_unread_mention, Some(true));
        assert!(!shown(&m, A) && shown(&m, B));
        tell(&mut m, vec![fact(A, Some(true))]);
        assert!(shown(&m, A));
        tell(&mut m, vec![fact(A, Some(false))]);
        assert!(!shown(&m, A) && shown(&m, B));
        assert!(m.commands.is_empty());
    }

    #[test]
    fn mention_badges_retire_only_affected_metadata_until_authoritative_same_date() {
        let mut m = setup();
        tell(&mut m, vec![fact(A, Some(true)), fact(B, Some(true))]);
        let stale = Scope {
            generation: m.scope.generation + 1,
            ..m.scope
        };
        m.ingest(stale, Event::HistoryReset { peer: Some(A) });
        assert!(shown(&m, A) && shown(&m, B));
        // Exercise the real FolderState reset hook without requesting any
        // history. A list badge has separate freshness from dialog ordering.
        m.folders.history_reset(m.scope, Some(A), &m.dialogs);
        assert!(!shown(&m, A) && shown(&m, B));
        assert_eq!(m.folders.mention_badge_doubt.len(), 1);
        m.ingest(stale, Event::FolderMetadata(vec![fact(A, Some(true))]));
        tell(&mut m, vec![fact(A, None)]);
        assert!(!shown(&m, A) && shown(&m, B));
        tell(&mut m, vec![fact(A, Some(true))]);
        assert!(shown(&m, A) && shown(&m, B));
        assert!(m.folders.mention_badge_doubt.is_empty());
        m.folders.history_reset(m.scope, None, &m.dialogs);
        assert!(!shown(&m, A) && !shown(&m, B));
        tell(&mut m, vec![fact(B, Some(true))]);
        assert!(!shown(&m, A) && shown(&m, B));
        m.folders.interrupt(m.scope);
        assert!(!shown(&m, A) && !shown(&m, B));
        tell(&mut m, vec![fact(A, Some(true))]);
        assert!(shown(&m, A) && !shown(&m, B));
        // Arbitrary unrelated numbers never grow the doubt set.
        for id in 100..400 {
            m.folders.mention_badges_reset(Some(PeerId(id)));
        }
        assert!(m.folders.mention_badge_doubt.len() <= m.folders.metadata.len());
        m.folders.forget(B);
        assert!(!m.folders.mention_badge_doubt.contains(&B));
        m.folders.clear(m.scope);
        assert!(!shown(&m, A) && m.folders.mention_badge_doubt.is_empty());
        assert!(m.commands.is_empty());
    }

    #[test]
    fn owner_transition_discards_previous_mention_observation() {
        let mut m = setup();
        tell(&mut m, vec![fact(A, Some(true))]);
        m.folders.mention_badges_reset(Some(A));
        assert!(!m.folders.mention_badge_doubt.is_empty());
        m.ingest(m.scope, Event::Auth(oblique_telegram::Auth::Login));
        assert!(m.folders.mention_badge_doubt.is_empty());
        assert!(m.folders.facts(A).is_none());
        // An older generation's positive receipt cannot recreate the fact.
        let stale = Scope {
            generation: m.scope.generation + 1,
            ..m.scope
        };
        m.ingest(stale, Event::FolderMetadata(vec![fact(A, Some(true))]));
        assert!(m.folders.facts(A).is_none());
    }

    #[test]
    fn gap_exit_retires_mid_gap_positives_until_new_explicit_authority() {
        let mut m = setup();
        tell(&mut m, vec![fact(A, Some(true)), fact(B, Some(true))]);
        m.ingest(m.scope, Event::SyncDelayed(true));
        assert!(!shown(&m, A) && !shown(&m, B));
        tell(&mut m, vec![fact(A, Some(true)), fact(B, None)]);
        assert!(!shown(&m, A) && !shown(&m, B));
        m.ingest(m.scope, Event::SyncDelayed(false));
        assert!(!shown(&m, A) && !shown(&m, B));
        // Stale-scope facts and a stale retained positive don't end the doubt.
        let stale = Scope {
            generation: m.scope.generation + 1,
            ..m.scope
        };
        m.ingest(stale, Event::FolderMetadata(vec![fact(A, Some(true))]));
        tell(&mut m, vec![fact(A, None)]);
        assert!(!shown(&m, A) && !shown(&m, B));
        assert_eq!(m.folders.facts(A).unwrap().has_unread_mention, Some(true));
        tell(&mut m, vec![fact(A, Some(true))]);
        assert!(shown(&m, A) && !shown(&m, B));
        m.ingest(m.scope, Event::SyncDelayed(false));
        assert!(shown(&m, A) && !shown(&m, B));
        assert!(m.commands.is_empty());
    }

    #[test]
    fn same_scope_owner_conflict_quarantines_only_badge_even_on_new_receipts() {
        for through_defaults in [false, true] {
            let mut m = setup();
            let first = PeerId(17);
            let other = PeerId(23);
            m.ingest(m.scope, Event::Owner(first));
            tell(&mut m, vec![fact(A, Some(true)), fact(B, Some(true))]);
            assert!(shown(&m, A) && shown(&m, B));
            m.ingest(m.scope, Event::Owner(first));
            assert!(shown(&m, A) && shown(&m, B));
            let stale = Scope {
                generation: m.scope.generation + 1,
                ..m.scope
            };
            m.ingest(stale, Event::Owner(other));
            assert!(shown(&m, A) && shown(&m, B));
            m.ingest(m.scope, Event::NotifyDefaults(Default::default()));
            // Lost notification defaults don't silently rebind the owner.
            assert!(shown(&m, A) && shown(&m, B));
            if through_defaults {
                m.ingest(
                    m.scope,
                    Event::NotifyDefaults(oblique_telegram::NotifyDefaults {
                        owner: Some(other),
                        ..Default::default()
                    }),
                );
            } else {
                m.ingest(m.scope, Event::Owner(other));
            }
            assert!(!shown(&m, A) && !shown(&m, B));
            assert_eq!(m.folders.facts(A).unwrap().has_unread_mention, Some(true));
            tell(&mut m, vec![fact(A, Some(true)), fact(B, Some(true))]);
            m.ingest(m.scope, Event::Owner(first));
            tell(&mut m, vec![fact(A, Some(true))]);
            assert!(!shown(&m, A) && !shown(&m, B));
            assert!(m.folders.mention_badge_owner_conflict);
            assert!(m.commands.is_empty());
            m.ingest(m.scope, Event::Auth(oblique_telegram::Auth::Login));
            assert!(!m.folders.mention_badge_owner_conflict);
            assert!(m.folders.mention_badge_owner.is_none());
            fixture::load(&mut m, 3, 5);
            m.ingest(m.scope, Event::Owner(other));
            tell(&mut m, vec![fact(A, Some(true))]);
            assert!(shown(&m, A) && !shown(&m, B));
        }
    }

    #[test]
    fn mention_badges_require_live_available_chat() {
        let mut m = setup();
        tell(&mut m, vec![fact(A, Some(true))]);
        assert!(shown(&m, A));
        m.ingest(m.scope, Event::SyncDelayed(true));
        assert!(!shown(&m, A));
        m.ingest(m.scope, Event::SyncDelayed(false));
        // Delay ended before the actor has published the recovered updates.
        assert!(!shown(&m, A));
        tell(&mut m, vec![fact(A, None)]);
        assert!(!shown(&m, A));
        tell(&mut m, vec![fact(A, Some(true))]);
        assert!(shown(&m, A));
        m.ingest(m.scope, Event::SyncDelayed(false));
        assert!(shown(&m, A));
        m.untold.insert(A);
        assert!(!shown(&m, A));
        m.untold.remove(&A);
        let row = m.dialogs.iter_mut().find(|row| row.peer == A).unwrap();
        row.group = Some(oblique_telegram::GroupInfo::Unavailable.into());
        assert!(!shown(&m, A));
    }
}
