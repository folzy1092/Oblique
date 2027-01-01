// SPDX-License-Identifier: GPL-3.0-or-later
//! Scripted transport only. Each test admits the exact synthetic own-profile
//! observation immediately before a simulated event publish, never real data.
use super::*;
use crate::account::self_profile_edit::{Editor, Fault, Target};
use crate::self_profile_edit::{Current, Edit, Error};

fn target(lease: &Arc<()>) -> Target {
    Target {
        current: Current {
            scope: Scope {
                account: AccountId(2),
                generation: 3,
            },
            revision: 7,
        },
        owner: 5,
        ticket: Arc::downgrade(lease),
    }
}
fn own_user(owner: i64, first: &str, last: &str) -> e::User {
    let mut row = user(owner, true);
    let e::User::User(ref mut row) = row else {
        unreachable!()
    };
    row.first_name = Some(first.into());
    row.last_name = Some(last.into());
    t::User::from_bytes(&row.to_bytes()).unwrap().into()
}
fn full(first: &str, last: &str, bio: &str) -> e::users::UserFull {
    let mut bytes = vec![0; 8];
    bytes.extend_from_slice(&5i64.to_le_bytes());
    bytes.extend_from_slice(&t::PeerSettings::CONSTRUCTOR_ID.to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    bytes.extend_from_slice(&t::PeerNotifySettings::CONSTRUCTOR_ID.to_le_bytes());
    bytes.extend_from_slice(&[0; 8]);
    let mut info = t::UserFull::from_bytes(&bytes).unwrap();
    info.about = Some(bio.into());
    t::users::UserFull {
        full_user: info.into(),
        chats: vec![],
        users: vec![own_user(5, first, last)],
    }
    .into()
}
fn method(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}
fn self_read(bytes: &[u8]) {
    assert_eq!(method(bytes), f::users::GetFullUser::CONSTRUCTOR_ID);
    let req = f::users::GetFullUser::from_boxed_bytes(bytes).unwrap();
    assert!(matches!(req.id, e::InputUser::UserSelf));
}
fn change(bytes: &[u8], first: Option<&str>, last: Option<&str>, bio: Option<&str>) {
    assert_eq!(method(bytes), f::account::UpdateProfile::CONSTRUCTOR_ID);
    let req = f::account::UpdateProfile::from_boxed_bytes(bytes).unwrap();
    assert_eq!(req.first_name.as_deref(), first);
    assert_eq!(req.last_name.as_deref(), last);
    assert_eq!(req.about.as_deref(), bio);
}
fn edit(bio: &str) -> Edit {
    Edit::new(None, None, Some(bio.into())).unwrap()
}
fn local(error: Error) -> Fault {
    Fault {
        feedback: error,
        recovery: None,
    }
}

#[tokio::test]
async fn fresh_self_read_explicit_optional_update_and_independent_verified_readback_once() {
    let vault = Arc::new(TestVault::default());
    let (mut owner, mut events) = account(vault.clone());
    owner.generation = Some(3);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let observed = calls.clone();
    let rpc: Script = Box::new(move |bytes| {
        let mut calls = observed.borrow_mut();
        calls.push(method(&bytes));
        match calls.len() {
            1 | 2 => {
                self_read(&bytes);
                Ok(full("Alice", "Family", "Old").to_bytes())
            }
            3 => {
                change(&bytes, None, Some(""), Some("New"));
                Ok(own_user(5, "Alice", "").to_bytes())
            }
            4 => {
                self_read(&bytes);
                Ok(full("Alice", "", "New").to_bytes())
            }
            _ => panic!("unexpected RPC"),
        }
    });
    let c = active_read_fixture(&owner, rpc).await;
    let before = vault.commits.load(Ordering::Relaxed);
    let lease = Arc::new(());
    let target = target(&lease);
    let mut editor = Editor::default();
    let snapshot = editor.read(&c, &target).await.unwrap();
    assert_eq!(snapshot.fields(), ["Alice", "Family", "Old"]);
    assert_eq!(snapshot.serial(), 1);
    assert!(snapshot.matches(target.current, 5, &target.ticket));
    editor.admit_read_receipt(&c, &target, &snapshot).unwrap();
    assert_eq!(
        editor.admit_read_receipt(&c, &target, &snapshot),
        Err(local(Error::Stale))
    );
    let saved = editor
        .save(
            &c,
            &target,
            snapshot.serial(),
            Edit::new(None, Some("".into()), Some("New".into())).unwrap(),
        )
        .await
        .unwrap();
    let verified = saved.publish(&c, &target).unwrap();
    assert_eq!(verified.snapshot().fields(), ["Alice", "", "New"]);
    assert_eq!(verified.snapshot().serial(), 3);
    assert_eq!(
        editor
            .save(&c, &target, snapshot.serial(), edit("Again"))
            .await
            .err(),
        Some(local(Error::Stale))
    );
    assert_eq!(
        calls.borrow().as_slice(),
        &[
            f::users::GetFullUser::CONSTRUCTOR_ID,
            f::users::GetFullUser::CONSTRUCTOR_ID,
            f::account::UpdateProfile::CONSTRUCTOR_ID,
            f::users::GetFullUser::CONSTRUCTOR_ID
        ]
    );
    assert_eq!(vault.commits.load(Ordering::Relaxed), before);
    assert!(c.outbox.pending().is_empty());
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn undispatched_read_cannot_authorize_and_old_wrong_receipt_cannot_consume_new() {
    let (mut owner, _) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let rpc = scripted(vec![
        (
            f::users::GetFullUser::CONSTRUCTOR_ID,
            Ok(full("Alice", "", "Old").to_bytes()),
        ),
        (
            f::users::GetFullUser::CONSTRUCTOR_ID,
            Ok(full("Alice", "", "Old").to_bytes()),
        ),
        (
            f::users::GetFullUser::CONSTRUCTOR_ID,
            Ok(full("Alice", "", "Changed elsewhere").to_bytes()),
        ),
    ]);
    let c = active_read_fixture(&owner, rpc).await;
    let lease = Arc::new(());
    let t = target(&lease);
    let other = Arc::new(());
    let wrong = target(&other);
    let mut editor = Editor::default();
    let unpublished = editor.read(&c, &t).await.unwrap();
    assert_eq!(
        editor
            .save(&c, &t, unpublished.serial(), edit("New"))
            .await
            .err(),
        Some(local(Error::Stale))
    );
    assert_eq!(
        editor.admit_read_receipt(&c, &t, &unpublished),
        Err(local(Error::Stale))
    );
    let newer = editor.read(&c, &t).await.unwrap();
    assert_eq!(newer.serial(), 2);
    assert_eq!(
        editor.admit_read_receipt(&c, &t, &unpublished),
        Err(local(Error::Stale))
    );
    editor.admit_read_receipt(&c, &t, &newer).unwrap();
    assert_eq!(
        editor
            .save(&c, &wrong, newer.serial(), edit("New"))
            .await
            .err(),
        Some(local(Error::Stale))
    );
    assert_eq!(
        editor
            .save(&c, &t, unpublished.serial(), edit("New"))
            .await
            .err(),
        Some(local(Error::Stale))
    );
    assert_eq!(
        editor.save(&c, &t, newer.serial(), edit("New")).await.err(),
        Some(local(Error::Changed))
    );
    assert_eq!(
        editor.save(&c, &t, newer.serial(), edit("New")).await.err(),
        Some(local(Error::Stale))
    );
}

#[tokio::test]
async fn current_owner_generation_authorized_state_and_pending_recovery_checked_before_rpc() {
    let (mut owner, _) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let mut c = active_read_fixture(&owner, scripted(vec![])).await;
    let lease = Arc::new(());
    let mut editor = Editor::default();
    for mode in 0..5 {
        let mut t = target(&lease);
        match mode {
            0 => t.owner = 6,
            1 => t.current.scope.generation = 4,
            2 => t.current.scope.account = AccountId(7),
            3 => t.current.revision = 0,
            4 => c.auth = Auth::Offline,
            _ => unreachable!(),
        }
        assert_eq!(editor.read(&c, &t).await.err(), Some(local(Error::Stale)));
    }
    c.auth = Auth::Authorized;
    let weak = target(&lease);
    drop(lease);
    assert_eq!(
        editor.read(&c, &weak).await.err(),
        Some(local(Error::Stale))
    );
    let (tx, rx) = mpsc::channel(2);
    c.wire = Wire::fixture_with(c.wire.session.clone(), scripted(vec![]), rx);
    tx.try_send(UpdatesLike::ConnectionClosed).unwrap();
    let lease = Arc::new(());
    assert_eq!(
        editor.read(&c, &target(&lease)).await.err(),
        Some(local(Error::Stale))
    );
    assert_eq!(
        c.wire.waiting(),
        1,
        "no packet consumed or early recovery bypass"
    );
}

#[tokio::test]
async fn pending_packet_or_lease_revocation_during_preflight_prevents_write() {
    for mode in 0..2 {
        let (mut owner, _) = account(Arc::new(TestVault::default()));
        owner.generation = Some(3);
        let mut c = authorized_fixture(&owner, scripted(vec![])).await;
        let lease = Rc::new(RefCell::new(Some(Arc::new(()))));
        let t = target(lease.borrow().as_ref().unwrap());
        let held = lease.clone();
        let (tx, rx) = mpsc::channel(2);
        let send = tx.clone();
        let n = Rc::new(RefCell::new(0));
        let count = n.clone();
        let rpc: Script = Box::new(move |bytes| {
            self_read(&bytes);
            let mut n = count.borrow_mut();
            *n += 1;
            match *n {
                1 => Ok(full("Alice", "", "Old").to_bytes()),
                2 => {
                    if mode == 0 {
                        send.try_send(UpdatesLike::ConnectionClosed).unwrap();
                    } else {
                        held.borrow_mut().take();
                    }
                    Ok(full("Alice", "", "Old").to_bytes())
                }
                _ => panic!("unexpected write or readback"),
            }
        });
        c.wire = Wire::fixture_with(c.wire.session.clone(), rpc, rx);
        let mut editor = Editor::default();
        let shown = editor.read(&c, &t).await.unwrap();
        editor.admit_read_receipt(&c, &t, &shown).unwrap();
        assert_eq!(
            editor.save(&c, &t, shown.serial(), edit("New")).await.err(),
            Some(local(Error::Stale))
        );
        assert_eq!(*n.borrow(), 2);
        assert_eq!(
            editor.save(&c, &t, shown.serial(), edit("New")).await.err(),
            Some(local(Error::Stale))
        );
        if mode == 0 {
            assert_eq!(c.wire.waiting(), 1);
        }
    }
}

#[tokio::test]
async fn actual_update_timeout_wrong_typed_owner_unproven_bio_and_lost_lease_are_uncertain_never_retried()
 {
    for mode in 0..4 {
        let (mut owner, _) = account(Arc::new(TestVault::default()));
        owner.generation = Some(3);
        let lease = Rc::new(RefCell::new(Some(Arc::new(()))));
        let t = target(lease.borrow().as_ref().unwrap());
        let held = lease.clone();
        let n = Rc::new(RefCell::new(0));
        let count = n.clone();
        let rpc: Script = Box::new(move |bytes| {
            let mut n = count.borrow_mut();
            *n += 1;
            match *n {
                1 | 2 => {
                    self_read(&bytes);
                    Ok(full("Alice", "", "Old").to_bytes())
                }
                3 => {
                    change(&bytes, None, None, Some("New"));
                    match mode {
                        0 => Err(RpcFailure::Other(Failure::Timeout)),
                        1 => Ok(own_user(6, "Alice", "").to_bytes()),
                        3 => {
                            held.borrow_mut().take();
                            Ok(own_user(5, "Alice", "").to_bytes())
                        }
                        _ => Ok(own_user(5, "Alice", "").to_bytes()),
                    }
                }
                4 if mode == 2 => {
                    self_read(&bytes);
                    Ok(full("Alice", "", "Old").to_bytes())
                }
                _ => panic!("unexpected repeat"),
            }
        });
        let c = active_read_fixture(&owner, rpc).await;
        let mut editor = Editor::default();
        let shown = editor.read(&c, &t).await.unwrap();
        editor.admit_read_receipt(&c, &t, &shown).unwrap();
        let fault = editor
            .save(&c, &t, shown.serial(), edit("New"))
            .await
            .err()
            .unwrap();
        assert_eq!(
            fault,
            Fault {
                feedback: Error::Uncertain,
                recovery: (mode == 0).then_some(Failure::Timeout)
            }
        );
        assert_eq!(
            editor.save(&c, &t, shown.serial(), edit("New")).await.err(),
            Some(local(Error::Stale))
        );
        assert_eq!(*n.borrow(), if mode == 2 { 4 } else { 3 });
        assert!(c.outbox.pending().is_empty());
    }
}

#[tokio::test]
async fn contradictory_identity_older_revision_and_replaced_session_cannot_save() {
    let (mut owner, _) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let mut malformed = full("Alice", "", "Old");
    let e::users::UserFull::Full(ref mut malformed) = malformed;
    malformed.users.push(t::UserEmpty { id: 5 }.into());
    let mut c = active_read_fixture(
        &owner,
        scripted(vec![
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(e::users::UserFull::Full(malformed.clone()).to_bytes()),
            ),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(full("Alice", "", "Old").to_bytes()),
            ),
        ]),
    )
    .await;
    let lease = Arc::new(());
    let t = target(&lease);
    let mut editor = Editor::default();
    assert_eq!(
        editor.read(&c, &t).await.err(),
        Some(local(Error::Unsupported))
    );
    let newer = editor.read(&c, &t).await.unwrap();
    editor.admit_read_receipt(&c, &t, &newer).unwrap();
    let mut older = target(&lease);
    older.current.revision -= 1;
    assert_eq!(
        editor.read(&c, &older).await.err(),
        Some(local(Error::Stale))
    );
    // Replace the authenticated session allocation while preserving local
    // account/owner: the original observation is not transferable.
    let replacement = authorized_fixture(&owner, scripted(vec![])).await;
    c.wire = Wire::fixture_active(replacement.wire.session.clone(), scripted(vec![]));
    assert_eq!(
        editor.save(&c, &t, newer.serial(), edit("New")).await.err(),
        Some(local(Error::Stale))
    );
}

