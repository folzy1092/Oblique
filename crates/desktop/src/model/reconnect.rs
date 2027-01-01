// SPDX-License-Identifier: GPL-3.0-or-later
//! Send choices belong to a draft in this account generation. Neither these
//! choices nor a confirmation are part of the persisted view.
use super::{Auth, HashMap, MessageId, Model, PeerId, SendOptions, answered::Original};
use std::collections::HashSet;

#[derive(Default)]
pub(crate) struct Reconnect {
    suspended: HashMap<PeerId, (SendOptions, Option<MessageId>)>,
    review: HashMap<PeerId, Review>,
    // A temporary composition can use the current choices, but it cannot
    // approve a change to the saved draft hidden underneath it.
    covered: HashSet<PeerId>,
    // A rejection can restore the first draft's choices while the editor
    // still displays unrelated, temporary text. That overlay needs consent.
    restored_under_edit: HashSet<PeerId>,
}

#[derive(Clone, Copy)]
enum Review {
    Reply,
    Options,
}

impl Reconnect {
    pub(super) fn take_review(&mut self, peer: PeerId) -> bool {
        self.restored_under_edit.remove(&peer);
        self.review.remove(&peer).is_some()
    }

    pub(super) fn require_reply(&mut self, peer: PeerId) {
        self.review.entry(peer).or_insert(Review::Reply);
    }

    pub(super) fn require_options(&mut self, peer: PeerId) {
        self.review.insert(peer, Review::Options);
    }

    pub(super) fn review_temporary_edit(&mut self, peer: PeerId) {
        self.restored_under_edit.insert(peer);
    }
}

impl Model {
    pub(super) fn cover_choices(&mut self, peer: PeerId) {
        if self.guard.transient(peer) && self.drafts.contains_key(&peer.0) {
            self.reconnect.covered.insert(peer);
        }
    }

    pub(crate) fn replaced_covered_draft(&mut self, peer: PeerId) {
        self.reconnect.covered.remove(&peer);
        self.reconnect.restored_under_edit.remove(&peer);
    }

    fn current_review(&self, peer: PeerId) -> Option<Review> {
        if self.guard.transient(peer) && self.reconnect.restored_under_edit.contains(&peer)
            || !self.guard.transient(peer) && self.reconnect.covered.contains(&peer)
        {
            Some(Review::Options)
        } else {
            self.reconnect.review.get(&peer).copied()
        }
    }

    pub(crate) fn draft_review(&self, peer: PeerId) -> Option<(&'static str, &'static str)> {
        if self.resume.view.second(peer).is_some() {
            return None;
        }
        match self.current_review(peer)? {
            Review::Reply
                if self.replies.contains_key(&peer)
                    || self.text_selection.has_current_quote(self, peer) =>
            {
                None
            }
            Review::Reply => Some(("Ответ не выбран", "Продолжить без ответа")),
            Review::Options => Some(("Проверьте параметры отправки", "Проверено")),
        }
    }

    // Review is a separate action. A user must still initiate a new send.
    pub(crate) fn accept_draft_review(&mut self, peer: PeerId) {
        if self.draft_review(peer).is_some() {
            self.reconnect.restored_under_edit.remove(&peer);
            if self.guard.transient(peer) {
                self.cover_choices(peer);
            } else {
                self.reconnect.covered.remove(&peer);
            }
            self.reconnect.review.remove(&peer);
            if self.replies.contains_key(&peer) {
                self.reconnect.require_reply(peer);
            }
        }
    }

