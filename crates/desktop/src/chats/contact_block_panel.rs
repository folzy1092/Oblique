// SPDX-License-Identifier: GPL-3.0-or-later
use eframe::egui;
use oblique_telegram::{
    PeerId, Scope,
    contact_block::{Current, Standing},
};
use std::sync::{Arc, Weak};

/// Supplied only for the visible, focused, unlocked profile of an ordinary
/// direct person. An unresolved row, account switch, recovery, unrelated modal
/// or streamer mode must supply None before events, paint and command drain.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    pub scope: Scope,
    pub peer: PeerId,
    pub pane: u8,
    pub epoch: u64,
    pub row_revision: u64,
}

impl Target {
    fn valid(self) -> bool {
        (1..=100).contains(&self.scope.account.0)
            && self.scope.generation > 0
            && self.peer.0 > 0
            && self.pane < 2
            && self.row_revision > 0
    }

    pub(crate) fn current(self) -> Current {
        Current {
            scope: self.scope,
            peer: self.peer,
            revision: self.row_revision,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Witness {
    pub target: Target,
    pub lease: Weak<()>,
}

/// The worker retains the actual checked Observation across these two actions.
/// The UI cannot construct its own authorized observation or receipt.
pub(crate) enum Action {
    Inspect(Witness),
    Confirm {
        observed: Witness,
        desired: Standing,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Inspecting,
    Confirm(Standing),
    Sending(Standing),
    Verified(Standing),
    Changed,
    Unknown,
    Unavailable,
}

struct Open {
    target: Target,
    lease: Arc<()>,
    phase: Phase,
    armed: bool,
}

impl Open {
    fn witness(&self) -> Witness {
        Witness {
            target: self.target,
            lease: Arc::downgrade(&self.lease),
        }
    }
    fn matches(&self, witness: &Witness) -> bool {
        self.target == witness.target && witness.lease.ptr_eq(&Arc::downgrade(&self.lease))
    }
}

#[derive(Default)]
pub(crate) struct Panel {
    open: Option<Open>,
    fence: bool,
}

impl Panel {
    pub(crate) fn blocking(&self) -> bool {
        self.open.is_some() || self.fence
    }

    pub(crate) fn open(&mut self, clicked: Target, current: Option<Target>) -> Option<Action> {
        if self.blocking() || !clicked.valid() || current != Some(clicked) {
            return None;
        }
        let open = Open {
            target: clicked,
            lease: Arc::new(()),
            phase: Phase::Inspecting,
            armed: false,
        };
        let request = Action::Inspect(open.witness());
        self.open = Some(open);
        Some(request)
    }

    /// Drop the only strong lease, including on an intervening revoke followed
    /// by reopening the same peer within one worker event batch.
    pub(crate) fn sync(&mut self, current: Option<Target>) {
        if self
            .open
            .as_ref()
            .is_some_and(|p| Some(p.target) != current)
        {
            self.close();
        }
    }

    pub(crate) fn close(&mut self) {
        if self.open.take().is_some() {
            self.fence = true;
        }
    }

    /// An ordered hint is not authoritative. Reinspect explicitly; a matching
    /// write that may already have left is uncertain, not rolled back.
    pub(crate) fn invalidated(&mut self, scope: Scope, peer: PeerId) {
        if let Some(p) = self
            .open
            .as_mut()
            .filter(|p| p.target.scope == scope && p.target.peer == peer)
        {
            p.phase = if matches!(p.phase, Phase::Sending(_) | Phase::Unknown) {
                Phase::Unknown
            } else {
                Phase::Changed
            };
            p.lease = Arc::new(());
            p.armed = false;
        }
    }

    /// Check the immutable backend input before polling worker events, again
    /// before painting, and before dispatch. An earlier widget may have consumed
    /// mutable events; cancellation must still revoke the weak consent lease.
    pub(crate) fn sync_input(&mut self, ctx: &egui::Context, current: Option<Target>) -> bool {
        let focused_root = ctx.input(|i| {
            let raw = &i.raw;
            raw.viewport_id == egui::ViewportId::ROOT
                && raw.focused
                && i.focused
                && raw.viewports.get(&egui::ViewportId::ROOT).is_some_and(|v| {
                    v.focused != Some(false) && v.visible() != Some(false) && !v.close_requested()
                })
                && !raw.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::WindowFocused(false)
                            | egui::Event::Key {
                                key: egui::Key::Escape,
                                pressed: true,
                                ..
                            }
                    )
                })
        });
        if !focused_root {
            self.close();
            return false;
        }
        self.sync(current);
        true
    }

    pub(crate) fn admits(
        &mut self,
        ctx: &egui::Context,
        current: Option<Target>,
        action: &Action,
    ) -> bool {
        self.sync_input(ctx, current) && self.admit_current(current, action)
    }

    fn admit_current(&mut self, current: Option<Target>, action: &Action) -> bool {
        self.sync(current);
        self.open.as_ref().is_some_and(|p| match action {
            Action::Inspect(w) => p.matches(w) && p.phase == Phase::Inspecting,
            Action::Confirm { observed, desired } => {
                p.matches(observed) && p.phase == Phase::Sending(*desired)
            }
        })
    }

    pub(crate) fn observed(
        &mut self,
        current: Option<Target>,
        request: &Witness,
        value: Option<Standing>,
    ) {
        self.sync(current);
        if let Some(p) = self
            .open
            .as_mut()
            .filter(|p| p.matches(request) && p.phase == Phase::Inspecting)
        {
            p.phase = value.map_or(Phase::Unavailable, Phase::Confirm);
            p.armed = false;
        }
    }

    fn confirm(&mut self, current: Option<Target>) -> Option<Action> {
        self.sync(current);
        let p = self.open.as_mut()?;
        let Phase::Confirm(before) = p.phase else {
            return None;
        };
        if !p.armed {
            return None;
        }
        let desired = match before {
            Standing::Open => Standing::Blocked,
            Standing::Blocked => Standing::Open,
        };
        p.phase = Phase::Sending(desired);
        p.armed = false;
        Some(Action::Confirm {
            observed: p.witness(),
            desired,
        })
    }

    /// Only the worker's definitive result (accepted plus fresh readback), not
    /// a transport acknowledgement or an update hint, may populate `verified`.
    pub(crate) fn finished(
        &mut self,
        current: Option<Target>,
        request: &Witness,
        verified: Option<Standing>,
    ) {
        self.sync(current);
        if let Some(p) = self.open.as_mut().filter(|p| p.matches(request))
            && let Phase::Sending(wanted) = p.phase
        {
            p.phase = if verified == Some(wanted) {
                Phase::Verified(wanted)
            } else {
                Phase::Unknown
            };
            p.lease = Arc::new(());
        }
    }

    fn inspect_again(&mut self, current: Option<Target>) -> Option<Action> {
        self.sync(current);
        let p = self.open.as_mut()?;
        if !matches!(
            p.phase,
            Phase::Changed | Phase::Unavailable | Phase::Unknown | Phase::Verified(_)
        ) {
            return None;
        }
        p.lease = Arc::new(());
        p.phase = Phase::Inspecting;
        p.armed = false;
        Some(Action::Inspect(p.witness()))
    }

    /// Render over the profile. The parent suppresses background input for
    /// every frame where blocking() was true, even if show closes the modal.
    /// The display name is supplied by the current visible row, never retained.
    pub(crate) fn show(
        &mut self,
        ctx: &egui::Context,
        current: Option<(Target, &str)>,
    ) -> Option<Action> {
        let target = current.map(|(t, _)| t);
        if !self.sync_input(ctx, target) {
            return None;
        }
        let quiet = ctx.input(|i| {
            !i.pointer.any_down()
                && !i.key_down(egui::Key::Space)
                && !i.key_down(egui::Key::Enter)
                && !i.raw.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::PointerButton { .. } | egui::Event::Key { .. }
                    )
                })
        });
        let Some(p) = self.open.as_mut() else {
            if quiet {
                self.fence = false;
            }
            return None;
        };
        let phase = p.phase;
        let armed = p.armed;
        let t = p.target;
        let repeat = ctx.input(|i| {
            i.raw
                .events
                .iter()
                .any(|e| matches!(e, egui::Event::Key { repeat: true, .. }))
        });
        let dialog = egui::Modal::new(egui::Id::unique(("contact-block", t.scope, t.peer, t.pane)))
            .show(ctx, |ui| {
                let name = current.map(|(_, n)| n).unwrap_or_default();
                ui.heading(match phase {
                    Phase::Confirm(Standing::Open) => "Заблокировать пользователя?",
                    Phase::Confirm(Standing::Blocked) => "Разблокировать пользователя?",
                    _ => "Блокировка пользователя",
                });
                ui.label(name);
                ui.label(match phase {
                    Phase::Inspecting => "Проверяем состояние в Telegram…",
                    Phase::Confirm(_) => "История переписки не изменится.",
                    Phase::Sending(_) => "Ждем подтверждения от Telegram…",
                    Phase::Verified(Standing::Blocked) => "Пользователь заблокирован.",
                    Phase::Verified(Standing::Open) => "Пользователь разблокирован.",
                    Phase::Unknown => "Результат не подтвержден. Проверьте состояние.",
                    Phase::Changed => "Состояние изменилось. Нужна новая проверка.",
                    Phase::Unavailable => "Не удалось проверить состояние.",
                });
                let mut choice = 0;
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Закрыть").clicked() {
                        choice = 1;
                    }
                    match phase {
                        Phase::Confirm(s) => {
                            let label = match s {
                                Standing::Open => "Заблокировать",
                                Standing::Blocked => "Разблокировать",
                            };
                            if ui.add_enabled(armed, egui::Button::new(label)).clicked() && !repeat
                            {
                                choice = 2;
                            }
                        }
                        Phase::Changed
                        | Phase::Unknown
                        | Phase::Unavailable
                        | Phase::Verified(_) => {
                            if ui.button("Проверить состояние").clicked() && !repeat
                            {
                                choice = 3;
                            }
                        }
                        _ => {}
                    }
                });
                choice
            });
        if dialog.should_close() || dialog.inner == 1 {
            self.close();
            return None;
        }
        if dialog.inner == 2 {
            return self.confirm(target);
        }
        if dialog.inner == 3 {
            return self.inspect_again(target);
        }
        if !armed && quiet && matches!(phase, Phase::Confirm(_)) {
            p.armed = true;
            ctx.request_repaint();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::AccountId;

    fn target() -> Target {
        Target {
            scope: Scope {
                account: AccountId(1),
                generation: 1,
            },
            peer: PeerId(5),
            pane: 0,
            epoch: 0,
            row_revision: 3,
        }
    }
    fn start(p: &mut Panel, t: Target) -> Witness {
        let Action::Inspect(w) = p.open(t, Some(t)).unwrap() else {
            panic!("no write on open")
        };
        w
    }
    #[test]
    fn only_a_current_target_can_open_and_yield_worker_identity() {
        let t = target();
        let mut p = Panel::default();
        for bad in [
            Target {
                peer: PeerId(-1),
                ..t
            },
            Target { pane: 2, ..t },
            Target {
                row_revision: 0,
                ..t
            },
            Target {
                scope: Scope {
                    account: AccountId(101),
                    ..t.scope
                },
                ..t
            },
        ] {
            assert!(p.open(bad, Some(bad)).is_none());
        }
        assert!(p.open(t, None).is_none());
        let w = start(&mut p, t);
        assert!(p.admit_current(Some(t), &Action::Inspect(w.clone())));
        assert!(
            w.target.current().scope == t.scope && w.target.current().revision == t.row_revision
        );
        p.observed(Some(t), &w, None);
        assert!(p.confirm(Some(t)).is_none());
    }
    #[test]
    fn switching_pane_row_account_epoch_or_lock_revokes_even_a_queued_write() {
        let t = target();
        for changed in [
            None,
            Some(Target { pane: 1, ..t }),
            Some(Target {
                peer: PeerId(7),
                ..t
            }),
            Some(Target {
                scope: Scope {
                    generation: 2,
                    ..t.scope
                },
                ..t
            }),
            Some(Target { epoch: 2, ..t }),
            Some(Target {
                row_revision: 4,
                ..t
            }),
        ] {
            let mut p = Panel::default();
            let w = start(&mut p, t);
            p.observed(Some(t), &w, Some(Standing::Blocked));
            assert!(p.confirm(Some(t)).is_none());
            p.open.as_mut().unwrap().armed = true;
            let act = p.confirm(Some(t)).unwrap();
            assert!(p.admit_current(Some(t), &act));
            p.sync(changed);
            assert!(!p.admit_current(Some(t), &act));
            assert_eq!(w.lease.strong_count(), 0);
            p.finished(Some(t), &w, Some(Standing::Open));
            assert!(p.open.is_none());
        }
    }
    #[test]
    fn outcomes_do_not_mutate_optimistically_or_retry_or_validate_late_receipts() {
        let t = target();
        for (old, want) in [
            (Standing::Open, Standing::Blocked),
            (Standing::Blocked, Standing::Open),
        ] {
            for verified in [None, Some(old), Some(want)] {
                let mut p = Panel::default();
                let w = start(&mut p, t);
                p.observed(Some(t), &w, Some(old));
                p.open.as_mut().unwrap().armed = true;
                let act = p.confirm(Some(t)).unwrap();
                assert!(matches!(act, Action::Confirm { desired,.. } if desired == want));
                assert!(p.inspect_again(Some(t)).is_none() && p.confirm(Some(t)).is_none());
                p.finished(Some(t), &w, verified);
                let expected = if verified == Some(want) {
                    Phase::Verified(want)
                } else {
                    Phase::Unknown
                };
                assert!(p.open.as_ref().unwrap().phase == expected);
                assert!(!p.admit_current(Some(t), &act));
                let Some(Action::Inspect(new)) = p.inspect_again(Some(t)) else {
                    panic!()
                };
                assert!(!new.lease.ptr_eq(&w.lease));
                p.observed(Some(t), &w, Some(old));
                assert!(p.open.as_ref().unwrap().phase == Phase::Inspecting);
            }
        }
    }
    #[test]
    fn relevant_hint_expires_snapshot_even_in_same_batch() {
        let t = target();
        let mut p = Panel::default();
        let w = start(&mut p, t);
        p.invalidated(t.scope, PeerId(9));
        assert_eq!(w.lease.strong_count(), 1);
        p.observed(Some(t), &w, Some(Standing::Open));
        p.invalidated(t.scope, t.peer);
        assert_eq!(w.lease.strong_count(), 0);
        p.observed(Some(t), &w, Some(Standing::Blocked));
        assert!(p.open.as_ref().unwrap().phase == Phase::Changed && p.confirm(Some(t)).is_none());
    }
    #[test]
    fn real_modal_accepts_one_deliberate_click_and_esc_closes() {
        use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2};
        let ctx = egui::Context::default();
        let t = target();
        let mut p = Panel::default();
        let w = start(&mut p, t);
        p.observed(Some(t), &w, Some(Standing::Open));
        let mut actions = Vec::new();
        let mut x = 0.;
        let mut frame = |p: &mut Panel, events: Vec<Event>, out: &mut Vec<Action>| {
            x += 0.05;
            let mut output = ctx.run_ui(
                RawInput {
                    focused: true,
                    time: Some(x),
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700., 500.))),
                    ..Default::default()
                },
                |ui| {
                    if let Some(a) = p.show(ui.ctx(), Some((t, "Тестовый контакт")))
                    {
                        assert!(p.admits(ui.ctx(), Some(t), &a));
                        out.push(a);
                    }
                },
            );
            output.textures_delta.clear();
            output.shapes.iter().find_map(|s| match &s.shape {
                Shape::Text(text) if text.galley.text() == "Заблокировать" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
        };
        let mut pos = None;
        for _ in 0..4 {
            pos = frame(&mut p, vec![], &mut actions);
        }
        assert!(actions.is_empty());
        let pos = pos.expect("confirmation displayed");
        let click = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(
            &mut p,
            vec![Event::PointerMoved(pos), click(true)],
            &mut actions,
        );
        frame(&mut p, vec![click(false)], &mut actions);
        assert!(matches!(
            actions.as_slice(),
            [Action::Confirm {
                desired: Standing::Blocked,
                ..
            }]
        ));
        frame(
            &mut p,
            vec![Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            &mut actions,
        );
        assert_eq!(actions.len(), 1);
        assert_eq!(w.lease.strong_count(), 0);
        assert!(p.open.is_none() && p.blocking());
    }
    #[test]
    fn raw_escape_and_focus_loss_drop_the_lease_before_worker_ingress() {
        use egui::{Event, Key, Modifiers, RawInput};
        for events in [
            vec![Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            vec![Event::WindowFocused(false), Event::WindowFocused(true)],
        ] {
            let ctx = egui::Context::default();
            let t = target();
            let mut p = Panel::default();
            let w = start(&mut p, t);
            // Simulate an earlier widget consuming Escape and processed focus events.
            let mut output = ctx.run_ui(
                RawInput {
                    focused: true,
                    events: events.clone(),
                    ..Default::default()
                },
                |ui| {
                    ui.ctx().input_mut(|i| {
                        i.consume_key(Modifiers::NONE, Key::Escape);
                        i.events.retain(|e| !matches!(e, Event::WindowFocused(_)));
                        assert!(i.events.is_empty());
                        assert!(!i.raw.events.is_empty());
                    });
                    assert!(!p.sync_input(ui.ctx(), Some(t)));
                    assert_eq!(w.lease.strong_count(), 0);
                    // Simulate the event drain after the raw guard.
                    p.observed(Some(t), &w, Some(Standing::Blocked));
                    assert!(p.open.is_none());
                    assert!(p.show(ui.ctx(), Some((t, "Тестовый контакт"))).is_none());
                    assert!(p.blocking());
                },
            );
            output.textures_delta.clear();
        }
    }

    #[test]
    fn raw_secondary_unfocused_and_close_disallow_already_queued_confirmation() {
        use egui::{Event, Key, Modifiers, RawInput, ViewportEvent, ViewportId, ViewportInfo};
        for mode in 0..7 {
            let ctx = egui::Context::default();
            let t = target();
            let mut p = Panel::default();
            let w = start(&mut p, t);
            p.observed(Some(t), &w, Some(Standing::Open));
            p.open.as_mut().unwrap().armed = true;
            let act = p.confirm(Some(t)).unwrap();
            let mut raw = RawInput {
                focused: true,
                ..Default::default()
            };
            match mode {
                0 => {
                    let other = ViewportId::from_hash_of("secondary");
                    raw.viewport_id = other;
                    raw.viewports.insert(
                        other,
                        ViewportInfo {
                            parent: Some(ViewportId::ROOT),
                            focused: Some(true),
                            ..Default::default()
                        },
                    );
                }
                1 => raw.focused = false,
                2 => raw.viewports.get_mut(&ViewportId::ROOT).unwrap().focused = Some(false),
                3 => raw
                    .viewports
                    .get_mut(&ViewportId::ROOT)
                    .unwrap()
                    .events
                    .push(ViewportEvent::Close),
                4 => raw.viewports.get_mut(&ViewportId::ROOT).unwrap().minimized = Some(true),
                5 => raw.events.push(Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }),
                6 => raw
                    .events
                    .extend([Event::WindowFocused(false), Event::WindowFocused(true)]),
                _ => unreachable!(),
            }
            let mut output = ctx.run_ui(raw, |ui| {
                ui.ctx().input_mut(|i| {
                    i.consume_key(Modifiers::NONE, Key::Escape);
                    i.events.retain(|e| !matches!(e, Event::WindowFocused(_)));
                });
                assert!(!p.admits(ui.ctx(), Some(t), &act));
                assert_eq!(w.lease.strong_count(), 0);
                assert!(p.open.is_none());
                // A late verified event cannot resurrect the canceled panel.
                p.finished(Some(t), &w, Some(Standing::Blocked));
                assert!(p.show(ui.ctx(), Some((t, "Тестовый контакт"))).is_none());
                assert!(p.blocking());
            });
            output.textures_delta.clear();
        }
    }
}
