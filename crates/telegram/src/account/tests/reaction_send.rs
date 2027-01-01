//! Actual account command and scripted transport path, no real Telegram action.
use super::*;

async fn live_modal_fixture(account: &Account, script: Script) -> Connected<'_> {
    let mut c = authorized_fixture(account, scripted(vec![])).await;
    c.wire = Wire::fixture_active(c.wire.session.clone(), script);
    c
}

const DIRECT: PeerId = PeerId(6);
const ID: MessageId = MessageId(8);

fn scope() -> crate::Scope {
    crate::Scope {
        account: AccountId(2),
        generation: 1,
    }
}

fn open_fact(closed: bool) -> e::Update {
    t::UpdateNewMessage {
        message: t::MessageService {
            out: false,
            mentioned: false,
            media_unread: false,
            reactions_are_possible: false,
            silent: true,
            post: false,
            legacy: false,
            id: 2,
            from_id: None,
            peer_id: peer(),
            saved_peer_id: None,
            reply_to: None,
            date: 123,
            action: t::MessageActionNoForwardsToggle {
                prev_value: !closed,
                new_value: closed,
            }
            .into(),
            reactions: None,
            ttl_period: None,
        }
        .into(),
        pts: 11,
        pts_count: 1,
    }
    .into()
}

fn rows() -> Vec<u8> {
    let reply: e::messages::Messages = t::messages::Messages {
        messages: vec![text(ID.0).into()],
        users: vec![user(6, false)],
        chats: vec![],
        topics: vec![],
    }
    .into();
    reply.to_bytes()
}

fn answer() -> Vec<u8> {
    let reply: e::Updates = t::Updates {
        updates: vec![
            t::UpdateMessageReactions {
                peer: peer(),
                msg_id: ID.0,
                top_msg_id: None,
                saved_peer_id: None,
                reactions: t::MessageReactions {
                    min: false,
                    can_see_list: false,
                    reactions_as_tags: false,
                    results: vec![
                        t::ReactionCount {
                            chosen_order: Some(0),
                            reaction: t::ReactionEmoji {
                                emoticon: "👍".into(),
                            }
                            .into(),
                            count: 1,
                        }
                        .into(),
                    ],
                    recent_reactions: None,
                    top_reactors: None,
                }
                .into(),
            }
            .into(),
        ],
        users: vec![],
        chats: vec![],
        date: 123,
        seq: 0,
    }
    .into();
    reply.to_bytes()
}

async fn ready(c: &mut Connected<'_>, events: &mut mpsc::Receiver<Event>) {
    c.account.shown.send_replace([Some(DIRECT), None]);
    c.account
        .sharing
        .changes([&open_fact(false)].into_iter(), true);
    c.command(Command::History {
        request: 1,
        peer: DIRECT,
        before: None,
    })
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::History { peer: DIRECT, .. })
    ));
    assert!(events.try_recv().is_err());
}

fn foreground(c: &Connected<'_>) -> Arc<()> {
    let lease = Arc::new(());
    c.account.reaction_view.set(
        scope(),
        Some(crate::ReactionView::new(scope(), DIRECT, ID, &lease)),
    );
    lease
}

fn inspect(lease: &Arc<()>, request: u64) -> Command {
    Command::InspectReaction {
        request,
        scope: scope(),
        peer: DIRECT,
        id: ID,
        ticket: Arc::downgrade(lease),
    }
}

fn react(lease: &Arc<()>, request: u64) -> Command {
    Command::React {
        request,
        scope: scope(),
        peer: DIRECT,
        id: ID,
        intent: crate::ReactionIntent::new(&[], "👍").unwrap(),
        ticket: Arc::downgrade(lease),
    }
}