    pub(super) fn suspend_choices(&mut self, next: Auth) {
        // Repeated offline notifications must not replace the first snapshot
        // with the empty login screen. Consumed drafts were settled first.
        if self.shows_chats() {
            self.reconnect.restored_under_edit.clear();
            for peer in self.reconnect.covered.drain() {
                self.reconnect.review.insert(peer, Review::Options);
            }
            self.reconnect
                .review
                .retain(|p, _| self.drafts.get(&p.0).is_some_and(|s| !s.is_empty()));
            for (&id, text) in &self.drafts {
                if text.is_empty() {
                    continue;
                }
                let peer = PeerId(id);
                // A volatile edit can hide a different, safe draft. Never
                // copy its send choices onto the text that will reappear.
                if self.guard.transient(peer) {
                    self.reconnect.review.insert(peer, Review::Options);
                    continue;
                }
                let (options, reply) = if self.awaiting_submission(peer) {
                    let submitted = &self.send_requested[&peer];
                    if submitted.was_reply {
                        self.reconnect.require_reply(peer);
                    }
                    (submitted.options, submitted.reply)
                } else {
                    (self.send_options(peer), self.replies.get(&peer).copied())
                };
                if reply.is_some() {
                    self.reconnect.require_reply(peer);
                }
                if options != SendOptions::default() || reply.is_some() {
                    self.reconnect.suspended.insert(peer, (options, reply));
                }
            }
        }
        // A fresh login must not inherit reply targets or scheduling choices.
        if next != Auth::Offline {
            for (peer, _) in self.reconnect.suspended.drain() {
                self.reconnect.review.insert(peer, Review::Options);
            }
        }
    }

    /// The model is about to be replaced, and its account opens again later.
    /// The drafts are saved, their choices are only in memory.
    pub(crate) fn keep_choices(&mut self) -> Option<Reconnect> {
        self.suspend_choices(Auth::Offline);
        let kept = std::mem::take(&mut self.reconnect);
        (!kept.suspended.is_empty() || !kept.review.is_empty()).then_some(kept)
    }

    /// They come back as after a lost connection, with the same reviews.
    pub(crate) fn recall_choices(&mut self, choices: Reconnect) {
        self.reconnect = choices;
    }

    pub(super) fn restore_choices(&mut self) {
        for (peer, (options, reply)) in std::mem::take(&mut self.reconnect.suspended) {
            if options != SendOptions::default() {
                self.send_options.insert(peer, options);
            }
            if let Some(id) = reply {
                self.replies.insert(peer, id);
            }
        }
    }

