// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use egui::{Context, Event as Input};
use oblique_telegram::{AccountId, Auth, Event, GroupInfo};

const A: PeerId = PeerId(1);
const SAVE: &str = "Сохранить изменения";
const CHECK: &str = "Проверить сообщение";

fn editing() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    crate::model::fixture::load(&mut m, 2, 2);
    m.commands.clear();
    let row = &m.timelines[&A].rows[1];
    let mut change = Change::new(m.scope, row, Operation::Edit).unwrap();
    change.replacement = "Новый текст".into();
    m.change = Some(change);
    m
}

fn submit(m: &mut Model) -> oblique_telegram::FailureScope {
    let mut change = m.change.take().unwrap();
    let scope = change.command(m).unwrap().failure_scope();
    assert!(change.command(m).is_none());
    m.change = Some(change);
    scope
}

fn draw(ctx: &Context, m: &mut Model, events: Vec<Input>, label: &str) -> Option<egui::Pos2> {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420., 480.));
    let out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            focused: true,
            events,
            ..Default::default()
        },
        |ui| {
            let p = crate::theme::Theme::default().palette(false);
            p.apply(ui);
            confirm(ctx, m, p);
        },
    );
    let point = out.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == label => {
            let rect = crate::text_layout_bounds(t);
            assert!(screen.intersect(s.clip_rect).contains_rect(rect));
            Some(rect.center())
        }
        _ => None,
    });
    out.drop_without_applying_deltas();
    point
}

fn click(ctx: &Context, m: &mut Model, label: &str) {
    draw(ctx, m, vec![], "");
    let pos = draw(ctx, m, vec![], label).expect("visible button");
    let button = |pressed| Input::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    draw(ctx, m, vec![Input::PointerMoved(pos), button(true)], "");
    draw(ctx, m, vec![button(false)], "");
}

/// The window was busy, and egui gives the click to the place where the pointer
/// has gone in the meantime.
#[test]
fn a_click_on_one_button_never_counts_for_the_other() {
    const CANCEL: &str = "Отмена";
    for (pressed, ends) in [(CANCEL, SAVE), (SAVE, CANCEL)] {
        let ctx = Context::default();
        let mut m = editing();
        draw(&ctx, &mut m, vec![], "");
        let pos = draw(&ctx, &mut m, vec![], pressed).unwrap();
        let end = draw(&ctx, &mut m, vec![], ends).unwrap();
        let button = |pressed| Input::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        let events = vec![
            Input::PointerMoved(pos),
            button(true),
            button(false),
            Input::PointerMoved(end),
        ];
        draw(&ctx, &mut m, events, "");
        assert!(m.commands.is_empty(), "{pressed}");
        // What was typed is still there.
        assert!(m.change.as_ref().unwrap().replacement == "Новый текст");
        click(&ctx, &mut m, SAVE);
        assert_eq!(m.commands.len(), 1);
    }
}

#[test]
fn edit_keeps_the_entire_text_on_refusal_and_never_resubmits_automatically() {
    for error in [
        Failure::Denied,
        Failure::Busy,
        Failure::FloodWait(123),
        Failure::Timeout,
        Failure::Unconfirmed,
    ] {
        let ctx = Context::default();
        let mut m = editing();
        let text = "Я".repeat(4096);
        m.change.as_mut().unwrap().replacement = text.clone();
        click(&ctx, &mut m, SAVE);
        let scope = m.commands.pop().unwrap().failure_scope();
        assert!(draw(&ctx, &mut m, vec![], SAVE).is_none());
        assert!(draw(&ctx, &mut m, vec![], "Сохраняем изменения…").is_some());
        m.ingest(m.scope, scope.failed(error));
        draw(&ctx, &mut m, vec![], "");
        let change = m.change.as_ref().unwrap();
        assert_eq!(change.replacement, text);
        assert!(matches!(change.state, EditState::Rejected(e) if e == error));
        assert!(!change.confirmed && change.pending().is_none());
        if !matches!(error, Failure::Timeout | Failure::Unconfirmed) {
            assert!(draw(&ctx, &mut m, vec![], &crate::errors::network(error)).is_some());
        }
        assert!(m.drafts.is_empty() && m.commands.is_empty() && !m.draft_changed);
        assert!(draw(&ctx, &mut m, vec![], SAVE).is_none());
        click(&ctx, &mut m, CHECK);
        let Command::CheckEdit {
            request,
            peer,
            id,
            ref expected,
            ..
        } = m.commands.pop().unwrap()
        else {
            panic!()
        };
        assert_eq!(expected, &m.timelines[&A].rows[1].text);
        assert!(draw(&ctx, &mut m, vec![], SAVE).is_none());
        m.ingest(m.scope, Event::EditChecked { request, peer, id });
        assert!(m.commands.is_empty());
        click(&ctx, &mut m, SAVE);
        assert!(m.commands.is_empty());
        click(&ctx, &mut m, "Я подтверждаю повторное сохранение");
        click(&ctx, &mut m, SAVE);
        assert!(
            matches!(m.commands.as_slice(), [Command::Edit { text: sent, .. }] if sent == &text)
        );
        m.ingest(m.scope, scope.failed(Failure::Denied));
        assert!(m.change.as_ref().unwrap().pending().is_some());
        let mut ack = m.timelines[&A].rows[1].clone();
        ack.text = text;
        ack.edited = true;
        m.ingest(m.scope, Event::Message(ack));
        assert!(m.change.is_none());
    }
}

