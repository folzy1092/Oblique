// SPDX-License-Identifier: GPL-3.0-or-later
//! A live delivery can be new even when it cannot advance the preview.
use super::{DialogFilter, Message, MessageId, Model, PeerId};
use std::collections::{BTreeMap, VecDeque};

// One FIFO per authorization, not per dialog. Keep only the IDs needed for
// short-lived ordering races. Eviction removes evidence, not unread counts.
const LIMIT: usize = 2048;
type Key = (i64, i32);

#[derive(Default)]
pub(super) struct Recent {
    order: VecDeque<Key>,
    rows: BTreeMap<Key, Delivery>,
}

enum Delivery {
    // Key (peer, 0) is reserved: real message IDs are positive. Unlike a
    // GetDialogs count, an Inbox count has no associated head watermark.
    UnassignedInbox,
    // The old head bounds the gap opened by a live delivery or a local
    // acknowledgement. Only Incoming contributed to the current count.
    Incoming(i32),
    Seen(i32),
    Removed,
    Expired,
}

impl Recent {
    fn record(&mut self, key: Key, row: Delivery) {
        if self.rows.insert(key, row).is_none() {
            if self.order.len() == LIMIT {
                let oldest = self.order.pop_front().unwrap();
                self.rows.remove(&oldest);
            }
            self.order.push_back(key);
        }
    }

    pub(super) fn sent(&mut self, peer: PeerId, id: MessageId, previous: MessageId) {
        self.record((peer.0, id.0), Delivery::Seen(previous.0));
    }

    fn crossed(&self, peer: PeerId, id: i32, top: i32) -> bool {
        self.rows.range((peer.0, id)..=(peer.0, top)).any(
            |(_, row)| matches!(row, Delivery::Seen(old) | Delivery::Incoming(old) if *old < id),
        )
    }

    pub(super) fn unassigned(&self, peer: PeerId) -> bool {
        matches!(self.rows.get(&(peer.0, 0)), Some(Delivery::UnassignedInbox))
    }

    pub(super) fn known_count(&self, peer: PeerId, through: MessageId, unread: usize) -> usize {
        self.rows
            .range((peer.0, through.0)..=(peer.0, i32::MAX))
            .filter(|((_, id), row)| *id > through.0 && matches!(row, Delivery::Incoming(_)))
            .take(unread)
            .count()
    }

    pub(super) fn removed(&self, peer: PeerId, id: MessageId) -> bool {
        matches!(self.rows.get(&(peer.0, id.0)), Some(Delivery::Removed))
    }

    /// Whether the row is known to have a unit of the count, or none.
    pub(super) fn known(&self, peer: PeerId, id: MessageId) -> bool {
        let row = self.rows.get(&(peer.0, id.0));
        row.is_some_and(|row| !matches!(row, Delivery::Expired))
    }

    // A visible edit can restore the projection of a previously revoked row.
    // Neither that edit nor a row excluded by Inbox has an unread unit.
    pub(super) fn countable(&self, row: &Message) -> bool {
        row.counts()
            && !matches!(
                self.rows.get(&(row.peer.0, row.id.0)),
                Some(Delivery::Removed | Delivery::Seen(_))
            )
    }

    pub(super) fn remove_loaded(&mut self, row: &Message) -> bool {
        let countable = self.countable(row);
        if let Some(slot) = self.rows.get_mut(&(row.peer.0, row.id.0)) {
            *slot = Delivery::Removed;
        }
        countable
    }

    pub(super) fn delete_unloaded(
        &mut self,
        peer: Option<PeerId>,
        ids: &[MessageId],
    ) -> Vec<(PeerId, MessageId)> {
        let mut counted = Vec::new();
        let start = peer.map_or(i64::MIN, |p| p.0);
        let end = peer.map_or(i64::MAX, |p| p.0);
        for (&(p, id), row) in self.rows.range_mut((start, i32::MIN)..=(end, i32::MAX)) {
            if peer.is_none() && p <= -1_000_000_000_000
                || matches!(row, Delivery::Expired | Delivery::Removed)
                || ids.binary_search_by_key(&id, |value| value.0).is_err()
            {
                continue;
            }
            if matches!(row, Delivery::Incoming(_)) {
                counted.push((PeerId(p), MessageId(id)));
            }
            *row = Delivery::Removed;
        }
        counted
    }

