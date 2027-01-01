// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use eframe::egui::{Color32, Context, FontId, RawInput, text::CCursor, vec2};
use oblique_telegram::{AccountId, Auth, Byline, Extra, TextKind};

fn key() -> RowKey {
    RowKey {
        scope: Scope {
            account: AccountId(1),
            generation: 1,
        },
        peer: PeerId(1),
        pane: Pane::Primary,
        history_epoch: 0,
        revision: 1,
        message: MessageId(3),
    }
}
fn row(text: &str) -> Message {
    Message {
        peer: key().peer,
        id: key().message,
        text: text.to_owned(),
        text_kind: TextKind::Plain,
        outgoing: false,
        date: 1,
        edited: false,
        document: None,
        byline: Byline::default(),
        extra: Extra::default(),
    }
}
fn gate() -> FrameGate {
    FrameGate {
        focused: true,
        visible: true,
        unobscured: true,
        streamer: false,
    }
}
fn geometry(g: &Galley) -> Geometry {
    Geometry {
        origin: pos2(20., 30.),
        clip: g.rect.translate(vec2(20., 30.)).expand(1.),
    }
}
fn galley(ctx: &Context, value: &str, width: f32) -> Arc<Galley> {
    let mut result = None;
    let mut out = ctx.run_ui(
        RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600., 1200.))),
            ..Default::default()
        },
        |ui| {
            result = Some(ui.painter().layout(
                value.to_owned(),
                FontId::proportional(15.),
                Color32::WHITE,
                width,
            ));
        },
    );
    out.textures_delta.clear();
    result.unwrap()
}
fn painted(g: &Arc<Galley>) -> Painted<'_> {
    Painted {
        galley: g,
        gate: gate(),
        geometry: geometry(g),
        pass: 1,
    }
}
fn witness<'a>(k: RowKey, row: &'a Message, g: &'a Arc<Galley>) -> Witness<'a> {
    Witness::admit(k, row, painted(g), true).unwrap()
}
fn point(g: &Galley, index: usize) -> Pos2 {
    g.pos_from_cursor(CCursor::new(index)).center() + geometry(g).origin.to_vec2()
}

#[test]
fn scalar_boundaries_never_split_graphemes_or_miscount_utf16() {
    let text = "A😀e\u{301}👩‍👩‍👧‍👦🇱🇻Z";
    let parts: Vec<_> = text.grapheme_indices(true).collect();
    assert_eq!(parts.len(), 6);
    assert_eq!(boundary(text, 3), Some(parts[2].0)); // between e and acute
    assert_eq!(boundary(text, 2), Some(parts[2].0)); // after surrogate pair
    assert_eq!(boundary(text, text.chars().count() + 1), None);
    let bytes = parts[2].0..parts[5].0;
    let (quote, offset, length) = selected(text, bytes).unwrap();
    assert_eq!(quote, "e\u{301}👩‍👩‍👧‍👦🇱🇻");
    assert_eq!(offset, 3);
    assert_eq!(length, 17); // combining pair 2, family 11, flag 4
    assert!(selected(text, 2..parts[2].0).is_none());
    assert!(selected(text, parts[2].0 + 1..parts[3].0).is_none());
    assert!(selected(text, 0..usize::MAX).is_none());
}

#[test]
fn exact_reverse_drag_highlight_then_explicit_quote_only() {
    let ctx = Context::default();
    let row = row("A😀 café");
    let g = galley(&ctx, &row.text, 500.);
    let w = witness(key(), &row, &g);
    let mut selection = Selection::default();
    let strong = Arc::strong_count(&g);
    assert!(selection.begin(&w, point(&g, row.text.chars().count())));
    assert!(selection.highlight(&w).is_none()); // no accidental cancel at press
    assert!(selection.extend(&w, point(&g, 1)));
    assert_eq!(selection.highlight(&w), Some(1..row.text.len()));
    assert_eq!(Arc::strong_count(&g), strong); // no retained source allocation
    assert!(selection.release(&w));
    let quote = selection.take_quote(&w).unwrap();
    assert_eq!(quote.text, "😀 café");
    assert_eq!(quote.offset_utf16, 1);
    assert_eq!(quote.length_utf16, 7);
    assert_eq!(quote.bytes, 1..row.text.len());
    assert_eq!(quote.key.scope(), key().scope);
    assert_eq!(quote.key.peer(), row.peer);
    assert_eq!(quote.key.message(), row.id);
    assert_eq!(quote.key.revision(), 1);
    assert!(selection.take_quote(&w).is_none());
    assert!(selection.begin_scalar(&w, 0));
    assert!(selection.extend_scalar(&w, 1));
    assert!(selection.take_quote(&w).is_none()); // no release, no quote
}