#[test]
fn timeout_warning_survives_rechecks_and_manual_retry_in_a_small_window() {
    for error in [Failure::Timeout, Failure::Unconfirmed] {
        let ctx = Context::default();
        let mut m = editing();
        click(&ctx, &mut m, SAVE);
        let failure = m.commands.pop().unwrap().failure_scope().failed(error);
        m.ingest(m.scope, failure);
        for check_again in [true, false] {
            assert!(draw(&ctx, &mut m, vec![], LATE_WRITE).is_some());
            assert!(draw(&ctx, &mut m, vec![], "Новый текст").is_some());
            assert!(m.commands.is_empty());
            click(&ctx, &mut m, CHECK);
            assert!(draw(&ctx, &mut m, vec![], LATE_WRITE).is_some());
            let check = m.commands.pop().unwrap();
            let Command::CheckEdit {
                request, peer, id, ..
            } = check
            else {
                panic!()
            };
            if check_again {
                m.ingest(m.scope, check.failure_scope().failed(Failure::Busy));
            } else {
                m.ingest(m.scope, Event::EditChecked { request, peer, id });
            }
        }
        assert!(draw(&ctx, &mut m, vec![], LATE_WRITE).is_some());
        assert!(
            draw(
                &ctx,
                &mut m,
                vec![],
                "На момент проверки текст совпал с исходным."
            )
            .is_some()
        );
        assert!(draw(&ctx, &mut m, vec![], "Новый текст").is_some());
        click(&ctx, &mut m, SAVE);
        assert!(m.commands.is_empty());
        click(&ctx, &mut m, "Я подтверждаю повторное сохранение");
        assert!(m.commands.is_empty());
        click(&ctx, &mut m, SAVE);
        assert!(
            matches!(m.commands.as_slice(), [Command::Edit { text, .. }] if text == "Новый текст")
        );
        assert!(draw(&ctx, &mut m, vec![], LATE_WRITE).is_some());
        let failure = m
            .commands
            .pop()
            .unwrap()
            .failure_scope()
            .failed(Failure::Denied);
        m.ingest(m.scope, failure);
        assert!(draw(&ctx, &mut m, vec![], LATE_WRITE).is_some());
        click(&ctx, &mut m, "Отмена");
        assert!(m.change.is_none() && m.commands.is_empty());
        assert_eq!(m.notice.as_deref(), Some(LATE_WRITE));
    }
}

#[test]
fn delayed_write_after_a_matching_read_revokes_the_retry() {
    let ctx = Context::default();
    let mut m = editing();
    let failure = submit(&mut m).failed(Failure::Timeout);
    m.ingest(m.scope, failure);
    click(&ctx, &mut m, CHECK);
    let Command::CheckEdit {
        request, peer, id, ..
    } = m.commands.pop().unwrap()
    else {
        panic!()
    };
    m.ingest(m.scope, Event::EditChecked { request, peer, id });
    click(&ctx, &mut m, "Я подтверждаю повторное сохранение");
    let mut ack = m.timelines[&A].rows[1].clone();
    ack.text = "Новый текст".into();
    ack.edited = true;
    m.ingest(m.scope, Event::Message(ack));
    assert!(m.change.is_none() && m.commands.is_empty());
}

