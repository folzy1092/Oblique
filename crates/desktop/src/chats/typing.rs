// SPDX-License-Identifier: GPL-3.0-or-later
//! Two visible direct conversations. The account router checks the event
//! scope first, then calls apply synchronously in transport ingress order.
use crate::typing_state::{Action, DEFAULT_TTL_MS, Scope as View, TypingState, Update};
use oblique_telegram::{PeerId, Scope};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Indicators {
    chats: [Option<Chat>; 2],
    generation: u64,
    now: Option<Instant>,
}

struct Chat {
    view: View,
    opened: Instant,
    observed: Option<Instant>,
    sequence: u64,
    state: TypingState,
}

impl Drop for Chat {
    fn drop(&mut self) {
        self.state.deactivate(self.view);
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl Indicators {
    fn advance(&mut self, now: Instant) -> Instant {
        let clock = self.now.get_or_insert(now);
        *clock = (*clock).max(now);
        *clock
    }

    fn chat(&mut self, peer: PeerId) -> Option<&mut Chat> {
        self.chats
            .iter_mut()
            .flatten()
            .find(|c| c.view.chat == peer.0)
    }

    /// Sync on every visibility change, before consuming events for the view.
    /// Moving a still-visible chat between panes does not restart its timer.
    pub(crate) fn sync(
        &mut self,
        scope: Scope,
        primary: Option<PeerId>,
        secondary: Option<PeerId>,
        now: Instant,
    ) {
        let now = self.advance(now);
        let visible = [primary, secondary];
        for slot in &mut self.chats {
            if slot.as_ref().is_some_and(|chat| {
                chat.view.account != scope.account.0
                    || chat.view.session != scope.generation
                    || !visible.contains(&Some(PeerId(chat.view.chat)))
            }) {
                *slot = None;
            }
        }
        for peer in visible.into_iter().flatten() {
            if peer.0 <= 0 || self.chat(peer).is_some() {
                continue;
            }
            let Some(generation) = self.generation.checked_add(1) else {
                return;
            };
            let Some(slot) = self.chats.iter_mut().find(|slot| slot.is_none()) else {
                return;
            };
            self.generation = generation;
            let view = View {
                account: scope.account.0,
                session: scope.generation,
                chat: peer.0,
                generation,
            };
            let mut state = TypingState::new(1, DEFAULT_TTL_MS);
            if state.activate(view) {
                *slot = Some(Chat {
                    view,
                    opened: now,
                    observed: None,
                    sequence: 0,
                    state,
                });
            }
        }
    }

    pub(crate) fn apply(&mut self, peer: PeerId, active: bool, observed: Instant, now: Instant) {
        let observed = observed.min(now);
        let now = self.advance(now);
        let Some(chat) = self.chat(peer) else { return };
        // Compare full instants before projecting onto the model's millisecond
        // clock. A cancel wins ties; replay cannot resurrect a cancelled hint.
        if observed < chat.opened
            || chat
                .observed
                .is_some_and(|last| observed < last || (observed == last && active))
        {
            return;
        }
        let Some(sequence) = chat.sequence.checked_add(1) else {
            self.clear();
            return;
        };
        chat.sequence = sequence;
        chat.observed = Some(observed);
        let update = Update {
            scope: chat.view,
            actor: peer.0,
            sequence,
            action: if active {
                Action::Typing
            } else {
                Action::Cancel
            },
        };
        let delivery = millis(now.duration_since(chat.opened));
        chat.state.apply(
            update,
            millis(observed.duration_since(chat.opened)),
            delivery,
        );
        debug_assert!(
            chat.state
                .actors(chat.view, delivery)
                .iter()
                .all(|actor| *actor == peer.0)
        );
    }

    pub(crate) fn remaining(&mut self, peer: PeerId, now: Instant) -> Option<Duration> {
        let now = self.advance(now);
        let chat = self.chat(peer)?;
        let elapsed = now.duration_since(chat.opened);
        let deadline = chat.state.next_deadline(chat.view, millis(elapsed))?;
        Duration::from_millis(deadline).checked_sub(elapsed)
    }

    pub(crate) fn clear(&mut self) {
        self.chats = [None, None];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::AccountId;

    const SCOPE: Scope = Scope {
        account: AccountId(1),
        generation: 7,
    };
    const A: PeerId = PeerId(3);
    const B: PeerId = PeerId(4);
    const TTL: Duration = Duration::from_millis(DEFAULT_TTL_MS);

    fn draw(
        ctx: &eframe::egui::Context,
        model: &mut crate::model::Model,
        width: f32,
        focused: bool,
    ) -> usize {
        use eframe::egui::{Pos2, RawInput, Rect, Shape, vec2};
        let mut settings = crate::profile::Settings::default();
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 480.))),
                focused,
                ..Default::default()
            },
            |ui| {
                let p = settings.theme.palette(false);
                p.apply(ui);
                crate::chats::render(ui, model, &mut settings, p, &mut Default::default());
            },
        );
        out.textures_delta.clear();
        out.shapes
            .iter()
            .filter(|shape| matches!(&shape.shape,Shape::Text(t) if t.galley.text()=="печатает…"))
            .count()
    }

    #[test]
    fn visible_chat_only_shows_fresh_hints_until_cancel_or_message_and_never_acks() {
        use oblique_telegram::{Auth, Event};
        let ctx = eframe::egui::Context::default();
        let mut model = crate::model::Model::new(SCOPE);
        crate::model::fixture::load(&mut model, 4, 10);
        let peer = PeerId(1);
        model.dialogs[0].read_inbox_max_id = oblique_telegram::MessageId(10);
        let hint = |peer, active| Event::Typing {
            peer,
            active,
            observed: Instant::now(),
        };
        assert_eq!(draw(&ctx, &mut model, 420., true), 0);
        model.ingest(
            Scope {
                generation: 8,
                ..SCOPE
            },
            hint(peer, true),
        );
        model.ingest(SCOPE, hint(PeerId(2), true));
        assert_eq!(draw(&ctx, &mut model, 420., true), 0);
        model.ingest(SCOPE, hint(peer, true));
        assert_eq!(draw(&ctx, &mut model, 420., true), 1);
        model.ingest(SCOPE, hint(peer, false));
        assert_eq!(draw(&ctx, &mut model, 420., true), 0);
        model.ingest(SCOPE, hint(peer, true));
        let mut msg = model.timelines[&peer].rows[0].clone();
        msg.outgoing = false;
        msg.edited = false;
        model.ingest(SCOPE, Event::Message(msg));
        assert_eq!(draw(&ctx, &mut model, 420., true), 0);
        assert!(model.commands.is_empty());
        model.ingest(SCOPE, hint(peer, true));
        assert_eq!(draw(&ctx, &mut model, 420., false), 0);
        assert_eq!(draw(&ctx, &mut model, 420., true), 0);
        model.ingest(SCOPE, hint(peer, true));
        model.ingest(SCOPE, Event::Auth(Auth::Offline));
        assert!(model.typing.remaining(peer, Instant::now()).is_none());
    }

    #[test]
    fn a_hidden_split_pane_cannot_replay_its_previous_indicator() {
        use oblique_telegram::Event;
        let ctx = eframe::egui::Context::default();
        let mut model = crate::model::Model::new(SCOPE);
        crate::model::fixture::load(&mut model, 4, 10);
        model.secondary = Some(PeerId(2));
        assert_eq!(draw(&ctx, &mut model, 1340., true), 0);
        for peer in [PeerId(1), PeerId(2)] {
            model.ingest(
                SCOPE,
                Event::Typing {
                    peer,
                    active: true,
                    observed: Instant::now(),
                },
            );
        }
        assert_eq!(draw(&ctx, &mut model, 1340., true), 2);
        assert_eq!(draw(&ctx, &mut model, 420., true), 1);
        assert_eq!(draw(&ctx, &mut model, 1340., true), 1);
    }

    #[test]
    fn only_visible_direct_peers_survive_a_split_and_swap() {
        let mut hints = Indicators::default();
        let start = Instant::now();
        hints.sync(SCOPE, Some(A), Some(B), start);
        for id in 1..=10_000 {
            hints.apply(PeerId(id), true, start, start);
        }
        assert_eq!(hints.remaining(PeerId(5), start), None);
        let next = start + Duration::from_secs(1);
        hints.sync(SCOPE, Some(B), Some(A), next);
        assert_eq!(hints.remaining(A, next), Some(TTL - Duration::from_secs(1)));
        hints.apply(A, false, next, next);
        assert_eq!(hints.remaining(A, next), None);
        assert_eq!(hints.remaining(B, next), Some(TTL - Duration::from_secs(1)));
        hints.sync(SCOPE, Some(B), Some(B), next);
        assert_eq!(hints.chats.iter().flatten().count(), 1);
        hints.sync(SCOPE, Some(PeerId(-5)), Some(PeerId(0)), next);
        for peer in [A, B, PeerId(-5), PeerId(0)] {
            hints.apply(peer, true, next, next);
            assert_eq!(hints.remaining(peer, next), None);
        }
    }

    #[test]
    fn delayed_refresh_expires_at_ingress_deadline_even_if_the_clock_regresses() {
        let mut hints = Indicators::default();
        let start = Instant::now();
        hints.sync(SCOPE, Some(A), Some(B), start);
        let later = start + Duration::from_secs(1);
        hints.apply(A, true, start, later);
        assert_eq!(
            hints.remaining(A, start),
            Some(TTL - Duration::from_secs(1))
        );
        hints.apply(A, true, later, later);
        hints.apply(A, false, start, later);
        hints.apply(B, true, start, start + TTL);
        assert_eq!(hints.remaining(B, start + TTL), None);
        assert_eq!(
            hints.remaining(A, start + TTL),
            Some(Duration::from_secs(1))
        );
        assert_eq!(hints.remaining(A, later + TTL), None);
        hints.apply(A, true, later, later);
        assert_eq!(hints.remaining(A, later), None);
    }

    #[test]
    fn cancellation_and_return_fence_events_even_within_one_millisecond() {
        let mut hints = Indicators::default();
        let start = Instant::now();
        let cancel = start + Duration::from_micros(10);
        let reopen = start + Duration::from_micros(20);
        hints.sync(SCOPE, Some(A), None, start);
        hints.apply(A, true, start, start);
        hints.apply(A, false, cancel, cancel);
        hints.apply(A, true, cancel, cancel);
        assert_eq!(hints.remaining(A, cancel), None);
        hints.sync(SCOPE, Some(B), None, cancel);
        hints.sync(SCOPE, Some(A), None, reopen);
        hints.apply(A, true, start, reopen);
        assert_eq!(hints.remaining(A, reopen), None);
        hints.apply(A, true, reopen, reopen);
        hints.apply(A, false, cancel, reopen);
        assert_eq!(hints.remaining(A, reopen), Some(TTL));
    }

    #[test]
    fn account_generation_and_lock_discard_the_previous_view() {
        let mut hints = Indicators::default();
        let mut now = Instant::now();
        for scope in [
            SCOPE,
            Scope {
                generation: 8,
                ..SCOPE
            },
            Scope {
                account: AccountId(2),
                generation: 8,
            },
        ] {
            hints.sync(scope, Some(A), Some(B), now);
            for peer in [A, B] {
                hints.apply(peer, true, now - Duration::from_millis(1), now);
                assert_eq!(hints.remaining(peer, now), None);
                hints.apply(peer, true, now, now);
                assert_eq!(hints.remaining(peer, now), Some(TTL));
            }
            now += Duration::from_millis(1);
        }
        hints.clear();
        hints.apply(B, true, now, now);
        assert_eq!(hints.remaining(B, now), None);
        hints.sync(SCOPE, Some(B), None, now + Duration::from_millis(1));
        hints.apply(B, true, now, now + Duration::from_secs(1));
        assert_eq!(hints.remaining(B, now), None);
    }
}
