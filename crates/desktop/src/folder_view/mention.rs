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

    /// Caller supplies the current authorized/confirmed dialog observation.
    /// Only a new accepted explicit metadata fact clears badge doubt; an
    /// unrelated activity date or a prior positive retained by the folder
    /// projection does not. A mention is independent of unread count/mute.
    pub(crate) fn current_mention(&self, dialog: &Dialog, live: bool) -> bool {
        live && !closed(dialog)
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
    fn mention_badges_require_live_available_chat() {
        let mut m = setup();
        tell(&mut m, vec![fact(A, Some(true))]);
        assert!(shown(&m, A));
        m.ingest(m.scope, Event::SyncDelayed(true));
        assert!(!shown(&m, A));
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