#[test]
fn read_timeout_alone_is_not_an_uncertain_write() {
    let ctx = Context::default();
    let mut m = editing();
    let refused = submit(&mut m).failed(Failure::Denied);
    m.ingest(m.scope, refused);
    let timeout = submit(&mut m).failed(Failure::Timeout);
    m.ingest(m.scope, timeout);
    draw(&ctx, &mut m, vec![], "");
    assert!(draw(&ctx, &mut m, vec![], LATE_WRITE).is_none());
    assert!(draw(&ctx, &mut m, vec![], CHECK).is_some());
    assert!(draw(&ctx, &mut m, vec![], SAVE).is_none());
    assert!(m.commands.is_empty());
}

#[test]
fn edit_failure_matches_only_the_active_submission_and_cancel_prevents_reopening() {
    let ctx = Context::default();
    let mut m = editing();
    let scope = submit(&mut m);
    let change = m.change.as_ref().unwrap();
    let request = change.pending().unwrap();
    let id = change.id;
    let err = |peer, id| Event::EditFailed {
        peer,
        id,
        request,
        error: Failure::Denied,
    };
    m.ingest(
        Scope {
            generation: 2,
            ..m.scope
        },
        err(A, id),
    );
    m.ingest(
        Scope {
            account: AccountId(2),
            ..m.scope
        },
        err(A, id),
    );
    m.ingest(m.scope, err(PeerId(2), id));
    m.ingest(m.scope, err(A, MessageId(id.0 + 1)));
    m.ingest(m.scope, Event::Failed(Failure::Busy));
    assert_eq!(m.change.as_ref().unwrap().pending(), Some(request));
    m.ingest(
        m.scope,
        Event::EditChecked {
            request,
            peer: A,
            id,
        },
    );
    assert!(matches!(
        m.change.as_ref().unwrap().state,
        EditState::Saving(_)
    ));
    click(&ctx, &mut m, "Закрыть");
    assert!(m.change.is_none());
    assert!(
        m.notice
            .as_deref()
            .is_some_and(|s| s.contains("Результат правки неизвестен"))
    );
    m.ingest(m.scope, scope.failed(Failure::Denied));
    assert!(m.change.is_none());
}

#[test]
fn failed_or_stale_edit_checks_never_enable_a_write_and_closing_revokes_the_check() {
    let ctx = Context::default();
    let mut m = editing();
    let failure = submit(&mut m).failed(Failure::Denied);
    m.ingest(m.scope, failure);
    click(&ctx, &mut m, CHECK);
    let first = m.commands.pop().unwrap();
    let Command::CheckEdit {
        peer,
        id,
        request,
        ref ticket,
        ..
    } = first
    else {
        panic!()
    };
    assert!(ticket.upgrade().is_some());
    let checked = |request| Event::EditChecked { request, peer, id };
    m.ingest(m.scope, checked(request + 1));
    m.ingest(
        Scope {
            generation: 2,
            ..m.scope
        },
        checked(request),
    );
    assert_eq!(m.change.as_ref().unwrap().pending(), Some(request));
    m.ingest(m.scope, first.failure_scope().failed(Failure::Changed));
    assert!(ticket.upgrade().is_none());
    assert_eq!(
        m.change.as_ref().map(|change| change.replacement.as_str()),
        Some("Новый текст")
    );
    assert!(draw(&ctx, &mut m, vec![], SAVE).is_none());
    click(&ctx, &mut m, CHECK);
    let retry = m.commands.pop().unwrap();
    let Command::CheckEdit {
        request: next,
        ref ticket,
        ..
    } = retry
    else {
        panic!()
    };
    m.ingest(m.scope, checked(request));
    assert_eq!(m.change.as_ref().unwrap().pending(), Some(next));
    click(&ctx, &mut m, "Закрыть");
    assert!(ticket.upgrade().is_none());
    m.ingest(m.scope, checked(next));
    assert!(m.change.is_none() && m.commands.is_empty());
}