#[test]
fn bounded_range_preserves_spaces_and_rejects_oversize_or_empty() {
    let text = format!(" {} ", "😀".repeat(512));
    assert_eq!(selected(&text, 1..text.len() - 1).unwrap().2, 1024);
    assert!(selected(&text, 0..text.len()).is_none());
    let ctx = Context::default();
    let row = row(" x ");
    let g = galley(&ctx, &row.text, 500.);
    let w = witness(key(), &row, &g);
    let mut selection = Selection::default();
    assert!(selection.begin_scalar(&w, 0));
    assert!(selection.extend_scalar(&w, 1)); // whitespace can be intermediate
    assert!(selection.extend_scalar(&w, 3));
    assert!(selection.release(&w));
    assert_eq!(selection.take_quote(&w).unwrap().text, " x ");
    assert!(selection.begin_scalar(&w, 0));
    assert!(selection.extend_scalar(&w, 1));
    assert!(!selection.release(&w)); // whitespace-only is not a quote
    assert!(selection.take_quote(&w).is_none());
}

#[test]
fn current_row_gate_denies_hidden_protected_unknown_and_bad_text() {
    let ctx = Context::default();
    let base = row("ordinary");
    let g = galley(&ctx, &base.text, 500.);
    for case in 0..9 {
        let mut row = base.clone();
        let mut gate = gate();
        match case {
            0 => row.extra.protected = true,
            1 => row.extra.expires = Some(i32::MAX),
            2 => row.extra.scheduled = true,
            3 => row.text_kind = TextKind::Other,
            4 => row.text_kind = TextKind::Acknowledged,
            5 => gate.focused = false,
            6 => gate.visible = false,
            7 => gate.unobscured = false,
            8 => gate.streamer = true,
            _ => unreachable!(),
        }
        assert!(
            Witness::admit(
                key(),
                &row,
                Painted {
                    gate,
                    ..painted(&g)
                },
                true
            )
            .is_none()
        );
    }
    let prefixed = galley(&ctx, "synthetic\nordinary", 500.);
    assert!(Witness::admit(key(), &base, painted(&prefixed), true).is_none());
    assert!(!allowed_chat(PeerId(-1), None));
    assert!(allowed_chat(PeerId(1), None));
    #[cfg(feature = "lab")]
    {
        let mut row = base.clone();
        row.extra.marks = oblique_telegram::Marks::lab(vec![oblique_telegram::Mark::lab(
            0..3,
            oblique_telegram::Style::Spoiler,
        )]);
        assert!(Witness::admit(key(), &row, painted(&g), true).is_none());
        row.extra.marks = oblique_telegram::Marks::lab(vec![oblique_telegram::Mark::lab(
            0..100,
            oblique_telegram::Style::Bold,
        )]);
        assert!(Witness::admit(key(), &row, painted(&g), true).is_none());
    }
}

#[test]
fn stale_scope_pane_row_revision_allocation_or_clip_revokes() {
    let ctx = Context::default();
    let row = row("visible text");
    let g = galley(&ctx, &row.text, 500.);
    let w = witness(key(), &row, &g);
    let mut state = Selection::default();
    for case in 0..4 {
        assert!(state.begin_scalar(&w, 0));
        assert!(state.extend_scalar(&w, 7));
        assert!(state.release(&w));
        let mut k = key();
        match case {
            0 => k.scope.generation += 1,
            1 => k.pane = Pane::Secondary,
            2 => k.history_epoch += 1,
            3 => k.revision += 1,
            _ => unreachable!(),
        }
        let other = witness(k, &row, &g);
        assert!(state.take_quote(&other).is_none());
    }
    assert!(state.begin_scalar(&w, 0));
    assert!(state.extend_scalar(&w, 7));
    assert!(state.release(&w));
    let different = galley(&ctx, &row.text, 80.);
    assert!(!Arc::ptr_eq(&g, &different));
    assert!(
        state
            .take_quote(&witness(key(), &row, &different))
            .is_none()
    );
    assert!(state.begin_scalar(&w, 0));
    assert!(state.extend_scalar(&w, 7));
    assert!(state.release(&w));
    let mut clipped = geometry(&g);
    clipped.clip.set_left(clipped.clip.right() - 3.);
    let w_clip = Witness::admit(
        key(),
        &row,
        Painted {
            geometry: clipped,
            ..painted(&g)
        },
        true,
    )
    .unwrap();
    assert!(state.take_quote(&w_clip).is_none());
    assert!(state.begin_scalar(&w, 0));
    state.reconcile(None);
    assert!(!state.extend_scalar(&w, 2));
}

