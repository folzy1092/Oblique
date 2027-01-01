//! Existing scripted history calls and passive local updates only.
use super::*;

const DIRECT: PeerId = PeerId(6);

fn emoji(value: &str, count: i32) -> e::ReactionCount {
    t::ReactionCount {
        chosen_order: None,
        reaction: t::ReactionEmoji {
            emoticon: value.into(),
        }
        .into(),
        count,
    }
    .into()
}

pub(super) fn summary(results: Vec<e::ReactionCount>) -> t::MessageReactions {
    t::MessageReactions {
        min: false,
        can_see_list: false,
        reactions_as_tags: false,
        results,
        recent_reactions: None,
        top_reactors: None,
    }
}

pub(super) fn message(id: i32, snapshot: t::MessageReactions) -> t::Message {
    let mut m = text(id);
    m.reactions = Some(snapshot.into());
    m
}

fn good(id: i32) -> t::Message {
    message(id, summary(vec![emoji("❤", 2), emoji("👍", 1)]))
}

pub(super) fn history(rows: Vec<t::Message>) -> (u32, Result<Vec<u8>, RpcFailure>) {
    history_with_users(rows, vec![user(6, false)])
}

fn history_with_users(
    rows: Vec<t::Message>,
    users: Vec<e::User>,
) -> (u32, Result<Vec<u8>, RpcFailure>) {
    let reply: e::messages::Messages = t::messages::Messages {
        messages: rows.into_iter().map(Into::into).collect(),
        users,
        chats: vec![],
        topics: vec![],
    }
    .into();
    (
        f::messages::GetHistory::CONSTRUCTOR_ID,
        Ok(reply.to_bytes()),
    )
}

pub(super) async fn load(c: &mut Connected<'_>) {
    c.command(Command::History {
        request: 1,
        peer: DIRECT,
        before: None,
    })
    .await
    .unwrap();
}

pub(super) fn live(id: i32, value: &str) -> t::UpdateMessageReactions {
    t::UpdateMessageReactions {
        peer: peer(),
        msg_id: id,
        top_msg_id: None,
        saved_peer_id: None,
        reactions: summary(vec![emoji(value, 1)]).into(),
    }
}

pub(super) fn incoming(date: i32, updates: Vec<e::Update>) -> Input {
    let packet = e::Updates::Updates(t::Updates {
        updates,
        users: vec![],
        chats: vec![],
        date,
        seq: 0,
    });
    Input::Update(Box::new(
        UpdatesLike::from_bytes(&packet.to_bytes()).unwrap(),
    ))
}

pub(super) fn current() -> i32 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .try_into()
        .unwrap()
}