#[test]
fn history_reset_revokes_only_affected_queued_edit_checks() {
    for affected in [Some(A), None] {
        let ctx = Context::default();
        let mut m = editing();
        let failure = submit(&mut m).failed(Failure::Denied);
        m.ingest(m.scope, failure);
        click(&ctx, &mut m, CHECK);
        let (request, id, ticket) = match m.commands.as_slice() {
            [
                Command::CheckEdit {
                    peer: A,
                    request,
                    id,
                    ticket,
                    ..
                },
            ] => (*request, *id, ticket.clone()),
            _ => panic!("expected one queued check"),
        };
        let other = PeerId(2);
        assert!(m.dialog(other).is_some());
        m.ingest(m.scope, Event::HistoryReset { peer: Some(other) });
        assert!(ticket.upgrade().is_some());
        assert_eq!(m.change.as_ref().unwrap().pending(), Some(request));
        assert!(matches!(
            m.commands.as_slice(),
            [Command::CheckEdit { peer: A, .. }]
        ));

        m.ingest(m.scope, Event::HistoryReset { peer: affected });
        assert!(ticket.upgrade().is_none() && m.change.is_none());
        m.ingest(
            m.scope,
            Event::EditChecked {
                request,
                peer: A,
                id,
            },
        );
        assert!(m.change.is_none());
        assert!(matches!(
            m.commands.as_slice(),
            [Command::History {
                peer: A,
                before: None,
                ..
            }]
        ));
    }
}

#[test]
fn edit_does_not_survive_an_inaccessible_deleted_or_replaced_revision() {
    for rejected in [false, true] {
        for variant in 0..6 {
            let mut m = editing();
            let scope = submit(&mut m);
            let mut row = m.timelines[&A].rows[1].clone();
            if rejected {
                m.ingest(m.scope, scope.failed(Failure::FloodWait(9)));
            }
            let event = match variant {
                0 => Event::Auth(Auth::Offline),
                1 => Event::Deleted {
                    peer: None,
                    ids: vec![row.id],
                },
                2 => {
                    row.text = "Другая правка".into();
                    Event::Message(row)
                }
                3 => {
                    m.dialogs[0].group = Some(GroupInfo::Unavailable.into());
                    Event::Groups(vec![(A, GroupInfo::Unavailable.into())])
                }
                4 if !rejected => scope.failed(Failure::Stale),
                5 if !rejected => scope.failed(Failure::UnknownPeer),
                _ => continue,
            };
            m.ingest(m.scope, event);
            assert!(m.change.is_none());
            m.ingest(m.scope, scope.failed(Failure::Denied));
            assert!(m.change.is_none() && m.drafts.is_empty());
        }
    }
}

#[test]
fn a_closed_edit_keeps_the_doubt_about_another_chat() {
    use crate::chats::removal::LEAVE_UNKNOWN;
    for late in [true, false] {
        let ctx = Context::default();
        let mut m = editing();
        m.warn(LEAVE_UNKNOWN);
        let scope = submit(&mut m);
        if late {
            m.ingest(m.scope, scope.failed(Failure::Timeout));
        }
        let close = if late {
            "Отмена"
        } else {
            "Закрыть"
        };
        click(&ctx, &mut m, close);
        assert!(m.change.is_none() && m.error);
        let told = m.notice.unwrap();
        assert!(told.starts_with("Результат правки неизвестен."), "{told}");
        assert!(told.ends_with(LEAVE_UNKNOWN), "{told}");
    }
}

#[test]
fn a_lock_tells_what_happens_to_a_correction() {
    let told = |mut m: Model| {
        lock(&mut m);
        assert!(m.change.is_none() && !m.error);
        m.last_advice()
    };
    assert_eq!(told(editing()).as_deref(), Some(LOST));
    // Telegram may still get this one.
    let mut m = editing();
    let scope = submit(&mut m);
    assert_eq!(told(m).as_deref(), Some(UNKNOWN));
    let mut m = editing();
    submit(&mut m);
    m.ingest(m.scope, scope.failed(Failure::Timeout));
    assert!(m.change.as_ref().unwrap().unconfirmed_write);
    assert_eq!(told(m).as_deref(), Some(UNKNOWN));
    // Nothing has been typed here.
    for operation in [Operation::Edit, Operation::Replace] {
        let mut m = editing();
        let row = m.timelines[&A].rows[1].clone();
        m.change = Change::new(m.scope, &row, operation);
        assert!(m.change.is_some());
        assert_eq!(told(m), None);
    }
}