#[test]
fn model_current_pane_and_repairing_revoke_without_network() {
    let ctx = Context::default();
    let mut model = crate::model::Model::new(key().scope);
    crate::model::fixture::load(&mut model, 3, 5);
    let peer = model.primary.unwrap();
    let target = model.timelines[&peer].rows.back().unwrap().id;
    let g = galley(
        &ctx,
        &model.timelines[&peer].rows.back().unwrap().text,
        500.,
    );
    let mut state = Selection::default();
    {
        let w =
            Witness::current(&model, Pane::Primary, target, Some(PeerId(99)), painted(&g)).unwrap();
        assert!(state.begin_scalar(&w, 0));
        assert!(state.extend_scalar(&w, 2));
        assert!(state.release(&w));
    }
    assert!(
        Witness::current(
            &model,
            Pane::Secondary,
            target,
            Some(PeerId(99)),
            painted(&g)
        )
        .is_none()
    );
    model.ingest(model.scope, oblique_telegram::Event::Repairing);
    assert!(!model.online());
    state.reconcile(
        Witness::current(&model, Pane::Primary, target, Some(PeerId(99)), painted(&g)).as_ref(),
    );
    model.ingest(model.scope, oblique_telegram::Event::Auth(Auth::Authorized));
    assert!(model.waits_for(peer, target).is_some());
    assert!(
        Witness::current(&model, Pane::Primary, target, Some(PeerId(99)), painted(&g)).is_none()
    );
    assert!(state.drag.is_none());
}

#[test]
fn sticky_revocation_on_each_event_and_group_rights() {
    use oblique_telegram::{Event, GroupDetails, GroupRole, Limits};
    let allowed = GroupDetails {
        kind: GroupKind::Group,
        members: Some(3),
        role: Some(GroupRole::Member),
        protected: false,
        admin: Box::new([]),
        personal: None,
        defaults: None,
        community: false,
    };
    assert!(allowed_chat(
        PeerId(-1),
        Some(&GroupInfo::Active(allowed.clone()))
    ));
    assert!(!allowed_chat(PeerId(-1), Some(&GroupInfo::Partial)));
    let mut denied = allowed.clone();
    denied.personal = Some(Limits {
        actions: Box::new([GroupAction::ViewMessages]),
        until_date: 0,
    });
    assert!(!allowed_chat(
        PeerId(-1),
        Some(&GroupInfo::Active(denied.clone()))
    ));
    let ctx = Context::default();
    let row = row("visible text");
    let g = galley(&ctx, &row.text, 500.);
    let w = witness(key(), &row, &g);
    let mut selection = Selection::default();
    for event in [
        Event::Repairing,
        Event::SyncDelayed(true),
        Event::Sharing(vec![(row.peer, true), (row.peer, false)]),
        Event::HistoryReset {
            peer: Some(row.peer),
        },
        Event::Deleted {
            peer: None,
            ids: vec![row.id],
        },
        Event::Message(row.clone()), // even same text is a new projection
        Event::Groups(vec![
            (row.peer, Arc::new(GroupInfo::Active(denied.clone()))),
            (row.peer, Arc::new(GroupInfo::Active(allowed.clone()))),
        ]),
    ] {
        assert!(selection.begin_scalar(&w, 0));
        assert!(selection.extend_scalar(&w, 7));
        assert!(selection.release(&w));
        selection.before_event(&event);
        // No old selection after a later authorization/visibility restoration.
        selection.before_event(&Event::Auth(Auth::Authorized));
        assert!(selection.take_quote(&w).is_none());
    }
}

