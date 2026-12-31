// SPDX-License-Identifier: GPL-3.0-or-later
//! Exercise the real chat, context menu and modal at the minimum window size.
use super::*;
use crate::{chats, model::fixture, profile::Settings};
use egui::{Context, Event, PointerButton, Pos2, Rect, Shape, vec2};
use oblique_telegram::{AccountId, Command};

struct Chat {
    ctx: Context,
    model: Model,
    settings: Settings,
}

impl Chat {
    fn open_picker() -> Self {
        let mut model = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut model, 3, 2);
        model.dialogs[0].read_inbox_max_id = MessageId(2);
        model.drafts.insert(1, "Черновик".into());
        let body = model.timelines[&PeerId(1)].rows[0].text.clone();
        let mut chat = Self {
            ctx: Context::default(),
            model,
            settings: Settings::default(),
        };
        chat.click_with(&body, PointerButton::Secondary);
        chat.click("Переслать…");
        assert!(chat.model.forward.is_some() && chat.model.commands.is_empty());
        chat
    }

    fn draw(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(420., 480.))),
            focused: true,
            events,
            ..Default::default()
        };
        let frame = self.ctx.run_ui(input, |ui| {
            let p = self.settings.theme.palette(false);
            p.apply(ui);
            chats::render(
                ui,
                &mut self.model,
                &mut self.settings,
                p,
                &mut Default::default(),
            );
        });
        assert_eq!(self.model.composer(PeerId(1)), "Черновик");
        assert!(self.model.send_requested.is_empty());
        frame
    }

    fn click(&mut self, label: &str) {
        self.click_with(label, PointerButton::Primary);
    }

    fn click_with(&mut self, label: &str, button: PointerButton) {
        // Let the modal settle after egui measures the new contents.
        for _ in 0..3 {
            self.draw(vec![]).drop_without_applying_deltas();
        }
        let frame = self.draw(vec![]);
        let pos = frame
            .shapes
            .iter()
            .rev()
            .find_map(|s| {
                let Shape::Text(t) = &s.shape else {
                    return None;
                };
                let bounds = t.visual_bounding_rect();
                (t.galley.text() == label && s.clip_rect.contains_rect(bounds))
                    .then(|| bounds.center())
            })
            .unwrap_or_else(|| panic!("missing visible control: {label}"));
        frame.drop_without_applying_deltas();
        let press = |pressed| Event::PointerButton {
            pos,
            pressed,
            button,
            modifiers: Default::default(),
        };
        self.draw(vec![Event::PointerMoved(pos), press(true)])
            .drop_without_applying_deltas();
        assert!(self.model.commands.is_empty());
        self.draw(vec![press(false)]).drop_without_applying_deltas();
    }
}

#[test]
fn narrow_picker_and_confirmation_can_each_be_cancelled_without_sending() {
    for pick in [false, true] {
        let mut chat = Chat::open_picker();
        if pick {
            chat.click("2 · Елена");
            assert!(chat.model.forward.as_ref().unwrap().recipient.is_some());
        }
        chat.click("Отмена");
        assert!(chat.model.forward.is_none() && chat.model.commands.is_empty());
        assert!(!chat.model.error);
    }
}

#[test]
fn only_confirmation_for_the_last_picked_recipient_submits_and_close_revokes_the_ticket() {
    let mut chat = Chat::open_picker();
    chat.click("3 · Поход выходного дня");
    chat.click("Назад");
    chat.click("2 · Елена");
    chat.click("Без звука");
    assert!(chat.model.commands.is_empty());
    chat.click("Переслать");
    assert_eq!(chat.model.commands.len(), 1);
    let Some(Command::Forward {
        source,
        ref rows,
        destination,
        options,
        ref ticket,
        request,
    }) = chat.model.commands.pop()
    else {
        panic!("expected exactly one forward");
    };
    let row = &chat.model.timelines[&PeerId(1)].rows[0];
    assert!(source == PeerId(1) && *rows == [row.seen()]);
    assert!(destination == PeerId(2) && options.silent && ticket.strong_count() == 1);
    chat.click("Закрыть");
    assert!(chat.model.forward.is_none() && ticket.strong_count() == 0);
    assert_eq!(chat.model.notice.as_deref(), Some(UNCERTAIN));
    let late = ForwardOutcome::NotSent(ForwardStop::Failed(Failure::Stale));
    finished(&mut chat.model, request, late);
    let notice = chat.model.notice.as_deref().unwrap();
    assert!(notice.starts_with(NOT_FORWARDED) && !notice.contains(UNCERTAIN));
    assert!(chat.model.commands.is_empty());
}

#[test]
fn a_refusal_stands_in_the_window_which_still_fits_the_screen() {
    let mut chat = Chat::open_picker();
    chat.click("2 · Елена");
    chat.click("Переслать");
    let Some(Command::Forward { request, .. }) = chat.model.commands.pop() else {
        panic!("expected a forward");
    };
    // The longest reason of all.
    let failed = ForwardOutcome::NotSent(ForwardStop::Failed(Failure::ConflictingSession));
    finished(&mut chat.model, request, failed);
    let reason = chat.model.notice.clone().unwrap();
    for _ in 0..3 {
        chat.draw(vec![]).drop_without_applying_deltas();
    }
    let frame = chat.draw(vec![]);
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(420., 480.));
    for wanted in [reason.as_str(), "Отмена", "Переслать"] {
        let visible = frame.shapes.iter().any(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == wanted => {
                let bounds = t.visual_bounding_rect();
                screen.contains_rect(bounds) && s.clip_rect.contains_rect(bounds)
            }
            _ => false,
        });
        assert!(visible, "{wanted}");
    }
    frame.drop_without_applying_deltas();
    chat.click("Переслать");
    assert_eq!(chat.model.commands.len(), 1);
}