#[tokio::test]
async fn verified_projection_cannot_publish_after_form_or_session_replacement() {
    for mode in 0..2 {
        let (mut owner, _) = account(Arc::new(TestVault::default()));
        owner.generation = Some(3);
        let mut c = active_read_fixture(
            &owner,
            scripted(vec![
                (
                    f::users::GetFullUser::CONSTRUCTOR_ID,
                    Ok(full("Alice", "", "Old").to_bytes()),
                ),
                (
                    f::users::GetFullUser::CONSTRUCTOR_ID,
                    Ok(full("Alice", "", "Old").to_bytes()),
                ),
                (
                    f::account::UpdateProfile::CONSTRUCTOR_ID,
                    Ok(own_user(5, "Alice", "").to_bytes()),
                ),
                (
                    f::users::GetFullUser::CONSTRUCTOR_ID,
                    Ok(full("Alice", "", "New").to_bytes()),
                ),
            ]),
        )
        .await;
        let lease = Arc::new(());
        let target = target(&lease);
        let mut editor = Editor::default();
        let shown = editor.read(&c, &target).await.unwrap();
        editor.admit_read_receipt(&c, &target, &shown).unwrap();
        let saved = editor
            .save(&c, &target, shown.serial(), edit("New"))
            .await
            .unwrap();
        if mode == 0 {
            drop(lease);
        } else {
            let replacement = authorized_fixture(&owner, scripted(vec![])).await;
            c.wire = Wire::fixture_active(replacement.wire.session.clone(), scripted(vec![]));
        }
        assert_eq!(
            saved.publish(&c, &target).err(),
            Some(local(Error::Uncertain))
        );
        assert!(c.outbox.pending().is_empty());
    }
}