#[test]
fn pane_authority_is_pass_and_revision_scoped_and_quote_needs_known_other_person() {
    let ctx = Context::default();
    let mut model = crate::model::Model::new(key().scope);
    crate::model::fixture::load(&mut model, 3, 5);
    let peer = model.primary.unwrap();
    let target = model.timelines[&peer].rows.back().unwrap().id;
    let g = galley(
        &ctx,
        &model.timelines[&peer].rows.back().unwrap().text,
        500.,
    );
    let mut selection = Selection::default();

    for owner in [None, Some(peer), Some(PeerId(0))] {
        let w = Witness::current(&model, Pane::Primary, target, owner, painted(&g)).unwrap();
        assert!(selection.begin_scalar(&w, 0));
        assert!(selection.extend_scalar(&w, 2));
        assert!(selection.release(&w));
        assert!(selection.highlight(&w).is_some());
        assert!(selection.take_quote(&w).is_none()); // selection only, not a quote
    }

    let authority = PaneAuthority::current(&model, Pane::Primary, Some(PeerId(99)), 1).unwrap();
    let timeline = model.timelines.get_mut(&peer).unwrap();
    let w = authority.witness(timeline, target, painted(&g)).unwrap();
    assert!(selection.begin_scalar(&w, 0));
    assert!(selection.extend_scalar(&w, 2));
    assert!(selection.release(&w));
    assert!(selection.take_quote(&w).is_some());
    assert!(
        authority
            .witness(
                timeline,
                target,
                Painted {
                    pass: 2,
                    ..painted(&g)
                }
            )
            .is_none()
    );
    timeline.shared_revision += 1;
    assert!(authority.witness(timeline, target, painted(&g)).is_none());

    let mut group_row = row("ordinary group");
    let mut group_key = key();
    group_key.peer = PeerId(-1);
    group_row.peer = group_key.peer;
    let group_galley = galley(&ctx, &group_row.text, 500.);
    // Even an inconsistent caller cannot permit a negative/group peer to send.
    let group = Witness::admit(group_key, &group_row, painted(&group_galley), true).unwrap();
    assert!(selection.begin_scalar(&group, 0));
    assert!(selection.extend_scalar(&group, 8));
    assert!(selection.release(&group));
    assert!(selection.highlight(&group).is_some());
    assert!(selection.take_quote(&group).is_none());
}

