// SPDX-License-Identifier: GPL-3.0-or-later
//! A history response can have a raw offset but no displayable rows.
use super::{Auth, Command, Message, MessageId, Model, PeerId, Timeline};
use oblique_telegram::Failure;

impl Timeline {
    // At most eight 50-row pages per restored pane, one request in flight.
    // The existing paging button can resume a longer walk on demand.
    pub(crate) fn restore_anchor(&mut self, anchor: Option<(MessageId, f32)>) {
        self.passive = true;
        self.anchor = anchor;
        self.restore = anchor.is_some();
        self.restoring_saved = self.restore;
        self.visible_while_restoring = None;
        self.at_bottom = false;
        self.seek_saved_place();
    }

    /// The first page is under way. The saved place can be further back.
    pub(super) fn seek_saved_place(&mut self) {
        if self.loading && self.seeking_anchor() {
            self.history_followups = 7;
        }
    }

    /// The next frame begins at this message, also if the view follows the end.
    pub(crate) fn begin_at(&mut self, id: MessageId) {
        self.anchor = Some((id, 0.));
        self.restore = true;
        self.at_bottom = false;
        self.older.bare = false;
        self.drawn = Default::default();
    }

    /// The saved row can have been deleted. Then the view begins at the next.
    pub(super) fn land(&mut self) {
        if let Some((id, _)) = self.anchor
            && let Err(i) = self.rows.binary_search_by_key(&id.0, |row| row.id.0)
        {
            let row = self.rows.get(i).or_else(|| self.rows.back());
            self.anchor = row.map(|row| (row.id, 0.));
        }
    }

    pub(crate) fn seeking_anchor(&self) -> bool {
        self.passive
            && self.restore
            && !self.end
            && self
                .anchor
                .is_some_and(|(id, _)| self.before.is_none_or(|first| id.0 < first.0))
    }

    pub(crate) fn cancel_saved_anchor(&mut self) {
        // The target may have arrived just before this frame's input.
        // Keep ordinary loaded anchors used for layout and manual paging.
        if std::mem::take(&mut self.restoring_saved) {
            self.history_followups = 0;
            // Prepending a page changes the meaning of the old pixel offset.
            // Rebase the input on the row visible in the previous frame.
            self.anchor = self.visible_while_restoring;
            self.restore = self.anchor.is_some();
            self.note_old_end();
        }
    }

    pub(crate) fn activate_history(&mut self) {
        self.cancel_saved_anchor();
        self.passive = false;
    }

    pub(super) fn begin_history(&mut self, peer: PeerId, sequence: &mut u64) -> Command {
        *sequence += 1;
        self.history_request = *sequence;
        self.loading = true;
        Command::History {
            peer,
            request: self.history_request,
            before: self.before,
        }
    }

    fn finish_request(&mut self, request: u64) -> bool {
        if self.loading && self.history_request == request {
            self.loading = false;
            true
        } else {
            false
        }
    }
}

impl Model {
    /// Only opening the pane, pressing the paging button or scrolling up
    /// starts a new budget. Send one command at a time so navigation or failure can stop it.
    pub(crate) fn request_history(&mut self, peer: PeerId) {
        // Before the connection has described a chat, the worker knows neither
        // its address nor what is forbidden there.
        if self.untold.contains(&peer) {
            return self.describe_again(peer);
        }
        if self
            .timelines
            .get(&peer)
            .is_some_and(|t| t.renewal.is_some())
        {
            return self.renew_more(peer);
        }
        if self.auth == Auth::Authorized
            && !self.group_unavailable(peer)
            && let Some(t) = self.timelines.get_mut(&peer)
            && !t.loading
            && !t.end
        {
            t.history_followups = 2;
            self.commands
                .push(t.begin_history(peer, &mut self.next_history_request));
        }
    }

    pub(super) fn history_failed(&mut self, peer: PeerId, request: u64, error: Failure) {
        if let Some(t) = self.timelines.get_mut(&peer)
            && t.renews(request).is_some()
        {
            // The old rows stay, but nothing can be done with them.
            t.older.failed = true;
            self.warn(format!(
                "История не обновилась. {} Для повтора нажмите «Обновить сообщения».",
                crate::errors::network(error)
            ));
        } else if let Some(t) = self.timelines.get_mut(&peer)
            && t.finish_request(request)
        {
            t.older.failed = true;
            if t.refreshing_head {
                self.warn(format!(
                    "История не обновилась. {} Для повтора нажмите «Предыдущие сообщения».",
                    crate::errors::network(error)
                ));
            } else {
                self.network_error(error);
            }
        }
    }