#[tokio::test]
async fn recovery_between_read_and_event_admission_retires_unpublished_view() {
    let (mut owner, _) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let mut c = authorized_fixture(&owner, scripted(vec![])).await;
    let (tx, rx) = mpsc::channel(2);
    c.wire = Wire::fixture_with(
        c.wire.session.clone(),
        scripted(vec![(
            f::users::GetFullUser::CONSTRUCTOR_ID,
            Ok(full("Alice", "", "Old").to_bytes()),
        )]),
        rx,
    );
    let lease = Arc::new(());
    let target = target(&lease);
    let mut editor = Editor::default();
    let shown = editor.read(&c, &target).await.unwrap();
    tx.try_send(UpdatesLike::ConnectionClosed).unwrap();
    assert_eq!(
        editor.admit_read_receipt(&c, &target, &shown),
        Err(local(Error::Stale))
    );
    assert_eq!(c.wire.waiting(), 1);
    // Synthetic reconnection with the same session allocation. No positive
    // event or guessed Save from the pre-recovery observation is possible.
    c.wire = Wire::fixture_active(c.wire.session.clone(), scripted(vec![]));
    assert_eq!(
        editor.admit_read_receipt(&c, &target, &shown),
        Err(local(Error::Stale))
    );
    assert_eq!(
        editor
            .save(&c, &target, shown.serial(), edit("New"))
            .await
            .err(),
        Some(local(Error::Stale))
    );
}