#[tokio::test]
async fn reaction_actual_worker_put_and_lease_is_single_use() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = live_modal_fixture(
        &a,
        scripted(vec![
            (f::messages::GetHistory::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
            (f::messages::GetMessages::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
            (f::messages::GetMessages::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
            (f::messages::SendReaction::CONSTRUCTOR_ID, Ok(answer())),
        ]),
    )
    .await;
    ready(&mut c, &mut events).await;
    let lease = foreground(&c);
    // The following frame draws only the picker: both history panes go dark.
    c.account.shown.send_replace([None, None]);
    c.process(Input::Shown).await.unwrap();
    assert!(c.unread_record().is_none());
    c.command(inspect(&lease, 2)).await.unwrap();
    // A queued Shown event can also arrive *after* the inspection grants.
    c.process(Input::Shown).await.unwrap();
    assert!(c.unread_record().is_none());
    assert!(
        matches!(events.try_recv(), Ok(Event::ReactionOpened{request:2,result:Ok(snapshot),..}) if snapshot.editable && snapshot.own().is_empty())
    );
    c.command(react(&lease, 3)).await.unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Event::ReactionCounts{peer:DIRECT,id:ID,counts}) if counts == [("👍",1)])
    );
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Reacted {
            request: 3,
            result: Ok(crate::ReactionOutcome::Confirmed { .. }),
            ..
        })
    ));
    c.command(react(&lease, 4)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Reacted {
            request: 4,
            result: Err(Failure::Stale),
            ..
        })
    ));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn reaction_unknown_result_cannot_retry_and_new_inspection_is_explicit() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = live_modal_fixture(
        &a,
        scripted(vec![
            (f::messages::GetHistory::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
            (f::messages::GetMessages::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
            (f::messages::GetMessages::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
            (
                f::messages::SendReaction::CONSTRUCTOR_ID,
                Err(RpcFailure::Other(Failure::Timeout)),
            ),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
            (f::messages::GetMessages::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
        ]),
    )
    .await;
    ready(&mut c, &mut events).await;
    let lease = foreground(&c);
    c.command(inspect(&lease, 2)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::ReactionOpened { result: Ok(_), .. })
    ));
    c.command(react(&lease, 3)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Reacted {
            result: Ok(crate::ReactionOutcome::Unconfirmed),
            ..
        })
    ));
    c.command(react(&lease, 4)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Reacted {
            result: Err(Failure::Stale),
            ..
        })
    ));
    assert_eq!(c.auth, Auth::Authorized);
    let next = foreground(&c);
    c.command(inspect(&next, 5)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::ReactionOpened {
            request: 5,
            result: Ok(_),
            ..
        })
    ));
}

#[tokio::test]
async fn reaction_revoked_sharing_never_dispatches_even_with_current_lease() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = live_modal_fixture(
        &a,
        scripted(vec![
            (f::messages::GetHistory::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
            (f::messages::GetMessages::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
        ]),
    )
    .await;
    ready(&mut c, &mut events).await;
    let lease = foreground(&c);
    c.command(inspect(&lease, 2)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::ReactionOpened { result: Ok(_), .. })
    ));
    c.account
        .sharing
        .changes([&open_fact(true)].into_iter(), true);
    c.command(react(&lease, 3)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Reacted {
            result: Err(Failure::Stale),
            ..
        })
    ));
}

#[tokio::test]
async fn reaction_final_fresh_rights_denial_never_writes_or_reuses_grant() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = live_modal_fixture(
        &a,
        scripted(vec![
            (f::messages::GetHistory::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
            (f::messages::GetMessages::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
            (f::messages::GetMessages::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(true)),
            ),
        ]),
    )
    .await;
    ready(&mut c, &mut events).await;
    let lease = foreground(&c);
    c.command(inspect(&lease, 2)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::ReactionOpened { result: Ok(_), .. })
    ));
    c.command(react(&lease, 3)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Reacted {
            request: 3,
            result: Err(Failure::Denied),
            ..
        })
    ));
    c.command(react(&lease, 4)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Reacted {
            request: 4,
            result: Err(Failure::Stale),
            ..
        })
    ));
}

#[tokio::test]
async fn reaction_recovery_blocks_before_first_rpc() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = live_modal_fixture(
        &a,
        scripted(vec![(f::messages::GetHistory::CONSTRUCTOR_ID, Ok(rows()))]),
    )
    .await;
    ready(&mut c, &mut events).await;
    c.recovery.missing_seq = true;
    let lease = foreground(&c);
    c.command(inspect(&lease, 2)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::ReactionOpened {
            request: 2,
            result: Err(Failure::Stale),
            ..
        })
    ));
}