#[tokio::test]
async fn page_follows_history_and_keeps_only_final_plain_rows_without_conflicts() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut protected = good(2);
    protected.noforwards = true;
    let mut rich = good(3);
    rich.pinned = true;
    let mut wrong_author = good(6);
    wrong_author.from_id = Some(t::PeerUser { user_id: 7 }.into());
    let mut c = authorized_fixture(
        &a,
        scripted(vec![history(vec![
            good(5),
            good(4),
            text(4),
            rich,
            protected,
            good(2),
            good(1),
            wrong_author,
        ])]),
    )
    .await;
    load(&mut c).await;
    assert!(
        matches!(rx.try_recv(),Ok(Event::History{peer:DIRECT,messages,..}) if messages.len()==6 && messages[1].extra.protected)
    );
    let Ok(Event::PageReactionCounts { peer: DIRECT, rows }) = rx.try_recv() else {
        panic!()
    };
    assert_eq!(
        rows,
        vec![
            (MessageId(1), vec![("❤️", 2), ("👍", 1)]),
            (MessageId(5), vec![("❤️", 2), ("👍", 1)])
        ]
    );
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn mixed_unsupported_or_malformed_counts_never_produce_a_partial_display() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut bad = vec![
        emoji("❤", 1),
        emoji("❤️", 2),
        emoji("😀", 1),
        emoji("👍\u{200d}", 1),
        emoji("", 1),
        emoji("👍", 0),
        emoji("👍", -1),
        emoji("👍", 3),
        emoji("👍", i32::MAX),
    ];
    for reaction in [
        e::Reaction::Empty,
        e::Reaction::Paid,
        t::ReactionCustomEmoji { document_id: 12 }.into(),
    ] {
        bad.push(
            t::ReactionCount {
                chosen_order: None,
                reaction,
                count: 1,
            }
            .into(),
        );
    }
    let mut rows: Vec<_> = bad
        .into_iter()
        .enumerate()
        .map(|(i, item)| message(i as i32 + 1, summary(vec![emoji("❤️", 1), item])))
        .collect();
    rows.push(message(
        25,
        t::MessageReactions {
            min: true,
            ..summary(vec![emoji("🔥", 1)])
        },
    ));
    rows.push(message(
        26,
        t::MessageReactions {
            reactions_as_tags: true,
            ..summary(vec![emoji("🔥", 1)])
        },
    ));
    rows.push(message(27, summary(vec![emoji("👍", 1); 9])));
    let mut c = authorized_fixture(&a, scripted(vec![history(rows)])).await;
    load(&mut c).await;
    assert!(matches!(rx.try_recv(), Ok(Event::History { .. })));
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn new_message_precedes_live_counts_and_replay_clears_without_resurrection() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![history(vec![])])).await;
    load(&mut c).await;
    assert!(matches!(rx.try_recv(), Ok(Event::History { .. })));
    let date = current();
    c.process(incoming(
        date - 3,
        vec![
            t::UpdateNewMessage {
                message: good(41).into(),
                pts: 11,
                pts_count: 1,
            }
            .into(),
        ],
    ))
    .await
    .unwrap();
    assert!(matches!(rx.try_recv(),Ok(Event::Message(m)) if m.id==MessageId(41)));
    assert!(
        matches!(rx.try_recv(),Ok(Event::ReactionCounts{peer:DIRECT,id:MessageId(41),counts}) if counts.len()==2)
    );
    c.process(incoming(date - 1, vec![live(41, "🔥").into()]))
        .await
        .unwrap();
    assert!(matches!(rx.try_recv(),Ok(Event::ReactionCounts{counts,..}) if counts==[("🔥",1)]));
    for older in [date - 2, date - 1] {
        c.process(incoming(older, vec![live(41, "👍").into()]))
            .await
            .unwrap();
    }
    assert!(matches!(rx.try_recv(),Ok(Event::ReactionCounts{counts,..}) if counts.is_empty()));
    assert!(rx.try_recv().is_err());
    c.process(incoming(date, vec![live(41, "👏").into()]))
        .await
        .unwrap();
    assert!(matches!(rx.try_recv(),Ok(Event::ReactionCounts{counts,..}) if counts==[("👏",1)]));
    c.process(incoming(
        date,
        vec![
            t::UpdateDeleteMessages {
                messages: vec![41],
                pts: 12,
                pts_count: 1,
            }
            .into(),
        ],
    ))
    .await
    .unwrap();
    c.process(incoming(date + 1, vec![live(41, "🔥").into()]))
        .await
        .unwrap();
    assert!(matches!(rx.try_recv(), Ok(Event::Deleted { .. })));
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn older_than_history_burst_is_bounded_and_unloaded_or_cross_chat_updates_are_ignored() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![history(vec![good(42)])])).await;
    load(&mut c).await;
    assert!(matches!(rx.try_recv(), Ok(Event::History { .. })));
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::PageReactionCounts { .. })
    ));
    let mut burst = vec![e::Update::from(live(42, "🔥")); 9997];
    for peer in [
        e::Peer::from(t::PeerUser { user_id: 5 }),
        t::PeerChat { chat_id: 6 }.into(),
    ] {
        burst.push(
            t::UpdateMessageReactions {
                peer,
                ..live(42, "🔥")
            }
            .into(),
        );
    }
    burst.push(live(43, "🔥").into());
    tokio::time::timeout(
        Duration::from_secs(3),
        c.process(incoming(current() - 3, burst)),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        matches!(rx.try_recv(),Ok(Event::ReactionCounts{peer:DIRECT,id:MessageId(42),counts}) if counts.is_empty())
    );
    assert!(rx.try_recv().is_err());
    c.transition(Auth::Offline).await.unwrap();
    c.transition(Auth::Authorized).await.unwrap();
    c.process(incoming(current() + 1, vec![live(42, "🔥").into()]))
        .await
        .unwrap();
    assert_eq!(rx.len(), 2);
}

#[tokio::test]
async fn negative_search_metadata_clears_the_page_and_an_old_hash_cannot_restore_it() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let e::User::User(mut removed) = user(6, false) else {
        panic!()
    };
    removed.deleted = true;
    removed.access_hash = None;
    let mut search = history_with_users(vec![], vec![removed.into()]);
    search.0 = f::messages::Search::CONSTRUCTOR_ID;
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            history(vec![good(12)]),
            search,
            history_with_users(vec![good(12)], vec![]),
        ]),
    )
    .await;
    load(&mut c).await;
    assert!(matches!(rx.try_recv(), Ok(Event::History { .. })));
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::PageReactionCounts { .. })
    ));
    c.command(Command::Search {
        peer: DIRECT,
        request: 1,
        before: None,
        query: "fixture".into(),
    })
    .await
    .unwrap();
    assert!(
        matches!(rx.try_recv(),Ok(Event::PageReactionCounts{peer:DIRECT,rows}) if rows==[(MessageId(12),vec![])])
    );
    assert!(matches!(rx.try_recv(), Ok(Event::Search { .. })));
    load(&mut c).await;
    assert!(matches!(rx.try_recv(), Ok(Event::History { .. })));
    c.process(incoming(current() + 1, vec![live(12, "🔥").into()]))
        .await
        .unwrap();
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn deletion_cancels_an_aggregate_already_staged_in_the_same_packet() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![history(vec![text(42)])])).await;
    load(&mut c).await;
    assert!(matches!(rx.try_recv(), Ok(Event::History { .. })));
    c.process(incoming(
        current() + 1,
        vec![
            live(42, "🔥").into(),
            t::UpdateDeleteMessages {
                messages: vec![42],
                pts: 11,
                pts_count: 1,
            }
            .into(),
        ],
    ))
    .await
    .unwrap();
    assert!(matches!(rx.try_recv(), Ok(Event::Deleted { .. })));
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn many_distinct_invalidations_leave_room_for_normal_events() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c =
        authorized_fixture(&a, scripted(vec![history((1..=100).map(good).collect())])).await;
    load(&mut c).await;
    assert!(matches!(rx.try_recv(), Ok(Event::History { .. })));
    assert!(matches!(rx.try_recv(),Ok(Event::PageReactionCounts{rows,..}) if rows.len()==100));
    tokio::time::timeout(Duration::from_secs(3), async {
        for id in 1..=100 {
            c.process(incoming(1, vec![live(id, "🔥").into()]))
                .await
                .unwrap();
        }
    })
    .await
    .unwrap();
    assert!(rx.len() <= 33);
    let mut cleared = std::collections::BTreeSet::new();
    while let Ok(event) = rx.try_recv() {
        match event {
            Event::ReactionCounts { id, counts, .. } => {
                assert!(counts.is_empty());
                cleared.insert(id.0);
            }
            Event::PageReactionCounts { rows, .. } => {
                for (id, counts) in rows {
                    assert!(counts.is_empty());
                    cleared.insert(id.0);
                }
            }
            _ => panic!(),
        }
    }
    assert_eq!(cleared.len(), 100);
}