#[test]
fn actual_history_drag_menu_stages_only_explicit_quote_and_keeps_draft() {
    use eframe::egui::{Event, Modifiers, OutputCommand, PointerButton, Shape};
    use oblique_telegram::{Command, Event as WireEvent};
    let ctx = Context::default();
    let mut model = crate::model::Model::new(key().scope);
    crate::model::fixture::load(&mut model, 3, 5);
    model.ingest(model.scope, WireEvent::Owner(PeerId(99)));
    let peer = model.primary.unwrap();
    let text = "A😀 B current quote";
    let target = model
        .timelines
        .get_mut(&peer)
        .unwrap()
        .rows
        .back_mut()
        .unwrap();
    target.text = text.to_owned();
    target.text_kind = TextKind::Plain;
    target.extra = Extra::default();
    model.timelines.get_mut(&peer).unwrap().passive = true;
    let mut settings = crate::profile::Settings::default();
    let mut time = 0.;
    let mut draw = |m: &mut crate::model::Model, events: Vec<Event>| {
        time += 0.05;
        let p = settings.theme.palette(false);
        let mut out = ctx.run_ui(
            RawInput {
                focused: true,
                time: Some(time),
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1500., 760.))),
                ..Default::default()
            },
            |ui| {
                p.apply(ui);
                super::super::render(ui, m, &mut settings, p, &mut Default::default());
            },
        );
        assert!(
            out.platform_output
                .commands
                .iter()
                .all(|c| !matches!(c, OutputCommand::CopyText(_)))
        );
        let labels: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some((
                    t.galley.text().to_owned(),
                    t.pos,
                    t.galley.clone(),
                    s.clip_rect,
                )),
                _ => None,
            })
            .collect();
        out.textures_delta.clear();
        labels
    };
    let mut labels = Vec::new();
    for _ in 0..3 {
        labels = draw(&mut model, vec![]);
    }
    let (_, origin, g, _) = labels
        .iter()
        .find(|(t, ..)| t == text)
        .expect("actual ordinary body");
    let start = *origin + g.pos_from_cursor(CCursor::new(1)).center().to_vec2();
    let end = *origin + g.pos_from_cursor(CCursor::new(4)).center().to_vec2();
    let middle = *origin + g.pos_from_cursor(CCursor::new(2)).center().to_vec2();
    let event = |button, pressed, pos| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    };
    model.commands.clear();
    let _ = draw(
        &mut model,
        vec![
            Event::PointerMoved(start),
            event(PointerButton::Primary, true, start),
        ],
    );
    let _ = draw(&mut model, vec![Event::PointerMoved(end)]);
    let _ = draw(&mut model, vec![event(PointerButton::Primary, false, end)]);
    assert!(!model.text_selection.has_pending(peer));
    assert!(
        model.timelines[&peer].passive,
        "selection must not activate read"
    );
    assert!(model.commands.iter().all(|c| !matches!(
        c,
        Command::Read { .. } | Command::Typing(_) | Command::Send { .. }
    )));
    let _ = draw(
        &mut model,
        vec![
            Event::PointerMoved(middle),
            event(PointerButton::Secondary, true, middle),
        ],
    );
    let _ = draw(
        &mut model,
        vec![event(PointerButton::Secondary, false, middle)],
    );
    let labels = draw(&mut model, vec![]);
    let (_, origin, g, _) = labels
        .iter()
        .find(|(t, ..)| t == "Ответить с цитатой")
        .expect("actual context menu action");
    let choice = *origin + g.size() * 0.5;
    let _ = draw(
        &mut model,
        vec![
            Event::PointerMoved(choice),
            event(PointerButton::Primary, true, choice),
        ],
    );
    let _ = draw(
        &mut model,
        vec![event(PointerButton::Primary, false, choice)],
    );
    assert!(model.text_selection.has_pending(peer));
    assert!(
        model.timelines[&peer].passive,
        "quote menu must not activate read"
    );
    assert_eq!(model.text_selection.preview(&model, peer), Some("😀 B"));
    assert!(!model.replies.contains_key(&peer));
    // The explicit submit creates only the typed quote command.
    model.drafts.insert(peer.0, "my reply".into());
    model.commands.clear();
    model.request_send(peer);
    let command = model.commands.pop().expect("typed quote submission");
    let (request, weak) = match &command {
        Command::SendQuote {
            scope,
            request,
            peer: to,
            text,
            quote,
            ticket,
            ..
        } => {
            assert_eq!((*scope, *to), (model.scope, peer));
            assert_eq!(text, "my reply");
            assert!(quote.valid_for(*scope, *to));
            assert_eq!(
                quote.message_id(),
                model.timelines[&peer].rows.back().unwrap().id
            );
            assert!(ticket.strong_count() > 0);
            (*request, ticket.clone())
        }
        _ => panic!("ordinary fallback is forbidden"),
    };
    assert!(model.text_selection.waiting(peer));
    // Ordinary send handoff opens a fresh composer immediately while the
    // original exact draft remains durable until worker staging or failure.
    assert!(model.composer(peer).is_empty());
    assert_eq!(
        model.drafts.get(&peer.0).map(String::as_str),
        Some("my reply")
    );
    model.request_send(peer);
    assert!(
        model
            .commands
            .iter()
            .all(|c| !matches!(c, Command::Send { .. } | Command::SendQuote { .. }))
    );
    // A close and reopen in the same event cannot revive the submitted lease.
    model.ingest(
        model.scope,
        WireEvent::Sharing(vec![(peer, true), (peer, false)]),
    );
    assert_eq!(weak.strong_count(), 0);
    model.ingest(
        model.scope,
        WireEvent::SendFailed {
            peer,
            request,
            error: oblique_telegram::Failure::Stale,
        },
    );
    assert!(model.text_selection.has_pending(peer));
    assert!(!model.text_selection.waiting(peer));
    assert_eq!(model.composer(peer), "my reply");
    assert!(!model.replies.contains_key(&peer));
    assert!(model.text_selection.preview(&model, peer).is_none());
    model.request_send(peer);
    assert!(
        model
            .commands
            .iter()
            .all(|c| !matches!(c, Command::Send { .. } | Command::SendQuote { .. }))
    );
    model.text_selection.cancel_pending(peer);
    assert!(!model.text_selection.has_pending(peer));
}

pub(crate) fn staged_quote_model() -> (crate::model::Model, PeerId, MessageId) {
    let ctx = Context::default();
    let mut model = crate::model::Model::new(key().scope);
    crate::model::fixture::load(&mut model, 3, 5);
    model.ingest(model.scope, oblique_telegram::Event::Owner(PeerId(99)));
    let peer = model.primary.unwrap();
    let row = model
        .timelines
        .get_mut(&peer)
        .unwrap()
        .rows
        .back_mut()
        .unwrap();
    row.text = "A😀 quote".to_owned();
    let target = row.id;
    let g = galley(&ctx, &row.text, 500.);
    let mut state = std::mem::take(&mut model.text_selection);
    {
        let w =
            Witness::current(&model, Pane::Primary, target, Some(PeerId(99)), painted(&g)).unwrap();
        assert!(state.selection.begin_scalar(&w, 1));
        assert!(state.selection.extend_scalar(&w, 3));
        assert!(state.selection.release(&w));
        assert!(state.stage(&w));
    }
    model.text_selection = state;
    model.drafts.insert(peer.0, "response".into());
    model.commands.clear();
    (model, peer, target)
}

