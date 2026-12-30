// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit login step at a time. Never store input in widget state.
#[cfg(test)]
mod interaction;
mod qr;

use super::{Auth, Command, Model, Palette, Scope, TextEdit, Ui, clear_undo, tg};
use zeroize::{Zeroize, Zeroizing};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Waiting {
    Reply,
    Image,
    Cancel,
}

#[derive(Default)]
pub(super) struct Form {
    active: Option<Scope>,
    waiting: Option<Waiting>,
    error: Option<&'static str>,
}

// Permit common international display formatting. Do not silently drop
// letters, extensions, extra plus signs, or separators between lines.
fn phone(text: &str) -> Option<Zeroizing<String>> {
    if text.len() > 128 {
        return None;
    }
    let mut result = Zeroizing::new(String::with_capacity(16));
    let mut digits = 0;
    let mut opening = None;
    for c in text.chars() {
        match c {
            '0'..='9' if digits < 15 => {
                digits += 1;
                result.push(c);
            }
            '+' if result.is_empty() && opening.is_none() => result.push(c),
            '(' if opening.is_none() => opening = Some(digits),
            ')' if opening.is_some_and(|start| start < digits) => opening = None,
            '-' | ' ' | '\u{00a0}' | '\u{202f}' => (),
            _ => return None,
        }
    }
    (digits >= 5 && opening.is_none()).then_some(result)
}

fn prepare(auth: Auth, input: &mut String) -> Result<Command, &'static str> {
    match auth {
        Auth::Login => {
            let Some(mut number) = phone(input) else {
                return Err(
                    "Введите номер с кодом страны, от 5 до 15 цифр. Можно использовать +, пробелы, скобки и дефисы.",
                );
            };
            input.zeroize();
            Ok(Command::RequestCode(std::mem::take(&mut *number)))
        }
        Auth::Code if input.trim().is_empty() || input.len() > 128 => {
            Err("Проверьте код Telegram и введите его заново.")
        }
        Auth::Code => Ok(Command::SubmitCode(std::mem::take(input))),
        Auth::Password if input.is_empty() || input.len() > 1024 => {
            Err("Проверьте длину облачного пароля Telegram.")
        }
        Auth::Password => Ok(Command::SubmitPassword(std::mem::take(input))),
        _ => Err("Дождитесь следующего шага входа."),
    }
}

