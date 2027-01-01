// SPDX-License-Identifier: GPL-3.0-or-later
//! Native panel state for explicit ordinary direct shared-history requests.
//! One ticket per panel; close/focus/scope/revision/permission changes revoke
//! queued and in-flight work. No labels persist in a profile or widget ID.
use super::{Auth, Command, MessageId, Model, PeerId};
use oblique_telegram::{Failure, Scope, shared_history as sh};
use std::sync::Arc;

enum Pending {
    Page(u64, sh::Request),
    Open(u64, sh::Jump),
}

pub(crate) struct SharedHistory {
    scope: Scope,
    peer: PeerId,
    timeline_revision: u64,
    current: sh::Current,
    kind: sh::Kind,
    pager: sh::Pager,
    ticket: Arc<()>,
    visible: bool,
    render_revision: u64,
    pending: Option<Pending>,
    context: Option<sh::Context>,
    ready_jump: Option<MessageId>,
}

/// Ephemeral frame projection only: names/hosts, never message payloads or URLs.
pub(crate) struct SharedDisplay {
    pub kind: sh::Kind,
    pub revision: u64,
    pub status: sh::Status,
    pub rows: Vec<(i32, String)>,
    pub target: Option<i32>,
    pub opening: bool,
}

fn admitted(m: &Model, peer: PeerId) -> bool {
    peer.0 > 0
        && m.auth == Auth::Authorized
        && m.held.is_none()
        && !m.sync_delayed
        && m.waits(peer).is_none()
        && crate::chats::may_copy(m, peer)
        && m.dialog(peer).is_some_and(|d| d.group.is_none())
        && m.timelines.contains_key(&peer)
        && m.change.is_none()
        && m.guard.pending.is_none()
        && m.forward.is_none()
        && m.shot.is_none()
        && m.save_document.is_none()
        && m.poll.is_none()
        && !m.global_search.is_open()
        && !m.split_pick
}

impl SharedHistory {
    fn current(&self, m: &Model) -> bool {
        self.scope == m.scope
            && admitted(m, self.peer)
            && m.timelines
                .get(&self.peer)
                .is_some_and(|t| t.shared_revision == self.timeline_revision)
    }
}

fn page_error(error: Failure) -> sh::Error {
    match error {
        Failure::Denied | Failure::Revoked | Failure::Identity | Failure::Changed => {
            sh::Error::Denied
        }
        Failure::UnknownPeer | Failure::Unsupported | Failure::Expired => sh::Error::Unknown,
        Failure::Stale | Failure::State => sh::Error::Stale,
        Failure::Protocol => sh::Error::Protocol,
        _ => sh::Error::Transport,
    }
}