    // Re-check the current authorized history even if a paste warning was
    // already open. Missing replies can be deleted, stale or not loaded yet.
    pub(super) fn check_restored_send(&mut self, peer: PeerId) -> bool {
        let Some(review) = self.current_review(peer) else {
            return true;
        };
        let warning = match review {
            Review::Options => "Проверьте параметры черновика и подтвердите выбор.",
            Review::Reply => {
                if self.text_selection.has_current_quote(self, peer) {
                    return true;
                }
                if let Some(id) = self.replies.get(&peer) {
                    // Whatever the strip above the field can show, once this
                    // connection has told it.
                    match self.timelines.get(&peer).map(|t| t.told_original(*id)) {
                        Some(Original::Found(_)) => return true,
                        Some(Original::Gone(_)) => {
                            "Исходное сообщение удалено. Выберите другой ответ или отмените ответ."
                        }
                        _ => "Исходное сообщение ещё загружается. Подождите или отмените ответ.",
                    }
                } else {
                    "Исходное сообщение не выбрано. Укажите его или нажмите «Продолжить без ответа»."
                }
            }
        };
        self.warn(warning);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::fixture;
    use eframe::egui::{self, Context};
    use oblique_telegram::{AccountId, Command, Event, Failure, Scope};
    const A: PeerId = PeerId(1);
    const B: PeerId = PeerId(2);

    fn composed() -> (Model, SendOptions) {
        let mut m = Model::new(Scope {
            account: AccountId(2),
            generation: 3,
        });
        fixture::load(&mut m, 3, 5);
        let options = SendOptions {
            silent: true,
            no_webpage: true,
            schedule_date: Some(
                (jiff::Timestamp::now().as_second() + 86_400)
                    .try_into()
                    .unwrap(),
            ),
        };
        m.update_composer(&Context::default(), A, "С днём рождения!".into());
        m.set_send_options(A, options);
        m.replies.insert(A, MessageId(3));
        m.commands.clear();
        (m, options)
    }

    fn reconnect(m: &mut Model, fresh_login: bool, with_target: bool) {
        let dialogs = m.dialogs.clone();
        let mut messages: Vec<_> = m.timelines[&A].rows.iter().cloned().collect();
        if !with_target {
            messages.retain(|row| row.id != MessageId(3));
        }
        m.ingest(m.scope, Event::Auth(Auth::Offline));
        assert!(m.replies.is_empty() && m.send_options.is_empty() && m.composer(A).is_empty());
        m.ingest(m.scope, Event::Failed(Failure::Offline));
        m.ingest(m.scope, Event::Auth(Auth::Offline));
        if fresh_login {
            m.ingest(m.scope, Event::Auth(Auth::Login));
        }
        m.ingest(m.scope, Event::Auth(Auth::Authorized));
        m.ingest(
            m.scope,
            Event::Dialogs {
                archived: false,
                dialogs,
                more: false,
            },
        );
        assert!(
            m.commands
                .iter()
                .all(|c| matches!(c, Command::History { .. } | Command::Dialogs { .. }))
        );
        m.commands.clear();
        fixture::history(m, A, None, messages);
    }

    #[test]
    fn scheduled_reply_survives_repeated_disconnects_before_and_during_submission() {
        for submitting in [false, true] {
            let (mut m, options) = composed();
            if submitting {
                m.request_send(A);
            }
            reconnect(&mut m, false, true);
            reconnect(&mut m, false, true);
            m.request_send(A);
            assert!(
                matches!(m.commands.as_slice(), [Command::Send {options:o,reply_to:Some(MessageId(3)),text,..}] if *o==options && text=="С днём рождения!")
            );
        }
    }

    #[test]
    fn a_new_draft_does_not_inherit_the_previous_submission() {
        let (mut m, _) = composed();
        m.request_send(A);
        m.update_composer(&Context::default(), A, "Следующее".into());
        let next = SendOptions {
            silent: true,
            ..Default::default()
        };
        m.set_send_options(A, next);
        reconnect(&mut m, false, true);
        m.request_send(A);
        assert!(m.commands.is_empty());
        assert_eq!(m.draft_pair(A), Some(("С днём рождения!", "Следующее")));
        m.keep_next_draft(A);
        m.confirm_saved_pairs();
        m.request_send(A);
        assert!(
            matches!(m.commands.as_slice(), [Command::Send { options, reply_to:None, text,.. }] if *options==next && text=="Следующее")
        );
    }

    #[test]
    fn expired_date_is_not_dropped_until_the_user_changes_it() {
        let (mut m, mut options) = composed();
        options.schedule_date = Some(1);
        m.set_send_options(A, options);
        reconnect(&mut m, false, true);
        m.request_send(A);
        m.send_silently(A);
        assert!(m.commands.is_empty());
        assert_eq!(
            m.notice.as_deref(),
            Some(crate::errors::network(Failure::Schedule).as_str())
        );
        assert_eq!(m.send_options(A), options);
        options.schedule_date = None;
        m.set_send_options(A, options);
        m.request_send(A);
        assert!(
            matches!(m.commands.as_slice(),[Command::Send {options:o,reply_to:Some(MessageId(3)),..}] if *o==options)
        );
    }

    #[test]
    fn a_missing_reply_never_falls_back_to_an_ordinary_send() {
        for deleted in [false, true] {
            let (mut m, options) = composed();
            reconnect(&mut m, false, deleted);
            if deleted {
                m.ingest(
                    m.scope,
                    Event::Deleted {
                        peer: Some(A),
                        ids: vec![MessageId(3)],
                    },
                );
            }
            m.request_send(A);
            m.send_silently(A);
            assert!(
                m.commands.is_empty()
                    && m.notice.as_deref().unwrap().contains("Исходное сообщение")
            );
            m.update_composer(&Context::default(), A, "Ещё".into());
            m.request_send(A);
            assert!(m.commands.is_empty());
            m.replies.insert(A, MessageId(2));
            m.request_send(A);
            assert!(
                matches!(m.commands.as_slice(), [Command::Send {options:o,reply_to:Some(MessageId(2)),..}] if *o==options)
            );
        }
    }

    #[test]
    fn explicit_cancel_or_acknowledgement_is_separate_from_sending() {
        for deleted in [false, true] {
            let (mut m, options) = composed();
            reconnect(&mut m, false, false);
            if deleted {
                m.ingest(
                    m.scope,
                    Event::Deleted {
                        peer: Some(A),
                        ids: vec![MessageId(3)],
                    },
                );
                assert!(m.draft_review(A).is_some());
                m.accept_draft_review(A);
            } else {
                m.accept_draft_review(A);
                m.request_send(A);
                assert!(m.commands.is_empty());
                m.replies.remove(&A);
                assert!(m.draft_review(A).is_some());
                m.accept_draft_review(A);
            }
            assert!(m.commands.is_empty() && m.draft_review(A).is_none());
            m.request_send(A);
            assert!(
                matches!(m.commands.as_slice(), [Command::Send {options:o, reply_to:None,..}] if *o==options)
            );
        }
    }

    #[test]
    fn narrow_window_review_click_keeps_the_draft_until_a_separate_send() {
        for login in [false, true] {
            let (mut m, options) = composed();
            reconnect(&mut m, login, true);
            if !login {
                m.ingest(
                    m.scope,
                    Event::Deleted {
                        peer: Some(A),
                        ids: vec![MessageId(3)],
                    },
                );
            }
            let ctx = Context::default();
            let button = if login {
                "Проверено"
            } else {
                "Продолжить без ответа"
            };
            let mut draw = |events| {
                let out = ctx.run_ui(
                    egui::RawInput {
                        focused: true,
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(420., 480.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        let mut settings = crate::profile::Settings::default();
                        let p = settings.theme.palette(false);
                        p.apply(ui);
                        crate::chats::render(ui, &mut m, &mut settings, p, &mut Default::default());
                    },
                );
                let pos = out.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t)
                        if t.galley.text() == button
                            && s.clip_rect.contains_rect(t.visual_bounding_rect()) =>
                    {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                });
                out.drop_without_applying_deltas();
                pos
            };
            for _ in 0..3 {
                draw(vec![]);
            }
            let pos = draw(vec![]).expect("visible review button");
            let click = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            draw(vec![egui::Event::PointerMoved(pos), click(true)]);
            draw(vec![click(false)]);
            assert!(draw(vec![]).is_none());
            assert!(m.commands.is_empty() && m.draft_review(A).is_none());
            assert_eq!(m.composer(A), "С днём рождения!");
            let expected = if login {
                SendOptions::default()
            } else {
                options
            };
            m.request_send(A);
            assert!(
                matches!(m.commands.as_slice(), [Command::Send {options:o,reply_to:None,..}] if *o==expected)
            );
        }
    }