impl Form {
    pub(super) fn observe(&mut self, event: &tg::Event) {
        use tg::Event;
        if self.waiting == Some(Waiting::Cancel) {
            // A previous failure may already have been queued before Cancel.
            if matches!(
                event,
                Event::Auth(Auth::Offline | Auth::Authorized | Auth::RestoreRejected)
            ) {
                *self = Self::default();
            }
            return;
        }
        match event {
            Event::Auth(Auth::Qr) => {
                self.waiting = Some(Waiting::Image);
                self.error = None;
            }
            Event::Auth(_) | Event::Qr(_) | Event::Failed(_) | Event::LoginFailed(_) => {
                *self = Self::default();
            }
            _ => {}
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        p: Palette,
        model: &mut Model,
        input: &mut String,
    ) -> Option<Command> {
        let auth = model.auth;
        if !matches!(auth, Auth::Login | Auth::Code | Auth::Password | Auth::Qr) {
            return None;
        }
        if self.active.is_some_and(|scope| scope != model.scope) {
            *self = Self::default();
            input.zeroize();
        }
        self.active = Some(model.scope);
        // Keep cancellation above the changing form. A second click on a
        // submit button must not hit Cancel when the spinner replaces it.
        let cancel = ui
            .horizontal(|ui| {
                ui.heading(format!("Место №{}", model.scope.account.0));
                ui.with_layout(
                    eframe::egui::Layout::right_to_left(eframe::egui::Align::Center),
                    |ui| self.waiting != Some(Waiting::Cancel) && ui.button("Отмена").clicked(),
                )
                .inner
            })
            .inner;
        if cancel {
            model.qr = None;
            input.zeroize();
            self.error = None;
            self.waiting = Some(Waiting::Cancel);
            return Some(Command::CancelLogin);
        }
        if let Some(waiting) = self.waiting {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(match waiting {
                    Waiting::Cancel => "Отменяем вход…",
                    Waiting::Image => "Получаем QR-код…",
                    Waiting::Reply => "Ждём ответ Telegram…",
                });
            });
        } else if auth == Auth::Qr {
            if !model.qr.as_ref().is_some_and(|image| qr::show(ui, image)) {
                model.qr = None;
                ui.weak("Сейчас нет действующего QR-кода.");
                if p.action(ui, "Получить новый QR-код", true).clicked() {
                    self.waiting = Some(Waiting::Reply);
                    return Some(Command::LoginQr);
                }
            }
        } else {
            let (title, hint, button) = match auth {
                Auth::Code => ("Код Telegram", "Код подтверждения", "Подтвердить код"),
                Auth::Password => ("Двухэтапная проверка", "Облачный пароль Telegram", "Войти"),
                _ => (
                    "Вход по номеру телефона",
                    "Телефон с кодом страны",
                    "Получить код",
                ),
            };
            ui.heading(title);
            if auth == Auth::Password {
                ui.weak("Введите пароль двухэтапной проверки Telegram. Фраза для разблокировки Oblique здесь не подходит.");
            }
            // This screen has only one entry. Intercept multiline paste before
            // egui turns CR/LF into spaces which phone formatting would hide.
            let rejected = ui.input_mut(|i| {
                use eframe::egui::{Event, ImeEvent};
                let count = i.events.len();
                i.events.retain_mut(|event| {
                    if let Event::Paste(text)
                    | Event::MiddleClickPaste { text, .. }
                    | Event::Text(text)
                    | Event::Ime(ImeEvent::Commit(text)) = event
                        && text.contains(['\r', '\n'])
                    {
                        text.zeroize();
                        return false;
                    }
                    true
                });
                count != i.events.len()
            });
            if rejected {
                input.zeroize();
                self.error = Some("Вставьте одну строку без переносов.");
            }
            let field = ui.add_sized(
                [ui.available_width(), 38.],
                TextEdit::singleline(input)
                    .password(auth != Auth::Login)
                    .hint_text(hint)
                    // Keep an extra character so an overlong paste is rejected.
                    .char_limit(1025)
                    .id_salt(("login", model.scope, hint)),
            );
            if field.changed() && !rejected {
                self.error = None;
            }
            clear_undo(field);
            if let Some(error) = self.error {
                ui.colored_label(p.danger, error);
            }
            if p.action(ui, button, true).clicked() && !rejected {
                match prepare(auth, input) {
                    Ok(command) => {
                        self.waiting = Some(Waiting::Reply);
                        return Some(command);
                    }
                    Err(error) => {
                        self.error = Some(error);
                        ui.ctx().request_repaint();
                    }
                }
            }
            if auth == Auth::Login && p.action(ui, "Войти по QR-коду", false).clicked() {
                input.zeroize();
                self.waiting = Some(Waiting::Reply);
                return Some(Command::LoginQr);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatted_international_number_is_normalized_only_for_the_phone_step() {
        let mut input = "+1 (202) 555-0142".to_owned();
        let command = prepare(Auth::Login, &mut input).unwrap();
        assert!(input.is_empty());
        assert!(matches!(&command, Command::RequestCode(v) if v == "+12025550142"));
        for invalid in [
            "1234",
            "++12345",
            "12345+67",
            "12345 ext 8",
            "12345\n12345",
            "12345(6",
            "1234567890123456",
            "１２３４５",
        ] {
            let mut value = invalid.to_owned();
            assert!(prepare(Auth::Login, &mut value).is_err());
            assert_eq!(value, invalid);
        }
    }

    #[test]
    fn code_phrases_and_password_spacing_survive_and_limits_are_in_bytes() {
        let mut value = "word pair".to_owned();
        let command = prepare(Auth::Code, &mut value).unwrap();
        assert!(matches!(&command,Command::SubmitCode(v) if v=="word pair"));
        let mut value = " pass with spaces ".to_owned();
        let command = prepare(Auth::Password, &mut value).unwrap();
        assert!(matches!(&command,Command::SubmitPassword(v) if v==" pass with spaces "));
        assert!(prepare(Auth::Code, &mut " ".to_owned()).is_err());
        assert!(prepare(Auth::Code, &mut "я".repeat(65)).is_err());
        assert!(prepare(Auth::Password, &mut "я".repeat(513)).is_err());
        assert!(prepare(Auth::Authorized, &mut "12345".to_owned()).is_err());
    }

    #[test]
    fn errors_unlock_retry_but_do_not_revive_a_cancelled_challenge() {
        let mut form = Form {
            waiting: Some(Waiting::Reply),
            ..Default::default()
        };
        form.observe(&tg::Event::Failed(tg::Failure::InvalidCode));
        assert!(form.waiting.is_none());
        form.observe(&tg::Event::Auth(Auth::Qr));
        assert!(form.waiting == Some(Waiting::Image));
        form.waiting = Some(Waiting::Cancel);
        form.observe(&tg::Event::Failed(tg::Failure::InvalidCode));
        form.observe(&tg::Event::Auth(Auth::Code));
        assert!(form.waiting == Some(Waiting::Cancel));
        form.observe(&tg::Event::Auth(Auth::Offline));
        assert!(form.waiting.is_none());
    }

    #[test]
    fn pending_step_has_a_cancel_action_but_no_second_submit() {
        use eframe::egui::{self, Shape};
        let ctx = egui::Context::default();
        let mut model = Model::new(Scope {
            account: tg::AccountId(1),
            generation: 1,
        });
        model.auth = Auth::Code;
        let mut form = Form {
            waiting: Some(Waiting::Reply),
            active: Some(model.scope),
            error: None,
        };
        let mut input = String::new();
        let frame = |form: &mut Form, model: &mut Model, input: &mut String| {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let p = crate::theme::Theme::default().palette(false);
                assert!(form.show(ui, p, model, input).is_none());
            });
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let waiting = frame(&mut form, &mut model, &mut input);
        assert!(waiting.iter().any(|s| s == "Отмена"));
        assert!(!waiting.iter().any(|s| s == "Подтвердить код"));
        form.observe(&tg::Event::Failed(tg::Failure::InvalidCode));
        let retry = frame(&mut form, &mut model, &mut input);
        assert!(retry.iter().any(|s| s == "Подтвердить код"));
        input.push_str("old challenge");
        model.scope.generation += 1;
        frame(&mut form, &mut model, &mut input);
        assert!(input.is_empty());
    }
}
