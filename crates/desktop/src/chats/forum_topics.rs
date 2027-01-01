// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only forum topic list. Never open the peer's general history instead
//! of the selected topic, mark it read, or queue a send from this panel.
//! The host supplies the currently displayable target both during ingress
//! and before drawing; it must revoke the panel even on routes not drawn.
use eframe::egui::{Button, ScrollArea, Ui};
use oblique_telegram::{
    Dialog, GroupAction, GroupInfo, GroupKind, PeerId, Scope,
    forum_topics::{PageKey, TopicPage, TopicPager, TopicStatus, valid_target},
};
use std::sync::{Arc, Weak};

/// A presentation filter, not an authorization grant. The worker must
/// independently resolve and validate the peer against its current account.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Target {
    scope: Scope,
    peer: PeerId,
}

impl Target {
    /// `display_allowed` comes from the current authorized and visible
    /// pane, focus, lock, and privacy/streamer state. Never derive it from a
    /// prior click. Do not retain, log or render data from ineligible dialogs.
    pub(crate) fn from_dialog(
        scope: Scope,
        dialog: &Dialog,
        display_allowed: bool,
    ) -> Option<Self> {
        if !display_allowed
            || !valid_target(scope, dialog.peer)
            || !can_display(dialog.group.as_deref())
        {
            return None;
        }
        Some(Self {
            scope,
            peer: dialog.peer,
        })
    }
}

fn can_display(info: Option<&GroupInfo>) -> bool {
    let Some(GroupInfo::Active(group)) = info else {
        return false;
    };
    group.kind == GroupKind::Forum
        && !group.protected
        && !group.community
        && group.role.is_some()
        && ![group.personal.as_ref(), group.defaults.as_ref()]
            .into_iter()
            .flatten()
            .any(|limits| limits.actions.contains(&GroupAction::ViewMessages))
}

/// A loss and regain within one batch still revokes the old visible view.
/// Never accept an action in a hidden, auxiliary or closing viewport.
pub(crate) fn active_frame(input: &eframe::egui::InputState) -> bool {
    super::active_window(input)
        && input.raw.viewport_id == eframe::egui::ViewportId::ROOT
        && input.raw.focused
        && input.viewport().focused != Some(false)
        && input.viewport().minimized != Some(true)
        && !input.viewport().close_requested()
        && !input
            .events
            .iter()
            .any(|e| matches!(e, eframe::egui::Event::WindowFocused(false)))
        && !input
            .raw
            .events
            .iter()
            .any(|e| matches!(e, eframe::egui::Event::WindowFocused(false)))
}

/// A selection is bound to the forum and the account generation. It is not
/// a generic message ID. If the host navigates, it must consume it immediately
/// and revalidate the row and display policy before a topic-specific action.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Selection {
    pub(crate) scope: Scope,
    pub(crate) peer: PeerId,
    pub(crate) topic: i32,
}

pub(crate) enum Action {
    Load(PageKey, Weak<()>),
    Selected(Selection),
}

#[derive(Default)]
pub(crate) struct TopicPanel {
    source: Option<Target>,
    modal: bool,
    drawn: bool,
    pager: TopicPager,
    // Sole owning reference; the transport only receives a weak ticket.
    pending: Option<(PageKey, Arc<()>)>,
    selected: Option<i32>,
}

impl TopicPanel {
    /// The transport can revoke directory access without revoking ordinary
    /// history or changing GroupInfo. Do not mask an unrelated chat.
    pub(crate) fn invalidate_peer(&mut self, peer: PeerId) {
        if self.source.is_some_and(|s| s.peer == peer) {
            self.close();
        }
    }

    pub(crate) fn begin_frame(&mut self) {
        self.drawn = false;
    }
    pub(crate) fn close(&mut self) {
        self.pending = None;
        self.selected = None;
        self.source = None;
        self.drawn = false;
        self.pager.clear();
    }

    /// Call on every scope, route, lock, focus or rights change, including
    /// before processing a worker response while the panel is not painted.
    pub(crate) fn reconcile(&mut self, current: Option<Target>) {
        if self.source.is_some() && self.source != current {
            self.close();
        }
    }

    fn key(&mut self, key: PageKey) -> Action {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        self.pending = Some((key, lease));
        Action::Load(key, weak)
    }

    fn fresh(&mut self, target: Target) -> Option<Action> {
        self.close();
        let key = self.pager.begin(target.scope, target.peer)?;
        self.source = Some(target);
        Some(self.key(key))
    }

    fn more(&mut self) -> Option<Action> {
        let key = self.pager.request_more()?;
        Some(self.key(key))
    }

    /// Call also on immediate enqueue failure; do not retry an RPC on draw.
    /// Drop any payload with the wrong source or a stale/revoked request.
    pub(crate) fn finish(
        &mut self,
        current: Option<Target>,
        key: PageKey,
        page: Option<TopicPage>,
    ) -> bool {
        self.reconcile(current);
        if !self
            .pending
            .as_ref()
            .is_some_and(|(active, _)| *active == key)
        {
            return false;
        }
        self.pending = None;
        let accepted = match page {
            Some(page) => self.pager.apply(key, page),
            None => self.pager.fail(key),
        };
        if self
            .selected
            .is_some_and(|id| !self.pager.rows().iter().any(|r| r.id == id))
        {
            self.selected = None;
        }
        accepted
    }