#[test]
fn quote_ticket_survives_pending_and_drops_only_matching_terminal_receipt() {
    use oblique_telegram::{Command, Event, SendOptions};
    let (mut model, peer, target) = staged_quote_model();
    model.request_send(peer);
    let command = model.commands.pop().unwrap();
    let (request, ticket) = match &command {
        Command::SendQuote {
            request, ticket, ..
        } => (*request, ticket.clone()),
        _ => panic!("typed quote expected"),
    };
    model.ingest(
        model.scope,
        Event::Pending {
            request: Some(request),
            peer,
            random_id: 17,
            text: "response".into(),
            reply_to: Some(target),
            options: SendOptions::default(),
        },
    );
    assert_eq!(
        ticket.strong_count(),
        1,
        "Pending precedes worker final privacy gate"
    );
    assert!(!model.text_selection.waiting(peer));
    assert!(
        model
            .pending
            .iter()
            .any(|p| p.id == 17 && p.reply_to == Some(target))
    );
    assert!(model.composer(peer).is_empty());
    model.ingest(
        model.scope,
        Event::Sent {
            peer,
            random_id: 18,
            id: MessageId(200),
        },
    );
    assert_eq!(ticket.strong_count(), 1);
    model.ingest(
        model.scope,
        Event::Sent {
            peer,
            random_id: 17,
            id: MessageId(201),
        },
    );
    assert_eq!(ticket.strong_count(), 0);
    assert!(model.pending.iter().all(|p| p.id != 17));
    assert!(!model.text_selection.has_pending(peer));
}

#[test]
fn durable_pending_can_be_explicitly_retried_after_ticket_revocation_without_quote_text() {
    use oblique_telegram::{Command, Event, SendOptions};
    let (mut model, peer, target) = staged_quote_model();
    model.request_send(peer);
    let command = model.commands.pop().unwrap();
    let (request, ticket) = match &command {
        Command::SendQuote {
            request, ticket, ..
        } => (*request, ticket.clone()),
        _ => panic!("typed quote expected"),
    };
    model.ingest(
        model.scope,
        Event::Pending {
            request: Some(request),
            peer,
            random_id: 19,
            text: "response".into(),
            reply_to: Some(target),
            options: SendOptions::default(),
        },
    );
    model.text_selection.revoke();
    assert_eq!(ticket.strong_count(), 0);
    assert!(model.pending.iter().any(|p| p.id == 19));
    assert!(!model.text_selection.has_pending(peer));
    model.ingest(
        model.scope,
        Event::SendFailed {
            peer,
            request,
            error: oblique_telegram::Failure::Stale,
        },
    );
    assert!(model.pending.iter().any(|p| p.id == 19));
    assert!(model.commands.iter().all(|c| !matches!(
        c,
        Command::Send { .. } | Command::SendQuote { .. } | Command::Retry(_)
    )));
    // Existing pending-row Retry is explicit; worker validates durable salted
    // guard and never reconstructs an ordinary reply from this UI.
    model.commands.push(Command::Retry(19));
    assert!(matches!(model.commands.last(), Some(Command::Retry(19))));
}

#[test]
fn paste_confirmation_is_bound_to_the_quote_choice_and_never_downgrades() {
    use oblique_telegram::Command;
    let (mut model, peer, _) = staged_quote_model();
    let prompt = crate::paste_guard::Prompt::new(&model, peer, false);
    assert!(prompt.current(&model));
    model.guard.pending = Some(prompt);
    let mut state = std::mem::take(&mut model.text_selection);
    state.revalidate_model(&model); // same composer warning retains current quote
    model.text_selection = state;
    assert!(model.guard.pending.as_ref().unwrap().current(&model));
    assert!(model.text_selection.preview(&model, peer).is_some());
    model.text_selection.revoke();
    assert!(!model.guard.pending.as_ref().unwrap().current(&model));
    model.confirm_send();
    assert!(
        model
            .commands
            .iter()
            .all(|c| !matches!(c, Command::Send { .. } | Command::SendQuote { .. }))
    );
    assert_eq!(model.composer(peer), "response");
}

