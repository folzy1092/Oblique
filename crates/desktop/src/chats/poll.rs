// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit ordinary poll and classic quiz dialog. No automatic vote/retry or voter identities.
use super::{active_window, may_copy, question::meant, shot};
use crate::model::Model;
use eframe::egui;
use oblique_telegram::{Auth, Command, Failure, MessageId, PeerId, PollView, Scope, TextKind};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static REQUEST: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Panel {
    scope: Scope,
    owner: i64,
    peer: PeerId,
    id: MessageId,
    ticket: Arc<()>,
    pending: Option<u64>,
    /// The last request was a vote.
    voting: bool,
    view: Option<PollView>,
    selection: Vec<usize>,
    stale: bool,
    error: Option<&'static str>,
}

impl Panel {
    fn current(&self, m: &Model) -> bool {
        self.scope == m.scope
            && m.auth == Auth::Authorized
            && self.owner > 0
            && m.owner_peer() == Some(PeerId(self.owner))
            && !m.sync_delayed
            && m.held.is_none()
            && (m.primary == Some(self.peer) || m.secondary == Some(self.peer))
            && may_copy(m, self.peer)
            && m.change.is_none()
            && m.guard.pending.is_none()
            && m.details.is_none()
            && m.save_document.is_none()
            && m.forward.is_none()
            && m.shot.is_none()
            && !m.split_pick
            && shot::loaded(m, self.peer, self.id)
                .is_some_and(|(_, row)| row.peer == self.peer && row.text_kind == TextKind::Poll)
    }
    fn request(&mut self, commands: &mut Vec<Command>, vote: bool) {
        if self.pending.is_some() {
            return;
        }
        let Ok(request) =
            REQUEST.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        else {
            self.error = Some("Опрос недоступен.");
            return;
        };
        let ticket = Arc::downgrade(&self.ticket);
        let command = if vote {
            let Some(view) = self.view.as_ref() else {
                return;
            };
            if self.stale
                || view.owner() != self.owner
                || !view.can_edit()
                || self.selection.is_empty() && !view.can_retract()
                || view.quiz() && self.selection.len() != 1
            {
                return;
            }
            Command::VotePoll {
                request,
                view: view.clone(),
                indices: self.selection.clone(),
                ticket,
            }
        } else {
            Command::OpenPoll {
                request,
                scope: self.scope,
                owner: self.owner,
                peer: self.peer,
                id: self.id,
                ticket,
            }
        };
        (self.pending, self.voting) = (Some(request), vote);
        self.error = None;
        commands.push(command);
    }
}

pub(crate) fn begin(m: &mut Model, peer: PeerId, id: MessageId) {
    if m.poll.is_some() || m.forward.is_some() || m.shot.is_some() {
        return;
    }
    if let Some(waits) = m.waits_for(peer, id) {
        return m.not_yet(waits);
    }
    let Some(owner) = m.owner_peer().filter(|peer| peer.0 > 0) else {
        return m.warn("Дождитесь подтверждения текущего аккаунта.");
    };
    if m.sync_delayed {
        return m.warn("Откройте опрос после восстановления синхронизации.");
    }
    let mut panel = Panel {
        scope: m.scope,
        owner: owner.0,
        peer,
        id,
        ticket: Arc::new(()),
        pending: None,
        voting: false,
        view: None,
        selection: vec![],
        stale: false,
        error: None,
    };
    if !panel.current(m) {
        return;
    }
    #[cfg(feature = "lab")]
    if m.offline_fixture {
        return;
    }
    panel.request(&mut m.commands, false);
    m.poll = Some(panel);
}

fn retire(m: &mut Model) -> Option<Panel> {
    let old = m.poll.take()?;
    let ticket = Arc::downgrade(&old.ticket);
    m.commands.retain(|cmd| match cmd {
        Command::OpenPoll {
            ticket: pending, ..
        }
        | Command::VotePoll {
            ticket: pending, ..
        } => !pending.ptr_eq(&ticket),
        _ => true,
    });
    Some(old)
}

pub(crate) fn cancel(m: &mut Model) {
    let _ = retire(m);
}

pub(crate) const VOTE_UNKNOWN: &str =
    "Голос в опросе не подтверждён. Откройте опрос ещё раз и проверьте его.";
const CLOSED: &str = "Опрос закрыт: нет соединения. Откройте его ещё раз.";