    fn select(&mut self, target: Target, id: i32) -> Option<Action> {
        if self.pager.target() != Some((target.scope, target.peer))
            || !matches!(
                self.pager.status(),
                TopicStatus::More | TopicStatus::Complete | TopicStatus::Limit
            )
            || !self.pager.rows().iter().any(|row| row.id == id)
        {
            return None;
        }
        self.selected = Some(id);
        Some(Action::Selected(Selection {
            scope: target.scope,
            peer: target.peer,
            topic: id,
        }))
    }

    /// All request starts originate from a visible, keyboard-focusable button.
    /// Clipped rows are never auto-loaded. No lists or labels are persisted in
    /// egui memory. Scroll position is isolated per forum and generation.
    pub(crate) fn show(&mut self, ui: &mut Ui, current: Option<Target>) -> Option<Action> {
        let current = current.filter(|_| ui.input(active_frame));
        self.reconcile(current);
        let target = current?;
        ui.push_id(("forum-topics", target.scope, target.peer), |ui| {
            if matches!(self.pager.status(), TopicStatus::Idle) {
                return if ui.button("Показать темы форума").clicked() {
                    self.fresh(target)
                } else {
                    None
                };
            }
            ui.strong("Темы форума");
            let mut action = None;
            let mut close = false;
            ui.horizontal_wrapped(|ui| {
                match self.pager.status() {
                    TopicStatus::Loading => {
                        ui.spinner();
                        ui.label("Загрузка тем…");
                    }
                    TopicStatus::Failed => {
                        ui.label("Не удалось получить список тем");
                        if ui.button("Загрузить заново").clicked() {
                            action = self.fresh(target);
                        }
                    }
                    TopicStatus::More => {
                        if self.pager.rows().is_empty() {
                            ui.label("На этой странице нет доступных тем");
                        }
                        if ui.button("Следующая страница").clicked() {
                            action = self.more();
                        }
                    }
                    TopicStatus::Complete if self.pager.rows().is_empty() => {
                        ui.label("Нет доступных тем");
                    }
                    TopicStatus::Limit => {
                        ui.label("Достигнут предел списка. Загрузка остановлена");
                        if ui.button("Загрузить заново").clicked() {
                            action = self.fresh(target);
                        }
                    }
                    TopicStatus::Idle | TopicStatus::Complete => {}
                }
                close = ui
                    .button(if matches!(self.pager.status(), TopicStatus::Loading) {
                        "Отмена"
                    } else {
                        "Закрыть темы"
                    })
                    .clicked();
            });
            if close {
                self.close();
                return None;
            }
            if action.is_some() {
                return action;
            }
            let mut selected = None;
            let mut draw_rows = |ui: &mut Ui| {
                for row in self.pager.rows() {
                    ui.push_id(row.id, |ui| {
                        // Text is untrusted. Keep a multi-line title from shifting the
                        // controls around; wrapping remains accessible on narrow windows.
                        let title = crate::model::short_line(&row.title, 128);
                        let mut label = if title.is_empty() {
                            "Без названия".to_owned()
                        } else {
                            title
                        };
                        if row.pinned {
                            label.push_str(" · Закреплена");
                        }
                        if row.closed {
                            label.push_str(" · Закрыта");
                        }
                        if ui
                            .add_enabled(
                                !matches!(self.pager.status(), TopicStatus::Loading),
                                Button::new(label)
                                    .wrap()
                                    .selected(self.selected == Some(row.id)),
                            )
                            .clicked()
                        {
                            selected = Some(row.id);
                        }
                    });
                }
            };
            // Short directories belong to the parent details scroll, not a
            // second tiny viewport which can trap the last row below the fold.
            if self.pager.rows().len() <= 4 {
                draw_rows(ui);
            } else {
                ScrollArea::vertical()
                    .id_salt("topic-rows")
                    .max_height(280.)
                    .show(ui, draw_rows);
            }
            if let Some(row) = self
                .selected
                .and_then(|id| self.pager.rows().iter().find(|row| row.id == id))
            {
                ui.separator();
                ui.weak("Выбранная тема");
                ui.strong(&row.title);
                ui.label(if row.closed {
                    "Обсуждение закрыто"
                } else {
                    "Обсуждение открыто"
                });
            }
            selected.and_then(|id| self.select(target, id))
        })
        .inner
    }
}

fn target_for(m: &crate::model::Model, peer: PeerId, display_allowed: bool) -> Option<Target> {
    let d = m.dialog(peer)?;
    let allowed = display_allowed
        && m.auth == oblique_telegram::Auth::Authorized
        && m.held.is_none()
        && !m.global_search.is_open()
        && !m.sync_delayed
        && m.waits(peer).is_none()
        && !m.closed_sharing.contains(&peer)
        && !m.removing(peer)
        && (m.primary == Some(peer) || m.secondary == Some(peer))
        && m.change.is_none()
        && m.guard.pending.is_none()
        && m.save_document.is_none()
        && m.forward.is_none()
        && m.shot.is_none()
        && m.poll.is_none()
        && !m.split_pick
        && d.peer == peer;
    Target::from_dialog(m.scope, d, allowed)
}