/// Enter has been pressed. What the person opens next must not take the
/// message back, and what makes the quote wrong must.
#[test]
fn a_sent_quote_goes_out_whatever_is_opened_next() {
    use crate::{actions, model::Model};
    use oblique_telegram::{Command, Event};
    let look = |model: &mut Model| {
        let mut state = std::mem::take(&mut model.text_selection);
        state.revalidate_model(model);
        model.text_selection = state;
    };
    type Act = fn(&mut Model, PeerId, MessageId);
    let goes_on: [(&str, Act); 7] = [
        ("nothing", |_, _, _| ()),
        ("another chat", |m, _, _| m.open(PeerId(2))),
        ("the choice of a second chat", |m, _, _| m.split_pick = true),
        ("another page or a photograph", |m, _, _| {
            m.text_selection.cover()
        }),
        ("another window", |m, _, _| m.text_selection.pause()),
        ("an edit of another message", |m, peer, _| {
            let rows = &m.timelines[&peer].rows;
            let row = rows.iter().find(|r| r.outgoing).unwrap();
            m.change = actions::Change::new(m.scope, row, actions::Operation::Edit);
            assert!(m.change.is_some());
        }),
        ("a change of an earlier message", |m, peer, _| {
            let mut row = m.timelines[&peer].rows[0].clone();
            row.text = "changed".into();
            m.ingest(m.scope, Event::Message(row));
        }),
    ];
    let ends: [(&str, Act); 5] = [
        ("a lock", |m, _, _| m.text_selection.revoke()),
        ("the message is gone", |m, peer, id| {
            let (peer, ids) = (Some(peer), vec![id]);
            m.ingest(m.scope, Event::Deleted { peer, ids });
        }),
        ("the message has changed", |m, peer, _| {
            let mut row = m.timelines[&peer].rows.back().unwrap().clone();
            row.text = "changed".into();
            m.ingest(m.scope, Event::Message(row));
        }),
        ("copying is forbidden", |m, peer, _| {
            m.ingest(m.scope, Event::Sharing(vec![(peer, true)]));
        }),
        ("no connection", |m, _, _| {
            m.ingest(m.scope, Event::Repairing);
        }),
    ];
    for (acts, left) in [(&goes_on[..], 1), (&ends[..], 0)] {
        for (name, act) in acts {
            let (mut model, peer, target) = staged_quote_model();
            model.request_send(peer);
            let command = model.commands.pop().unwrap();
            let Command::SendQuote { ticket, .. } = &command else {
                panic!("typed quote expected");
            };
            assert_eq!(ticket.strong_count(), 1);
            act(&mut model, peer, target);
            look(&mut model);
            assert_eq!(ticket.strong_count(), left, "{name}");
        }
    }
}

/// The browser, a dictionary, a call: the quote is still there afterwards.
#[test]
fn a_chosen_quote_waits_while_another_window_is_in_front() {
    let (mut model, peer, _) = staged_quote_model();
    let mut settings = crate::profile::Settings::default();
    let ctx = Context::default();
    for (time, focused) in [(1., true), (2., false), (3., true)] {
        let p = settings.theme.palette(false);
        let mut out = ctx.run_ui(
            RawInput {
                focused,
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 760.))),
                ..Default::default()
            },
            |ui| {
                p.apply(ui);
                super::super::render(ui, &mut model, &mut settings, p, &mut Default::default());
            },
        );
        out.textures_delta.clear();
        assert!(model.text_selection.has_current_quote(&model, peer));
        assert!(!model.text_selection.blocked(peer));
    }
    model.text_selection.cover();
    assert!(!model.text_selection.has_current_quote(&model, peer));
}