/// Telegram describes the chat again and then its messages.
fn renewed(m: &mut Model, before: impl FnOnce(&mut Model)) {
    let rows = m.timelines[&A].rows.iter().cloned().collect();
    let row = m.dialog(A).unwrap().clone();
    m.ingest(m.scope, Event::Auth(Auth::Authorized));
    m.commands.clear();
    let page = Event::Dialogs {
        archived: false,
        dialogs: vec![row],
        more: false,
    };
    m.ingest(m.scope, page);
    m.settle_renewal(A);
    let history = |c: &Command| match c {
        Command::History {
            peer: A, request, ..
        } => Some(*request),
        _ => None,
    };
    let request = m.commands.iter().find_map(history).expect("a page");
    m.commands.clear();
    before(m);
    let page = Event::History {
        peer: A,
        request,
        head: None,
        next: None,
        messages: rows,
    };
    m.ingest(m.scope, page);
    m.settle_renewal(A);
    m.commands.clear();
}

#[test]
fn a_typed_correction_survives_the_break() {
    for saving in [false, true] {
        let ctx = Context::default();
        let mut m = editing();
        if saving {
            click(&ctx, &mut m, SAVE);
            m.commands.clear();
        }
        m.ingest(m.scope, Event::Repairing);
        draw(&ctx, &mut m, vec![], "");
        let typed = |m: &Model| m.change.as_ref().map(|c| c.replacement.clone());
        assert_eq!(typed(&m).as_deref(), Some("Новый текст"));
        // What was on its way may still arrive, so it is checked first.
        let button = if saving { CHECK } else { SAVE };
        assert_eq!(m.change.as_ref().unwrap().unconfirmed_write, saving);
        assert_eq!(
            draw(&ctx, &mut m, vec![], LATE_WRITE).is_some(),
            saving,
            "{saving}"
        );
        click(&ctx, &mut m, button);
        assert!(m.commands.is_empty());
        m.ingest(m.scope, Event::Failed(Failure::Offline));
        renewed(&mut m, |m| {
            click(&ctx, m, button);
            assert!(m.commands.is_empty(), "the old text is not confirmed");
        });
        assert_eq!(typed(&m).as_deref(), Some("Новый текст"));
        click(&ctx, &mut m, button);
        assert_eq!(m.commands.len(), 1);
        assert_eq!(matches!(m.commands[0], Command::CheckEdit { .. }), saving);
    }
}

/// Only a button or Escape gives up what was typed. The rest is a slip, or a
/// click which egui gives to the place where the pointer has gone since.
#[test]
fn a_click_beside_the_window_keeps_a_changed_text() {
    let part = |pos, pressed| Input::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    let goes = Input::PointerMoved;
    let out = egui::pos2(6., 6.);
    let start = || {
        let ctx = Context::default();
        let mut m = editing();
        draw(&ctx, &mut m, vec![], "");
        draw(&ctx, &mut m, vec![], "");
        (ctx, m)
    };
    for label in [Some(SAVE), Some("Новый текст"), None] {
        let (ctx, mut m) = start();
        let pos = label.map_or(out, |label| draw(&ctx, &mut m, vec![], label).unwrap());
        let events = vec![goes(pos), part(pos, true), part(pos, false), goes(out)];
        draw(&ctx, &mut m, events, "");
        draw(&ctx, &mut m, vec![], "");
        let change = m.change.as_ref().expect("the window is still open");
        assert!(change.replacement == "Новый текст" && m.commands.is_empty());
        let escape = Input::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        draw(&ctx, &mut m, vec![escape], "");
        assert!(m.change.is_none());
    }
    // Nothing is lost with a text which is as it was.
    let (ctx, mut m) = start();
    let change = m.change.as_mut().unwrap();
    change.replacement = format!("{} ", change.expected);
    draw(&ctx, &mut m, vec![goes(out), part(out, true)], "");
    draw(&ctx, &mut m, vec![part(out, false)], "");
    assert!(m.change.is_none());
}

/// The text goes with the window here, too.
#[test]
fn a_click_on_something_else_does_not_close_the_window_during_a_check() {
    const CLOSE: &str = "Закрыть";
    let ctx = Context::default();
    let mut m = editing();
    m.change.as_mut().unwrap().state = EditState::Checking {
        request: 1,
        _ticket: Default::default(),
    };
    draw(&ctx, &mut m, vec![], "");
    let head = draw(&ctx, &mut m, vec![], "Изменить сообщение").unwrap();
    let end = draw(&ctx, &mut m, vec![], CLOSE).unwrap();
    let part = |pressed| Input::PointerButton {
        pos: head,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    let goes = Input::PointerMoved;
    let events = vec![goes(head), part(true), part(false), goes(end)];
    draw(&ctx, &mut m, events, "");
    assert!(m.change.is_some());
    click(&ctx, &mut m, CLOSE);
    assert!(m.change.is_none());
}
