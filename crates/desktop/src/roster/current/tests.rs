// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::{model::fixture, roster::show_current_status};
use eframe::egui::{self, Pos2, RawInput, Rect, Shape};
use oblique_telegram::{AccountId, Dialog, NotifyDefaults};
use std::time::Instant;

fn scope(slot: u64, generation: u64) -> Scope {
    Scope {
        account: AccountId(slot),
        generation,
    }
}

fn event(model: &mut Model, fence: &mut OwnerFence, event: Event) {
    fence.observe(model.scope, &event);
    model.ingest(model.scope, event);
}

fn end_main(model: &mut Model, fence: &mut OwnerFence, more: bool) {
    event(
        model,
        fence,
        Event::Dialogs {
            archived: false,
            dialogs: vec![],
            more,
        },
    );
}

fn fresh_main(model: &mut Model, fence: &mut OwnerFence, more: bool) {
    let rows = model
        .dialogs
        .iter()
        .filter(|d| !d.archived)
        .cloned()
        .collect::<Vec<_>>();
    assert!(!rows.is_empty());
    event(
        model,
        fence,
        Event::Dialogs {
            archived: false,
            dialogs: rows,
            more,
        },
    );
}

fn fixture_at(scope: Scope, owner: PeerId) -> (Model, OwnerFence) {
    let mut source = Model::new(scope);
    fixture::load(&mut source, 6, 8);
    // The production model's actual rows and counter adapter: include muted
    // and manual-unread, exclude the archived count.
    for d in &mut source.dialogs {
        d.unread = 0;
        d.unread_mark = Some(false);
    }
    source.dialogs[0].archived = false;
    source.dialogs[0].unread = 7;
    source.dialogs[1].archived = false;
    source.dialogs[1].unread_mark = Some(true);
    source.dialogs[2].archived = true;
    source.dialogs[2].unread = 99;
    let (archived, main): (Vec<Dialog>, Vec<Dialog>) =
        source.dialogs.drain(..).partition(|d| d.archived);
    let mut m = Model::new(scope);
    let mut fence = OwnerFence::default();
    event(&mut m, &mut fence, Event::Auth(Auth::Authorized));
    event(&mut m, &mut fence, Event::Owner(owner));
    event(
        &mut m,
        &mut fence,
        Event::Dialogs {
            archived: false,
            dialogs: main,
            more: false,
        },
    );
    event(
        &mut m,
        &mut fence,
        Event::Dialogs {
            archived: true,
            dialogs: archived,
            more: false,
        },
    );
    assert_eq!(m.pages[0], DialogPage::End);
    m.commands.clear();
    (m, fence)
}

fn now() -> UnixTime {
    UnixTime::new(1_000).unwrap()
}

fn visible(m: &Model, fence: &OwnerFence) -> Current {
    Current::observe(
        m.scope.account.0,
        m,
        fence,
        Some((m.scope, Link::Working)),
        false,
        false,
        now(),
    )
}

#[test]
fn only_current_loaded_nonarchive_count_and_no_command_side_effect() {
    let (mut m, mut fence) = fixture_at(scope(4, 17), PeerId(88));
    let current = visible(&m, &fence);
    assert_eq!(current.connection, Connection::Connected);
    assert_eq!(current.unread, Unread::Known(8));
    assert_eq!(
        current.unread_label(4),
        "Непрочитанное в загруженных чатах (без архива): 8"
    );
    // A previous selected account can never put its counter on another one.
    assert_eq!(current.unread_label(1), "Непрочитанное: неизвестно");
    assert_eq!(current.current_label(1), "Подключение не подтверждено");
    assert!(current.other_label(4).contains("счётчики неизвестны"));
    assert!(m.commands.is_empty());

    // Unknown manual marks cannot be collapsed into a confirmed false.
    let unknown = m
        .dialogs
        .iter_mut()
        .find(|d| !d.archived && d.unread == 0 && d.unread_mark == Some(false))
        .unwrap();
    unknown.unread_mark = None;
    assert_eq!(visible(&m, &fence).unread, Unread::AtLeast(8));
    assert!(visible(&m, &fence).unread_label(4).ends_with("не менее 8"));

    m.dialogs.iter_mut().for_each(|d| {
        d.unread = 0;
        d.unread_mark = Some(false);
    });
    assert_eq!(visible(&m, &fence).unread, Unread::Known(0));
    let unknown = m.dialogs.iter_mut().find(|d| !d.archived).unwrap();
    unknown.unread_mark = None;
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    m.dialogs
        .iter_mut()
        .for_each(|d| d.unread_mark = Some(false));
    // Incomplete data never turns into a false zero.
    m.pages[0] = DialogPage::More;
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    m.pages[0] = DialogPage::End;
    m.untold.insert(PeerId(2));
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    m.untold.clear();
    event(&mut m, &mut fence, Event::SyncDelayed(true));
    let delayed = visible(&m, &fence);
    assert_eq!(delayed.connection, Connection::Synchronizing);
    assert_eq!(delayed.unread, Unread::Unknown);
    event(&mut m, &mut fence, Event::SyncDelayed(false));
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    end_main(&mut m, &mut fence, false);
    fresh_main(&mut m, &mut fence, false);
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    // Duplicate Authorized cannot unquarantine this same authorization.
    fence.observe(m.scope, &Event::Auth(Auth::Authorized));
    fresh_main(&mut m, &mut fence, false);
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    let covered = Current::observe(
        4,
        &m,
        &fence,
        Some((m.scope, Link::Working)),
        false,
        true,
        now(),
    );
    assert_eq!(covered.unread, Unread::Hidden);
    assert_eq!(covered.unread_label(4), "Непрочитанное скрыто");
}

