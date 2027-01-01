use super::{Frame, Model, Palette, Panel, Ui, egui};
use oblique_telegram::{
    Command, DeclineConsent, DeclineIntent, DeclineOutcome, Failure, IncomingCall,
};

const UNKNOWN: &str = "Результат отклонения звонка не подтверждён.";

pub(crate) struct Feedback {
    request: u64,
    hint: IncomingCall,
    consent: Option<DeclineConsent>,
    note: Option<&'static str>,
}

fn owns(model: &Model, hint: &IncomingCall) -> bool {
    model
        .owner_peer()
        .is_some_and(|owner| hint.belongs_to(model.scope, owner.0))
}

pub(crate) fn replace(model: &mut Model, mut hint: Option<IncomingCall>) {
    if hint
        .as_ref()
        .is_some_and(|h| h.caller().is_some() && (model.sync_delayed || !owns(model, h)))
    {
        hint = hint
            .take()
            .map(|h| IncomingCall::notice_only(h.video, h.expires, h.deadline));
    }
    let same = match (&model.incoming_call, &hint) {
        (Some(old), Some(new)) => old.same_action(new),
        (None, None) => true,
        _ => false,
    };
    if !same {
        // Unlike a server ID/name, this local monotonically revised widget ID
        // cannot carry a held pointer or keyboard focus to a replacement call.
        model.call_revision = model.call_revision.saturating_add(1);
        model.call_feedback = None;
    }
    model.incoming_call = hint;
}

pub(crate) fn withdraw_action(model: &mut Model) {
    hide(model);
    let hint = model
        .incoming_call
        .as_ref()
        .map(|h| IncomingCall::notice_only(h.video, h.expires, h.deadline));
    replace(model, hint);
}

pub(crate) fn modal_free(model: &Model) -> bool {
    model.auth == oblique_telegram::Auth::Authorized
        && !model.sync_delayed
        && model.shows_chats()
        && !model.global_search.is_open()
        && model.deletion.is_none()
        && !model.links.modal_open()
        && !model.contacts.people.modal_open()
        && super::inline_copy_modal_free(model)
}

pub(crate) fn input_allowed(ctx: &egui::Context) -> bool {
    super::moderation::modal_input_allowed(ctx)
        && !super::privacy_lost(ctx)
        && ctx.memory(|memory| memory.top_modal_layer().is_none())
}

pub(crate) fn hide(model: &mut Model) {
    if model.call_surface_active
        && model
            .incoming_call
            .as_ref()
            .is_some_and(|h| h.caller().is_some())
    {
        // A held pointer/keyboard focus must not cross a hidden route even
        // when the same offer later becomes visible again.
        model.call_revision = model.call_revision.saturating_add(1);
    }
    model.call_surface_active = false;
    revoke(model);
}

pub(crate) fn revoke(model: &mut Model) {
    if let Some(feedback) = &mut model.call_feedback
        && feedback.consent.take().is_some()
    {
        feedback.note = Some(UNKNOWN);
    }
}

pub(crate) fn admits(model: &Model, request: u64, intent: &DeclineIntent) -> bool {
    model.call_surface_active
        && modal_free(model)
        && intent.scope() == model.scope
        && model.call_feedback.as_ref().is_some_and(|feedback| {
            feedback.request == request
                && feedback
                    .consent
                    .as_ref()
                    .is_some_and(|consent| intent.matches_consent(consent))
                && model.incoming_call.as_ref().is_some_and(|hint| {
                    !hint.spent()
                        && !hint.remaining().is_zero()
                        && owns(model, hint)
                        && hint.same_action(&feedback.hint)
                })
        })
}

fn begin_exact(model: &mut Model, expected: &IncomingCall) -> bool {
    if !model.call_surface_active
        || !modal_free(model)
        || model.call_feedback.is_some()
        || model.call_revision == u64::MAX
    {
        return false;
    }
    let Some(hint) = model.incoming_call.clone() else {
        return false;
    };
    if !hint.same_action(expected) || !owns(model, &hint) {
        return false;
    }
    let Some((consent, intent)) = hint.prepare_decline() else {
        return false;
    };
    if intent.scope() != model.scope {
        return false;
    }
    let request = model.next_edit_request();
    model.call_feedback = Some(Feedback {
        request,
        hint,
        consent: Some(consent),
        note: None,
    });
    model
        .commands
        .push(Command::DeclineIncoming { request, intent });
    true
}