impl Model {
    pub(crate) fn shared_history_cancel(&mut self) {
        self.shared_history = None; // drops the only strong ticket and every label
        self.commands.retain(|c| {
            !matches!(
                c,
                Command::SharedHistory { .. } | Command::SharedHistoryOpen { .. }
            )
        });
    }
    pub(crate) fn shared_history_cancel_peer(&mut self, peer: Option<PeerId>) {
        if self
            .shared_history
            .as_ref()
            .is_some_and(|s| peer.is_none_or(|p| p == s.peer))
        {
            self.shared_history_cancel();
        }
    }
    pub(crate) fn shared_history_streamer(&mut self, streamer: crate::streamer::Streamer) {
        if self.shared_history.as_ref().is_some_and(|s| {
            let group = self.dialog(s.peer).and_then(|d| d.group.as_deref());
            let hide = streamer.elsewhere(s.peer, group);
            hide.name || hide.text
        }) {
            self.shared_history_cancel();
        }
    }
    pub(crate) fn shared_history_admits_command(&self, command: &Command) -> bool {
        let Some(s) = &self.shared_history else {
            return false;
        };
        if !s.visible || !s.current(self) {
            return false;
        }
        let ticket = Arc::downgrade(&s.ticket);
        match (command, &s.pending) {
            (
                Command::SharedHistory {
                    id,
                    request,
                    ticket: sent,
                },
                Some(Pending::Page(active, expected)),
            ) => {
                id == active
                    && sent.ptr_eq(&ticket)
                    && request.key() == expected.key()
                    && request.kind() == expected.kind()
                    && request.offset() == expected.offset()
            }
            (
                Command::SharedHistoryOpen {
                    id,
                    jump,
                    ticket: sent,
                },
                Some(Pending::Open(active, expected)),
            ) => {
                id == active
                    && sent.ptr_eq(&ticket)
                    && jump.key() == expected.key()
                    && jump.id() == expected.id()
                    && jump.kind() == expected.kind()
            }
            _ => false,
        }
    }
    pub(crate) fn shared_history_begin_frame(&mut self) {
        if let Some(state) = &mut self.shared_history {
            state.visible = false;
        }
    }
    pub(crate) fn shared_history_end_frame(&mut self) {
        if self
            .shared_history
            .as_ref()
            .is_some_and(|s| !s.visible || !s.current(self))
        {
            self.shared_history_cancel();
        }
    }
    pub(crate) fn shared_history_visible(&mut self, peer: PeerId, visible: bool) {
        if self
            .shared_history
            .as_ref()
            .is_some_and(|s| s.peer != peer || !visible || !s.current(self))
        {
            self.shared_history_cancel();
        }
        if let Some(state) = &mut self.shared_history {
            state.visible = visible;
        }
    }
    pub(crate) fn shared_history_start(&mut self, peer: PeerId, kind: sh::Kind) {
        if !admitted(self, peer) {
            return;
        }
        self.shared_history_cancel();
        let Some(id) = self.next_request.checked_add(1) else {
            return;
        };
        self.next_request = id;
        let current = sh::Current {
            key: sh::Key {
                slot: self.scope.account.0,
                generation: self.scope.generation,
                peer: peer.0,
                revision: id,
            },
            admission: sh::Admission::Allowed,
        };
        let Ok(pager) = sh::Pager::new(current, kind) else {
            return;
        };
        self.shared_history = Some(SharedHistory {
            scope: self.scope,
            peer,
            timeline_revision: self.timelines[&peer].shared_revision,
            current,
            kind,
            pager,
            ticket: Arc::new(()),
            visible: true,
            render_revision: id,
            pending: None,
            context: None,
            ready_jump: None,
        });
        self.shared_history_next(peer);
    }
    pub(crate) fn shared_history_next(&mut self, peer: PeerId) {
        if !self
            .shared_history
            .as_ref()
            .is_some_and(|s| s.peer == peer && s.visible && s.current(self) && s.pending.is_none())
        {
            return;
        }
        let Some(id) = self.next_request.checked_add(1) else {
            return;
        };
        let s = self.shared_history.as_mut().unwrap();
        let Ok(Some(request)) = s.pager.request(s.current) else {
            return;
        };
        self.next_request = id;
        s.context = None;
        s.render_revision = id;
        s.pending = Some(Pending::Page(id, request.clone()));
        self.commands.push(Command::SharedHistory {
            id,
            request,
            ticket: Arc::downgrade(&s.ticket),
        });
    }
    pub(crate) fn shared_history_page(&mut self, id: u64, result: Result<sh::RawPage, Failure>) {
        if !self
            .shared_history
            .as_ref()
            .is_some_and(|s| s.current(self))
        {
            self.shared_history_cancel();
            return;
        }
        let s = self.shared_history.as_mut().unwrap();
        let Some(Pending::Page(pending, request)) = s.pending.as_ref() else {
            return;
        };
        if *pending != id {
            return;
        }
        let request = request.clone();
        s.pending = None;
        match result {
            Ok(page) => {
                let _ = s.pager.accept(&request, s.current, page);
            }
            Err(error) => {
                let _ = s.pager.fail(&request, s.current, page_error(error));
            }
        }
        if s.pager.status() == sh::Status::Revoked {
            self.shared_history_cancel();
            self.error = true;
            self.notice = Some("Доступ к истории ограничен или не подтверждён.".into());
        }
    }
    pub(crate) fn shared_history_open(&mut self, peer: PeerId, row: i32) {
        if self
            .timelines
            .get(&peer)
            .is_none_or(|t| t.waits_for(self.waits(peer), MessageId(row)).is_some())
            || !self.shared_history.as_ref().is_some_and(|s| {
                s.peer == peer
                    && s.visible
                    && s.current(self)
                    && s.pending.is_none()
                    && s.context.is_none()
            })
        {
            return;
        }
        let Some(id) = self.next_request.checked_add(1) else {
            return;
        };
        let s = self.shared_history.as_mut().unwrap();
        let Ok(jump) = s.pager.jump(s.current, row) else {
            return;
        };
        self.next_request = id;
        s.pending = Some(Pending::Open(id, jump.clone()));
        self.commands.push(Command::SharedHistoryOpen {
            id,
            jump,
            ticket: Arc::downgrade(&s.ticket),
        });
    }
    pub(crate) fn shared_history_context(&mut self, id: u64, result: Result<sh::Context, Failure>) {
        if !self
            .shared_history
            .as_ref()
            .is_some_and(|s| s.current(self))
        {
            self.shared_history_cancel();
            return;
        }
        let mut s = self.shared_history.take().unwrap();
        let Some(Pending::Open(pending, jump)) = s.pending.as_ref() else {
            self.shared_history = Some(s);
            return;
        };
        if *pending != id {
            self.shared_history = Some(s);
            return;
        }
        let jump = jump.clone();
        s.pending = None;
        match result {
            Ok(context) if context.matches_jump(&jump) => {
                // Fresh context may contain a changed/withheld neighbor from
                // the old page. Clear that entire page before showing anything
                // again; reopening requires a new explicit server request.
                s.pager.cancel();
                // The exact current row must still match the server-verified safe
                // label. If not loaded, expose only the passive server context.
                let local = self.timelines.get(&s.peer).is_some_and(|t| {
                    !t.loading
                        && t.waits_for(self.waits(s.peer), MessageId(jump.id()))
                            .is_none()
                        && t.rows
                            .binary_search_by_key(&jump.id(), |row| row.id.0)
                            .is_ok_and(|i| {
                                let row = &t.rows[i];
                                row.peer == s.peer
                                    && crate::chats::content::free(row)
                                    && row.text_kind != oblique_telegram::TextKind::Acknowledged
                                    && jump.matches_local(
                                        row.document
                                            .as_ref()
                                            .filter(|d| d.message() == (s.peer, row.id))
                                            .map(|d| d.name()),
                                        &row.text,
                                    )
                            })
                });
                if local {
                    s.ready_jump = Some(MessageId(jump.id()));
                } else {
                    s.context = Some(context);
                }
            }
            _ => {
                // A failed fresh proof must not leave the old label clickable.
                // Dropping s also revokes the ticket; reopen explicitly.
                self.commands.retain(|c| {
                    !matches!(
                        c,
                        Command::SharedHistory { .. } | Command::SharedHistoryOpen { .. }
                    )
                });
                self.error = true;
                self.notice =
                    Some("Сообщение изменено или недоступно. Откройте историю снова.".into());
                return;
            }
        }
        self.shared_history = Some(s);
    }
    pub(crate) fn shared_history_back(&mut self, peer: PeerId) {
        let kind = self
            .shared_history
            .as_ref()
            .filter(|s| s.peer == peer && s.pending.is_none() && s.context.is_some())
            .map(|s| s.kind);
        if let Some(kind) = kind {
            // This click explicitly requests a new page under a fresh ticket.
            self.shared_history_cancel();
            self.shared_history_start(peer, kind);
        }
    }
    pub(crate) fn shared_history_finish_jump(&mut self) -> Option<(PeerId, MessageId)> {
        let peer = self.shared_history.as_ref()?.peer;
        self.shared_history_jump(peer).map(|id| (peer, id))
    }
    pub(crate) fn shared_history_jump(&mut self, peer: PeerId) -> Option<MessageId> {
        if !self
            .shared_history
            .as_ref()
            .is_some_and(|s| s.peer == peer && s.visible && s.current(self))
        {
            return None;
        }
        let row = self.shared_history.as_mut()?.ready_jump.take()?;
        self.timelines
            .get(&peer)
            .filter(|t| t.waits_for(self.waits(peer), row).is_none())
            .map(|_| row)
    }
    pub(crate) fn shared_history_display(&mut self, peer: PeerId) -> Option<SharedDisplay> {
        self.shared_history_visible(peer, admitted(self, peer));
        let s = self.shared_history.as_mut()?;
        let (rows, target) = if let Some(context) = &s.context {
            (
                context
                    .hits()
                    .iter()
                    .map(|h| (h.id(), h.label().to_owned()))
                    .collect(),
                Some(context.target()),
            )
        } else {
            (
                s.pager
                    .view(s.current)
                    .ok()?
                    .iter()
                    .map(|h| (h.id(), h.label().to_owned()))
                    .collect(),
                None,
            )
        };
        Some(SharedDisplay {
            kind: s.kind,
            revision: s.render_revision,
            status: s.pager.status(),
            rows,
            target,
            opening: matches!(s.pending, Some(Pending::Open(..))),
        })
    }
}