#[test]
fn empty_cached_end_or_only_archive_cannot_create_a_new_list_observation() {
    let (mut m, _) = fixture_at(scope(4, 17), PeerId(88));
    let mut fence = OwnerFence::default();
    fence.observe(m.scope, &Event::Auth(Auth::Authorized));
    fence.observe(m.scope, &Event::Owner(PeerId(88)));
    // A cached End or converted cursor can exist despite no new main page.
    end_main(&mut m, &mut fence, true);
    m.pages[0] = DialogPage::End;
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    end_main(&mut m, &mut fence, false);
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    let archived = m.dialogs.iter().filter(|d| d.archived).cloned().collect();
    event(
        &mut m,
        &mut fence,
        Event::Dialogs {
            archived: true,
            dialogs: archived,
            more: false,
        },
    );
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    fresh_main(&mut m, &mut fence, true);
    // The model's local End can close a server slice. It only permits a
    // *loaded* count after a nonempty main page, never a server total.
    m.pages[0] = DialogPage::End;
    assert_eq!(visible(&m, &fence).unread, Unread::Known(8));
    assert!(
        visible(&m, &fence)
            .unread_label(4)
            .contains("в загруженных чатах")
    );
    let first = m.dialogs[0].clone();
    m.dialogs.resize(10_001, first);
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
}

#[test]
fn even_scoped_history_reset_quarantines_number_before_later_events() {
    for peer in [None, Some(PeerId(2))] {
        let (mut m, mut fence) = fixture_at(scope(4, 17), PeerId(88));
        // The real App sees this before a possible newer unread event. Do
        // not show the old number in the gap between the two.
        fence.observe(m.scope, &Event::HistoryReset { peer });
        assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
        end_main(&mut m, &mut fence, false);
        fresh_main(&mut m, &mut fence, false);
        assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    }
}

#[test]
fn no_saved_or_mismatched_worker_can_claim_current_connection_or_counter() {
    let (m, fence) = fixture_at(scope(4, 17), PeerId(88));
    for worker in [
        None,
        Some((m.scope, Link::Idle)),
        Some((m.scope, Link::Refused)),
        Some((scope(4, 16), Link::Working)),
        Some((scope(1, 17), Link::Working)),
    ] {
        let observed = Current::observe(4, &m, &fence, worker, false, false, now());
        assert_eq!(observed.connection, Connection::Unknown);
        assert_eq!(observed.unread, Unread::Unknown);
    }
    for (active, transition) in [(1, false), (4, true)] {
        let observed = Current::observe(
            active,
            &m,
            &fence,
            Some((m.scope, Link::Working)),
            transition,
            false,
            now(),
        );
        assert_eq!(observed, Current::unknown(active));
    }
    let waiting = Current::observe(
        4,
        &m,
        &fence,
        Some((
            m.scope,
            Link::Waiting {
                at: Instant::now(),
                left: Some(1),
                demanded: false,
            },
        )),
        false,
        false,
        now(),
    );
    assert_eq!(waiting.connection, Connection::Recovering);
    assert_eq!(waiting.unread, Unread::Unknown);
    let none = Model::new(m.scope);
    let offline = Current::observe(4, &none, &fence, None, false, false, now());
    assert_eq!(offline.connection, Connection::Disconnected);
    assert_eq!(offline.unread, Unread::Unknown);
}

