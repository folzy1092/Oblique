// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use oblique_telegram::{AccountId, PeerId, Scope};

fn current() -> Current {
    Current {
        key: Key {
            scope: Scope {
                account: AccountId(1),
                generation: 1,
            },
            peer: PeerId(44),
        },
        revision: 1,
        ordinary: true,
    }
}
fn body(s: &str) -> Body {
    Body::new(s.to_owned()).unwrap()
}
fn remote(s: &str, date: i32) -> Remote {
    if s.is_empty() {
        Remote::Empty(Some(date))
    } else {
        Remote::Text {
            date,
            body: body(s),
        }
    }
}
fn ready(panel: &mut Panel, current: Current, local: &Body, text: &str) -> Read {
    let read = panel.open(current, local).unwrap();
    panel.observed(read.request, current, local, remote(text, 1), |_, _, _| {
        panic!("automatic local overwrite")
    });
    read
}
#[test]
fn no_automatic_action_and_stale_scope_or_revision_never_shows_text() {
    let mut panel = Panel::default();
    let now = current();
    let local = body("local");
    let read = ready(&mut panel, now, &local, "cloud");
    assert_eq!(
        panel.status(now, &local),
        Status::Compare(Difference::Conflict)
    );
    assert_eq!(panel.texts(now, &local), Some(("local", "cloud")));
    for other in [
        Current { revision: 2, ..now },
        Current {
            ordinary: false,
            ..now
        },
        Current {
            key: Key {
                scope: Scope {
                    account: AccountId(2),
                    ..now.key.scope
                },
                ..now.key
            },
            ..now
        },
        Current {
            key: Key {
                scope: Scope {
                    generation: 2,
                    ..now.key.scope
                },
                ..now.key
            },
            ..now
        },
        Current {
            key: Key {
                peer: PeerId(45),
                ..now.key
            },
            ..now
        },
    ] {
        assert_eq!(panel.status(other, &local), Status::Closed);
        assert!(panel.texts(other, &local).is_none());
    }
    panel.reconcile(Some(Current { revision: 2, ..now }));
    assert_eq!(read.lease.strong_count(), 0);
    assert!(panel.texts(now, &local).is_none());
}
#[test]
fn cloud_choice_needs_exact_second_read_and_durable_callback_once() {
    let mut panel = Panel::default();
    let now = current();
    let local = body("local");
    let old = ready(&mut panel, now, &local, "cloud");
    let second = panel.use_cloud(now, &local).unwrap();
    assert_eq!(old.lease.strong_count(), 0);
    assert!(panel.texts(now, &local).is_none());
    assert_eq!(panel.status(now, &local), Status::Rechecking);
    panel.observed(old.request, now, &local, remote("older", 1), |_, _, _| {
        panic!("stale read")
    });
    let mut count = 0;
    panel.observed(
        second.request,
        now,
        &local,
        remote("cloud", 1),
        |current, actual, cloud| {
            assert_eq!(current, now);
            assert_eq!(actual.text(), "local");
            assert_eq!(cloud, "cloud");
            count += 1;
            Ok(())
        },
    );
    panel.observed(
        second.request,
        now,
        &local,
        remote("cloud", 1),
        |_, _, _| panic!("duplicate read"),
    );
    assert_eq!(count, 1);
    assert_eq!(second.lease.strong_count(), 0);
    assert_eq!(panel.status(now, &local), Status::LocalSaved);
}
#[test]
fn changed_cloud_or_newer_same_bytes_local_never_apply() {
    let mut panel = Panel::default();
    let now = current();
    let local = body("local");
    ready(&mut panel, now, &local, "cloud");
    let second = panel.use_cloud(now, &local).unwrap();
    panel.observed(
        second.request,
        now,
        &local,
        remote("cloud", 2),
        |_, _, _| panic!("date changed"),
    );
    assert_eq!(panel.status(now, &local), Status::Changed);
    ready(&mut panel, now, &local, "cloud");
    let second = panel.use_cloud(now, &local).unwrap();
    let newer = Current { revision: 2, ..now };
    panel.reconcile(Some(newer));
    panel.observed(
        second.request,
        newer,
        &local,
        remote("cloud", 1),
        |_, _, _| panic!("newer local"),
    );
    assert_eq!(second.lease.strong_count(), 0);
    assert_eq!(panel.status(newer, &local), Status::Closed);
}
#[test]
fn empty_side_requires_explicit_choice_and_uncertain_upload_never_retries() {
    let mut panel = Panel::default();
    let now = current();
    let local = body("");
    let old = ready(&mut panel, now, &local, "cloud");
    assert_eq!(
        panel.status(now, &local),
        Status::Compare(Difference::CloudOnly)
    );
    let write = panel.keep_local(now, &local).unwrap();
    assert_eq!(write.upload.current(), now);
    assert_eq!(old.lease.strong_count(), 0);
    assert_eq!(write.lease.strong_count(), 1);
    assert!(panel.keep_local(now, &local).is_err());
    assert_eq!(write.lease.strong_count(), 1);
    panel.uploaded(write.request, now, &local, Outcome::Unconfirmed);
    assert_eq!(write.lease.strong_count(), 0);
    assert_eq!(panel.status(now, &local), Status::Unconfirmed);
    assert!(panel.keep_local(now, &local).is_err());
}
#[test]
fn upload_ack_never_clears_editor_and_confirms_only_readback_needed() {
    let mut panel = Panel::default();
    let now = current();
    let local = body("local");
    ready(&mut panel, now, &local, "");
    let write = panel.keep_local(now, &local).unwrap();
    panel.uploaded(write.request, now, &local, Outcome::AcceptedNeedsReadback);
    assert_eq!(panel.status(now, &local), Status::AcceptedNeedsReadback);
    assert_eq!(local.text(), "local");
    assert_eq!(write.lease.strong_count(), 0);
    let next = Current {
        key: Key {
            scope: Scope {
                generation: 2,
                ..now.key.scope
            },
            ..now.key
        },
        ..now
    };
    assert_eq!(panel.status(next, &local), Status::Closed);
    panel.reconcile(Some(next));
    assert_eq!(panel.status(now, &local), Status::Closed);
}
#[test]
fn ordered_remote_update_revokes_only_exact_key_and_late_reply_is_ignored() {
    let mut panel = Panel::default();
    let now = current();
    let local = body("local");
    let first = ready(&mut panel, now, &local, "cloud");
    panel.remote_changed(Key {
        peer: PeerId(45),
        ..now.key
    });
    assert_eq!(first.lease.strong_count(), 1);
    panel.remote_changed(now.key);
    assert_eq!(first.lease.strong_count(), 0);
    assert_eq!(panel.status(now, &local), Status::Changed);
    let second = panel.open(now, &local).unwrap();
    assert_ne!(first.request.serial, second.request.serial);
    panel.observed(first.request, now, &local, remote("late", 1), |_, _, _| {
        panic!("late")
    });
    assert_eq!(panel.status(now, &local), Status::Reading);
    panel.close();
    assert_eq!(second.lease.strong_count(), 0);
}
#[test]
fn local_durable_failure_never_claims_saved_and_empty_cloud_is_explicit() {
    let mut panel = Panel::default();
    let now = current();
    let local = body("local");
    ready(&mut panel, now, &local, "");
    let second = panel.use_cloud(now, &local).unwrap();
    panel.observed(second.request, now, &local, remote("", 1), |_, _, text| {
        assert!(text.is_empty());
        Err(Error::Denied)
    });
    assert_eq!(panel.status(now, &local), Status::Unavailable);
    assert_eq!(local.text(), "local");
}
#[test]
fn invalid_or_nonordinary_editor_never_issues_and_same_comparison_cannot_write() {
    let mut panel = Panel::default();
    let now = current();
    let local = body("same");
    for invalid in [
        Current {
            ordinary: false,
            ..now
        },
        Current { revision: 0, ..now },
        Current {
            key: Key {
                peer: PeerId(-1),
                ..now.key
            },
            ..now
        },
    ] {
        assert!(panel.open(invalid, &local).is_err());
    }
    let read = ready(&mut panel, now, &local, "same");
    assert_eq!(read.lease.strong_count(), 0);
    assert_eq!(panel.status(now, &local), Status::Same);
    assert!(panel.keep_local(now, &local).is_err());
    assert!(panel.use_cloud(now, &local).is_err());
}