    pub(super) fn reconcile(&mut self, peer: PeerId, through: MessageId, mut unread: u32) {
        // Server count wins even with a stale cursor. Only the newest
        // remaining incoming IDs can still contribute after this receipt.
        for (&(_, id), row) in self
            .rows
            .range_mut((peer.0, i32::MIN)..=(peer.0, i32::MAX))
            .rev()
        {
            if let Delivery::Incoming(old) = row {
                if id > through.0 && unread > 0 {
                    unread -= 1;
                } else {
                    *row = Delivery::Seen(*old);
                }
            }
        }
        if unread > 0 {
            self.record((peer.0, 0), Delivery::UnassignedInbox);
        } else if let Some(slot) = self.rows.get_mut(&(peer.0, 0)) {
            *slot = Delivery::Expired;
        }
    }

    /// The count of a row has a head: what comes after that is not in it.
    pub(super) fn headed(&mut self, peer: PeerId) {
        if let Some(slot) = self.rows.get_mut(&(peer.0, 0)) {
            *slot = Delivery::Expired;
        }
    }

    pub(super) fn reset(&mut self, peer: Option<PeerId>) {
        if let Some(peer) = peer {
            for (_, row) in self.rows.range_mut((peer.0, i32::MIN)..=(peer.0, i32::MAX)) {
                *row = Delivery::Expired;
            }
        } else {
            *self = Self::default();
        }
    }
}

impl Model {
    // Preserve evidence for the remaining Inbox units before an idle pane
    // is dropped. A history row never opens a gap for earlier deliveries.
    pub(super) fn remember_unread(&mut self, peer: PeerId) {
        if !self.recent.unassigned(peer) || self.group_unavailable(peer) {
            return;
        }
        let (Some(&index), Some(t)) = (self.indices.get(&peer), self.timelines.get(&peer)) else {
            return;
        };
        let dialog = &self.dialogs[index];
        let through = dialog.read_inbox_max_id;
        let unread = dialog.unread as usize;
        if t.refreshing_head || t.renewal.is_some() || unread == 0 {
            return;
        }
        let mut missing = unread - self.recent.known_count(peer, through, unread);
        for row in t.rows.iter().rev().take(LIMIT) {
            if missing == 0 || row.id.0 <= through.0 {
                break;
            }
            let key = (peer.0, row.id.0);
            if row.counts() && matches!(self.recent.rows.get(&key), None | Some(Delivery::Expired))
            {
                self.recent.record(key, Delivery::Incoming(row.id.0));
                missing -= 1;
            }
        }
    }

