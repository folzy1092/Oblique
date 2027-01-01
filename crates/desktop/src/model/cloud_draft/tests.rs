// SPDX-License-Identifier: GPL-3.0-or-later
//! Native model plus disposable encrypted store; no real user profile,
//! account or network. Actual field/bump hooks are wired in the host vertical.

use super::*;
use oblique_store::{Record, Store};
use oblique_telegram::{AccountId, Scope, cloud_drafts::Key};
use zeroize::Zeroizing;

const OWNER: i64 = 77;
const PEER: PeerId = PeerId(1);
const SCOPE: Scope = Scope {
    account: AccountId(1),
    generation: 1,
};

fn model() -> Model {
    let mut m = Model::new(SCOPE);
    super::super::fixture::load(&mut m, 3, 5);
    m.notify_defaults.owner = Some(PeerId(OWNER));
    m.primary = Some(PEER);
    m.drawn = [Some(PEER), None];
    m.drafts_ready = true;
    m.drafts.insert(PEER.0, "same bytes".into());
    m.draft_changed = false;
    m.commands.clear();
    assert!(m.cloud_draft_proof(PEER).ordinary);
    m
}
fn current(m: &Model) -> Current {
    let proof = m.cloud_draft_proof(PEER);
    Current {
        key: Key {
            scope: m.scope,
            peer: PEER,
            owner: OWNER,
        },
        revision: proof.revision,
        ordinary: proof.ordinary,
    }
}
fn prune(_: u64, _: &[i64], _: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
    panic!("an older snapshot must be refused before a prune")
}

#[test]
fn same_bytes_epoch_never_reuses_old_authority_and_overflow_is_terminal() {
    let mut m = model();
    let old = current(&m);
    let ctx = eframe::egui::Context::default();
    ctx.run_ui(eframe::egui::RawInput::default(), |ui| {
        m.update_composer(ui.ctx(), PEER, "same bytes".to_owned());
    })
    .drop_without_applying_deltas();
    assert_eq!(m.composer(PEER), "same bytes");
    assert_ne!(m.cloud_draft_proof(PEER).revision, old.revision);
    assert!(matches!(
        m.reserve_cloud_draft_mark(old),
        Err(Error::Invalid)
    ));
    m.cloud_draft_revision.0 = u64::MAX;
    m.cloud_draft_bump();
    assert_eq!(m.cloud_draft_proof(PEER).revision, 0);
    assert!(!m.cloud_draft_proof(PEER).ordinary);
    m.cloud_draft_bump();
    assert_eq!(m.cloud_draft_proof(PEER).revision, 0);
    assert!(matches!(
        m.reserve_cloud_draft_mark(current(&m)),
        Err(Error::Invalid)
    ));
}

#[test]
fn admission_rejects_wrong_owner_scope_revision_pair_hidden_or_dirty_editor_before_mark() {
    let mut m = model();
    let bound = current(&m);
    for wrong in [
        Current {
            key: Key {
                owner: OWNER + 1,
                ..bound.key
            },
            ..bound
        },
        Current {
            key: Key {
                scope: Scope {
                    generation: 2,
                    ..SCOPE
                },
                ..bound.key
            },
            ..bound
        },
        Current {
            revision: bound.revision + 1,
            ..bound
        },
        Current {
            ordinary: false,
            ..bound
        },
    ] {
        assert!(matches!(
            m.reserve_cloud_draft_mark(wrong),
            Err(Error::Invalid)
        ));
        assert_eq!(m.next_request, 0);
    }
    m.resume.view.set_second(PEER, "paired".into());
    assert!(!m.cloud_draft_proof(PEER).ordinary);
    assert!(matches!(
        m.reserve_cloud_draft_mark(bound),
        Err(Error::Invalid)
    ));
    m.resume.view.drop_second(PEER);
    m.drawn = [None; 2];
    assert!(matches!(
        m.reserve_cloud_draft_mark(bound),
        Err(Error::Invalid)
    ));
    m.drawn = [Some(PEER), None];
    m.draft_changed = true;
    assert!(matches!(
        m.reserve_cloud_draft_mark(bound),
        Err(Error::Invalid)
    ));
    m.draft_changed = false;
    m.next_request = u64::MAX - 2;
    assert!(matches!(
        m.reserve_cloud_draft_mark(bound),
        Err(Error::Invalid)
    ));
    assert_eq!(m.next_request, u64::MAX - 2);
    assert!(m.draft_versions.is_empty());
}