    pub(super) fn finish_history(
        &mut self,
        peer: PeerId,
        request: u64,
        head: Option<MessageId>,
        next: Option<MessageId>,
        mut messages: Vec<Message>,
    ) {
        let Some(t) = self.timelines.get_mut(&peer) else {
            return;
        };
        let renews = t.renews(request);
        if renews.is_none() && !t.finish_request(request) {
            return;
        }
        t.older.failed = false;
        let seeking = t.seeking_anchor();
        let refreshing =
            renews.unwrap_or(t.before.is_none()) && self.live_heads.contains_key(&peer);
        t.refreshing_head = false;
        // A filtered-out head must not borrow a visible older row, or even
        // a live row at that ID that the snapshot no longer projects.
        let snapshot = head.filter(|id| refreshing && id.0 >= 0).map(|id| {
            let visible = id.0 > 0 && messages.iter().any(|m| m.peer == peer && m.id == id);
            (id, visible)
        });
        let pictures = messages.iter().filter_map(|m| m.extra.picture.clone());
        let named: Vec<_> = pictures.collect();
        if renews.is_some() {
            self.renew_page(peer, next, messages);
            named.iter().for_each(|picture| self.loads.named(picture));
            self.show_head(peer, snapshot);
            self.settle_renewal(peer);
            return;
        }
        if refreshing {
            t.preserve_live_edits(peer, &mut messages);
        }
        let next = next.filter(|id| id.0 > 1 && t.before.is_none_or(|old| id.0 < old.0));
        t.end = next.is_none();
        if let Some(id) = next {
            t.confirm_before(id);
        }
        let empty = messages.is_empty();
        t.page(peer, messages);
        named.iter().for_each(|picture| self.loads.named(picture));
        let active = self.primary == Some(peer) || self.secondary == Some(peer);
        // A page may contain text while the saved row is still older. Stop
        // once the raw cursor passes it, including deleted or hidden rows.
        let continue_paging = if seeking { t.seeking_anchor() } else { empty };
        if seeking && !continue_paging {
            t.land();
        }
        if continue_paging && !t.end && active && t.history_followups > 0 {
            t.history_followups -= 1;
            self.commands
                .push(t.begin_history(peer, &mut self.next_history_request));
        }
        self.show_head(peer, snapshot);
    }