#[cfg(all(test, feature = "lab"))]
mod tests {
    use super::*;
    use oblique_telegram::{AccountId, Event};
    const PEER: PeerId = PeerId(1);
    fn model() -> Model {
        let mut m = Model::new(Scope {
            account: AccountId(2),
            generation: 3,
        });
        super::super::fixture::load(&mut m, 3, 5);
        m.commands.clear();
        m
    }
    fn request(m: &mut Model) -> (u64, sh::Request, std::sync::Weak<()>) {
        let Some(Command::SharedHistory {
            id,
            ref request,
            ref ticket,
        }) = m.commands.pop()
        else {
            panic!("missing explicit page")
        };
        (id, request.clone(), ticket.clone())
    }
    fn opening(m: &mut Model) -> (u64, sh::Jump, std::sync::Weak<()>) {
        let Some(Command::SharedHistoryOpen {
            id,
            ref jump,
            ref ticket,
        }) = m.commands.pop()
        else {
            panic!("missing explicit context")
        };
        (id, jump.clone(), ticket.clone())
    }

    #[test]
    fn delayed_sync_denies_new_panel_and_revokes_pending_page() {
        let mut m = model();
        m.sync_delayed = true;
        m.shared_history_start(PEER, sh::Kind::Link);
        assert!(m.commands.is_empty());
        m.sync_delayed = false;
        m.shared_history_start(PEER, sh::Kind::Link);
        let (id, req, ticket) = request(&mut m);
        m.ingest(m.scope, Event::SyncDelayed(true));
        assert_eq!(ticket.strong_count(), 0);
        m.ingest(
            m.scope,
            Event::SharedHistory {
                id,
                result: Ok(sh::RawPage::lab(&req)),
            },
        );
        assert!(m.shared_history_display(PEER).is_none());
    }
    #[test]
    fn pending_page_revokes_only_for_relevant_everywhere_mask() {
        for (bits, hidden) in [
            (1u32 | 4 | 16, true), // private name everywhere
            (1 | 4 | 32, true),    // private text everywhere
            (1 | 4 | 8, false),    // avatar only
            (1 | 16 | 32, false),  // list-only
        ] {
            let mut m = model();
            m.shared_history_start(PEER, sh::Kind::Link);
            let (id, req, ticket) = request(&mut m);
            m.shared_history_streamer(bits.into());
            assert_eq!(ticket.strong_count() == 0, hidden);
            m.ingest(
                m.scope,
                Event::SharedHistory {
                    id,
                    result: Ok(sh::RawPage::lab(&req)),
                },
            );
            assert_eq!(m.shared_history_display(PEER).is_none(), hidden);
            assert!(m.commands.is_empty());
        }
    }