#[test]
fn reserved_mark_is_newer_than_prior_snapshot_and_same_peer_version_rejects_late_old_write() {
    let mut m = model();
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("profile");
    let store = Store::create(&root, b"fixture passphrase", b"fixture").unwrap();
    let store = std::sync::Arc::new(store);
    let lease = store.lease(SCOPE.account.0).unwrap();
    assert_eq!(lease.publish_session(OWNER, b"synthetic"), Ok(true));

    // This is the actual ordinary Model autosave mark, made at +1.
    let old = m.draft_marks().unwrap();
    assert_eq!(old.len(), 1);
    let record = Record::Drafts(SCOPE.account.0);
    store
        .write_drafts(SCOPE.account.0, b"old snapshot", &old, prune)
        .unwrap();

    let (id, mark) = m.reserve_cloud_draft_mark(current(&m)).unwrap();
    assert_eq!(id, 2);
    assert_eq!(m.next_request, 2);
    assert!(m.draft_versions[&PEER].in_use());
    assert_eq!(
        store.compare_write_draft_record(
            SCOPE.account.0,
            OWNER,
            PEER.0,
            &mark,
            Some(b"old snapshot"),
            b"new snapshot"
        ),
        Ok(true)
    );
    assert_eq!(
        store.write_drafts(SCOPE.account.0, b"late old snapshot", &old, prune),
        Err(Error::Invalid)
    );
    assert_eq!(
        store.read(record).unwrap().unwrap().as_slice(),
        b"new snapshot"
    );
    // Then an ordinary later autosave still works on the same revision chain.
    let fresh = m.draft_marks().unwrap();
    store
        .write_drafts(SCOPE.account.0, b"later snapshot", &fresh, prune)
        .unwrap();
    assert_eq!(
        store.read(record).unwrap().unwrap().as_slice(),
        b"later snapshot"
    );
}

#[test]
fn actual_deferred_same_peer_submission_still_blocks_draft_proof_after_predecessor_stages() {
    use oblique_telegram::{Command, Event};

    let mut m = model();
    let ctx = eframe::egui::Context::default();
    let edit = |m: &mut Model, text: &str| {
        ctx.run_ui(eframe::egui::RawInput::default(), |ui| {
            m.update_composer(ui.ctx(), PEER, text.to_owned());
        })
        .drop_without_applying_deltas();
    };
    edit(&mut m, "first");
    m.request_send(PEER);
    let Some(Command::Send { request, .. }) = m.commands.pop() else {
        panic!("first selected draft did not prepare a send");
    };
    edit(&mut m, "next");
    m.request_send(PEER);
    assert!(m.sends_next(PEER) && m.commands.is_empty());
    m.ingest(
        m.scope,
        Event::Pending {
            peer: PEER,
            request: Some(request),
            random_id: 77,
            text: "first".into(),
            reply_to: None,
            options: Default::default(),
        },
    );
    assert!(m.send_requested.is_empty() && m.sends_next(PEER));
    assert_eq!(m.composer(PEER), "next");
    // Simulate the already acknowledged ordinary writer snapshot. The
    // promised submission itself, not dirty bytes or pair-saving, must deny.
    m.confirm_saved_pairs();
    m.draft_changed = false;
    assert!(!m.pair_is_being_saved(PEER));
    assert!(!m.cloud_draft_proof(PEER).ordinary);
    let forged = Current {
        ordinary: true,
        ..current(&m)
    };
    assert!(matches!(
        m.reserve_cloud_draft_mark(forged),
        Err(Error::Invalid)
    ));

    let other = PeerId(2);
    m.secondary = Some(other);
    m.drawn[1] = Some(other);
    m.drafts.insert(other.0, "other".into());
    let proof = m.cloud_draft_proof(other);
    assert!(proof.ordinary && !m.sends_next(other));
    assert!(
        m.reserve_cloud_draft_mark(Current {
            key: Key {
                scope: m.scope,
                peer: other,
                owner: OWNER
            },
            revision: proof.revision,
            ordinary: proof.ordinary,
        })
        .is_ok()
    );
}