#[tokio::test]
async fn desktop_command_boundary_reads_and_saves_exact_once_with_scoped_receipts() {
    let (mut owner, mut events) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let mut c = active_read_fixture(
        &owner,
        scripted(vec![
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(full("Alice", "Family", "Old").to_bytes()),
            ),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(full("Alice", "Family", "Old").to_bytes()),
            ),
            (
                f::account::UpdateProfile::CONSTRUCTOR_ID,
                Ok(own_user(5, "Alice", "Family").to_bytes()),
            ),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(full("Alice", "Family", "New").to_bytes()),
            ),
        ]),
    )
    .await;
    let lease = Arc::new(());
    let view = target(&lease);
    c.command(Command::SelfProfileIdentity {
        scope: view.current.scope,
    })
    .await
    .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Owner(PeerId(5)))));
    c.command(Command::ReadSelfProfile {
        request: 91,
        current: view.current,
        owner: view.owner,
        ticket: view.ticket.clone(),
    })
    .await
    .unwrap();
    let Ok(Event::SelfProfileRead {
        request: 91,
        result: Ok(snapshot),
    }) = events.try_recv()
    else {
        panic!("scoped read")
    };
    let serial = snapshot.serial();
    assert_eq!(snapshot.fields(), ["Alice", "Family", "Old"]);
    c.command(Command::SaveSelfProfile {
        request: 92,
        current: view.current,
        owner: view.owner,
        ticket: view.ticket.clone(),
        serial,
        edit: Some(edit("New")),
    })
    .await
    .unwrap();
    let Ok(Event::SelfProfileSaved {
        request: 92,
        result: Ok(saved),
    }) = events.try_recv()
    else {
        panic!("verified write")
    };
    assert_eq!(saved.snapshot().fields(), ["Alice", "Family", "New"]);
    c.command(Command::SaveSelfProfile {
        request: 93,
        current: view.current,
        owner: view.owner,
        ticket: view.ticket.clone(),
        serial,
        edit: Some(edit("Never")),
    })
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::SelfProfileSaved {
            request: 93,
            result: Err(Error::Stale)
        })
    ));
    assert!(events.try_recv().is_err());
    assert!(c.outbox.pending().is_empty());
}

