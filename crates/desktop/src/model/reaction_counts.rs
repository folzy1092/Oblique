// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only aggregates stay outside Message (search, copy, forwarding and shots).
use super::{MessageId, Model, PeerId, Timeline};
use oblique_telegram::{ORDINARY_REACTIONS, ReactionCounts};

impl Model {
    pub(super) fn reaction_timeline(&mut self, peer: PeerId) -> Option<&mut Timeline> {
        if peer.0 <= 0 || self.dialog(peer)?.group.is_some() {
            return None;
        }
        // Never open a chat or allocate a timeline on a reaction update.
        self.timelines.get_mut(&peer)
    }
}

impl Timeline {
    pub(crate) fn reaction_counts(&self, id: MessageId) -> &[(&'static str, i32)] {
        self.reactions.get(&id).map_or(&[], Vec::as_slice)
    }

    pub(super) fn reaction_bytes(&self) -> usize {
        // O(1) estimate for the soft history budget. Charge the full
        // catalogue for each row, excluding allocator and table overhead.
        self.reactions.capacity() * size_of::<(MessageId, ReactionCounts)>()
            + self.reactions.len() * ORDINARY_REACTIONS.len() * size_of::<(&str, i32)>()
    }

    pub(crate) fn set_reaction_counts(
        &mut self,
        id: MessageId,
        mut counts: ReactionCounts,
    ) -> bool {
        if counts.is_empty()
            || id.0 <= 0
            || counts.len() > ORDINARY_REACTIONS.len()
            || !counts.iter().enumerate().all(|(i, (name, count))| {
                (1..=2).contains(count)
                    && ORDINARY_REACTIONS.contains(name)
                    && !counts[..i].iter().any(|(other, _)| other == name)
            })
            || !self
                .rows
                .binary_search_by_key(&id.0, |row| row.id.0)
                .is_ok_and(|i| {
                    let row = &self.rows[i];
                    row.peer.0 > 0
                        && row.date > 0
                        && row.text_kind.ordinary()
                        && row.document.is_none()
                        && !row.text.trim().is_empty()
                })
        {
            let gone = self.reactions.remove(&id).is_some();
            if gone {
                self.settled = None;
            }
            return gone;
        }
        if self.reaction_counts(id) == counts {
            return false;
        }
        counts.shrink_to_fit();
        self.reactions.insert(id, counts);
        self.settled = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::fixture;
    use oblique_telegram::{AccountId, Auth, Event, Scope, TextKind};

    const PEER: PeerId = PeerId(1);
    const ID: MessageId = MessageId(3);

    fn model() -> Model {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 3, 10);
        m
    }

    fn update(peer: PeerId, id: MessageId) -> Event {
        Event::ReactionCounts {
            peer,
            id,
            counts: vec![("👍", 2)],
        }
    }

    #[test]
    fn only_loaded_private_rows_of_this_account_and_generation_are_targets() {
        let mut m = model();
        let other = Scope {
            account: AccountId(2),
            ..m.scope
        };
        m.ingest(other, update(PEER, ID));
        m.ingest(
            Scope {
                generation: 2,
                ..m.scope
            },
            update(PEER, ID),
        );
        m.ingest(m.scope, update(PeerId(2), ID));
        m.ingest(m.scope, update(PeerId(-1), ID));
        m.ingest(m.scope, update(PEER, MessageId(11)));
        assert_eq!(m.timelines.len(), 1);
        assert!(m.timelines[&PEER].reactions.is_empty());
        m.ingest(m.scope, update(PEER, ID));
        assert_eq!(m.timelines[&PEER].reaction_counts(ID), &[("👍", 2)]);
        m.ingest(m.scope, Event::Auth(Auth::Offline));
        m.ingest(m.scope, update(PEER, ID));
        assert!(m.timelines.is_empty());
    }

    #[test]
    fn page_does_not_change_messages_and_bad_updates_clear_the_entire_snapshot() {
        let mut m = model();
        let before = m.timelines[&PEER].rows.clone();
        let preview = m.dialog(PEER).unwrap().preview.clone();
        m.ingest(
            m.scope,
            Event::PageReactionCounts {
                peer: PEER,
                rows: vec![(ID, vec![("🔥", 1)]), (MessageId(11), vec![("👍", 1)])],
            },
        );
        assert!(m.timelines[&PEER].rows == before);
        assert_eq!(m.dialog(PEER).unwrap().preview, preview);
        assert!(m.commands.is_empty());
        let t = m.timelines.get_mut(&PEER).unwrap();
        assert_eq!(t.reactions.len(), 1);
        assert!(!t.set_reaction_counts(ID, vec![("🔥", 1)]));
        for invalid in [
            vec![],
            vec![("👍", 0)],
            vec![("👍", 3)],
            vec![("👍", 1), ("👍", 1)],
            vec![("👍", 1), ("custom", 1)],
        ] {
            t.set_reaction_counts(ID, vec![("🔥", 1)]);
            assert!(t.set_reaction_counts(ID, invalid));
            assert!(t.reaction_counts(ID).is_empty());
        }
        t.rows[2].text_kind = TextKind::Formatted;
        assert!(t.set_reaction_counts(ID, vec![("👍", 1)]));
        assert!(t.set_reaction_counts(ID, vec![]));
        t.rows[2].text_kind = TextKind::Other;
        assert!(!t.set_reaction_counts(ID, vec![("👍", 1)]));
    }

    #[test]
    fn page_refresh_edit_delete_and_trimming_forget_cached_aggregates() {
        let mut m = model();
        let mut row = m.timelines[&PEER].rows[2].clone();
        m.ingest(m.scope, update(PEER, ID));
        crate::model::fixture::history(&mut m, PEER, None, vec![row.clone()]);
        assert!(m.timelines[&PEER].reactions.is_empty());
        m.ingest(m.scope, update(PEER, ID));
        row.edited = true;
        m.ingest(m.scope, Event::Message(row));
        assert!(m.timelines[&PEER].reactions.is_empty());
        m.ingest(m.scope, update(PEER, ID));
        m.ingest(m.scope, update(PEER, MessageId(4)));
        m.ingest(
            m.scope,
            Event::Deleted {
                peer: None,
                ids: vec![ID],
            },
        );
        let t = m.timelines.get_mut(&PEER).unwrap();
        assert!(t.reaction_counts(ID).is_empty());
        assert_eq!(t.reaction_counts(MessageId(4)), &[("👍", 2)]);
        t.drain_rows(0..3);
        assert!(t.reactions.is_empty());
    }
}
