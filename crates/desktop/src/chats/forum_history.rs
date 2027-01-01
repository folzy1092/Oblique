// SPDX-License-Identifier: GPL-3.0-or-later
//! Native read-only history attached to a currently visible forum selection.
//! Caller supplies the currently verified selected topic, never ordinary chat
//! history, and rechecks it on ingress, route/lock/streamer/focus transitions.
use eframe::egui::{self, ScrollArea, Ui};
use oblique_telegram::{
    PeerId,
    forum_history::{Page, PageKey, Pager, Status, Target},
};
use std::{
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

pub(crate) struct HistoryAction {
    pub(crate) key: PageKey,
    pub(crate) ticket: Weak<()>,
}

#[derive(Default)]
pub(crate) struct HistoryPanel {
    selected: Option<Target>,
    pager: Pager,
    pending: Option<(PageKey, Arc<()>, Instant)>,
    reveal: bool,
}

pub(crate) fn active_frame(input: &egui::InputState) -> bool {
    super::forum_topics::active_frame(input)
        && !input.raw.events.iter().any(|e| {
            matches!(
                e,
                egui::Event::Key {
                    key: egui::Key::Escape,
                    pressed: true,
                    ..
                }
            )
        })
        && !input.key_pressed(egui::Key::Escape)
}

impl HistoryPanel {
    pub(crate) fn close(&mut self) {
        self.selected = None;
        self.pending = None;
        self.pager.clear();
        self.reveal = false;
    }
    pub(crate) fn invalidate_peer(&mut self, peer: PeerId) {
        if self.selected.is_some_and(|s| s.peer == peer) {
            self.close();
        }
    }
    pub(crate) fn invalidate_message(
        &mut self,
        peer: PeerId,
        id: oblique_telegram::MessageId,
        edited: bool,
    ) {
        if self.selected.is_some_and(|s| s.peer == peer)
            && (edited || self.pager.rows().iter().any(|row| row.id == id.0))
        {
            self.close();
        }
    }
    /// Call before accepting a worker result, even if not currently painted.
    /// Invalidation on a matching Delete/Edit/HistoryReset/group/auth/lock or
    /// stream hiding clears displayed text; do not make background requests.
    pub(crate) fn reconcile(&mut self, current: Option<Target>) {
        if self.selected.is_some() && self.selected != current {
            self.close();
        }
        if let Some((key, _, started)) = &self.pending
            && started.elapsed() >= Duration::from_secs(25)
        {
            let key = *key;
            self.pager.fail(key);
            self.pending = None;
        }
    }
    fn action(&mut self, key: PageKey) -> HistoryAction {
        let lease = Arc::new(());
        let ticket = Arc::downgrade(&lease);
        self.pending = Some((key, lease, Instant::now()));
        HistoryAction { key, ticket }
    }
    pub(super) fn begin(&mut self, target: Target) -> Option<HistoryAction> {
        self.close();
        let key = self.pager.begin(target)?;
        self.selected = Some(target);
        Some(self.action(key))
    }
    fn more(&mut self) -> Option<HistoryAction> {
        let key = self.pager.more()?;
        Some(self.action(key))
    }
    pub(crate) fn finish(
        &mut self,
        current: Option<Target>,
        key: PageKey,
        result: Option<Page>,
    ) -> bool {
        self.reconcile(current);
        if !self.pending.as_ref().is_some_and(|(k, _, _)| *k == key) {
            return false;
        }
        self.pending = None;
        match result {
            Some(page) => {
                let applied = self.pager.apply(key, page);
                self.reveal = applied && key.before == 0;
                applied
            }
            None => self.pager.fail(key),
        }
    }
    #[cfg(all(test, feature = "lab"))]
    pub(crate) fn fixture_rows(&self) -> &[oblique_telegram::forum_history::Row] {
        self.pager.rows()
    }
    /// A newly accepted page has an explicit, one-frame reveal request.
    pub(crate) fn reveal_pending(&self) -> bool {
        self.reveal
    }
    /// Must be called under the directory's authoritative selected row and
    /// current visible target. No request on selection or paint alone.
    pub(crate) fn show(&mut self, ui: &mut Ui, current: Option<Target>) -> Option<HistoryAction> {
        let current = current.filter(|t| t.valid() && ui.is_enabled() && ui.input(active_frame));
        self.reconcile(current);
        let target = current?;
        ui.push_id(
            ("forum-history", target.scope, target.peer, target.topic),
            |ui| {
                if self.selected.is_none() {
                    return if ui.button("Открыть историю темы").clicked() {
                        self.begin(target)
                    } else {
                        None
                    };
                }
                ui.separator();
                ui.strong("История темы · только чтение");
                ui.weak("Обычные текстовые сообщения, от новых к старым. Без отметки о прочтении.");
                let mut action = None;
                let mut close = false;
                ui.horizontal_wrapped(|ui| {
                    close = ui.button("Закрыть историю").clicked();
                    match self.pager.status() {
                        Status::Loading => {
                            ui.spinner();
                            ui.weak("Загрузка…");
                        }
                        Status::More => {
                            if ui.button("Более ранние сообщения").clicked() {
                                action = self.more();
                            }
                        }
                        Status::Failed => {
                            ui.weak("История недоступна или тема изменилась.");
                            if ui.button("Загрузить заново").clicked() {
                                action = self.begin(target);
                            }
                        }
                        Status::Limit => {
                            ui.weak("Достигнут предел просмотра этой темы.");
                            if ui.button("Загрузить заново").clicked() {
                                action = self.begin(target);
                            }
                        }
                        Status::Complete => {
                            if self.pager.rows().is_empty() {
                                ui.weak("Нет доступных текстовых сообщений.");
                            } else {
                                ui.weak("Начало доступной истории.");
                            }
                            if ui.button("Загрузить заново").clicked() {
                                action = self.begin(target);
                            }
                        }
                        Status::Idle => {}
                    }
                });
                if close {
                    self.close();
                    return None;
                }
                if self.pager.omitted() > 0 {
                    ui.weak(format!(
                        "Не показано служебных или неподдерживаемых сообщений: {}",
                        self.pager.omitted()
                    ));
                }
                let zone = jiff::tz::TimeZone::system();
                let history_area = ScrollArea::vertical()
                    .id_salt(("history", target.scope, target.peer, target.topic))
                    .max_height(280.)
                    .show(ui, |ui| {
                        for row in self.pager.rows() {
                            ui.group(|ui| {
                                let when = jiff::Timestamp::from_second(i64::from(row.date))
                                    .ok()
                                    .map(|t| {
                                        let local = zone.to_datetime(t);
                                        format!(
                                            "{:02}.{:02}.{:04} {:02}:{:02}",
                                            local.day(),
                                            local.month(),
                                            local.year(),
                                            local.hour(),
                                            local.minute()
                                        )
                                    })
                                    .unwrap_or_default();
                                ui.weak(format!(
                                    "{} · {}",
                                    if row.outgoing {
                                        "Вы"
                                    } else {
                                        "Участник"
                                    },
                                    when
                                ));
                                ui.label(&row.text);
                            });
                        }
                    });
                // The details surface has its own vertical viewport. The first
                // explicitly requested page can extend below its fold. Reveal
                // the new bounded history area once, outside its inner scroll,
                // instead of moving the user's scroll position on every frame.
                if std::mem::take(&mut self.reveal) {
                    ui.scroll_to_rect_animation(
                        history_area.inner_rect,
                        None,
                        egui::style::ScrollAnimation::none(),
                    );
                    ui.ctx().request_repaint();
                }
                if let Some((_, _, started)) = &self.pending {
                    ui.ctx().request_repaint_after(
                        Duration::from_secs(25).saturating_sub(started.elapsed()),
                    );
                }
                action
            },
        )
        .inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::{AccountId, Scope, forum_history::Row};
    fn target() -> Target {
        Target {
            scope: Scope {
                account: AccountId(1),
                generation: 3,
            },
            peer: PeerId(-1_000_000_000_073),
            topic: 5,
        }
    }
    fn result() -> Page {
        Page {
            rows: vec![Row {
                id: 20,
                date: 123,
                outgoing: false,
                text: "Synthetic topic text".into(),
            }],
            omitted: 0,
            next: Some(20),
        }
    }
    #[test]
    fn choosing_topic_does_not_fetch_and_explicit_close_revokes_ticket() {
        let mut panel = HistoryPanel::default();
        let ctx = egui::Context::default();
        let t = target();
        ctx.run_ui(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |ui| {
                assert!(panel.show(ui, Some(t)).is_none());
            },
        )
        .drop_without_applying_deltas();
        let a = panel.begin(t).unwrap();
        assert!(a.ticket.strong_count() > 0);
        assert!(panel.finish(Some(t), a.key, Some(result())));
        assert_eq!(panel.pager.rows().len(), 1);
        assert!(a.ticket.upgrade().is_none());
        let b = panel.more().unwrap();
        panel.close();
        assert!(panel.pager.rows().is_empty());
        assert!(b.ticket.upgrade().is_none());
        assert!(!panel.finish(Some(t), b.key, Some(result())));
    }
    #[test]
    fn focus_batch_close_escape_or_target_change_revokes_visible_text_and_late_rpc() {
        for reason in 0..5 {
            let mut panel = HistoryPanel::default();
            let ctx = egui::Context::default();
            let t = target();
            let a = panel.begin(t).unwrap();
            panel.finish(Some(t), a.key, Some(result()));
            let pending = panel.more().unwrap();
            let mut raw = egui::RawInput {
                focused: true,
                ..Default::default()
            };
            let mut current = Some(t);
            match reason {
                0 => raw.events.extend([
                    egui::Event::WindowFocused(false),
                    egui::Event::WindowFocused(true),
                ]),
                1 => raw
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .events
                    .push(egui::ViewportEvent::Close),
                2 => raw.events.push(egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }),
                3 => {
                    current = Some(Target {
                        topic: t.topic + 1,
                        ..t
                    })
                }
                _ => current = None,
            }
            ctx.run_ui(raw, |ui| {
                assert!(panel.show(ui, current).is_none());
            })
            .drop_without_applying_deltas();
            assert!(panel.pager.rows().is_empty());
            assert!(pending.ticket.upgrade().is_none());
            assert!(!panel.finish(Some(t), pending.key, Some(result())));
        }
    }
}