    #[test]
    fn pre_stage_failure_does_not_remove_a_restored_reply_guard() {
        let (mut m, _) = composed();
        reconnect(&mut m, false, true);
        m.request_send(A);
        let failed = m
            .commands
            .pop()
            .unwrap()
            .failure_scope()
            .failed(Failure::Busy);
        m.ingest(
            m.scope,
            Event::Deleted {
                peer: Some(A),
                ids: vec![MessageId(3)],
            },
        );
        m.ingest(m.scope, failed);
        m.request_send(A);
        assert!(m.commands.is_empty() && m.draft_review(A).is_some());
    }

    #[test]
    fn a_gap_after_reconnect_requires_a_new_reply_even_after_another_disconnect() {
        let (mut m, _) = composed();
        reconnect(&mut m, false, true);
        m.ingest(m.scope, Event::HistoryReset { peer: Some(A) });
        assert!(!m.replies.contains_key(&A));
        reconnect(&mut m, false, false);
        m.request_send(A);
        assert!(m.commands.is_empty());
    }

    #[test]
    fn reviewing_temporary_text_never_confirms_the_hidden_draft() {
        let ctx = Context::default();
        let (mut m, _) = composed();
        reconnect(&mut m, true, true);
        for value in ["pin=0000", "pin=1111"] {
            m.update_composer(&ctx, A, value.into());
            m.accept_draft_review(A);
            m.guard.forget(A);
            assert_eq!(m.composer(A), "С днём рождения!");
            m.request_send(A);
            assert!(m.commands.is_empty() && m.draft_review(A).is_some());
        }
        reconnect(&mut m, false, true);
        m.request_send(A);
        assert!(m.commands.is_empty());
        m.accept_draft_review(A);
        assert!(m.commands.is_empty());
        m.request_send(A);
        assert!(matches!(
            m.commands.as_slice(),
            [Command::Send { reply_to: None, .. }]
        ));
    }

