// SPDX-License-Identifier: GPL-3.0-or-later
//! Click the same physical position twice without a worker response in between.
use super::*;
use eframe::egui::{self, Event, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

struct Trial {
    ctx: egui::Context,
    form: Form,
    model: Model,
    input: String,
    commands: Vec<Command>,
}

impl Trial {
    fn new(auth: Auth, input: &str) -> Self {
        let mut model = Model::new(Scope {
            account: tg::AccountId(17),
            generation: 1,
        });
        model.auth = auth;
        Self {
            ctx: egui::Context::default(),
            form: Form::default(),
            model,
            input: input.to_owned(),
            commands: vec![],
        }
    }

    fn draw(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(420., 480.))),
            events,
            ..Default::default()
        };
        let mut out = self.ctx.run_ui(input, |ui| {
            let palette = crate::theme::Theme::default().palette(false);
            if let Some(command) = self
                .form
                .show(ui, palette, &mut self.model, &mut self.input)
            {
                self.commands.push(command);
            }
        });
        out.textures_delta.clear();
        out
    }

    fn position(&mut self, label: &str) -> Pos2 {
        self.draw(vec![]);
        self.draw(vec![])
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == label => {
                    Some(crate::text_layout_bounds(t).center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"))
    }

    fn click(&mut self, pos: Pos2) {
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Default::default(),
        };
        self.draw(vec![Event::PointerMoved(pos), button(true)]);
        self.draw(vec![button(false)]);
    }
}

#[test]
fn repeated_click_neither_resubmits_nor_cancels_the_pending_step() {
    for (auth, label, input) in [
        (Auth::Login, "Получить код", "+1 (202) 555-0142"),
        (Auth::Code, "Подтвердить код", "word pair"),
        (Auth::Password, "Войти", " test "),
        (Auth::Login, "Войти по QR-коду", "+12"),
        (Auth::Qr, "Получить новый QR-код", ""),
    ] {
        let mut trial = Trial::new(auth, input);
        let pos = trial.position(label);
        trial.click(pos);
        assert!(trial.input.is_empty());
        assert!(matches!(
            (auth, trial.commands.as_slice()),
            (Auth::Login, [Command::RequestCode(_)])
                | (Auth::Code, [Command::SubmitCode(_)])
                | (Auth::Password, [Command::SubmitPassword(_)])
                | (Auth::Login | Auth::Qr, [Command::LoginQr])
        ));
        let cancel = trial.position("Отмена");
        trial.click(pos);
        assert_eq!(trial.commands.len(), 1, "second click on {label}");
        trial.click(cancel);
        trial.click(cancel);
        assert!(matches!(
            trial.commands.as_slice(),
            [_, Command::CancelLogin]
        ));
    }
}
