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
            owner: 7,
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

fn other_owner(now: Current) -> Current {
    Current {
        key: Key {
            owner: 17,
            ..now.key
        },
        ..now
    }
}

#[test]
fn exact_echo_and_owner_prevent_old_draft_from_appearing_even_on_identical_editor() {
    let now = current();
    let other = other_owner(now);
    let local = body("same local");
    let mut panel = Panel::default();
    let initial = ready(&mut panel, now, &local, "old private cloud");
    assert_eq!(
        panel.texts(now, &local),
        Some(("same local", "old private cloud"))
    );
    assert_eq!(panel.status(other, &local), Status::Closed);
    assert!(panel.texts(other, &local).is_none());
    assert!(panel.keep_local(other, &local).is_err());
    assert!(panel.use_cloud(other, &local).is_err());
    panel.remote_changed(other.key);
    assert_eq!(initial.lease.strong_count(), 1);
    panel.reconcile(Some(other));
    assert_eq!(initial.lease.strong_count(), 0);
    assert!(panel.texts(now, &local).is_none());
    let next = panel.open(other, &local).unwrap();
    let forged_owner = Request::from_worker(next.request.serial(), now);
    let old_serial = Request::from_worker(initial.request.serial(), other);
    let malformed_serial = Request::from_worker(0, other);
    for wrong in [initial.request, forged_owner, old_serial, malformed_serial] {
        panel.observed(
            wrong,
            other,
            &local,
            remote("old private cloud", 1),
            |_, _, _| panic!("retired or forged read"),
        );
        panel.failure(wrong, other);
        assert_eq!(panel.status(other, &local), Status::Reading);
        assert!(panel.texts(other, &local).is_none());
    }
    let exact = Request::from_worker(next.request.serial(), next.request.current);
    assert!(exact == next.request);
    panel.observed(exact, other, &local, remote("new cloud", 1), |_, _, _| {
        panic!("automatic overwrite")
    });
    assert_eq!(
        panel.texts(other, &local),
        Some(("same local", "new cloud"))
    );
    panel.remote_changed(now.key);
    assert_eq!(next.lease.strong_count(), 1);
    panel.remote_changed(other.key);
    assert_eq!(next.lease.strong_count(), 0);
    assert_eq!(panel.status(other, &local), Status::Changed);
    // Returning to the original owner does not revive its earlier serial or
    // its local/cloud contents, even with identical editor bytes/revision.
    panel.reconcile(Some(now));
    let fresh = panel.open(now, &local).unwrap();
    panel.observed(
        initial.request,
        now,
        &local,
        remote("old private cloud", 1),
        |_, _, _| panic!("retired owner receipt"),
    );
    assert_eq!(panel.status(now, &local), Status::Reading);
    assert!(panel.texts(now, &local).is_none());
    assert_ne!(fresh.request.serial(), initial.request.serial());
}

#[test]
fn cross_owner_recheck_never_authorizes_local_overwrite() {
    let now = current();
    let other = other_owner(now);
    let local = body("same local");
    let mut panel = Panel::default();
    ready(&mut panel, now, &local, "same cloud");
    let old = panel.use_cloud(now, &local).unwrap();
    panel.observed(
        old.request,
        other,
        &local,
        remote("same cloud", 1),
        |_, _, _| panic!("cross-owner recheck"),
    );
    panel.reconcile(Some(other));
    assert_eq!(old.lease.strong_count(), 0);
    let first = panel.open(other, &local).unwrap();
    panel.observed(
        first.request,
        other,
        &local,
        remote("same cloud", 1),
        |_, _, _| panic!("automatic overwrite"),
    );
    let second = panel.use_cloud(other, &local).unwrap();
    for wrong in [
        old.request,
        Request::from_worker(second.request.serial(), now),
        Request::from_worker(old.request.serial(), other),
    ] {
        panel.observed(wrong, other, &local, remote("same cloud", 1), |_, _, _| {
            panic!("mismatched recheck")
        });
        assert_eq!(panel.status(other, &local), Status::Rechecking);
    }
    let mut commits = 0;
    panel.observed(
        Request::from_worker(second.request.serial(), second.request.current),
        other,
        &local,
        remote("same cloud", 1),
        |current, actual, cloud| {
            assert_eq!(current.key.owner, other.key.owner);
            assert_eq!(actual.text(), "same local");
            assert_eq!(cloud, "same cloud");
            commits += 1;
            Ok(())
        },
    );
    assert_eq!(commits, 1);
    assert_eq!(panel.status(other, &local), Status::LocalSaved);
    assert_eq!(panel.status(now, &local), Status::Closed);
}