#[tokio::test]
async fn retained_rows_are_bounded_and_eviction_clears_old_counts() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let pages = (0..6)
        .map(|p| history((p * 100 + 1..=p * 100 + 100).map(good).collect()))
        .collect();
    let mut c = authorized_fixture(&a, scripted(pages)).await;
    for page in 0..6 {
        load(&mut c).await;
        assert!(matches!(rx.try_recv(), Ok(Event::History { .. })));
        let Ok(Event::PageReactionCounts { rows, .. }) = rx.try_recv() else {
            panic!()
        };
        if page == 5 {
            assert_eq!(rows.iter().filter(|(_, r)| r.is_empty()).count(), 88);
            assert!(rows[..88].iter().all(|(id, r)| id.0 <= 88 && r.is_empty()));
        }
    }
    c.process(incoming(current() + 1, vec![live(1, "🔥").into()]))
        .await
        .unwrap();
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn protected_live_duplicate_wins_in_both_orders_without_a_free_text_or_counts() {
    for (protected_first, step) in [(false, 0), (true, 0), (false, 1), (true, 1)] {
        let (a, mut rx) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![history(vec![])])).await;
        load(&mut c).await;
        assert!(matches!(rx.try_recv(), Ok(Event::History { .. })));
        let copies = [protected_first, !protected_first]
            .into_iter()
            .enumerate()
            .map(|(i, protected)| {
                t::UpdateNewMessage {
                    message: t::Message {
                        noforwards: protected,
                        ..good(42)
                    }
                    .into(),
                    pts: 11 + step * i as i32,
                    pts_count: 1,
                }
                .into()
            })
            .collect();
        c.process(incoming(current(), copies)).await.unwrap();
        // The message box drops the second copy at an equal position.
        for _ in 0..=step {
            assert!(
                matches!(rx.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(42) && m.extra.protected)
            );
        }
        assert!(rx.try_recv().is_err());
    }
}

#[tokio::test]
async fn private_restrictions_survive_pending_gaps_and_expire_at_checkpoint() {
    for separate in [false, true] {
        for protected_first in [false, true] {
            let (a, mut rx) = account(Arc::new(TestVault::default()));
            let mut c = authorized_fixture(&a, scripted(vec![])).await;
            let make = |protected| {
                e::Update::from(t::UpdateNewMessage {
                    message: t::Message {
                        noforwards: protected,
                        ..good(42)
                    }
                    .into(),
                    pts: 12,
                    pts_count: 1,
                })
            };
            let now = current();
            if separate {
                for protected in [protected_first, !protected_first] {
                    c.process(incoming(now, vec![make(protected)]))
                        .await
                        .unwrap();
                }
            } else {
                c.process(incoming(
                    now,
                    vec![make(protected_first), make(!protected_first)],
                ))
                .await
                .unwrap();
            }
            c.flush().await.unwrap();
            assert!(rx.try_recv().is_err());
            assert!(matches!(c.restrictions.get(&(DIRECT.0, 42)), Some((12, _))));
            let bridge = t::UpdateNewMessage {
                message: text(41).into(),
                pts: 11,
                pts_count: 1,
            };
            c.process(incoming(now, vec![bridge.into()])).await.unwrap();
            assert!(
                matches!(rx.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(41) && !m.extra.protected)
            );
            assert!(
                matches!(rx.try_recv(), Ok(Event::Message(m)) if m.id == MessageId(42) && m.extra.protected)
            );
            assert!(rx.try_recv().is_err());
            c.flush().await.unwrap();
            assert!(c.restrictions.is_empty());
        }
    }
}