    pub(super) fn count_incoming(&mut self, message: &Message, recovered: bool) {
        let peer = message.peer;
        let Some(&index) = self.indices.get(&peer) else {
            return;
        };
        let dialog = &self.dialogs[index];
        let id = message.id.0;
        if !self.adds_unread(message)
            || id <= dialog.read_inbox_max_id.0
            || id <= 0
            || !matches!(
                self.recent.rows.get(&(peer.0, id)),
                None | Some(Delivery::Expired)
            )
        {
            return;
        }
        let top = dialog.top_message.0;
        let timeline = self.timelines.get(&peer);
        if recovered || message.edited || id <= top {
            // Only a matching new delivery in the same difference proves
            // this edit is new even without a loaded timeline.
            let edit_only = message.edited && !recovered;
            if self.group_unavailable(peer)
                || timeline.is_none() && (!recovered || self.live_heads.contains_key(&peer))
            {
                return;
            }
            // A successful first page settles the window even when its
            // raw head is too uncertain to replace the dialog preview.
            // The loaded rows can then extend beyond the old preview.
            if timeline.is_some_and(|t| {
                t.refreshing_head
                    || !t.end && t.before.is_none_or(|first| id < first.0)
                    || edit_only && t.rows.back().is_some_and(|last| last.id.0 > id)
                    || t.rows.binary_search_by_key(&id, |row| row.id.0).is_ok()
            }) {
                return;
            }
            // A local send or a difference edit can precede multiple
            // earlier incoming rows. Don't infer gaps from history alone.
            if id <= top && (edit_only || id == top || !self.recent.crossed(peer, id, top)) {
                return;
            }
            // A server count can precede projection of the corresponding
            // row. Don't add another unit for a possibly counted arrival.
            let unread = dialog.unread as usize;
            if unread > 0 && (!recovered || self.recent.unassigned(peer)) {
                let accounted = timeline.is_some_and(|t| {
                    t.rows
                        .iter()
                        .rev()
                        .take_while(|row| row.id.0 > dialog.read_inbox_max_id.0)
                        .filter(|row| self.recent.countable(row))
                        .take(unread)
                        .count()
                        == unread
                }) || recovered
                    && self
                        .recent
                        .known_count(peer, dialog.read_inbox_max_id, unread)
                        == unread;
                if !accounted {
                    // Consume an unassigned unit just once. Otherwise the next
                    // delivery after eviction could reuse the same Inbox count.
                    if recovered {
                        self.recent.record((peer.0, id), Delivery::Incoming(top));
                        // Only Telegram knows the number now.
                        self.folders.order.outdated.insert(peer);
                    }
                    return;
                }
            }
        } else if timeline.is_some_and(|t| {
            t.rows.back().is_some_and(|row| row.id.0 >= id)
                && t.rows.binary_search_by_key(&id, |row| row.id.0).is_ok()
        }) {
            // A history page may already contain the very same row.
            return;
        }
        let dialog = &mut self.dialogs[index];
        dialog.unread = dialog.unread.saturating_add(1);
        self.recent.record((peer.0, id), Delivery::Incoming(top));
        // update_preview refreshes all rows that advance the head.
        if id < top && self.dialog_filter == DialogFilter::Unread {
            self.refresh_filter_row(index);
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use crate::model::{DialogFilter, Model, Pending, fixture};
    use eframe::egui;
    use oblique_telegram::{
        AccountId, Command, Event, Message, MessageId, PeerId, Scope, TextKind,
    };

    pub(crate) const PEER: PeerId = PeerId(1);

    pub(crate) fn setup() -> Model {
        setup_with_dialogs(3)
    }

    fn setup_with_dialogs(dialogs: usize) -> Model {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 3,
        });
        fixture::load(&mut m, dialogs, 5);
        #[cfg(feature = "lab")]
        {
            m.offline_fixture = false;
        }
        let d = &mut m.dialogs[m.indices[&PEER]];
        d.unread = 0;
        d.read_inbox_max_id = MessageId(5);
        d.top_message = MessageId(5);
        m.timelines.get_mut(&PEER).unwrap().passive = false;
        m.commands.clear();
        m
    }

    pub(crate) fn incoming(id: i32) -> Message {
        Message {
            peer: PEER,
            id: MessageId(id),
            outgoing: false,
            text: "входящее".into(),
            text_kind: TextKind::Plain,
            edited: false,
            date: id,
            document: None,
            byline: Default::default(),
            extra: Default::default(),
        }
    }