pub(crate) fn close(m: &mut crate::model::Model) {
    m.forum_topics.close();
    m.forum_history.close();
    // Dropping weak view authority is sufficient; do not retain network work
    // for a hidden or retired forum in the model's pending command queue.
    m.commands.retain(|command| {
        !matches!(
            command,
            oblique_telegram::Command::ForumTopics { .. }
                | oblique_telegram::Command::ForumHistory { .. }
        )
    });
}

/// Streamer privacy is a current display authorization, not peer permission.
/// Both topic names and message history are withheld if either is hidden.
/// Avatar-only and chat-list-only choices keep ordinary details available.
/// Clear the weak tickets before worker ingress and before command dispatch.
pub(crate) fn revoke_hidden(m: &mut crate::model::Model, streamer: crate::streamer::Streamer) {
    if let Some(source) = m.forum_topics.source
        && m.dialog(source.peer).is_none_or(|dialog| {
            let hide = streamer.elsewhere(source.peer, dialog.group.as_deref());
            hide.name || hide.text
        })
    {
        close(m);
    }
}

pub(crate) fn invalidate_peer(m: &mut crate::model::Model, peer: PeerId) {
    m.forum_topics.invalidate_peer(peer);
    m.forum_history.invalidate_peer(peer);
}

/// Call only inside the actual details content for this peer. In a narrow
/// modal, the caller temporarily takes Model::details while it is painting.
/// The host-supplied policy may deny display, but never override model checks.
pub(crate) fn present(
    ui: &mut Ui,
    m: &mut crate::model::Model,
    peer: PeerId,
    modal: bool,
    display_allowed: bool,
) {
    if !modal && m.details.is_some() {
        // The modal will be painted later; a covered dock never disturbs it.
        return;
    }
    let current = target_for(m, peer, display_allowed && ui.is_enabled());
    let action = m.forum_topics.show(ui, current);
    if m.forum_topics.source.is_some() {
        m.forum_topics.drawn = true;
        m.forum_topics.modal = modal;
    }
    match action {
        Some(Action::Load(key, ticket)) => {
            m.commands
                .push(oblique_telegram::Command::ForumTopics { key, ticket });
        }
        Some(Action::Selected(s)) => {
            // The chosen row is displayed locally. There is deliberately no
            // peer history request or message-read side effect.
            if current.is_some_and(|t| t.scope == s.scope && t.peer == s.peer)
                && m.forum_topics.selected == Some(s.topic)
            {
                ui.ctx().request_repaint();
            } else {
                close(m);
            }
        }
        None => (),
    }
    let chosen = history_current(m);
    if let Some(action) = m.forum_history.show(ui, chosen) {
        m.commands.push(oblique_telegram::Command::ForumHistory {
            key: action.key,
            ticket: action.ticket,
        });
    }
    if current.is_some() && m.forum_topics.selected == Some(1) {
        ui.weak("История общей темы пока недоступна.");
    }
}

fn current(m: &crate::model::Model) -> Option<Target> {
    let source = m.forum_topics.source?;
    target_for(m, source.peer, true).filter(|target| *target == source)
}

fn history_current(m: &crate::model::Model) -> Option<oblique_telegram::forum_history::Target> {
    let source = current(m)?;
    let topic = m.forum_topics.selected?;
    if m.forum_topics.pager.target() != Some((source.scope, source.peer))
        || !matches!(
            m.forum_topics.pager.status(),
            TopicStatus::More | TopicStatus::Complete | TopicStatus::Limit
        )
        || !m
            .forum_topics
            .pager
            .rows()
            .iter()
            .any(|row| row.id == topic)
    {
        return None;
    }
    let target = oblique_telegram::forum_history::Target {
        scope: source.scope,
        peer: source.peer,
        topic,
    };
    target.valid().then_some(target)
}

pub(crate) fn receive_history(
    m: &mut crate::model::Model,
    key: oblique_telegram::forum_history::PageKey,
    page: Option<oblique_telegram::forum_history::Page>,
) {
    let current = history_current(m);
    m.forum_history.finish(current, key, page);
}

pub(crate) fn receive(m: &mut crate::model::Model, key: PageKey, page: Option<TopicPage>) {
    let current = current(m);
    m.forum_topics.finish(current, key, page);
    let target = history_current(m);
    m.forum_history.reconcile(target);
}