#[test]
fn a_hidden_second_chat_ends_what_is_chosen_there_and_nothing_that_is_sent() {
    use oblique_telegram::{Command, Event, SendOptions};
    let (mut model, primary, primary_id) = staged_quote_model();
    let secondary = PeerId(2);
    model.split_pick = true;
    model.open(secondary);
    crate::model::fixture::populate(&mut model, secondary, 5);
    assert_eq!(model.secondary, Some(secondary));
    model.commands.clear();
    let submit = |model: &mut crate::model::Model, peer, target, random_id| {
        model.request_send(peer);
        let command = model.commands.pop().unwrap();
        let (request, ticket) = match &command {
            Command::SendQuote {
                request, ticket, ..
            } => (*request, ticket.clone()),
            _ => panic!("typed quote expected"),
        };
        model.ingest(
            model.scope,
            Event::Pending {
                request: Some(request),
                peer,
                random_id,
                text: "response".into(),
                reply_to: Some(target),
                options: SendOptions::default(),
            },
        );
        assert_eq!(ticket.strong_count(), 1);
        assert!(!model.text_selection.has_pending(peer));
        ticket
    };
    let primary_ticket = submit(&mut model, primary, primary_id, 31);
    let ctx = Context::default();
    let row = model
        .timelines
        .get_mut(&secondary)
        .unwrap()
        .rows
        .back_mut()
        .unwrap();
    row.text = "A😀 quote".into();
    let secondary_id = row.id;
    let g = galley(&ctx, &row.text, 500.);
    let choose = |model: &mut crate::model::Model| {
        let mut state = std::mem::take(&mut model.text_selection);
        {
            let w = Witness::current(
                model,
                Pane::Secondary,
                secondary_id,
                Some(PeerId(99)),
                painted(&g),
            )
            .unwrap();
            assert!(state.selection.begin_scalar(&w, 1));
            assert!(state.selection.extend_scalar(&w, 3));
            assert!(state.selection.release(&w));
            assert!(state.stage(&w));
        }
        model.text_selection = state;
    };
    choose(&mut model);
    model.drafts.insert(secondary.0, "response".into());
    let secondary_ticket = submit(&mut model, secondary, secondary_id, 32);
    let mut settings = crate::profile::Settings::default();
    let mut draw = |m: &mut crate::model::Model, width, time| {
        let p = settings.theme.palette(false);
        let mut out = ctx.run_ui(
            RawInput {
                focused: true,
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 760.))),
                ..Default::default()
            },
            |ui| {
                p.apply(ui);
                super::super::render(ui, m, &mut settings, p, &mut Default::default());
            },
        );
        out.textures_delta.clear();
    };
    draw(&mut model, 1500., 1.);
    assert_eq!(primary_ticket.strong_count(), 1);
    assert_eq!(secondary_ticket.strong_count(), 1);
    draw(&mut model, 900., 2.);
    assert_eq!(model.secondary, Some(secondary));
    assert_eq!(primary_ticket.strong_count(), 1);
    assert_eq!(secondary_ticket.strong_count(), 1);
    assert!(model.pending.iter().any(|p| p.id == 32));
    assert!(!model.text_selection.has_pending(secondary));
    draw(&mut model, 1500., 3.);
    choose(&mut model);
    draw(&mut model, 1500., 4.);
    assert!(!model.text_selection.blocked(secondary));
    draw(&mut model, 900., 5.);
    assert!(model.text_selection.blocked(secondary));
}

#[test]
fn actual_ordinary_body_click_acknowledges_only_after_release() {
    use eframe::egui::{Event, Modifiers, PointerButton, Shape};
    use oblique_telegram::Command;
    let ctx = Context::default();
    let mut model = crate::model::Model::new(key().scope);
    crate::model::fixture::load(&mut model, 3, 5);
    let peer = model.primary.unwrap();
    let body = "An ordinary visible message";
    model
        .timelines
        .get_mut(&peer)
        .unwrap()
        .rows
        .back_mut()
        .unwrap()
        .text = body.into();
    model.timelines.get_mut(&peer).unwrap().passive = true;
    model.dialogs[model.indices[&peer]].unread = 5;
    let mut settings = crate::profile::Settings::default();
    let mut time = 0.;
    let mut draw = |m: &mut crate::model::Model, events| {
        time += 0.05;
        let p = settings.theme.palette(false);
        let mut out = ctx.run_ui(
            RawInput {
                focused: true,
                time: Some(time),
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1500., 760.))),
                ..Default::default()
            },
            |ui| {
                p.apply(ui);
                super::super::render(ui, m, &mut settings, p, &mut Default::default());
            },
        );
        let point = out.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == body => {
                Some(t.pos + t.galley.pos_from_cursor(CCursor::new(4)).center().to_vec2())
            }
            _ => None,
        });
        out.textures_delta.clear();
        point
    };
    let mut point = None;
    for _ in 0..4 {
        point = draw(&mut model, vec![]);
    }
    let pos = point.expect("actual ordinary body");
    model.commands.clear();
    let click = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    draw(&mut model, vec![Event::PointerMoved(pos), click(true)]);
    assert!(model.timelines[&peer].passive);
    assert!(
        model
            .commands
            .iter()
            .all(|c| !matches!(c, Command::Read { .. }))
    );
    draw(&mut model, vec![click(false)]);
    assert!(!model.timelines[&peer].passive);
    assert_eq!(
        model
            .commands
            .iter()
            .filter(|c| matches!(c, Command::Read {peer: p, ..} if *p == peer))
            .count(),
        1
    );
    assert!(!model.text_selection.has_pending(peer));
}