    #[test]
    fn server_page_and_context_require_explicit_actions_and_do_not_ack_read() {
        let mut m = model();
        m.shared_history_visible(PEER, true);
        assert!(m.commands.is_empty());
        m.shared_history_start(PEER, sh::Kind::Link);
        let (id, page_request, ticket) = request(&mut m);
        assert!(ticket.strong_count() > 0);
        m.ingest(
            m.scope,
            Event::SharedHistory {
                id,
                result: Ok(sh::RawPage::lab(&page_request)),
            },
        );
        let display = m.shared_history_display(PEER).unwrap();
        assert_eq!(display.rows, [(1, "example.test".to_owned())]);
        assert!(m.commands.is_empty());
        m.shared_history_open(PEER, 1);
        let (id, jump, _) = opening(&mut m);
        assert!(m.commands.is_empty());
        m.ingest(
            m.scope,
            Event::SharedHistoryContext {
                id,
                result: Ok(sh::Context::lab(&jump)),
            },
        );
        let display = m.shared_history_display(PEER).unwrap();
        assert_eq!(display.target, Some(1));
        assert_eq!(display.rows, [(1, "example.test".to_owned())]);
        assert_eq!(m.shared_history_jump(PEER), None);
        assert!(m.commands.is_empty());
        m.shared_history_back(PEER);
        assert_eq!(
            m.shared_history_display(PEER).unwrap().status,
            sh::Status::Loading
        );
        assert!(m.shared_history_display(PEER).unwrap().rows.is_empty());
        let (_, _, renewed) = request(&mut m);
        assert!(renewed.strong_count() > 0);
        m.shared_history_cancel();
        assert!(m.shared_history_display(PEER).is_none());
        assert_eq!(ticket.strong_count(), 0);
    }
    #[test]
    fn loaded_matching_row_only_jumps_after_fresh_context() {
        let mut m = model();
        let mut row = m.timelines[&PEER]
            .rows
            .iter()
            .find(|r| r.id == MessageId(1))
            .unwrap()
            .clone();
        row.text = "https://example.test/fixture".into();
        m.ingest(m.scope, Event::Message(row));
        m.shared_history_start(PEER, sh::Kind::Link);
        let (id, r, _) = request(&mut m);
        m.ingest(
            m.scope,
            Event::SharedHistory {
                id,
                result: Ok(sh::RawPage::lab(&r)),
            },
        );
        m.shared_history_open(PEER, 1);
        let (id, j, _) = opening(&mut m);
        assert_eq!(m.shared_history_jump(PEER), None);
        m.ingest(
            m.scope,
            Event::SharedHistoryContext {
                id,
                result: Ok(sh::Context::lab(&j)),
            },
        );
        assert_eq!(m.shared_history_jump(PEER), Some(MessageId(1)));
        assert_eq!(m.shared_history_jump(PEER), None);
        assert!(m.commands.is_empty());
    }
    #[test]
    fn panel_hidden_deleted_scope_and_late_results_are_revoked() {
        let mut m = model();
        m.shared_history_start(PEER, sh::Kind::File);
        let (id, r, ticket) = request(&mut m);
        m.shared_history_begin_frame();
        m.shared_history_end_frame();
        assert_eq!(ticket.strong_count(), 0);
        m.ingest(
            m.scope,
            Event::SharedHistory {
                id,
                result: Ok(sh::RawPage::lab(&r)),
            },
        );
        assert!(m.shared_history_display(PEER).is_none());
        m.shared_history_start(PEER, sh::Kind::File);
        let (id, r, ticket) = request(&mut m);
        m.ingest(
            Scope {
                generation: 4,
                ..m.scope
            },
            Event::SharedHistory {
                id,
                result: Ok(sh::RawPage::lab(&r)),
            },
        );
        assert_eq!(
            m.shared_history_display(PEER).unwrap().status,
            sh::Status::Loading
        );
        m.ingest(
            m.scope,
            Event::Deleted {
                peer: Some(PEER),
                ids: vec![MessageId(999)],
            },
        );
        assert_eq!(ticket.strong_count(), 0);
        assert!(m.shared_history_display(PEER).is_none());
        m.shared_history_start(PEER, sh::Kind::Link);
        let (id, _, ticket) = request(&mut m);
        m.ingest(
            m.scope,
            Event::SharedHistory {
                id,
                result: Err(Failure::Denied),
            },
        );
        assert_eq!(ticket.strong_count(), 0);
        assert!(m.shared_history_display(PEER).is_none());
    }
    #[test]
    fn history_reset_revokes_pending_page_before_late_receipt() {
        let mut m = model();
        m.shared_history_start(PEER, sh::Kind::Link);
        let (id, r, ticket) = request(&mut m);
        m.ingest(m.scope, Event::HistoryReset { peer: None });
        assert_eq!(ticket.strong_count(), 0);
        m.ingest(
            m.scope,
            Event::SharedHistory {
                id,
                result: Ok(sh::RawPage::lab(&r)),
            },
        );
        assert!(m.shared_history_display(PEER).is_none());
    }
    #[test]
    fn context_never_restores_revoked_or_renamed_neighbor() {
        for changed in [false, true] {
            let mut m = model();
            m.shared_history_start(PEER, sh::Kind::Link);
            let (id, r, ticket) = request(&mut m);
            m.ingest(
                m.scope,
                Event::SharedHistory {
                    id,
                    result: Ok(sh::RawPage::lab_pair(&r)),
                },
            );
            assert!(
                m.shared_history_display(PEER)
                    .unwrap()
                    .rows
                    .iter()
                    .any(|(_, label)| label == "old-neighbor.test")
            );
            m.shared_history_open(PEER, 1);
            let (id, j, _) = opening(&mut m);
            m.ingest(
                m.scope,
                Event::SharedHistoryContext {
                    id,
                    result: Ok(sh::Context::lab_neighbor(&j, changed)),
                },
            );
            let view = m.shared_history_display(PEER).unwrap();
            assert!(
                !view
                    .rows
                    .iter()
                    .any(|(_, label)| label == "old-neighbor.test")
            );
            assert_eq!(
                view.rows
                    .iter()
                    .any(|(_, label)| label == "new-neighbor.test"),
                changed
            );
            m.shared_history_back(PEER);
            let refreshed = m.shared_history_display(PEER).unwrap();
            assert_eq!(refreshed.status, sh::Status::Loading);
            assert!(refreshed.rows.is_empty());
            assert_eq!(ticket.strong_count(), 0);
            let (_, _, renewed) = request(&mut m);
            assert!(renewed.strong_count() > 0);
            assert!(m.commands.is_empty());
        }
    }
    #[test]
    fn terminal_request_limit_is_not_retryable_and_releases_old_labels() {
        let mut m = model();
        m.shared_history_start(PEER, sh::Kind::Link);
        for _ in 0..128 {
            let (id, _, _) = request(&mut m);
            m.ingest(
                m.scope,
                Event::SharedHistory {
                    id,
                    result: Err(Failure::Server),
                },
            );
            m.shared_history_next(PEER);
        }
        assert_eq!(
            m.shared_history_display(PEER).unwrap().status,
            sh::Status::Failed(sh::Error::Limit)
        );
        m.shared_history_next(PEER);
        assert!(m.commands.is_empty());
        assert!(m.shared_history_display(PEER).unwrap().rows.is_empty());
    }
    #[test]
    fn cancelled_frame_wins_over_server_verified_jump() {
        let mut m = model();
        let mut row = m.timelines[&PEER]
            .rows
            .iter()
            .find(|r| r.id == MessageId(1))
            .unwrap()
            .clone();
        row.text = "https://example.test/fixture".into();
        m.ingest(m.scope, Event::Message(row));
        m.shared_history_start(PEER, sh::Kind::Link);
        let (id, r, ticket) = request(&mut m);
        m.ingest(
            m.scope,
            Event::SharedHistory {
                id,
                result: Ok(sh::RawPage::lab(&r)),
            },
        );
        m.shared_history_open(PEER, 1);
        let (id, j, _) = opening(&mut m);
        m.ingest(
            m.scope,
            Event::SharedHistoryContext {
                id,
                result: Ok(sh::Context::lab(&j)),
            },
        );
        // Match the native chat frame's cancellation-before-finish ordering.
        m.shared_history_cancel();
        assert_eq!(m.shared_history_finish_jump(), None);
        assert_eq!(ticket.strong_count(), 0);
        assert!(m.commands.is_empty());
    }
    #[test]
    fn native_chat_frame_escape_suppresses_ready_jump_highlight() {
        use eframe::egui::{
            self, Context, Event as InputEvent, Key, Modifiers, Pos2, RawInput, Rect, vec2,
        };
        for escape in [false, true] {
            let mut m = model();
            let mut row = m.timelines[&PEER]
                .rows
                .iter()
                .find(|r| r.id == MessageId(1))
                .unwrap()
                .clone();
            row.text = "https://example.test/fixture".into();
            m.ingest(m.scope, Event::Message(row));
            m.shared_history_start(PEER, sh::Kind::Link);
            let (id, r, ticket) = request(&mut m);
            m.ingest(
                m.scope,
                Event::SharedHistory {
                    id,
                    result: Ok(sh::RawPage::lab(&r)),
                },
            );
            m.shared_history_open(PEER, 1);
            let (id, j, _) = opening(&mut m);
            m.ingest(
                m.scope,
                Event::SharedHistoryContext {
                    id,
                    result: Ok(sh::Context::lab(&j)),
                },
            );
            let ctx = Context::default();
            let mut settings = crate::profile::Settings {
                profile: true,
                ..Default::default()
            };
            let input = RawInput {
                focused: true,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440., 960.))),
                events: if escape {
                    vec![InputEvent::Key {
                        key: Key::Escape,
                        physical_key: Some(Key::Escape),
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    }]
                } else {
                    vec![]
                },
                ..Default::default()
            };
            let p = settings.theme.palette(false);
            let mut output = ctx.run_ui(input, |ui| {
                p.apply(ui);
                crate::chats::render(ui, &mut m, &mut settings, p, &mut Default::default());
            });
            output.textures_delta.clear();
            let highlight = egui::Id::unique(("found-row", m.scope, PEER));
            assert_eq!(
                ctx.data(|d| d.get_temp::<(i32, f64)>(highlight)).is_some(),
                !escape
            );
            assert_eq!(ticket.strong_count(), 0);
            assert!(!m.commands.iter().any(|c| matches!(
                c,
                Command::SharedHistory { .. } | Command::SharedHistoryOpen { .. }
            )));
        }
    }
}