/// An explicit denial followed by a newer allowed projection within one
/// update batch still invalidates the old page, not just future requests.
pub(crate) fn before_event(m: &mut crate::model::Model, event: &oblique_telegram::Event) {
    let Some(source) = m.forum_topics.source else {
        m.forum_history.close();
        return;
    };
    let revoked = match event {
        oblique_telegram::Event::Repairing | oblique_telegram::Event::SyncDelayed(true) => true,
        oblique_telegram::Event::Auth(auth) => *auth != oblique_telegram::Auth::Authorized,
        oblique_telegram::Event::Sharing(rows) => rows
            .iter()
            .any(|(peer, closed)| *peer == source.peer && *closed),
        oblique_telegram::Event::ChatRemoved { peer, .. } => *peer == source.peer,
        oblique_telegram::Event::PeerDialog { dialog, .. } => {
            dialog.peer == source.peer && !can_display(dialog.group.as_deref())
        }
        oblique_telegram::Event::Qr(_) => true,
        oblique_telegram::Event::Groups(rows) => rows
            .iter()
            .any(|(peer, info)| *peer == source.peer && !can_display(Some(info))),
        oblique_telegram::Event::Dialogs { dialogs, .. } => dialogs
            .iter()
            .any(|d| d.peer == source.peer && !can_display(d.group.as_deref())),
        oblique_telegram::Event::HistoryReset { peer } => {
            peer.is_none_or(|peer| peer == source.peer)
        }
        oblique_telegram::Event::ForumUnavailable(peer)
        | oblique_telegram::Event::ForumTopicsInvalidated(peer) => *peer == source.peer,
        oblique_telegram::Event::Deleted {
            peer: Some(peer),
            ids,
        } if *peer == source.peer => {
            m.forum_topics.pending.is_some()
                || m.forum_topics
                    .pager
                    .rows()
                    .iter()
                    .any(|row| ids.iter().any(|id| id.0 == row.id))
        }
        _ => false,
    };
    if revoked {
        close(m);
        return;
    }
    match event {
        oblique_telegram::Event::Deleted {
            peer: Some(peer), ..
        } => m.forum_history.invalidate_peer(*peer),
        oblique_telegram::Event::Message(row) | oblique_telegram::Event::RecoveredMessage(row) => m
            .forum_history
            .invalidate_message(row.peer, row.id, row.edited),
        _ => (),
    }
}

/// Revalidate against effective current dialog metadata after each ingress.
/// A later poll or benign metadata event cannot revive a revoked lease.
pub(crate) fn revoke_if_stale(m: &mut crate::model::Model) {
    let current = current(m);
    m.forum_topics.reconcile(current);
    let target = history_current(m);
    m.forum_history.reconcile(target);
}

/// On compact/split transitions the details surface can disappear without a
/// close button. The paint witness covers that case without guessing geometry.
pub(crate) fn check_surface(m: &mut crate::model::Model, profile_shown: bool, after_paint: bool) {
    let Some(source) = m.forum_topics.source else {
        m.forum_history.close();
        return;
    };
    let visible = if m.forum_topics.modal {
        m.details.is_some_and(|(peer, _)| peer == source.peer)
    } else {
        profile_shown && m.primary == Some(source.peer) && m.details.is_none()
    };
    if !visible || (after_paint && !m.forum_topics.drawn) {
        close(m);
    } else {
        revoke_if_stale(m);
    }
}

/// Only compiled for the offline lab; nothing is added until the explicit
/// banner button is pressed. No personal account, actual RPC or disk profile.
#[cfg(feature = "lab")]
pub(crate) mod lab {
    use super::*;
    use oblique_telegram::{
        Auth, Event, Failure, GroupDetails, GroupRole, MessageId,
        dialog_mute::DialogMute,
        forum_topics::{TopicCursor, TopicItem, TopicRow},
    };

    const PEER: PeerId = PeerId(-1_000_000_000_042);
    const TITLE: &str = "Форум стенда";
    fn cursor() -> TopicCursor {
        TopicCursor {
            offset_date: 100,
            offset_id: 23,
            offset_topic: 2,
            order_by_create_date: false,
        }
    }
    pub(crate) fn open(m: &mut crate::model::Model, opener: eframe::egui::Id) {
        if !m.offline_fixture
            || m.auth != Auth::Authorized
            || m.change.is_some()
            || m.guard.pending.is_some()
            || m.save_document.is_some()
            || m.forward.is_some()
            || m.shot.is_some()
        {
            return;
        }
        if m.dialog(PEER).is_none() {
            m.ingest(
                m.scope,
                Event::Dialogs {
                    archived: false,
                    more: false,
                    dialogs: vec![Dialog {
                        peer: PEER,
                        title: TITLE.into(),
                        preview: String::new(),
                        head: Default::default(),
                        group: Some(
                            GroupInfo::Active(GroupDetails {
                                kind: GroupKind::Forum,
                                members: Some(2),
                                role: Some(GroupRole::Member),
                                protected: false,
                                admin: Box::new([]),
                                personal: None,
                                defaults: None,
                                community: false,
                            })
                            .into(),
                        ),
                        mute: DialogMute::Unknown,
                        unread_mark: None,
                        unread: 0,
                        top_message: MessageId(0),
                        read_inbox_max_id: MessageId(0),
                        pinned: false,
                        archived: false,
                    }],
                },
            );
        }
        if !m
            .dialog(PEER)
            .is_some_and(|d| d.title == TITLE && Target::from_dialog(m.scope, d, true).is_some())
        {
            return;
        }
        // This synthetic forum has no general transcript. Opening the demo
        // must not fabricate ordinary history or produce a read receipt.
        m.timelines.entry(PEER).or_default().end = true;
        m.split_pick = false;
        m.open(PEER);
        m.details = Some((PEER, opener));
    }

    pub(crate) fn reply(
        m: &crate::model::Model,
        key: PageKey,
        ticket: &Weak<()>,
    ) -> Result<TopicPage, Failure> {
        if !m.offline_fixture
            || key.peer != PEER
            || key.scope != m.scope
            || ticket.strong_count() == 0
            || current(m).is_none_or(|t| t.peer != PEER)
            || m.dialog(PEER).is_none_or(|d| d.title != TITLE)
        {
            return Err(Failure::Stale);
        }
        let row = |id, title: &str, pinned, closed| {
            TopicItem::Visible(TopicRow {
                id,
                title: title.into(),
                pinned,
                closed,
            })
        };
        if key.cursor == TopicCursor::default() {
            Ok(TopicPage {
                items: vec![
                    row(1, "Общее", true, false),
                    row(2, "Вопросы", false, false),
                ],
                continuation: Some(cursor()),
            })
        } else if key.cursor == cursor() {
            Ok(TopicPage {
                items: vec![row(5, "Архив тем", false, true)],
                continuation: None,
            })
        } else {
            Err(Failure::Input)
        }
    }