#[tokio::test]
async fn reserved_read_event_must_revalidate_after_backpressure_and_lease_loss() {
    let (mut owner, _) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let (tx, mut events) = mpsc::channel(1);
    owner.events = tx;
    owner
        .events
        .try_send(Event::Auth(Auth::Authorized))
        .unwrap();
    let called = Rc::new(std::cell::Cell::new(false));
    let actual = called.clone();
    let mut c = active_read_fixture(
        &owner,
        Box::new(move |bytes| {
            self_read(&bytes);
            assert!(!actual.replace(true));
            Ok(full("Alice", "", "Old").to_bytes())
        }),
    )
    .await;
    let lease = Arc::new(());
    let view = target(&lease);
    let mut opening = Box::pin(c.command(Command::ReadSelfProfile {
        request: 21,
        current: view.current,
        owner: view.owner,
        ticket: view.ticket.clone(),
    }));
    tokio::select! {
        biased;
        _ = &mut opening => panic!("event queue must be full"),
        _ = tokio::task::yield_now() => (),
    }
    assert!(called.get());
    drop(lease);
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Auth(Auth::Authorized))
    ));
    opening.await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::SelfProfileRead {
            request: 21,
            result: Err(Error::Stale)
        })
    ));
    assert!(c.outbox.pending().is_empty());
}