#[test]
fn same_scope_owner_conflict_cannot_be_hidden_by_later_matching_event() {
    let (mut m, mut fence) = fixture_at(scope(4, 17), PeerId(88));
    assert_eq!(visible(&m, &fence).unread, Unread::Known(8));
    // Every event passes the fence, even A -> B -> A before the next paint.
    event(
        &mut m,
        &mut fence,
        Event::NotifyDefaults(NotifyDefaults {
            owner: None,
            ..Default::default()
        }),
    );
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    event(&mut m, &mut fence, Event::Owner(PeerId(88)));
    assert_eq!(visible(&m, &fence).unread, Unread::Known(8));
    event(&mut m, &mut fence, Event::Owner(PeerId(99)));
    event(&mut m, &mut fence, Event::Owner(PeerId(88)));
    assert_eq!(visible(&m, &fence).connection, Connection::Unknown);
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    // A renewed real generation is independent; it needs its own fresh owner.
    let (mut renewed, _) = fixture_at(scope(4, 18), PeerId(99));
    assert_eq!(visible(&renewed, &fence).unread, Unread::Unknown);
    event(&mut renewed, &mut fence, Event::Auth(Auth::Authorized));
    assert_eq!(visible(&renewed, &fence).unread, Unread::Unknown);
    event(&mut renewed, &mut fence, Event::Owner(PeerId(99)));
    assert_eq!(visible(&renewed, &fence).unread, Unread::Unknown);
    end_main(&mut renewed, &mut fence, false);
    assert_eq!(visible(&renewed, &fence).unread, Unread::Unknown);
    fresh_main(&mut renewed, &mut fence, false);
    assert_eq!(visible(&renewed, &fence).unread, Unread::Known(8));
}

#[test]
fn new_authorization_requires_live_owner_observation_not_previous_model_value() {
    let (mut m, mut fence) = fixture_at(scope(4, 17), PeerId(88));
    // Auth/repair boundaries retire authority even before the model's older
    // views and counters are renewed. A matching old owner field is not enough.
    fence.observe(m.scope, &Event::Repairing);
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    fence.observe(m.scope, &Event::Auth(Auth::Authorized));
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    event(&mut m, &mut fence, Event::Owner(PeerId(88)));
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    end_main(&mut m, &mut fence, false);
    assert_eq!(visible(&m, &fence).unread, Unread::Unknown);
    fresh_main(&mut m, &mut fence, false);
    assert_eq!(visible(&m, &fence).unread, Unread::Known(8));
}

fn painted(current: Current, active: u64, multiple: bool) -> Vec<String> {
    let ctx = egui::Context::default();
    let out = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(480., 300.))),
            ..RawInput::default()
        },
        |ui| show_current_status(ui, current, active, multiple),
    );
    let texts = out
        .shapes
        .iter()
        .filter_map(|s| {
            let Shape::Text(t) = &s.shape else {
                return None;
            };
            s.clip_rect
                .contains(crate::text_layout_bounds(t).center())
                .then(|| t.galley.text().to_owned())
        })
        .collect();
    out.drop_without_applying_deltas();
    texts
}

#[test]
fn real_native_roster_status_never_paints_an_inactive_or_unconfirmed_number() {
    let (m, fence) = fixture_at(scope(4, 17), PeerId(88));
    let current = visible(&m, &fence);
    let shown = painted(current, 4, true);
    for expected in [
        "Текущий аккаунт №4",
        "Подключено к Telegram",
        "Непрочитанное в загруженных чатах (без архива): 8",
    ] {
        assert!(shown.iter().any(|label| label == expected), "{shown:?}");
    }
    assert!(
        shown
            .iter()
            .any(|label| label.contains("Другие места не подключены"))
    );
    let changed = painted(current, 1, true);
    assert!(
        changed
            .iter()
            .any(|label| label == "Непрочитанное: неизвестно"),
        "{changed:?}"
    );
    assert!(
        !changed
            .iter()
            .any(|label| label.contains("(без архива): 8") || label == "Подключено к Telegram")
    );
    let unknown = painted(Current::unknown(1), 1, false);
    assert!(
        !unknown
            .iter()
            .any(|label| label.contains("(без архива): 0"))
    );
}
