use super::{Frame, Model, Palette, Panel, Ui, egui};

pub(super) fn notice(ui: &mut Ui, model: &mut Model, p: Palette) {
    let Some(hint) = model.incoming_call else {
        return;
    };
    let remaining = hint.remaining();
    if remaining.is_zero() {
        model.incoming_call = None;
        return;
    }
    ui.ctx().request_repaint_after(remaining);
    Panel::top("incoming-call")
        .resizable(false)
        .frame(Frame::new().fill(p.high).inner_margin(8))
        .show(ui, |ui| {
            let text = if hint.video {
                "Входящий видеозвонок. Звонки в этой версии Oblique недоступны."
            } else {
                "Входящий звонок. Звонки в этой версии Oblique недоступны."
            };
            ui.add(egui::Label::new(text).selectable(false).wrap());
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::{AccountId, Auth, Event, IncomingCall, Scope};
    use std::time::{Duration, Instant, SystemTime};

    fn hint(video: bool) -> IncomingCall {
        let duration = Duration::from_secs(20);
        IncomingCall {
            video,
            deadline: Instant::now() + duration,
            expires: SystemTime::now() + duration,
        }
    }

    #[test]
    fn anonymous_call_is_scoped_to_one_authorized_view_and_does_not_dispatch() {
        let scope = Scope {
            account: AccountId(2),
            generation: 3,
        };
        let mut model = Model::new(scope);
        let incoming = || Event::IncomingCall(Some(hint(true)));
        model.ingest(scope, incoming());
        assert!(model.incoming_call.is_none());
        model.ingest(scope, Event::Auth(Auth::Authorized));
        model.commands.clear();
        model.notice = Some("Existing error".into());
        model.error = true;
        for stale in [
            Scope {
                generation: 2,
                ..scope
            },
            Scope {
                account: AccountId(3),
                ..scope
            },
        ] {
            model.ingest(stale, incoming());
            assert!(model.incoming_call.is_none());
        }
        model.ingest(scope, incoming());
        assert!(model.incoming_call.is_some());
        model.ingest(
            Scope {
                generation: 1,
                ..scope
            },
            Event::IncomingCall(None),
        );
        assert!(model.incoming_call.is_some());
        model.ingest(scope, Event::IncomingCall(None));
        assert!(model.incoming_call.is_none());
        assert!(model.error);
        assert_eq!(model.notice.as_deref(), Some("Existing error"));
        assert!(model.commands.is_empty());
        model.ingest(scope, incoming());
        model.ingest(scope, Event::Auth(Auth::Offline));
        assert!(model.incoming_call.is_none());
    }

    #[test]
    fn chats_render_anonymous_voice_and_video_until_expiry_even_after_suspend() {
        let scope = Scope {
            account: AccountId(4),
            generation: 1,
        };
        let mut model = Model::new(scope);
        model.ingest(scope, Event::Auth(Auth::Authorized));
        model.commands.clear();
        let ctx = egui::Context::default();
        let mut settings = crate::profile::Settings::default();
        let mut draw = |model: &mut Model| {
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(320., 600.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let palette = settings.theme.palette(false);
                    palette.apply(ui);
                    super::super::render(
                        ui,
                        model,
                        &mut settings,
                        palette,
                        &mut Default::default(),
                    );
                },
            );
            let lines: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| {
                    let egui::Shape::Text(text) = &shape.shape else {
                        return None;
                    };
                    text.galley
                        .text()
                        .starts_with("Входящий")
                        .then(|| text.galley.text().to_owned())
                })
                .collect();
            output.drop_without_applying_deltas();
            assert!(model.commands.is_empty());
            lines
        };
        for (video, label) in [(true, "Входящий видеозвонок"), (false, "Входящий звонок")]
        {
            model.ingest(scope, Event::IncomingCall(Some(hint(video))));
            let lines = draw(&mut model);
            assert_eq!(lines.len(), 1);
            assert_eq!(
                lines[0],
                format!("{label}. Звонки в этой версии Oblique недоступны.")
            );
            model.incoming_call.as_mut().unwrap().expires = SystemTime::UNIX_EPOCH;
            assert!(draw(&mut model).is_empty());
            assert!(model.incoming_call.is_none());
        }
        let expired = IncomingCall {
            deadline: Instant::now(),
            ..hint(false)
        };
        model.ingest(scope, Event::IncomingCall(Some(expired)));
        assert!(model.incoming_call.is_none());
    }
}