#[test]
fn actual_egui_frame_is_passive_and_current_scoped() {
    let now = current();
    let local = body("local");
    let mut panel = Panel::default();
    let lease = ready(&mut panel, now, &local, "cloud");
    let ctx = eframe::egui::Context::default();
    let mut frame = ctx.run_ui(eframe::egui::RawInput::default(), |ui| {
        assert!(view::draw(ui, &panel, now, &local).is_none());
    });
    assert!(!frame.shapes.is_empty());
    frame.textures_delta.clear();
    assert_eq!(lease.lease.strong_count(), 1);
    assert_eq!(
        panel.status(now, &local),
        Status::Compare(Difference::Conflict)
    );
    let stale = Current { revision: 2, ..now };
    let mut stale_frame = ctx.run_ui(eframe::egui::RawInput::default(), |ui| {
        assert!(view::draw(ui, &panel, stale, &local).is_none());
    });
    stale_frame.textures_delta.clear();
    assert!(panel.texts(stale, &local).is_none());
}

#[test]
fn recreated_panel_ignores_retired_initial_and_recheck_receipts() {
    let now = current();
    let local = body("local");
    let (old_first, old_second) = {
        let mut old = Panel::default();
        let first = ready(&mut old, now, &local, "cloud");
        let second = old.use_cloud(now, &local).unwrap();
        (first, second)
    };
    assert_eq!(old_first.lease.strong_count(), 0);
    assert_eq!(old_second.lease.strong_count(), 0);

    let mut active = Panel::default();
    let first = active.open(now, &local).unwrap();
    active.observed(
        old_first.request,
        now,
        &local,
        remote("cloud", 1),
        |_, _, _| panic!("initial observation applied local content"),
    );
    active.failure(old_first.request, now);
    assert_eq!(active.status(now, &local), Status::Reading);
    active.observed(first.request, now, &local, remote("cloud", 1), |_, _, _| {
        panic!("initial observation applied local content")
    });
    let second = active.use_cloud(now, &local).unwrap();
    active.observed(
        old_second.request,
        now,
        &local,
        remote("cloud", 1),
        |_, _, _| panic!("a retired check authorized local replacement"),
    );
    active.failure(old_second.request, now);
    assert_eq!(active.status(now, &local), Status::Rechecking);
    active.observed(
        second.request,
        now,
        &local,
        remote("changed", 2),
        |_, _, _| panic!("a changed cloud draft authorized local replacement"),
    );
    assert_eq!(active.status(now, &local), Status::Changed);
}

#[test]
fn recreated_panel_does_not_consume_a_retired_upload_receipt() {
    let now = current();
    let local = body("local");
    let old_write = {
        let mut old = Panel::default();
        ready(&mut old, now, &local, "");
        old.keep_local(now, &local).unwrap()
    };
    assert_eq!(old_write.lease.strong_count(), 0);

    let mut active = Panel::default();
    ready(&mut active, now, &local, "");
    let write = active.keep_local(now, &local).unwrap();
    active.uploaded(
        old_write.request,
        now,
        &local,
        Outcome::AcceptedNeedsReadback,
    );
    assert_eq!(active.status(now, &local), Status::Saving);
    active.uploaded(write.request, now, &local, Outcome::Unconfirmed);
    assert_eq!(active.status(now, &local), Status::Unconfirmed);
    assert!(active.keep_local(now, &local).is_err());
}