/// The connection is being repaired, and a vote on its way has no answer.
/// Returns what the person has to know about it.
pub(crate) fn interrupt(m: &mut Model) -> Option<&'static str> {
    let poll = retire(m)?;
    Some(if poll.voting && poll.pending.is_some() {
        VOTE_UNKNOWN
    } else {
        CLOSED
    })
}

pub(crate) fn revoke(m: &mut Model) {
    if m.poll.as_ref().is_some_and(|p| !p.current(m)) {
        cancel(m);
    }
}
/// A reset replaces the authoritative history interval. Drop our weak
/// capability and only our affected queued commands before requesting history.
pub(crate) fn history_reset(m: &mut Model, peer: Option<PeerId>) {
    let affected = |p| peer.is_none_or(|target| target == p);
    if m.poll.as_ref().is_some_and(|p| affected(p.peer)) {
        cancel(m);
    }
    m.commands.retain(|c| match c {
        Command::OpenPoll { peer, .. } => !affected(*peer),
        Command::VotePoll { view, .. } => !affected(view.peer()),
        _ => true,
    });
}

pub(crate) fn changed(m: &mut Model, poll: i64) {
    if let Some(p) = m.poll.as_mut()
        && p.view.as_ref().is_some_and(|v| v.poll_id() == poll)
    {
        // Independent updates never confirm or terminally release a vote.
        p.stale = true;
        p.selection.clear();
    }
}
pub(crate) fn row_changed(m: &mut Model, peer: PeerId, id: MessageId) {
    if m.poll
        .as_ref()
        .is_some_and(|p| p.peer == peer && p.id == id)
    {
        cancel(m);
    }
}
pub(crate) fn finished(m: &mut Model, request: u64, result: Result<PollView, Failure>) {
    revoke(m);
    let Some(p) = m.poll.as_ref() else { return };
    if p.pending != Some(request) {
        return;
    }
    if result.as_ref().is_ok_and(|v| {
        v.owner() != p.owner || v.scope() != p.scope || v.peer() != p.peer || v.message() != p.id
    }) {
        // A receipt for another owner/row cannot keep the old lease alive
        // or refresh on behalf of this user's now-invalid displayed poll.
        cancel(m);
        return;
    }
    let p = m.poll.as_mut().unwrap();
    p.pending = None;
    match result {
        Ok(v) => {
            p.selection = v.chosen().unwrap_or(&[]).to_vec();
            p.view = Some(v);
            p.stale = false;
            p.error = None;
        }
        Err(_) => {
            p.stale = true;
            p.view = None;
            p.selection.clear();
            p.error = Some(
                "Не удалось подтвердить состояние. Обновите опрос; повторной отправки автоматически не будет.",
            );
        }
    }
}

fn option_text(
    label: &str,
    voters: Option<i32>,
    index: usize,
    confirmed: Option<&[usize]>,
    correct: Option<usize>,
) -> String {
    let mut text = match voters {
        Some(n) => format!("{label} · {n}"),
        None => label.to_owned(),
    };
    if let Some(correct) = correct {
        if correct == index {
            text.push_str(" · Правильный ответ");
        } else if confirmed.is_some_and(|choice| choice.contains(&index)) {
            text.push_str(" · Твой ответ неверный");
        }
    }
    text
}