    /// The newest message by the first page, if a gap has made it unknown.
    fn show_head(&mut self, peer: PeerId, head: Option<(MessageId, bool)>) {
        match head {
            Some((head, visible)) => self.refresh_preview(peer, head, visible),
            None => self.renew_preview(peer),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::model::{Model, fixture};
    use oblique_telegram::{AccountId, Command, Event, Failure, Message, MessageId, PeerId, Scope};

    const PEER: PeerId = PeerId(2);

    fn setup() -> Model {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 3, 5);
        m.open(PEER);
        expect(&mut m, None);
        m
    }

    fn expect(m: &mut Model, offset: Option<i32>) {
        assert!(
            matches!(m.commands.as_slice(), [Command::History {peer: PEER, before, request}] if *before == offset.map(MessageId) && *request == m.timelines[&PEER].history_request)
        );
        m.commands.clear();
        assert!(m.timelines[&PEER].loading);
    }

    fn message(id: i32) -> Message {
        Message {
            byline: Default::default(),
            peer: PEER,
            id: MessageId(id),
            outgoing: false,
            edited: false,
            date: id,
            text: format!("text {id}"),
            document: None,
            text_kind: oblique_telegram::TextKind::Plain,
            extra: Default::default(),
        }
    }

    fn page(m: &mut Model, offset: Option<i32>, rows: &[i32]) {
        m.ingest(
            m.scope,
            Event::History {
                peer: PEER,
                request: m.timelines[&PEER].history_request,
                head: None,
                next: offset.map(MessageId),
                messages: rows.iter().copied().map(message).collect(),
            },
        );
    }

    #[test]
    fn unrelated_failure_and_duplicate_page_cannot_end_or_replace_a_pending_history() {
        let mut m = setup();
        let first = m.timelines[&PEER].history_request;
        m.ingest(m.scope, Event::Failed(Failure::Busy));
        m.open(PEER);
        assert!(m.commands.is_empty() && m.timelines[&PEER].loading);
        page(&mut m, Some(451), &[455, 500]);
        let duplicate = || Event::History {
            peer: PEER,
            request: first,
            head: None,
            next: Some(MessageId(451)),
            messages: vec![message(455), message(500)],
        };
        m.ingest(m.scope, duplicate());
        assert!(!m.timelines[&PEER].end);
        m.request_history(PEER);
        expect(&mut m, Some(451));
        let current = m.timelines[&PEER].history_request;
        assert_ne!(first, current);
        m.ingest(m.scope, duplicate());
        m.ingest(
            m.scope,
            Event::HistoryFailed {
                peer: PEER,
                request: first,
                error: Failure::Denied,
            },
        );
        assert!(m.timelines[&PEER].loading);
        assert_eq!(m.timelines[&PEER].before, Some(MessageId(451)));
        page(&mut m, None, &[404]);
        assert!(
            m.timelines[&PEER]
                .rows
                .iter()
                .map(|m| m.id.0)
                .eq([404, 455, 500])
        );
    }

    #[test]
    fn queue_rejection_affects_only_one_pane_and_retry_ignores_the_old_request() {
        let mut m = setup();
        m.split_pick = true;
        let side = PeerId(3);
        m.open(side);
        let failed = m.commands.pop().unwrap().failure_scope();
        let old = m.timelines[&side].history_request;
        m.ingest(m.scope, failed.failed(Failure::Busy));
        assert!(m.timelines[&PEER].loading && !m.timelines[&side].loading);
        m.request_history(side);
        let new = m.timelines[&side].history_request;
        assert_ne!(old, new);
        m.ingest(m.scope, failed.failed(Failure::Busy));
        m.ingest(
            m.scope,
            Event::History {
                peer: side,
                request: old,
                head: None,
                next: None,
                messages: vec![],
            },
        );
        assert!(m.timelines[&side].loading && !m.timelines[&side].end);
        m.ingest(
            m.scope,
            Event::History {
                peer: side,
                request: new,
                head: None,
                next: None,
                messages: vec![],
            },
        );
        assert!(!m.timelines[&side].loading && m.timelines[&side].end);
        assert!(m.timelines[&PEER].loading);
    }

    #[test]
    fn history_cursor_reaches_text_before_120_hidden_rows_without_a_fourth_request() {
        let mut m = setup();
        m.ingest(m.scope, Event::Message(message(12)));
        m.ingest(m.scope, Event::Message(message(501)));
        for offset in [451, 401] {
            page(&mut m, Some(offset), &[]);
            expect(&mut m, Some(offset));
            assert_eq!(m.timelines[&PEER].rows[0].id, MessageId(501));
        }
        page(&mut m, Some(351), &[380]);
        let t = &m.timelines[&PEER];
        assert!(!t.loading && !t.end);
        assert!(t.rows.iter().map(|row| row.id.0).eq([380, 501]));
        assert_eq!(t.before, Some(MessageId(351)));
        assert!(m.commands.is_empty());
    }

    #[test]
    fn history_cursor_waits_for_manual_continuation_and_keeps_the_anchor() {
        let mut m = setup();
        page(&mut m, Some(451), &[455, 500]);
        let t = m.timelines.get_mut(&PEER).unwrap();
        t.anchor = Some((MessageId(455), 1.));
        m.request_history(PEER);
        expect(&mut m, Some(451));
        for offset in [401, 351] {
            page(&mut m, Some(offset), &[]);
            expect(&mut m, Some(offset));
        }
        page(&mut m, Some(301), &[]);
        let t = m.timelines.get_mut(&PEER).unwrap();
        assert!(!t.loading && !t.end && m.commands.is_empty());
        assert_eq!(t.before, Some(MessageId(301)));
        m.request_history(PEER);
        expect(&mut m, Some(301));
        page(&mut m, Some(251), &[]);
        expect(&mut m, Some(251));
        page(&mut m, None, &[240]);
        let t = &m.timelines[&PEER];
        assert_eq!(t.anchor, Some((MessageId(455), 1.)));
        assert!(t.rows.iter().map(|row| row.id.0).eq([240, 455, 500]));
        assert!(t.end && !t.loading && m.commands.is_empty());
    }

    #[test]
    fn history_cursor_button_resumes_after_three_empty_pages_in_a_narrow_pane() {
        use eframe::egui::{self, Context, Pos2, Rect, Shape, vec2};
        let mut m = setup();
        for offset in [451, 401, 351] {
            page(&mut m, Some(offset), &[]);
            if offset > 351 {
                expect(&mut m, Some(offset));
            }
        }
        let ctx = Context::default();
        let mut settings = crate::profile::Settings::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(420., 480.));
        let mut draw = |m: &mut Model, events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let palette = settings.theme.palette(false);
                    crate::chats::render(ui, m, &mut settings, palette, &mut Default::default());
                },
            );
            out.textures_delta.clear();
            let find = |label: &str| {
                out.shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(t)
                        if t.galley.text() == label
                            && s.clip_rect.contains_rect(crate::text_layout_bounds(t)) =>
                    {
                        Some(crate::text_layout_bounds(t).center())
                    }
                    _ => None,
                })
            };
            (
                find("Предыдущие сообщения"),
                find("В загруженной части истории нет сообщений"),
                find("text 330"),
            )
        };
        draw(&mut m, vec![]);
        let (button, hint, _) = draw(&mut m, vec![]);
        assert!(hint.is_some() && m.commands.is_empty());
        let pos = button.unwrap();
        for pressed in [true, false] {
            draw(
                &mut m,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        pressed,
                        button: egui::PointerButton::Primary,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        expect(&mut m, Some(351));
        page(&mut m, None, &[330]);
        draw(&mut m, vec![]);
        let (button, hint, text) = draw(&mut m, vec![]);
        assert!(text.is_some() && button.is_none() && hint.is_none());
        assert!(m.commands.is_empty());
    }

    #[test]
    fn history_cursor_ignores_stale_scope_and_revoked_access() {
        use oblique_telegram::GroupInfo;
        let mut m = setup();
        let stale = Scope {
            generation: 0,
            ..m.scope
        };
        m.ingest(
            stale,
            Event::History {
                peer: PEER,
                request: m.timelines[&PEER].history_request,
                head: None,
                next: Some(MessageId(451)),
                messages: vec![],
            },
        );
        assert!(m.timelines[&PEER].loading && m.commands.is_empty());
        m.dialogs[m.indices[&PEER]].group = Some(GroupInfo::Partial.into());
        m.ingest(
            m.scope,
            Event::Groups(vec![(PEER, GroupInfo::Unavailable.into())]),
        );
        page(&mut m, Some(451), &[]);
        page(&mut m, Some(401), &[430]);
        assert!(m.commands.is_empty() && m.timelines[&PEER].rows.is_empty());
        assert!(!m.timelines[&PEER].loading);
    }

    #[test]
    fn history_cursor_stops_on_empty_end_repeat_failure_and_navigation() {
        for last in [None, Some(1), Some(451), Some(452)] {
            let mut m = setup();
            page(&mut m, Some(451), &[]);
            expect(&mut m, Some(451));
            page(&mut m, last, &[]);
            assert!(m.timelines[&PEER].end && !m.timelines[&PEER].loading);
            m.open(PEER);
            assert!(m.commands.is_empty());
        }
        let mut m = setup();
        page(&mut m, None, &[]);
        m.open(PEER);
        assert!(m.timelines[&PEER].end && m.commands.is_empty());
        let mut m = setup();
        m.open(PeerId(1));
        page(&mut m, Some(451), &[]);
        assert!(m.commands.is_empty() && !m.timelines[&PEER].loading);
        m.open(PEER);
        expect(&mut m, Some(451));
        m.ingest(
            m.scope,
            Event::HistoryFailed {
                peer: PEER,
                request: m.timelines[&PEER].history_request,
                error: Failure::Busy,
            },
        );
        assert!(m.commands.is_empty() && !m.timelines[&PEER].loading);
        m.open(PEER);
        expect(&mut m, Some(451));
    }
}