#[test]
fn retired_upload_or_wrong_owner_serial_cannot_change_active_write_status() {
    let now = current();
    let other = other_owner(now);
    let local = body("same local");
    let mut panel = Panel::default();
    ready(&mut panel, now, &local, "");
    let old = panel.keep_local(now, &local).unwrap();
    panel.reconcile(Some(other));
    assert_eq!(old.lease.strong_count(), 0);
    assert_eq!(panel.status(other, &local), Status::Closed);
    assert_eq!(panel.status(now, &local), Status::Closed);
    ready(&mut panel, other, &local, "");
    let next = panel.keep_local(other, &local).unwrap();
    assert_eq!(next.upload.current().key.owner, other.key.owner);
    for wrong in [
        old.request,
        Request::from_worker(next.request.serial(), now),
        Request::from_worker(old.request.serial(), other),
    ] {
        panel.uploaded(wrong, other, &local, Outcome::AcceptedNeedsReadback);
        panel.failure(wrong, other);
        assert_eq!(panel.status(other, &local), Status::Saving);
    }
    panel.uploaded(
        Request::from_worker(next.request.serial(), next.request.current),
        other,
        &local,
        Outcome::AcceptedNeedsReadback,
    );
    assert_eq!(panel.status(other, &local), Status::AcceptedNeedsReadback);
    assert_eq!(local.text(), "same local");
    panel.reconcile(Some(now));
    assert_eq!(panel.status(other, &local), Status::Closed);
    assert_eq!(panel.status(now, &local), Status::Closed);
}

#[test]
fn equal_status_is_bound_to_exact_editor_revision_and_remote_hint() {
    let now = current();
    let newer = Current { revision: 2, ..now };
    let local = body("same");
    let mut panel = Panel::default();
    let read = ready(&mut panel, now, &local, "same");
    assert_eq!(read.lease.strong_count(), 0);
    assert_eq!(panel.status(now, &local), Status::Same);
    // Even retyping identical bytes is a different editor revision and is
    // not evidence the remote state or current editor still matches.
    assert_eq!(panel.status(newer, &local), Status::Closed);
    panel.reconcile(Some(newer));
    assert_eq!(panel.status(now, &local), Status::Closed);
    // Fresh comparison is equal; hints for unrelated owner or peer do not
    // change that display, but an exact same-key hint invalidates it.
    ready(&mut panel, newer, &local, "same");
    panel.remote_changed(Key {
        owner: 17,
        ..now.key
    });
    panel.remote_changed(Key {
        peer: PeerId(45),
        ..now.key
    });
    assert_eq!(panel.status(newer, &local), Status::Same);
    panel.remote_changed(now.key);
    assert_eq!(panel.status(newer, &local), Status::Changed);
    assert!(panel.texts(newer, &local).is_none());
    assert!(panel.keep_local(newer, &local).is_err());
    assert!(panel.use_cloud(newer, &local).is_err());
}

#[test]
fn historical_save_status_remains_truthful_but_never_means_current_equality() {
    let now = current();
    let newer = Current { revision: 2, ..now };
    let local = body("local");
    let mut panel = Panel::default();
    ready(&mut panel, now, &local, "cloud");
    let check = panel.use_cloud(now, &local).unwrap();
    panel.observed(check.request, now, &local, remote("cloud", 1), |_, _, _| {
        Ok(())
    });
    let after = body("edited again");
    panel.reconcile(Some(newer));
    panel.remote_changed(newer.key);
    assert_eq!(panel.status(newer, &after), Status::LocalSaved);
    ready(&mut panel, newer, &after, "cloud");
    let upload = panel.keep_local(newer, &after).unwrap();
    panel.uploaded(
        upload.request,
        newer,
        &after,
        Outcome::AcceptedNeedsReadback,
    );
    let next = Current { revision: 3, ..now };
    panel.reconcile(Some(next));
    panel.remote_changed(next.key);
    assert_eq!(panel.status(next, &after), Status::AcceptedNeedsReadback);
    assert_eq!(panel.status(other_owner(next), &after), Status::Closed);
}

#[test]
fn uncertain_write_only_survives_admissible_same_key_editor_not_hidden_return() {
    let now = current();
    let local = body("local");
    for unavailable in [
        None,
        Some(Current {
            ordinary: false,
            ..now
        }),
        Some(Current { revision: 0, ..now }),
    ] {
        let mut panel = Panel::default();
        ready(&mut panel, now, &local, "cloud");
        let retired = panel.keep_local(now, &local).unwrap();
        panel.reconcile(unavailable);
        assert_eq!(retired.lease.strong_count(), 0);
        panel.reconcile(Some(now));
        panel.uploaded(retired.request, now, &local, Outcome::AcceptedNeedsReadback);
        assert_eq!(panel.status(now, &local), Status::Closed);
    }
    let mut panel = Panel::default();
    ready(&mut panel, now, &local, "cloud");
    let retired = panel.keep_local(now, &local).unwrap();
    let newer = Current { revision: 2, ..now };
    panel.reconcile(Some(newer));
    assert_eq!(retired.lease.strong_count(), 0);
    assert_eq!(panel.status(newer, &local), Status::Unconfirmed);
    panel.uploaded(
        retired.request,
        newer,
        &local,
        Outcome::AcceptedNeedsReadback,
    );
    assert_eq!(panel.status(newer, &local), Status::Unconfirmed);
}