#[tokio::test]
async fn identity_event_never_publishes_pre_recovery_owner_after_backpressure() {
    let (mut owner, _) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let (tx, mut events) = mpsc::channel(1);
    owner.events = tx;
    owner
        .events
        .try_send(Event::Auth(Auth::Authorized))
        .unwrap();
    let mut c = authorized_fixture(&owner, scripted(vec![])).await;
    let (updates, receiver) = mpsc::channel(2);
    c.wire = Wire::fixture_with(c.wire.session.clone(), scripted(vec![]), receiver);
    let scope = target(&Arc::new(())).current.scope;
    let mut identity = Box::pin(c.command(Command::SelfProfileIdentity { scope }));
    tokio::select! {
        biased;
        _ = &mut identity => panic!("event queue must be full"),
        _ = tokio::task::yield_now() => (),
    }
    updates.try_send(UpdatesLike::ConnectionClosed).unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Auth(Auth::Authorized))
    ));
    assert_eq!(identity.await, Err(Failure::Stale));
    assert!(events.try_recv().is_err());
    assert_eq!(c.wire.waiting(), 1);
}

#[tokio::test]
async fn reserved_verified_save_never_projects_to_a_closed_form_or_retries() {
    let (mut owner, _) = account(Arc::new(TestVault::default()));
    owner.generation = Some(3);
    let (tx, mut events) = mpsc::channel(1);
    owner.events = tx;
    let calls = Rc::new(std::cell::Cell::new(0));
    let actual = calls.clone();
    let mut c = active_read_fixture(
        &owner,
        Box::new(move |bytes| {
            let n = actual.get();
            actual.set(n + 1);
            match n {
                0 | 1 => {
                    self_read(&bytes);
                    Ok(full("Alice", "Family", "Old").to_bytes())
                }
                2 => {
                    change(&bytes, None, None, Some("New"));
                    Ok(own_user(5, "Alice", "Family").to_bytes())
                }
                3 => {
                    self_read(&bytes);
                    Ok(full("Alice", "Family", "New").to_bytes())
                }
                _ => panic!("unexpected RPC or automatic retry"),
            }
        }),
    )
    .await;
    let lease = Arc::new(());
    let view = target(&lease);
    c.command(Command::ReadSelfProfile {
        request: 21,
        current: view.current,
        owner: view.owner,
        ticket: view.ticket.clone(),
    })
    .await
    .unwrap();
    let Ok(Event::SelfProfileRead {
        request: 21,
        result: Ok(snapshot),
    }) = events.try_recv()
    else {
        panic!("verified read")
    };
    owner
        .events
        .try_send(Event::Auth(Auth::Authorized))
        .unwrap();
    let mut saving = Box::pin(c.command(Command::SaveSelfProfile {
        request: 22,
        current: view.current,
        owner: view.owner,
        ticket: view.ticket.clone(),
        serial: snapshot.serial(),
        edit: Some(edit("New")),
    }));
    for _ in 0..16 {
        if calls.get() == 4 {
            break;
        }
        tokio::select! {
            biased;
            _ = &mut saving => panic!("event queue must be full"),
            _ = tokio::task::yield_now() => (),
        }
    }
    assert_eq!(
        calls.get(),
        4,
        "write and independent readback reached full event queue"
    );
    drop(lease);
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Auth(Auth::Authorized))
    ));
    saving.await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::SelfProfileSaved {
            request: 22,
            result: Err(Error::Uncertain)
        })
    ));
    assert_eq!(calls.get(), 4);
    assert!(events.try_recv().is_err());
    assert!(c.outbox.pending().is_empty());
}