#[cfg(all(test, feature = "lab"))]
pub(crate) fn begin(model: &mut Model) -> bool {
    let Some(expected) = model.incoming_call.clone() else {
        return false;
    };
    begin_exact(model, &expected)
}

pub(crate) fn finished(model: &mut Model, request: u64, result: Result<DeclineOutcome, Failure>) {
    let Some(feedback) = model.call_feedback.as_mut().filter(|f| {
        f.request == request
            && model
                .incoming_call
                .as_ref()
                .is_some_and(|h| h.same_action(&f.hint))
    }) else {
        return;
    };
    feedback.consent = None;
    if matches!(result, Ok(DeclineOutcome::Confirmed)) {
        replace(model, None);
    } else {
        // Even a transport error can follow a sent RPC. Never imply success,
        // definite non-delivery or offer a blind repeat.
        feedback.note = Some(UNKNOWN);
    }
}

pub(super) fn notice(ui: &mut Ui, model: &mut Model, p: Palette) {
    let Some(hint) = model.incoming_call.clone() else {
        return;
    };
    let remaining = hint.remaining();
    if remaining.is_zero() {
        replace(model, None);
        return;
    }
    ui.ctx().request_repaint_after(remaining);
    // Keep the existing anonymous hint under streamer/focus revocation;
    // never offer an action when the caller's verified label is hidden.
    let allowed = model.call_surface_active
        && modal_free(model)
        && input_allowed(ui.ctx())
        && !p.streamer.on()
        && model.call_revision != u64::MAX
        && owns(model, &hint);
    if !allowed {
        hide(model);
    }
    Panel::top("incoming-call")
        .resizable(false)
        .frame(Frame::new().fill(p.high).inner_margin(8))
        .show(ui, |ui| {
            let text = if hint.video {
                "Входящий видеозвонок. Звонки в этой версии Oblique недоступны."
            } else if allowed && hint.caller().is_some() {
                "Входящий звонок. Можно отклонить, принять пока нельзя."
            } else {
                "Входящий звонок. Звонки в этой версии Oblique недоступны."
            };
            ui.add(egui::Label::new(text).selectable(false).wrap());
            if allowed && let Some(caller) = hint.caller() {
                ui.add(egui::Label::new(caller).selectable(false).wrap());
                if let Some(feedback) = &model.call_feedback {
                    ui.label(feedback.note.unwrap_or("Отклонение звонка…"));
                } else if hint.spent() {
                    ui.label(UNKNOWN);
                } else {
                    let widget = (
                        "incoming-call-decline",
                        model.scope.account.0,
                        model.scope.generation,
                        model.call_revision,
                    );
                    let button = ui.push_id(widget, |ui| ui.button("Отклонить")).inner;
                    #[cfg(test)]
                    ui.ctx().data_mut(|data| {
                        data.insert_temp(egui::Id::unique("decline-test-widget"), button.id)
                    });
                    if button.clicked() {
                        begin_exact(model, &hint);
                    }
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::{AccountId, Auth, Event, IncomingCall, Scope};
    use std::time::{Duration, Instant, SystemTime};

    fn hint(video: bool) -> IncomingCall {
        let duration = Duration::from_secs(20);
        IncomingCall::notice_only(
            video,
            SystemTime::now() + duration,
            Instant::now() + duration,
        )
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
        model.ingest(scope, Event::Owner(oblique_telegram::PeerId(5)));
        model.call_surface_active = true;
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
        model.ingest(scope, Event::Owner(oblique_telegram::PeerId(5)));
        model.call_surface_active = true;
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
        let mut expired = hint(false);
        expired.deadline = Instant::now();
        model.ingest(scope, Event::IncomingCall(Some(expired)));
        assert!(model.incoming_call.is_none());
    }
    #[cfg(feature = "lab")]
    #[test]
    fn deliberate_decline_uses_exact_visible_offer_and_revokes_when_hidden() {
        let scope = Scope {
            account: AccountId(2),
            generation: 3,
        };
        let mut model = Model::new(scope);
        model.ingest(scope, Event::Auth(Auth::Authorized));
        model.ingest(scope, Event::Owner(oblique_telegram::PeerId(5)));
        model.call_surface_active = true;
        model.commands.clear();
        let hint = IncomingCall::lab_decline_hint(scope, 5).unwrap();
        model.ingest(scope, Event::IncomingCall(Some(hint)));
        assert!(begin(&mut model));
        assert!(!begin(&mut model));
        let Command::DeclineIncoming {
            request,
            ref intent,
        } = model.commands.pop().unwrap()
        else {
            panic!()
        };
        assert!(admits(&model, request, intent));
        revoke(&mut model);
        assert!(!admits(&model, request, intent));
        assert!(!begin(&mut model));
        assert!(model.incoming_call.is_some());
    }

    #[cfg(feature = "lab")]
    #[test]
    fn stale_receipt_cannot_clear_a_replacement_call_and_unknown_does_not_retry() {
        let scope = Scope {
            account: AccountId(2),
            generation: 3,
        };
        let mut model = Model::new(scope);
        model.ingest(scope, Event::Auth(Auth::Authorized));
        model.ingest(scope, Event::Owner(oblique_telegram::PeerId(5)));
        model.call_surface_active = true;
        model.commands.clear();
        model.ingest(
            scope,
            Event::IncomingCall(Some(IncomingCall::lab_decline_hint(scope, 5).unwrap())),
        );
        assert!(begin(&mut model));
        let Command::DeclineIncoming {
            request: old,
            intent: ref old_intent,
        } = model.commands.pop().unwrap()
        else {
            panic!()
        };
        model.ingest(
            scope,
            Event::IncomingCall(Some(IncomingCall::lab_decline_hint(scope, 5).unwrap())),
        );
        assert!(!admits(&model, old, old_intent));
        model.ingest(
            scope,
            Event::CallDeclined {
                request: old,
                result: Ok(DeclineOutcome::Confirmed),
            },
        );
        assert!(model.incoming_call.is_some());
        assert!(begin(&mut model));
        let Command::DeclineIncoming {
            request,
            ref intent,
        } = model.commands.pop().unwrap()
        else {
            panic!()
        };
        assert!(admits(&model, request, intent));
        model.ingest(
            scope,
            Event::CallDeclined {
                request,
                result: Ok(DeclineOutcome::Unconfirmed),
            },
        );
        assert!(model.incoming_call.is_some());
        assert!(!begin(&mut model));
        assert!(!admits(&model, request, intent));
    }
}

#[cfg(all(test, feature = "lab"))]
#[test]
fn streamer_hides_actionable_caller_and_revokes_pending_consent() {
    use oblique_telegram::{AccountId, Auth, Event, Scope};
    let scope = Scope {
        account: AccountId(2),
        generation: 3,
    };
    let mut model = Model::new(scope);
    model.ingest(scope, Event::Auth(Auth::Authorized));
    model.ingest(scope, Event::Owner(oblique_telegram::PeerId(5)));
    model.call_surface_active = true;
    model.commands.clear();
    model.ingest(
        scope,
        Event::IncomingCall(Some(IncomingCall::lab_decline_hint(scope, 5).unwrap())),
    );
    assert!(begin(&mut model));
    let Command::DeclineIncoming {
        request,
        ref intent,
    } = model.commands.pop().unwrap()
    else {
        panic!()
    };
    assert!(admits(&model, request, intent));
    let ctx = egui::Context::default();
    let mut settings = crate::profile::Settings::default();
    settings.theme.streamer.set(crate::streamer::MODE, true);
    let output = ctx.run_ui(
        egui::RawInput {
            focused: true,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(320., 600.),
            )),
            ..Default::default()
        },
        |ui| {
            let palette = settings.theme.palette(false);
            palette.apply(ui);
            notice(ui, &mut model, palette);
        },
    );
    let lines: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect();
    output.drop_without_applying_deltas();
    assert_eq!(
        lines,
        ["Входящий звонок. Звонки в этой версии Oblique недоступны."]
    );
    assert!(!admits(&model, request, intent));
    assert!(model.commands.is_empty());
}