pub(super) fn show(
    ctx: &egui::Context,
    m: &mut Model,
    split: bool,
    streamer: crate::streamer::Streamer,
) {
    revoke(m);
    let Some(panel) = m.poll.as_ref() else { return };
    // The mode may have been turned on while the poll was open or loading.
    let group = m.dialog(panel.peer).and_then(|d| d.group.as_deref());
    if streamer.elsewhere(panel.peer, group).text
        || !ctx.input(active_window)
        || (!split && m.secondary == Some(panel.peer))
        || ctx.input(|i| i.key_pressed(egui::Key::Escape))
    {
        cancel(m);
        return;
    }
    let mut panel = m.poll.take().unwrap();
    let mut close = false;
    let mut action = None;
    let dialog = egui::Modal::new(egui::Id::unique((
        "ordinary-poll",
        panel.scope,
        panel.peer,
        panel.id.0,
    )))
    .show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 70.).clamp(240., 460.));
        ui.heading(if panel.view.as_ref().is_some_and(PollView::quiz) {
            "Викторина"
        } else {
            "Опрос"
        });
        if let Some(error) = panel.error {
            ui.label(error);
        }
        if panel.stale {
            ui.label("Данные изменились. Обновите результаты.");
        } else if let Some(view) = &panel.view {
            ui.add(
                egui::Label::new(egui::RichText::new(view.question()).strong())
                    .wrap()
                    .selectable(false),
            );
            ui.weak(if view.public_votes() {
                "Голос виден участникам"
            } else {
                "Анонимный опрос"
            });
            if view.quiz() && view.can_edit() {
                ui.weak("В этой версии на вопрос можно ответить только один раз.");
            }
            if view.closed() {
                ui.weak("Опрос завершен");
            }
            if view.uncertain() {
                ui.weak("Предыдущий голос не подтвержден. Повторная отправка заблокирована.");
            }
            if view.chosen().is_none() {
                ui.weak("Твой голос пока неизвестен.");
            }
            if let Some(total) = view.total() {
                ui.weak(format!("Голосов: {total}"));
            }
            let enabled = view.can_edit() && panel.pending.is_none();
            egui::ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 250.).clamp(80., 350.))
                .show(ui, |ui| {
                    for (i, (label, voters)) in view.choices().enumerate() {
                        let chosen = panel.selection.contains(&i);
                        let text =
                            option_text(label, voters, i, view.chosen(), view.correct_option());
                        if ui
                            .add_enabled(enabled, egui::Button::selectable(chosen, text))
                            .clicked()
                        {
                            if chosen {
                                panel.selection.retain(|v| *v != i);
                            } else if view.multiple() {
                                panel.selection.push(i);
                                panel.selection.sort_unstable();
                            } else {
                                panel.selection = vec![i];
                            }
                        }
                    }
                });
            if let Some(explanation) = view.explanation() {
                ui.add(egui::Label::new(explanation).wrap().selectable(false));
            }
            let different = view.chosen().is_some_and(|v| v != panel.selection);
            let ready = enabled && different && !panel.selection.is_empty();
            let verb = if view.quiz() {
                "Ответить"
            } else {
                "Голосовать"
            };
            if meant(&ui.add_enabled(ready, egui::Button::new(verb))) {
                action = Some(true);
            }
            if view.can_retract()
                && meant(&ui.add_enabled(enabled, egui::Button::new("Отозвать голос")))
            {
                panel.selection.clear();
                action = Some(true);
            }
        }
        if panel.pending.is_some() {
            ui.spinner();
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(panel.pending.is_none(), egui::Button::new("Обновить"))
                .clicked()
            {
                action = Some(false);
            }
            if ui.button("Закрыть").clicked() {
                close = true;
            }
        });
    });
    if close || dialog.should_close() {
        return;
    }
    if let Some(vote) = action {
        panel.request(&mut m.commands, vote);
    }
    m.poll = Some(panel);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::fixture;
    use oblique_telegram::{AccountId, Event};

    fn model() -> Model {
        let mut m = Model::new(Scope {
            account: AccountId(2),
            generation: 3,
        });
        fixture::load(&mut m, 3, 10);
        m.ingest(m.scope, Event::Owner(PeerId(5)));
        #[cfg(feature = "lab")]
        {
            m.offline_fixture = false;
        }
        let row = &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows[5];
        row.text_kind = TextKind::Poll;
        row.text = "Опрос · Открыть".into();
        m
    }

    #[test]
    fn quiz_labels_never_infer_wrong_or_correct_answers_from_local_selection() {
        assert_eq!(option_text("A", None, 0, Some(&[0]), None), "A");
        assert_eq!(
            option_text("A", None, 0, Some(&[0]), Some(1)),
            "A · Твой ответ неверный"
        );
        assert_eq!(
            option_text("B", Some(3), 1, Some(&[0]), Some(1)),
            "B · 3 · Правильный ответ"
        );
        assert_eq!(option_text("C", None, 2, Some(&[0]), Some(1)), "C");
    }

    #[test]
    fn exact_current_row_opens_once_and_stale_scope_cannot_complete() {
        let mut m = model();
        begin(&mut m, PeerId(1), MessageId(6));
        begin(&mut m, PeerId(1), MessageId(6));
        assert_eq!(m.commands.len(), 1);
        let Some(Command::OpenPoll {
            request,
            ref ticket,
            scope,
            owner,
            peer,
            id,
        }) = m.commands.pop()
        else {
            panic!()
        };
        assert_eq!(
            (scope, owner, peer, id),
            (m.scope, 5, PeerId(1), MessageId(6))
        );
        assert_eq!(ticket.strong_count(), 1);
        let stale = Scope {
            generation: 4,
            ..m.scope
        };
        m.ingest(
            stale,
            Event::PollViewed {
                request,
                result: Err(Failure::Denied),
            },
        );
        assert!(m.poll.as_ref().is_some_and(|p| p.pending == Some(request)));
        m.scope = stale;
        revoke(&mut m);
        assert!(m.poll.is_none());
        assert_eq!(ticket.strong_count(), 0);
    }

    #[cfg(feature = "lab")]
    #[test]
    fn a_break_closes_the_poll_and_says_whether_a_vote_is_in_doubt() {
        for voting in [false, true] {
            let mut m = model();
            begin(&mut m, PeerId(1), MessageId(6));
            m.poll.as_mut().unwrap().voting = voting;
            m.hold();
            let told = if voting { VOTE_UNKNOWN } else { CLOSED };
            assert!(m.poll.is_none() && m.notice.as_deref() == Some(told));
        }
    }

    #[test]
    fn edit_or_disconnect_releases_only_ui_ticket_and_no_automatic_vote() {
        for case in 0..2 {
            let mut m = model();
            begin(&mut m, PeerId(1), MessageId(6));
            let Some(Command::OpenPoll { ref ticket, .. }) = m.commands.pop() else {
                panic!()
            };
            if case == 0 {
                row_changed(&mut m, PeerId(1), MessageId(6));
            } else {
                m.ingest(m.scope, Event::Auth(Auth::Offline));
            }
            assert!(m.poll.is_none());
            assert_eq!(ticket.strong_count(), 0);
            assert!(
                m.commands
                    .iter()
                    .all(|c| !matches!(c, Command::VotePoll { .. }))
            );
        }
    }

    #[test]
    fn history_reset_drops_affected_modal_and_queued_poll_not_the_other_peer() {
        let mut m = model();
        begin(&mut m, PeerId(1), MessageId(6));
        let Some(Command::OpenPoll {
            request, ticket, ..
        }) = m.commands.first()
        else {
            panic!("poll open was not queued");
        };
        let request = *request;
        let ticket = ticket.clone();
        let scope = m.scope;
        m.ingest(
            scope,
            Event::HistoryReset {
                peer: Some(PeerId(2)),
            },
        );
        assert!(m.poll.is_some());
        assert_eq!(ticket.strong_count(), 1);
        assert!(
            m.commands
                .iter()
                .any(|c| matches!(c, Command::OpenPoll { request: r, .. } if *r == request))
        );
        m.ingest(
            scope,
            Event::HistoryReset {
                peer: Some(PeerId(1)),
            },
        );
        assert!(m.poll.is_none());
        assert_eq!(ticket.strong_count(), 0);
        assert!(
            !m.commands
                .iter()
                .any(|c| matches!(c, Command::OpenPoll { .. } | Command::VotePoll { .. }))
        );
        // A late response cannot resurrect the invalidated dialog.
        m.ingest(
            scope,
            Event::PollViewed {
                request,
                result: Err(Failure::Stale),
            },
        );
        assert!(m.poll.is_none());
    }

    #[test]
    fn only_a_current_known_owner_can_queue_poll_open() {
        let mut m = model();
        m.ingest(m.scope, Event::Owner(PeerId(0)));
        begin(&mut m, PeerId(1), MessageId(6));
        assert!(m.poll.is_none());
        assert!(
            !m.commands
                .iter()
                .any(|c| matches!(c, Command::OpenPoll { .. }))
        );
        m.ingest(m.scope, Event::Owner(PeerId(5)));
        m.ingest(m.scope, Event::SyncDelayed(true));
        begin(&mut m, PeerId(1), MessageId(6));
        assert!(m.poll.is_none());
        m.ingest(m.scope, Event::SyncDelayed(false));
        begin(&mut m, PeerId(1), MessageId(6));
        assert!(m.poll.is_some());
        assert!(matches!(
            m.commands.pop(),
            Some(Command::OpenPoll { owner: 5, .. })
        ));
    }

    #[cfg(feature = "lab")]
    fn solved(m: &Model, owner: i64) -> PollView {
        let view = PollView::lab_solved_quiz(m.scope, owner, PeerId(1), MessageId(6));
        assert!(!view.can_edit() && !view.can_retract());
        view
    }

    #[cfg(feature = "lab")]
    fn paint(m: &mut Model, ctx: &egui::Context) -> String {
        fn collect(shape: &egui::epaint::Shape, painted: &mut String) {
            match shape {
                egui::epaint::Shape::Text(t) => {
                    painted.push_str(t.galley.text());
                    painted.push('\n');
                }
                egui::epaint::Shape::Vec(items) => {
                    for shape in items {
                        collect(shape, painted);
                    }
                }
                _ => (),
            }
        }
        let mut painted = String::new();
        // Let the native modal settle and inspect actual text shapes, not a
        // separately fabricated projection that might survive revocation.
        for _ in 0..3 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(700., 500.),
                    )),
                    ..Default::default()
                },
                |ui| show(ui.ctx(), m, false, crate::streamer::Streamer::from(0)),
            );
            for shape in &out.shapes {
                collect(&shape.shape, &mut painted);
            }
            out.textures_delta.clear();
        }
        painted
    }

    #[cfg(feature = "lab")]
    #[test]
    fn solved_quiz_is_erased_on_owner_or_order_loss_and_never_resurrected_by_late_result() {
        for owner_changed in [false, true] {
            let mut m = model();
            let ctx = egui::Context::default();
            let scope = m.scope;
            begin(&mut m, PeerId(1), MessageId(6));
            let Some(Command::OpenPoll { request, .. }) = m.commands.pop() else {
                panic!("initial open")
            };
            let view = solved(&m, 5);
            m.ingest(
                scope,
                Event::PollViewed {
                    request,
                    result: Ok(view),
                },
            );
            let before = paint(&mut m, &ctx);
            assert!(
                before.contains("Синтетическое объяснение") && before.contains("Правильный ответ"),
                "{before}"
            );

            // While the displayed answer is open, a refresh has been queued.
            let (panel, commands) = (&mut m.poll, &mut m.commands);
            panel.as_mut().unwrap().request(commands, false);
            let Some(Command::OpenPoll {
                request: old_request,
                ticket,
                ..
            }) = m.commands.last()
            else {
                panic!("refresh")
            };
            let (old_request, ticket) = (*old_request, ticket.clone());
            assert_eq!(ticket.strong_count(), 1);
            let old = solved(&m, 5);
            if owner_changed {
                m.ingest(scope, Event::Owner(PeerId(9)));
            } else {
                m.ingest(scope, Event::SyncDelayed(true));
            }
            // Ingest itself retires the modal and queued capability, before
            // any later event in the same frame can show the old solution.
            assert!(m.poll.is_none() && ticket.strong_count() == 0);
            assert!(!m.commands.iter().any(
                |c| matches!(c, Command::OpenPoll { request, .. } if *request == old_request)
            ));
            let after = paint(&mut m, &ctx);
            assert!(
                !after.contains("Синтетическое объяснение") && !after.contains("Правильный ответ")
            );
            if !owner_changed {
                m.ingest(scope, Event::SyncDelayed(false));
            }
            begin(&mut m, PeerId(1), MessageId(6));
            let Some(Command::OpenPoll {
                request: fresh,
                owner,
                ..
            }) = m.commands.pop()
            else {
                panic!("fresh open")
            };
            assert_eq!(owner, if owner_changed { 9 } else { 5 });
            assert_ne!(fresh, old_request);
            m.ingest(
                scope,
                Event::PollViewed {
                    request: old_request,
                    result: Ok(old),
                },
            );
            assert!(
                m.poll
                    .as_ref()
                    .is_some_and(|p| p.pending == Some(fresh) && p.view.is_none())
            );
            assert!(!paint(&mut m, &ctx).contains("Синтетическое объяснение"));

            let current = solved(&m, owner);
            m.ingest(
                scope,
                Event::PollViewed {
                    request: fresh,
                    result: Ok(current),
                },
            );
            assert!(paint(&mut m, &ctx).contains("Синтетическое объяснение"));
        }
    }

    #[cfg(feature = "lab")]
    #[test]
    fn even_a_matching_request_number_cannot_admit_another_owners_solution() {
        let mut m = model();
        begin(&mut m, PeerId(1), MessageId(6));
        let Some(Command::OpenPoll {
            request,
            ref ticket,
            ..
        }) = m.commands.pop()
        else {
            panic!("open")
        };
        let wrong = solved(&m, 9);
        m.ingest(
            m.scope,
            Event::PollViewed {
                request,
                result: Ok(wrong),
            },
        );
        assert!(m.poll.is_none() && ticket.strong_count() == 0);
    }
}