    pub(crate) fn read_receipts(m: &mut Model) -> Vec<i32> {
        let ctx = egui::Context::default();
        // The side panel reads the details of every chat it shows.
        let mut s = crate::profile::Settings {
            profile: false,
            ..Default::default()
        };
        for _ in 0..3 {
            ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200., 700.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let p = s.theme.palette(false);
                    crate::chats::render(ui, m, &mut s, p, &mut Default::default());
                },
            )
            .drop_without_applying_deltas();
        }
        // The details of a person ask for the contact list by themselves.
        m.commands
            .retain(|c| !matches!(c, Command::Contacts { .. }));
        m.commands
            .iter()
            .filter_map(|c| match c {
                Command::Read { through, .. } => Some(through.0),
                _ => None,
            })
            .collect()
    }

    fn sent(m: &mut Model, id: i32) {
        m.pending.push(Pending {
            reply_to: None,
            options: Default::default(),
            request: None,
            peer: PEER,
            id: 70,
            text: "исходящее".into(),
            forward: None,
        });
        m.ingest(
            m.scope,
            Event::Sent {
                peer: PEER,
                random_id: 70,
                id: MessageId(id),
            },
        );
    }

    #[test]
    fn crossed_incoming_gets_its_own_receipt_before_the_next_message() {
        let mut m = setup();
        sent(&mut m, 7);
        assert!(read_receipts(&mut m).is_empty());
        m.ingest(m.scope, Event::Message(incoming(6)));
        assert_eq!(read_receipts(&mut m), [6]);
        let d = m.dialog(PEER).unwrap();
        assert_eq!(d.unread, 1);
        assert_eq!(d.top_message, MessageId(7));
        assert_eq!(d.preview, "исходящее");
        m.ingest(m.scope, Event::Message(incoming(8)));
        assert_eq!(read_receipts(&mut m), [6]);
        let request = m
            .commands
            .iter()
            .find_map(|c| match c {
                Command::Read { request, .. } => Some(*request),
                _ => None,
            })
            .unwrap();
        m.ingest(
            m.scope,
            Event::Read {
                peer: PEER,
                request,
                through: MessageId(6),
            },
        );
        assert_eq!(m.dialog(PEER).unwrap().unread, 1);
        assert_eq!(read_receipts(&mut m), [6, 8]);
    }

    #[test]
    fn first_delivery_can_already_be_edited() {
        let mut m = setup();
        let mut row = incoming(6);
        row.edited = true;
        m.ingest(m.scope, Event::Message(row.clone()));
        m.ingest(m.scope, Event::Message(row));
        assert_eq!(read_receipts(&mut m), [6]);
        assert_eq!(m.dialog(PEER).unwrap().unread, 1);
    }

    fn revision(id: i32) -> Message {
        Message {
            text: format!("изменено {id}"),
            edited: true,
            ..incoming(id)
        }
    }

    fn evict_first_pane(m: &mut Model) {
        // Fill the normal 12-pane cache. Keep the dialog, its unread count
        // and the per-authorization delivery evidence alive.
        for peer in (2..=13).map(PeerId) {
            m.open(peer);
            fixture::history(m, peer, None, vec![]);
        }
        assert!(!m.timelines.contains_key(&PEER));
        m.commands.clear();
    }

    #[test]
    fn only_a_proven_delivery_counts_after_eviction_and_survives_a_second_eviction() {
        for proven in [false, true] {
            let mut m = setup_with_dialogs(13);
            evict_first_pane(&mut m);
            m.set_dialog_filter(DialogFilter::Unread);
            let expected = u32::from(proven);
            for reopen in [true, false] {
                for _ in 0..2 {
                    let event = if proven {
                        Event::RecoveredMessage(revision(6))
                    } else {
                        Event::Message(revision(6))
                    };
                    m.ingest(m.scope, event);
                    assert_eq!(m.dialog(PEER).unwrap().unread, expected);
                    assert_eq!(m.filtered.contains(&m.indices[&PEER]), proven);
                }
                assert!(!m.timelines.contains_key(&PEER));
                assert!(m.commands.is_empty());
                assert_eq!(m.dialog(PEER).unwrap().preview, "изменено 6");
                m.open(PEER);
                fixture::history(&mut m, PEER, None, vec![revision(6)]);
                assert_eq!(m.dialog(PEER).unwrap().unread, expected);
                if reopen {
                    evict_first_pane(&mut m);
                }
            }
            if proven {
                assert_eq!(read_receipts(&mut m), [6]);
            } else {
                assert!(read_receipts(&mut m).is_empty());
            }
        }
    }

    #[test]
    fn recovered_edits_count_once_in_either_order_without_reading_a_passive_pane() {
        for ids in [[7, 6], [6, 7]] {
            let mut m = setup();
            m.timelines.get_mut(&PEER).unwrap().passive = true;
            m.set_dialog_filter(DialogFilter::Unread);
            for (index, id) in ids.into_iter().enumerate() {
                for _ in 0..2 {
                    m.ingest(m.scope, Event::RecoveredMessage(revision(id)));
                    assert_eq!(m.dialog(PEER).unwrap().unread as usize, index + 1);
                }
            }
            let dialog = m.dialog(PEER).unwrap();
            assert_eq!(dialog.top_message, MessageId(7));
            assert_eq!(dialog.preview, "изменено 7");
            let rows = &m.timelines[&PEER].rows;
            assert_eq!(rows.len(), 7);
            for id in [6, 7] {
                let row = &rows[id - 1];
                assert_eq!(row.id, MessageId(id as i32));
                assert!(row.edited);
            }
            assert!(read_receipts(&mut m).is_empty());
            for _ in 0..2 {
                m.ingest(
                    m.scope,
                    Event::Deleted {
                        peer: Some(PEER),
                        ids: vec![MessageId(7)],
                    },
                );
                assert_eq!(m.dialog(PEER).unwrap().unread, 1);
            }
            assert!(m.filtered.contains(&m.indices[&PEER]));
            assert!(read_receipts(&mut m).is_empty());
            m.open(PEER);
            assert_eq!(read_receipts(&mut m), [6]);
        }
    }

    #[test]
    fn deleting_a_recovered_edit_after_eviction_preserves_the_known_unread_history_row() {
        for inbox_first in [false, true] {
            let mut m = setup_with_dialogs(13);
            let inbox = Event::Inbox {
                peer: PEER,
                through: MessageId(5),
                unread: 1,
            };
            if inbox_first {
                m.ingest(m.scope, inbox);
                fixture::history(&mut m, PEER, None, vec![incoming(6)]);
                m.ingest(m.scope, Event::Message(revision(6)));
            } else {
                fixture::history(&mut m, PEER, None, vec![incoming(6)]);
                m.ingest(m.scope, Event::Message(revision(6)));
                m.ingest(m.scope, inbox);
            }
            assert_eq!(m.dialog(PEER).unwrap().unread, 1);
            evict_first_pane(&mut m);
            m.set_dialog_filter(DialogFilter::Unread);
            for _ in 0..2 {
                m.ingest(m.scope, Event::RecoveredMessage(revision(7)));
                assert_eq!(m.dialog(PEER).unwrap().unread, 2);
            }
            for _ in 0..2 {
                m.ingest(
                    m.scope,
                    Event::Deleted {
                        peer: Some(PEER),
                        ids: vec![MessageId(7)],
                    },
                );
                assert_eq!(m.dialog(PEER).unwrap().unread, 1);
                assert!(m.filtered.contains(&m.indices[&PEER]));
            }
            assert!(m.commands.is_empty());
            m.open(PEER);
            fixture::history(&mut m, PEER, None, vec![revision(6)]);
            assert_eq!(m.dialog(PEER).unwrap().unread, 1);
            assert_eq!(read_receipts(&mut m), [6]);
        }
    }

    #[test]
    fn a_loaded_dialog_count_cannot_cover_a_newer_recovered_delivery() {
        let mut m = setup();
        let peer = PeerId(3);
        assert_eq!(m.dialog(peer).unwrap().top_message, MessageId(5));
        assert_eq!(m.dialog(peer).unwrap().unread, 3);
        assert!(!m.timelines.contains_key(&peer));
        let mut row = revision(6);
        row.peer = peer;
        for _ in 0..2 {
            m.ingest(m.scope, Event::RecoveredMessage(row.clone()));
            assert_eq!(m.dialog(peer).unwrap().unread, 4);
        }
        for _ in 0..2 {
            m.ingest(
                m.scope,
                Event::Deleted {
                    peer: Some(peer),
                    ids: vec![MessageId(6)],
                },
            );
            assert_eq!(m.dialog(peer).unwrap().unread, 3);
        }
        assert!(m.commands.is_empty());
    }

    #[test]
    fn recovered_delivery_cannot_double_an_existing_inbox_count() {
        for evicted in [false, true] {
            let mut m = setup_with_dialogs(13);
            if evicted {
                evict_first_pane(&mut m);
            }
            m.ingest(
                m.scope,
                Event::Inbox {
                    peer: PEER,
                    through: MessageId(5),
                    unread: 1,
                },
            );
            for (id, expected) in [(6, 1), (6, 1), (7, 2)] {
                m.ingest(m.scope, Event::RecoveredMessage(revision(id)));
                assert_eq!(m.dialog(PEER).unwrap().unread, expected);
            }
            m.ingest(
                m.scope,
                Event::Inbox {
                    peer: PEER,
                    through: MessageId(7),
                    unread: 0,
                },
            );
            m.ingest(m.scope, Event::RecoveredMessage(revision(7)));
            assert_eq!(m.dialog(PEER).unwrap().unread, 0);
            assert!(read_receipts(&mut m).is_empty());
        }
    }

    #[test]
    fn recovered_edit_respects_scope_read_cursor_and_already_loaded_history() {
        for loaded in [false, true] {
            let mut m = setup();
            let mut stale = m.scope;
            stale.generation += 1;
            m.ingest(stale, Event::RecoveredMessage(revision(6)));
            assert_eq!(m.dialog(PEER).unwrap().top_message, MessageId(5));
            if loaded {
                fixture::history(&mut m, PEER, None, vec![incoming(6)]);
            } else {
                m.ingest(
                    m.scope,
                    Event::Inbox {
                        peer: PEER,
                        through: MessageId(6),
                        unread: 0,
                    },
                );
            }
            m.ingest(m.scope, Event::RecoveredMessage(revision(6)));
            assert_eq!(m.dialog(PEER).unwrap().unread, 0);
            assert!(read_receipts(&mut m).is_empty());
        }
    }

    #[test]
    fn passive_delivery_changes_the_filter_but_never_requests_read() {
        let mut m = setup();
        m.timelines.get_mut(&PEER).unwrap().passive = true;
        m.set_dialog_filter(DialogFilter::Unread);
        sent(&mut m, 7);
        assert!(!m.filtered.contains(&m.indices[&PEER]));
        for edited in [false, false, true] {
            let mut row = incoming(6);
            row.edited = edited;
            m.ingest(m.scope, Event::Message(row));
        }
        assert!(m.filtered.contains(&m.indices[&PEER]));
        assert_eq!(m.dialog(PEER).unwrap().unread, 1);
        assert!(read_receipts(&mut m).is_empty());
    }

    #[test]
    fn an_existing_count_may_already_include_the_unprojected_incoming() {
        for crossed in [true, false] {
            let mut m = setup();
            if crossed {
                sent(&mut m, 7);
            }
            m.ingest(
                m.scope,
                Event::Inbox {
                    peer: PEER,
                    through: MessageId(5),
                    unread: 1,
                },
            );
            let mut row = incoming(6);
            row.edited = !crossed;
            m.ingest(m.scope, Event::Message(row));
            assert_eq!(m.dialog(PEER).unwrap().unread, 1);
            assert_eq!(read_receipts(&mut m), [6]);
        }
    }

    #[test]
    fn a_stale_cursor_and_a_live_duplicate_of_history_cannot_trigger_read() {
        for mark in [None, Some(true), Some(false)] {
            let mut m = setup();
            m.ingest(
                m.scope,
                Event::DialogUnreadMark {
                    peer: PEER,
                    marked: mark,
                },
            );
            fixture::history(&mut m, PEER, None, vec![incoming(6)]);
            assert!(read_receipts(&mut m).is_empty());
            for edited in [false, true] {
                let mut row = incoming(6);
                row.edited = edited;
                m.ingest(m.scope, Event::Message(row));
            }
            sent(&mut m, 7);
            m.ingest(m.scope, Event::Message(incoming(6)));
            assert_eq!(m.dialog(PEER).unwrap().unread, 0);
            assert!(read_receipts(&mut m).is_empty());
        }
    }

    #[test]
    fn no_recovery_from_old_edits_an_advanced_cursor_or_missing_window() {
        for (cursor, edited, loaded) in [(5, true, true), (6, false, true), (5, false, false)] {
            let mut m = setup();
            sent(&mut m, 7);
            m.ingest(
                m.scope,
                Event::Inbox {
                    peer: PEER,
                    through: MessageId(cursor),
                    unread: 0,
                },
            );
            if !loaded {
                m.timelines.remove(&PEER);
            }
            let mut row = incoming(6);
            row.edited = edited;
            m.ingest(m.scope, Event::Message(row));
            assert_eq!(m.dialog(PEER).unwrap().unread, 0);
            if loaded {
                assert!(read_receipts(&mut m).is_empty());
            }
            assert!(m.commands.is_empty());
        }
    }

    #[test]
    fn ambiguous_head_allows_crossed_or_edited_delivery_only_once_after_the_page() {
        for crossed in [true, false] {
            let mut m = setup();
            m.ingest(m.scope, Event::HistoryReset { peer: Some(PEER) });
            let Some(Command::History {
                request,
                before: None,
                ..
            }) = m.commands.pop()
            else {
                panic!()
            };
            m.ingest(
                m.scope,
                Event::History {
                    peer: PEER,
                    request,
                    head: None,
                    next: None,
                    messages: vec![incoming(5)],
                },
            );
            assert!(m.dialog(PEER).unwrap().preview.is_empty());
            assert!(m.timelines[&PEER].passive);
            assert!(read_receipts(&mut m).is_empty());
            if crossed {
                sent(&mut m, 7);
            }
            let mut row = incoming(6);
            row.edited = !crossed;
            m.ingest(m.scope, Event::Message(row.clone()));
            m.ingest(m.scope, Event::Message(row));
            let dialog = m.dialog(PEER).unwrap();
            assert_eq!(dialog.unread, 1, "crossed={crossed}");
            assert_eq!(dialog.top_message, MessageId(if crossed { 7 } else { 6 }));
            assert!(read_receipts(&mut m).is_empty());
            m.open(PEER);
            assert_eq!(read_receipts(&mut m), [6]);
        }
    }

    #[test]
    fn several_arrivals_can_cross_the_same_send_in_either_order() {
        for ids in [[7, 6], [6, 7]] {
            let mut m = setup();
            sent(&mut m, 8);
            for id in ids {
                for _ in 0..2 {
                    m.ingest(m.scope, Event::Message(incoming(id)));
                }
            }
            assert_eq!(m.dialog(PEER).unwrap().unread, 2);
            for _ in 0..2 {
                m.ingest(
                    m.scope,
                    Event::Deleted {
                        peer: None,
                        ids: vec![MessageId(7); 2],
                    },
                );
            }
            assert_eq!(m.dialog(PEER).unwrap().unread, 1);
            assert_eq!(read_receipts(&mut m), [6]);
        }
    }

    #[test]
    fn an_edit_in_a_channel_difference_can_precede_the_new_messages() {
        let mut m = setup();
        let mut edit = incoming(7);
        edit.edited = true;
        m.ingest(m.scope, Event::Message(edit));
        m.ingest(m.scope, Event::Message(incoming(6)));
        assert_eq!(m.dialog(PEER).unwrap().unread, 2);
        m.ingest(
            m.scope,
            Event::Deleted {
                peer: Some(PEER),
                ids: vec![MessageId(7)],
            },
        );
        assert_eq!(m.dialog(PEER).unwrap().unread, 1);
        assert_eq!(read_receipts(&mut m), [6]);
    }

    #[test]
    fn recent_deletion_cannot_be_replayed_across_a_chat_switch() {
        let mut m = setup();
        sent(&mut m, 7);
        m.ingest(m.scope, Event::Message(incoming(6)));
        m.open(PeerId(2));
        m.ingest(
            m.scope,
            Event::Deleted {
                peer: None,
                ids: vec![MessageId(6)],
            },
        );
        m.open(PEER);
        m.ingest(m.scope, Event::Message(incoming(6)));
        assert!(
            !m.timelines[&PEER]
                .rows
                .iter()
                .any(|row| row.id == MessageId(6))
        );
        assert_eq!(m.dialog(PEER).unwrap().unread, 0);
        assert!(read_receipts(&mut m).is_empty());
    }

    #[test]
    fn recent_ids_share_one_budget_and_do_not_survive_another_authorization() {
        let mut m = setup();
        for peer in 1..=100_000 {
            m.recent.sent(PeerId(peer), MessageId(8), MessageId(5));
        }
        assert_eq!(m.recent.rows.len(), super::LIMIT);
        assert_eq!(m.recent.order.len(), super::LIMIT);
        assert!(!m.recent.crossed(PEER, 6, 8));
        assert!(m.recent.crossed(PeerId(100_000), 6, 8));
        m.ingest(m.scope, Event::Auth(crate::model::Auth::Offline));
        assert!(m.recent.rows.is_empty() && m.recent.order.is_empty());
    }
}