#[tokio::test]
async fn reaction_inspection_backpressure_revalidates_lease_before_publish() {
    use std::{
        cell::{Cell, RefCell},
        collections::VecDeque,
        rc::Rc,
    };
    let (a, _) = account(Arc::new(TestVault::default()));
    let (tx, mut events) = mpsc::channel(2);
    let a = Account { events: tx, ..a };
    let finished = Rc::new(Cell::new(false));
    let observed = finished.clone();
    let steps = RefCell::new(VecDeque::from([
        (f::messages::GetHistory::CONSTRUCTOR_ID, rows()),
        (
            f::users::GetFullUser::CONSTRUCTOR_ID,
            documents::full(false),
        ),
        (f::messages::GetMessages::CONSTRUCTOR_ID, rows()),
        (
            f::users::GetFullUser::CONSTRUCTOR_ID,
            documents::full(false),
        ),
    ]));
    let rpc: Script = Box::new(move |bytes| {
        let (expected, response) = steps.borrow_mut().pop_front().expect("unexpected RPC");
        assert_eq!(u32::from_le_bytes(bytes[..4].try_into().unwrap()), expected);
        if steps.borrow().is_empty() {
            observed.set(true);
        }
        Ok(response)
    });
    let mut c = live_modal_fixture(&a, rpc).await;
    ready(&mut c, &mut events).await;
    a.events.try_send(Event::Auth(Auth::Authorized)).unwrap();
    a.events.try_send(Event::Auth(Auth::Authorized)).unwrap();
    let lease = foreground(&c);
    let command = inspect(&lease, 2);
    let release = async {
        while !finished.get() {
            tokio::task::yield_now().await;
        }
        // Let the response reach its blocked publication path.
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        drop(lease);
        assert!(matches!(events.recv().await, Some(Event::Auth(_))));
        assert!(matches!(events.recv().await, Some(Event::Auth(_))));
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        tokio::join!(c.command(command), release)
    })
    .await
    .unwrap();
    result.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::ReactionOpened {
            request: 2,
            result: Err(Failure::Stale),
            ..
        })
    ));
}

#[tokio::test]
async fn reaction_explicit_read_rejects_fresh_blocked_ttl_paid_and_duplicate_peer() {
    for case in 0..4 {
        let mut reply = e::users::UserFull::from_bytes(&documents::full(false)).unwrap();
        let e::users::UserFull::Full(full) = &mut reply;
        let e::UserFull::Full(info) = &mut full.full_user;
        match case {
            0 => info.blocked = true,
            1 => info.ttl_period = Some(60),
            2 => info.send_paid_messages_stars = Some(1),
            _ => full.users.push(t::UserEmpty { id: DIRECT.0 }.into()),
        }
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = live_modal_fixture(
            &a,
            scripted(vec![
                (f::messages::GetHistory::CONSTRUCTOR_ID, Ok(rows())),
                (f::users::GetFullUser::CONSTRUCTOR_ID, Ok(reply.to_bytes())),
            ]),
        )
        .await;
        ready(&mut c, &mut events).await;
        let lease = foreground(&c);
        c.command(inspect(&lease, 2)).await.unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::ReactionOpened {
                result: Err(Failure::Denied | Failure::Unconfirmed),
                ..
            })
        ));
        c.command(react(&lease, 3)).await.unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::Reacted {
                result: Err(Failure::Stale),
                ..
            })
        ));
    }
}

#[tokio::test]
async fn reaction_shown_history_alone_or_wrong_foreground_lease_has_no_rpc() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = live_modal_fixture(
        &a,
        scripted(vec![(f::messages::GetHistory::CONSTRUCTOR_ID, Ok(rows()))]),
    )
    .await;
    ready(&mut c, &mut events).await;
    let original = Arc::new(());
    let other = Arc::new(());
    // Visible underlying history is never a substitute for an exact grant.
    for view in [
        None,
        Some(crate::ReactionView::new(scope(), DIRECT, ID, &other)),
        Some(crate::ReactionView::new(
            scope(),
            DIRECT,
            MessageId(ID.0 + 1),
            &original,
        )),
        Some(crate::ReactionView::new(
            scope(),
            PeerId(DIRECT.0 + 1),
            ID,
            &original,
        )),
        Some(crate::ReactionView::new(
            crate::Scope {
                generation: 2,
                ..scope()
            },
            DIRECT,
            ID,
            &original,
        )),
    ] {
        c.account.reaction_view.set(scope(), view);
        c.command(inspect(&original, 2)).await.unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::ReactionOpened {
                result: Err(Failure::Stale),
                ..
            })
        ));
    }
}