    pub(crate) fn reply_history(
        m: &crate::model::Model,
        key: oblique_telegram::forum_history::PageKey,
        ticket: &Weak<()>,
    ) -> Result<oblique_telegram::forum_history::Page, Failure> {
        use oblique_telegram::forum_history::{Page, Row};
        if !m.offline_fixture
            || !key.valid()
            || key.target.peer != PEER
            || history_current(m) != Some(key.target)
            || ticket.strong_count() == 0
            || m.dialog(PEER).is_none_or(|d| d.title != TITLE)
        {
            return Err(Failure::Stale);
        }
        if key.before != 0 {
            return Err(Failure::Input);
        }
        Ok(Page {
            rows: vec![Row {
                id: key.target.topic + 100,
                date: 123,
                outgoing: false,
                text: match key.target.topic {
                    2 => "Синтетическое сообщение выбранной темы",
                    5 => "Синтетическое сообщение архивной темы",
                    _ => return Err(Failure::Input),
                }
                .into(),
            }],
            omitted: 0,
            next: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn history_for_test(
        m: &mut crate::model::Model,
    ) -> super::super::forum_history::HistoryAction {
        m.offline_fixture = true;
        m.auth = Auth::Authorized;
        open(m, eframe::egui::Id::unique("forum-streamer-test-opener"));
        let t = target_for(m, PEER, true).unwrap();
        let Some(Action::Load(key, lease)) = m.forum_topics.fresh(t) else {
            panic!("missing directory request")
        };
        let page = reply(m, key, &lease).unwrap();
        assert!(m.forum_topics.finish(Some(t), key, Some(page)));
        assert!(matches!(
            m.forum_topics.select(t, 2),
            Some(Action::Selected(_))
        ));
        m.forum_topics.modal = true;
        let target = history_current(m).unwrap();
        m.forum_history.begin(target).unwrap()
    }

    #[cfg(test)]
    pub(crate) fn dock_history_for_test(
        m: &mut crate::model::Model,
    ) -> super::super::forum_history::HistoryAction {
        let pending = history_for_test(m);
        // Keep the real side dock visible, with no modal blocking a photo.
        m.details = None;
        m.forum_topics.modal = false;
        pending
    }

    #[cfg(test)]
    pub(crate) fn pending_for_test(m: &mut crate::model::Model) -> Weak<()> {
        m.offline_fixture = true;
        m.auth = Auth::Authorized;
        open(m, eframe::egui::Id::unique("forum-test-opener"));
        let target = target_for(m, PEER, true).unwrap();
        let Some(Action::Load(_, lease)) = m.forum_topics.fresh(target) else {
            panic!("missing synthetic ticket");
        };
        lease
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;
    use oblique_telegram::{
        AccountId, GroupDetails, GroupRole, Limits, MessageId,
        dialog_mute::DialogMute,
        forum_topics::{TopicCursor, TopicItem, TopicRow},
    };

    const SCOPE: Scope = Scope {
        account: AccountId(1),
        generation: 2,
    };
    const A: PeerId = PeerId(-1_000_000_000_007);
    const B: PeerId = PeerId(-1_000_000_000_008);

    fn forum() -> GroupDetails {
        GroupDetails {
            kind: GroupKind::Forum,
            members: None,
            role: Some(GroupRole::Member),
            protected: false,
            admin: Box::new([]),
            personal: None,
            defaults: None,
            community: false,
        }
    }

    fn dialog(peer: PeerId, info: GroupInfo) -> Dialog {
        Dialog {
            peer,
            title: "Тест".into(),
            group: Some(info.into()),
            preview: String::new(),
            head: Default::default(),
            top_message: MessageId(0),
            read_inbox_max_id: MessageId(0),
            unread: 0,
            unread_mark: None,
            mute: DialogMute::Unknown,
            pinned: false,
            archived: false,
        }
    }

    fn target(peer: PeerId) -> Target {
        Target::from_dialog(SCOPE, &dialog(peer, GroupInfo::Active(forum())), true).unwrap()
    }

    fn load(action: Option<Action>) -> (PageKey, Weak<()>) {
        let Some(Action::Load(key, lease)) = action else {
            panic!("expected explicit load")
        };
        (key, lease)
    }

    fn page(id: i32, more: bool) -> TopicPage {
        TopicPage {
            items: vec![TopicItem::Visible(TopicRow {
                id,
                title: "Тема".into(),
                pinned: true,
                closed: true,
            })],
            continuation: more.then_some(TopicCursor {
                offset_date: 8,
                offset_id: 15,
                offset_topic: id,
                ..Default::default()
            }),
        }
    }

    #[test]
    fn only_a_current_visible_unprotected_forum_can_offer_the_control() {
        let f = forum();
        let rights = Some(Limits {
            actions: Box::new([GroupAction::ViewMessages]),
            until_date: 0,
        });
        for info in [
            GroupInfo::Partial,
            GroupInfo::Left,
            GroupInfo::Unavailable,
            GroupInfo::Inactive,
            GroupInfo::Active(GroupDetails {
                protected: true,
                ..f.clone()
            }),
            GroupInfo::Active(GroupDetails {
                role: None,
                ..f.clone()
            }),
            GroupInfo::Active(GroupDetails {
                kind: GroupKind::Supergroup,
                ..f.clone()
            }),
            GroupInfo::Active(GroupDetails {
                personal: rights.clone(),
                ..f.clone()
            }),
            GroupInfo::Active(GroupDetails {
                defaults: rights,
                ..f.clone()
            }),
        ] {
            assert!(Target::from_dialog(SCOPE, &dialog(A, info), true).is_none());
        }
        let d = dialog(A, GroupInfo::Active(f));
        assert!(Target::from_dialog(SCOPE, &d, false).is_none());
        assert!(Target::from_dialog(SCOPE, &d, true).is_some());
        assert!(
            Target::from_dialog(
                Scope {
                    generation: 0,
                    ..SCOPE
                },
                &d,
                true
            )
            .is_none()
        );
        assert!(
            Target::from_dialog(SCOPE, &dialog(PeerId(7), GroupInfo::Active(forum())), true)
                .is_none()
        );
    }

    #[test]
    fn cancel_then_reopen_same_forum_ignores_old_reply_and_revokes_lease() {
        let mut p = TopicPanel::default();
        let a = target(A);
        let (old, old_lease) = load(p.fresh(a));
        p.close();
        assert!(old_lease.upgrade().is_none());
        let (new, new_lease) = load(p.fresh(a));
        assert!(!p.finish(Some(a), old, Some(page(7, false))));
        assert!(!p.finish(Some(a), old, None));
        assert!(new_lease.upgrade().is_some());
        assert!(p.finish(Some(a), new, Some(page(9, false))));
        assert!(new_lease.upgrade().is_none());
        assert!(p.select(a, 7).is_none());
    }

    #[test]
    fn selected_topic_is_bound_to_peer_and_cleared_on_revocation() {
        let mut p = TopicPanel::default();
        let a = target(A);
        let b = target(B);
        let (key, _) = load(p.fresh(a));
        assert!(p.finish(Some(a), key, Some(page(7, true))));
        assert!(p.select(b, 7).is_none());
        let Some(Action::Selected(s)) = p.select(a, 7) else {
            panic!()
        };
        assert_eq!((s.scope, s.peer, s.topic), (SCOPE, A, 7));
        let (next, lease) = load(p.more());
        assert!(p.select(a, 7).is_none());
        p.reconcile(None);
        assert!(lease.upgrade().is_none());
        assert!(!p.finish(None, next, Some(page(10, false))));
        assert!(p.pager.rows().is_empty() && p.selected.is_none());
    }

    #[test]
    fn failed_page_restarts_only_on_explicit_action() {
        let mut p = TopicPanel::default();
        let a = target(A);
        let (key, _) = load(p.fresh(a));
        assert!(p.finish(Some(a), key, Some(page(7, true))));
        let (next, _) = load(p.more());
        assert!(p.finish(Some(a), next, None));
        p.reconcile(Some(a));
        assert_eq!(p.pager.status(), TopicStatus::Failed);
        assert!(p.more().is_none() && p.pager.rows().is_empty());
        let (retry, _) = load(p.fresh(a));
        assert_eq!(retry.cursor, TopicCursor::default());
        assert_ne!(retry.request, next.request);
    }

    #[test]
    fn compact_panel_needs_explicit_activation_for_each_page() {
        let ctx = egui::Context::default();
        let a = target(A);
        let mut panel = TopicPanel::default();
        let mut draw = |events: Vec<egui::Event>| {
            let mut action = None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(260., 400.),
                    )),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| {
                    action = panel.show(ui, Some(a));
                },
            );
            out.textures_delta.clear();
            let open = out.shapes.iter().find_map(|s| {
                let egui::Shape::Text(t) = &s.shape else {
                    return None;
                };
                (t.galley.text() == "Показать темы форума")
                    .then(|| crate::text_layout_bounds(t).center())
            });
            (action, open)
        };
        let (idle, pos) = draw(vec![]);
        assert!(idle.is_none());
        let pos = pos.expect("visible open button");
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        assert!(
            draw(vec![egui::Event::PointerMoved(pos), press(true)])
                .0
                .is_none()
        );
        let (key, _) = load(draw(vec![press(false)]).0);
        assert!(draw(vec![]).0.is_none());
        assert_eq!((key.scope, key.peer), (SCOPE, A));
        assert!(panel.finish(Some(a), key, Some(page(7, true))));
        let mut out = ctx.run_ui(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |ui| {
                assert!(panel.show(ui, Some(a)).is_none());
            },
        );
        out.textures_delta.clear();
        assert_eq!(panel.pager.status(), TopicStatus::More);
    }
    #[test]
    fn keyboard_can_open_and_focus_loss_revokes_an_inflight_page() {
        let ctx = egui::Context::default();
        let a = target(A);
        let mut panel = TopicPanel::default();
        let mut frame = |focused, events| {
            let mut action = None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(260., 240.),
                    )),
                    focused,
                    events,
                    ..Default::default()
                },
                |ui| {
                    action = panel.show(ui, Some(a));
                },
            );
            out.textures_delta.clear();
            action
        };
        let key = |k, pressed| egui::Event::Key {
            key: k,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        assert!(frame(true, vec![]).is_none());
        assert!(frame(true, vec![key(egui::Key::Tab, true)]).is_none());
        assert!(frame(true, vec![key(egui::Key::Tab, false)]).is_none());
        let (_, lease) = load(frame(true, vec![key(egui::Key::Enter, true)]));
        assert!(lease.upgrade().is_some());
        assert!(frame(false, vec![]).is_none());
        assert!(lease.upgrade().is_none());
        assert_eq!(panel.pager.status(), TopicStatus::Idle);
    }
    #[test]
    fn same_input_batch_blur_then_refocus_revokes_lease() {
        let ctx = egui::Context::default();
        let a = target(A);
        let mut panel = TopicPanel::default();
        let (key, lease) = load(panel.fresh(a));
        let mut out = ctx.run_ui(
            egui::RawInput {
                focused: true,
                events: vec![
                    egui::Event::WindowFocused(false),
                    egui::Event::WindowFocused(true),
                ],
                ..Default::default()
            },
            |ui| {
                assert!(panel.show(ui, Some(a)).is_none());
            },
        );
        out.textures_delta.clear();
        assert!(lease.upgrade().is_none());
        assert!(!panel.finish(Some(a), key, Some(page(7, false))));
    }

    fn model() -> crate::model::Model {
        let mut m = crate::model::Model::new(SCOPE);
        m.auth = oblique_telegram::Auth::Authorized;
        m.primary = Some(A);
        m.indices.insert(A, 0);
        m.dialogs.push(dialog(A, GroupInfo::Active(forum())));
        m
    }

    #[test]
    fn details_click_queues_only_scoped_list_then_renders_selected_metadata_without_read() {
        use oblique_telegram::{Command, Event};
        let ctx = egui::Context::default();
        let mut m = model();
        let frame = |m: &mut crate::model::Model, events, find: &str| {
            m.forum_topics.begin_frame();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(260., 400.),
                    )),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| present(ui, m, A, false, true),
            );
            out.textures_delta.clear();
            check_surface(m, true, true);
            out.shapes.iter().find_map(|s| {
                let egui::Shape::Text(t) = &s.shape else {
                    return None;
                };
                (t.galley.text() == find).then(|| crate::text_layout_bounds(t).center())
            })
        };
        let click = |m: &mut crate::model::Model, label: &str| {
            let at = frame(m, vec![], label).expect("visible button");
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(m, vec![egui::Event::PointerMoved(at), button(true)], "");
            frame(m, vec![button(false)], "");
        };
        click(&mut m, "Показать темы форума");
        let [Command::ForumTopics { key, ticket }] = m.commands.as_slice() else {
            panic!("unexpected command(s)")
        };
        let key = *key;
        assert!(ticket.upgrade().is_some() && key.scope == SCOPE && key.peer == A);
        m.commands.clear();
        m.ingest(
            SCOPE,
            Event::ForumTopics {
                key,
                result: Ok(page(7, false)),
            },
        );
        click(&mut m, "Тема · Закреплена · Закрыта");
        assert!(frame(&mut m, vec![], "Выбранная тема").is_some());
        assert!(m.commands.is_empty());
        check_surface(&mut m, false, false);
        assert!(m.forum_topics.source.is_none() && m.forum_topics.selected.is_none());
    }

    #[test]
    fn same_topic_after_live_edit_cannot_accept_old_ticket() {
        use oblique_telegram::{
            Event,
            forum_history::{Page, Row},
        };
        let mut m = model();
        let choose = |m: &mut crate::model::Model| {
            let a = target(A);
            let (key, _) = load(m.forum_topics.fresh(a));
            assert!(m.forum_topics.finish(Some(a), key, Some(page(7, false))));
            assert!(matches!(
                m.forum_topics.select(a, 7),
                Some(Action::Selected(_))
            ));
            let selected = history_current(m).unwrap();
            m.forum_history.begin(selected).unwrap()
        };
        let old = choose(&mut m);
        m.ingest(SCOPE, Event::ForumTopicsInvalidated(B));
        assert!(old.ticket.upgrade().is_some());
        assert!(m.commands.is_empty());
        m.ingest(SCOPE, Event::ForumTopicsInvalidated(A));
        assert!(old.ticket.upgrade().is_none());
        assert!(m.forum_topics.source.is_none());
        // Reopening the exact same row with the same account generation is
        // still a new request, not permission to accept the old completion.
        m.primary = Some(A);
        let fresh = choose(&mut m);
        assert!(fresh.key.serial > old.key.serial);
        let current = history_current(&m);
        let response = || Page {
            rows: vec![Row {
                id: 21,
                date: 123,
                outgoing: false,
                text: "Synthetic".into(),
            }],
            omitted: 0,
            next: None,
        };
        assert!(!m.forum_history.finish(current, old.key, Some(response())));
        assert!(fresh.ticket.upgrade().is_some());
        assert!(m.forum_history.finish(current, fresh.key, Some(response())));
    }

    #[test]
    fn same_topic_after_history_reset_cannot_accept_old_ticket() {
        use oblique_telegram::{
            Event,
            forum_history::{Page, Row},
        };
        let mut m = model();
        let choose = |m: &mut crate::model::Model| {
            let a = target(A);
            let (key, _) = load(m.forum_topics.fresh(a));
            assert!(m.forum_topics.finish(Some(a), key, Some(page(7, false))));
            assert!(matches!(
                m.forum_topics.select(a, 7),
                Some(Action::Selected(_))
            ));
            let selected = history_current(m).unwrap();
            m.forum_history.begin(selected).unwrap()
        };
        let old = choose(&mut m);
        m.ingest(SCOPE, Event::HistoryReset { peer: Some(A) });
        assert!(old.ticket.upgrade().is_none());
        assert!(m.forum_topics.source.is_none());
        // Reopening the exact same row with the same account generation is
        // still a new request, not permission to accept the old completion.
        m.primary = Some(A);
        let fresh = choose(&mut m);
        assert!(fresh.key.serial > old.key.serial);
        let current = history_current(&m);
        let response = || Page {
            rows: vec![Row {
                id: 21,
                date: 123,
                outgoing: false,
                text: "Synthetic".into(),
            }],
            omitted: 0,
            next: None,
        };
        assert!(!m.forum_history.finish(current, old.key, Some(response())));
        assert!(fresh.ticket.upgrade().is_some());
        assert!(m.forum_history.finish(current, fresh.key, Some(response())));
    }

    #[test]
    fn hidden_display_policy_revokes_both_even_for_same_selected_topic() {
        let mut m = model();
        let a = target(A);
        let (key, _) = load(m.forum_topics.fresh(a));
        assert!(m.forum_topics.finish(Some(a), key, Some(page(7, false))));
        assert!(matches!(
            m.forum_topics.select(a, 7),
            Some(Action::Selected(_))
        ));
        let selected = history_current(&m).unwrap();
        let pending = m.forum_history.begin(selected).unwrap();
        let ctx = egui::Context::default();
        ctx.run_ui(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |ui| present(ui, &mut m, A, false, false),
        )
        .drop_without_applying_deltas();
        assert!(m.forum_topics.source.is_none());
        assert!(pending.ticket.upgrade().is_none());
        assert!(m.commands.is_empty());
    }

    #[test]
    fn revoked_then_reallowed_same_group_batch_invalidates_outstanding_reply() {
        use oblique_telegram::Event;
        let mut m = model();
        let a = target(A);
        let (key, lease) = load(m.forum_topics.fresh(a));
        m.ingest(
            SCOPE,
            Event::Groups(vec![
                (A, GroupInfo::Partial.into()),
                (A, GroupInfo::Active(forum()).into()),
            ]),
        );
        assert!(lease.upgrade().is_none());
        m.ingest(
            SCOPE,
            Event::ForumTopics {
                key,
                result: Ok(page(7, false)),
            },
        );
        assert!(m.forum_topics.pager.rows().is_empty() && m.commands.is_empty());
    }
    #[test]
    fn directory_denial_revokes_only_this_live_forum_not_ordinary_history_or_other_peer() {
        use oblique_telegram::Event;
        let mut m = model();
        let a = target(A);
        let (key, lease) = load(m.forum_topics.fresh(a));
        m.ingest(
            Scope {
                generation: 1,
                ..SCOPE
            },
            Event::ForumUnavailable(A),
        );
        m.ingest(SCOPE, Event::ForumUnavailable(B));
        assert!(lease.upgrade().is_some());
        m.ingest(SCOPE, Event::ForumUnavailable(A));
        assert!(lease.upgrade().is_none());
        m.ingest(
            SCOPE,
            Event::ForumTopics {
                key,
                result: Ok(page(7, false)),
            },
        );
        assert!(m.forum_topics.pager.rows().is_empty() && m.commands.is_empty());
        assert_eq!(m.primary, Some(A));
        assert!(matches!(
            m.dialog(A).unwrap().group.as_deref(),
            Some(GroupInfo::Active(_))
        ));
    }

    #[test]
    fn repairing_and_unknown_dialog_revoke_both_forum_leases() {
        use oblique_telegram::{Auth, Command, Event};
        let mut m = model();
        let a = target(A);
        let (key, lease) = load(m.forum_topics.fresh(a));
        assert!(m.forum_topics.finish(Some(a), key, Some(page(7, false))));
        assert!(matches!(
            m.forum_topics.select(a, 7),
            Some(Action::Selected(_))
        ));
        let selected = history_current(&m).unwrap();
        let history = m.forum_history.begin(selected).unwrap();
        m.commands.push(Command::ForumHistory {
            key: history.key,
            ticket: history.ticket.clone(),
        });
        m.commands.push(Command::NotifyDefaults);
        before_event(&mut m, &Event::Repairing);
        assert!(lease.strong_count() == 0 && history.ticket.strong_count() == 0);
        assert!(matches!(m.commands.as_slice(), [Command::NotifyDefaults]));
        assert!(m.forum_topics.source.is_none());
        m.ingest(SCOPE, Event::Repairing);
        m.ingest(SCOPE, Event::Auth(Auth::Authorized));
        assert!(m.waits(A).is_some());
        assert!(target_for(&m, A, true).is_none());
    }
}