    #[test]
    fn sending_a_temporary_edit_cannot_consume_the_saved_drafts_choices() {
        for reply in [false, true] {
            for next in [None, Some("pin=1111"), Some("Следующее")] {
                let ctx = Context::default();
                let (mut m, mut options) = composed();
                options.no_webpage = false;
                m.set_send_options(A, options);
                if !reply {
                    m.replies.remove(&A);
                }
                reconnect(&mut m, false, true);
                m.update_composer(&ctx, A, "pin=0000".into());
                m.request_send(A);
                m.confirm_send();
                let Some(Command::Send {
                    request,
                    ref text,
                    options: submitted,
                    ..
                }) = m.commands.pop()
                else {
                    panic!()
                };
                assert_eq!(submitted, options);
                if let Some(value) = next {
                    m.update_composer(&ctx, A, value.into());
                }
                m.ingest(
                    m.scope,
                    Event::Pending {
                        reply_to: None,
                        peer: A,
                        request: Some(request),
                        text: text.clone(),
                        options,
                        random_id: 43,
                    },
                );
                if next == Some("Следующее") {
                    assert_eq!(m.composer(A), "Следующее");
                    assert!(m.draft_review(A).is_none());
                } else {
                    m.guard.forget(A);
                    assert_eq!(m.composer(A), "С днём рождения!");
                    m.request_send(A);
                    assert!(m.commands.is_empty() && m.draft_review(A).is_some());
                }
            }
        }
    }

    #[test]
    fn changing_only_the_hidden_drafts_schedule_requires_review_when_revealed() {
        let (mut m, _) = composed();
        m.replies.remove(&A);
        reconnect(&mut m, false, true);
        m.update_composer(&Context::default(), A, "pin=0000".into());
        m.set_send_options(A, SendOptions::default());
        m.guard.forget(A);
        m.request_send(A);
        assert!(m.commands.is_empty() && m.draft_review(A).is_some());
    }

    #[test]
    fn volatile_text_and_fresh_login_cannot_reuse_old_send_choices() {
        for login in [false, true] {
            let (mut m, _) = composed();
            if !login {
                m.update_composer(&Context::default(), A, "pin=0000".into());
                assert!(m.guard.transient(A));
            }
            reconnect(&mut m, login, true);
            assert_eq!(m.composer(A), "С днём рождения!");
            assert_eq!(m.send_options(A), SendOptions::default());
            assert!(!m.replies.contains_key(&A));
            m.request_send(A);
            assert!(m.commands.is_empty() && m.notice.as_deref().unwrap().contains("параметры"));
            m.open(B);
            m.update_composer(&Context::default(), B, "Другой чат".into());
            m.request_send(B);
            assert!(matches!(
                m.commands.last(),
                Some(Command::Send {
                    peer: B,
                    reply_to: None,
                    ..
                })
            ));
        }
    }
    #[test]
    fn current_explicit_quote_resolves_missing_reply_review_not_options() {
        let (mut m, peer, _) = crate::chats::text_selection::tests::staged_quote_model();
        m.reconnect.require_reply(peer);
        assert!(m.draft_review(peer).is_none());
        assert!(m.check_restored_send(peer));
        m.reconnect.require_options(peer);
        assert!(m.draft_review(peer).is_some());
        assert!(!m.check_restored_send(peer));
        m.reconnect.take_review(peer);
        m.reconnect.require_reply(peer);
        m.text_selection.revoke();
        assert!(m.draft_review(peer).is_some());
        assert!(!m.check_restored_send(peer));
    }
}
