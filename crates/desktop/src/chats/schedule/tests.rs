// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::{
    chats,
    model::{Model, fixture},
    profile::Settings,
};
use eframe::egui::{self, Context, Event, Pos2, Rect, Shape, vec2};
use oblique_telegram::{AccountId, PeerId, Scope};

const A: PeerId = PeerId(1);
const B: PeerId = PeerId(2);
const DAY: i64 = 86_400;

struct Trial {
    ctx: Context,
    focused: bool,
    model: Model,
    settings: Settings,
}

impl Trial {
    fn new() -> Self {
        let mut model = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut model, 2, 2);
        model.timelines.get_mut(&A).unwrap().passive = true;
        model.drafts.insert(A.0, "test draft".into());
        Self {
            ctx: Context::default(),
            focused: true,
            model,
            settings: Settings::default(),
        }
    }

    fn draw(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(420., 480.))),
            focused: self.focused,
            events,
            ..Default::default()
        };
        let mut frame = self.ctx.run_ui(input, |ui| {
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
        frame.textures_delta.clear();
        assert_eq!(self.model.composer(A), "test draft");
        assert!(self.model.commands.is_empty() && self.model.send_requested.is_empty());
        frame
    }

    fn visible(&mut self, caption: &str) -> Option<Pos2> {
        for _ in 0..2 {
            self.draw(vec![]);
        }
        let frame = self.draw(vec![]);
        frame.shapes.iter().rev().find_map(|s| {
            let Shape::Text(t) = &s.shape else {
                return None;
            };
            let rect = t.visual_bounding_rect();
            (t.galley.text() == caption
                && s.clip_rect.contains_rect(rect)
                && Rect::from_min_size(Pos2::ZERO, vec2(420., 480.)).contains_rect(rect))
            .then(|| rect.center())
        })
    }

    fn click(&mut self, caption: &str) {
        let pos = self
            .visible(caption)
            .unwrap_or_else(|| panic!("missing visible button {caption}"));
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Default::default(),
        };
        self.draw(vec![Event::PointerMoved(pos), button(true)]);
        self.draw(vec![button(false)]);
    }

    fn open(&mut self) {
        let button = self
            .model
            .send_options(A)
            .schedule_date
            .map_or_else(|| "Отложить".into(), label);
        self.click(&button);
        self.click("Дата и время…");
        assert!(self.visible("Дата и время отправки").is_some());
    }
}

fn date(day: i64) -> String {
    Timestamp::from_second(day * DAY)
        .unwrap()
        .strftime("%d.%m")
        .to_string()
}

#[test]
fn narrow_exact_utc_choice_waits_for_apply_and_preserves_flags_and_draft() {
    let mut trial = Trial::new();
    trial.click("Без звука");
    let before = trial.model.send_options(A);
    assert!(before.silent);
    let day = Timestamp::now().as_second().div_euclid(DAY) + 2;
    trial.open();
    trial.click(&date(day));
    trial.click("23");
    trial.click("59");
    assert_eq!(trial.model.send_options(A), before);
    trial.click("Применить");
    let selected = trial.model.send_options(A);
    assert_eq!(
        selected.schedule_date.map(i64::from),
        Some(day * DAY + 23 * 3600 + 59 * 60)
    );
    assert!(selected.silent && selected.check_schedule().is_ok());
    assert_eq!(trial.model.send_options(B), SendOptions::default());
    assert!(trial.visible("Дата и время отправки").is_none());
    trial.open();
    trial.click("Минуты");
    trial.click("00");
    trial.click("Отмена");
    assert_eq!(trial.model.send_options(A), selected);
    assert!(trial.visible("Дата и время отправки").is_none());
}

#[test]
fn invalid_minute_is_disabled_and_escape_discards_the_choice() {
    let mut trial = Trial::new();
    let today = Timestamp::now().as_second().div_euclid(DAY);
    trial.open();
    trial.click(&date(today));
    trial.click("00");
    trial.click("00");
    trial.click("Применить");
    assert!(trial.visible("Дата и время отправки").is_some());
    assert_eq!(trial.model.send_options(A).schedule_date, None);
    trial.draw(vec![Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    }]);
    assert!(trial.visible("Дата и время отправки").is_none());
    assert_eq!(trial.model.send_options(A).schedule_date, None);
}

#[test]
fn a_hidden_or_replaced_chat_cannot_reopen_an_unsaved_time() {
    let mut trial = Trial::new();
    trial.open();
    trial.click("Минуты");
    trial.click("42");
    trial.model.open(B);
    trial.model.commands.clear();
    fixture::populate(&mut trial.model, B, 2);
    trial.model.timelines.get_mut(&B).unwrap().passive = true;
    assert!(trial.visible("Дата и время отправки").is_none());
    trial.model.open(A);
    trial.model.timelines.get_mut(&A).unwrap().passive = true;
    assert!(trial.visible("Дата и время отправки").is_none());
    assert_eq!(trial.model.send_options(A).schedule_date, None);
    trial.open();
    trial.model.scope.generation += 1;
    assert!(trial.visible("Дата и время отправки").is_none());
}

#[test]
fn losing_focus_or_replacing_the_previous_schedule_discards_an_unconfirmed_selection() {
    let mut trial = Trial::new();
    trial.click("Отложить");
    trial.click("Через час");
    let before = trial.model.send_options(A);
    trial.open();
    trial.click("Минуты");
    trial.click("37");
    trial.focused = false;
    trial.draw(vec![]);
    trial.focused = true;
    assert!(trial.visible("Дата и время отправки").is_none());
    assert_eq!(trial.model.send_options(A), before);
    trial.open();
    trial.model.set_send_options(A, SendOptions::default());
    assert!(trial.visible("Дата и время отправки").is_none());
    assert_eq!(trial.model.send_options(A), SendOptions::default());
}

#[test]
fn candidate_uses_transport_limits_and_rejects_reserved_or_out_of_range_dates() {
    let now = Timestamp::now().as_second();
    let options = SendOptions::default();
    for at in [
        now - 60,
        now + 59,
        now + 30 * DAY + 60,
        i64::from(i32::MAX),
        i64::MAX,
    ] {
        assert_eq!(picker::valid(options, at), None);
    }
    for at in [now + 61, now + 30 * DAY] {
        assert_eq!(picker::valid(options, at).map(i64::from), Some(at));
    }
}