#[tokio::test]
async fn reaction_queued_write_after_foreground_revoke_cannot_dispatch() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = live_modal_fixture(
        &a,
        scripted(vec![
            (f::messages::GetHistory::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
            (f::messages::GetMessages::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
        ]),
    )
    .await;
    ready(&mut c, &mut events).await;
    let lease = foreground(&c);
    c.command(inspect(&lease, 2)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::ReactionOpened { result: Ok(_), .. })
    ));
    let queued = react(&lease, 3);
    // Focus/streamer/route loss is observed immediately, regardless of FIFO
    // order of queued user actions and even if an old strong owner survives.
    c.account.reaction_view.set(scope(), None);
    c.command(queued).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Reacted {
            result: Err(Failure::Stale),
            ..
        })
    ));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn reaction_minted_grant_rejects_empty_but_refused_or_closed_receiver() {
    for refused in [true, false] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = live_modal_fixture(
            &a,
            scripted(vec![
                (f::messages::GetHistory::CONSTRUCTOR_ID, Ok(rows())),
                (
                    f::users::GetFullUser::CONSTRUCTOR_ID,
                    Ok(documents::full(false)),
                ),
                (f::messages::GetMessages::CONSTRUCTOR_ID, Ok(rows())),
                (
                    f::users::GetFullUser::CONSTRUCTOR_ID,
                    Ok(documents::full(false)),
                ),
            ]),
        )
        .await;
        ready(&mut c, &mut events).await;
        let lease = foreground(&c);
        c.command(inspect(&lease, 2)).await.unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::ReactionOpened { result: Ok(_), .. })
        ));
        assert!(c.wire.mutation_clear());
        if refused {
            c.wire.doubt();
        } else {
            c.wire = Wire::fixture(c.wire.session.clone(), scripted(vec![]));
        }
        assert_eq!(c.wire.waiting(), 0);
        assert!(!c.wire.mutation_clear());
        c.command(react(&lease, 3)).await.unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::Reacted {
                request: 3,
                result: Err(Failure::Stale),
                ..
            })
        ));
        // Guard is non-consuming: ordinary ordered recovery still sees close.
        if refused {
            assert!(matches!(
                c.wire.next().await,
                Ok(UpdatesLike::ConnectionClosed)
            ));
        } else {
            assert!(matches!(c.wire.next().await, Err(Failure::Offline)));
        }
    }
}

#[tokio::test]
async fn reaction_worker_rejects_two_simultaneous_foreground_witnesses() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = live_modal_fixture(
        &a,
        scripted(vec![
            (f::messages::GetHistory::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
            (f::messages::GetMessages::CONSTRUCTOR_ID, Ok(rows())),
            (
                f::users::GetFullUser::CONSTRUCTOR_ID,
                Ok(documents::full(false)),
            ),
        ]),
    )
    .await;
    ready(&mut c, &mut events).await;
    let lease = foreground(&c);
    c.command(inspect(&lease, 2)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::ReactionOpened { result: Ok(_), .. })
    ));
    a.moderation_view
        .send_replace(Some(crate::moderation::Foreground::visible(
            crate::moderation::Target {
                scope: scope(),
                peer: PeerId(-8),
                secondary: true,
                epoch: 1,
            },
        )));
    c.command(react(&lease, 3)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Reacted {
            request: 3,
            result: Err(Failure::Stale),
            ..
        })
    ));
}

#[test]
fn reaction_dispatches_cannot_cross_the_affected_history_reset() {
    let lease = Arc::new(());
    let mut barrier = ReadBarrier::default();
    let mut open = Dispatch {
        observed: 0,
        history_seen: 0,
        command: inspect(&lease, 1),
    };
    let mut write = Dispatch {
        observed: 0,
        history_seen: 0,
        command: react(&lease, 2),
    };
    barrier.reset(Some(PeerId(DIRECT.0 + 1))).unwrap();
    assert!(!barrier.stale(&open) && !barrier.stale(&write));
    barrier.reset(Some(DIRECT)).unwrap();
    assert!(barrier.stale(&open) && barrier.stale(&write));
    barrier.reset(None).unwrap();
    assert!(barrier.stale(&open) && barrier.stale(&write));
    open.history_seen = barrier.issued;
    write.history_seen = barrier.issued;
    assert!(!barrier.stale(&open) && !barrier.stale(&write));
}
