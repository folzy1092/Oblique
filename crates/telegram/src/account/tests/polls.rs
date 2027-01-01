// SPDX-License-Identifier: GPL-3.0-or-later
//! All polls, participants and replies are synthetic; unexpected RPC panics.
use super::*;

const USER: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;
const ROW: u32 = f::messages::GetMessages::CONSTRUCTOR_ID;
const READ_POLL: u32 = f::messages::GetPollResults::CONSTRUCTOR_ID;
const VOTE: u32 = f::messages::SendVote::CONSTRUCTOR_ID;

fn scope(generation: u64) -> Scope {
    Scope {
        account: AccountId(2),
        generation,
    }
}
fn poll_account() -> (Account, mpsc::Receiver<Event>) {
    let (mut owner, events) = account(Arc::new(TestVault::default()));
    owner.generation = Some(1);
    (owner, events)
}

fn text_label(text: &str) -> e::TextWithEntities {
    t::TextWithEntities {
        text: text.into(),
        entities: vec![],
    }
    .into()
}
fn poll(id: i64) -> e::Poll {
    t::Poll {
        id,
        closed: false,
        public_voters: false,
        multiple_choice: false,
        quiz: false,
        open_answers: false,
        revoting_disabled: false,
        shuffle_answers: false,
        hide_results_until_close: false,
        creator: false,
        subscribers_only: false,
        question: text_label("Synthetic choice"),
        answers: vec![
            t::PollAnswer {
                text: text_label("A"),
                option: vec![11],
                media: None,
                added_by: None,
                date: None,
            }
            .into(),
            t::PollAnswer {
                text: text_label("B"),
                option: vec![22],
                media: None,
                added_by: None,
                date: None,
            }
            .into(),
        ],
        close_period: None,
        close_date: None,
        countries_iso2: None,
        hash: 17,
    }
    .into()
}
fn results(min: bool, chosen: Option<u8>) -> e::PollResults {
    t::PollResults {
        min,
        has_unread_votes: false,
        can_view_stats: false,
        results: Some(
            [11, 22]
                .into_iter()
                .map(|n| {
                    t::PollAnswerVoters {
                        chosen: chosen == Some(n),
                        correct: false,
                        option: vec![n],
                        voters: None,
                        recent_voters: None,
                    }
                    .into()
                })
                .collect(),
        ),
        total_voters: None,
        recent_voters: None,
        solution: None,
        solution_entities: None,
        solution_media: None,
    }
    .into()
}
fn row(id: i64, min: bool, chosen: Option<u8>) -> t::Message {
    let mut row = text(11);
    row.message.clear();
    row.media = Some(
        t::MessageMediaPoll {
            poll: poll(id),
            results: results(min, chosen),
            attached_media: None,
        }
        .into(),
    );
    row
}
fn reply(id: i64, min: bool, chosen: Option<u8>, full: bool) -> Vec<u8> {
    e::Updates::UpdateShort(t::UpdateShort {
        update: t::UpdateMessagePoll {
            peer: Some(peer()),
            msg_id: Some(11),
            top_msg_id: None,
            poll_id: id,
            poll: full.then(|| poll(id)),
            results: results(min, chosen),
        }
        .into(),
        date: 123,
    })
    .to_bytes()
}
fn read(id: i64, min: bool, chosen: Option<u8>) -> Vec<(u32, Result<Vec<u8>, RpcFailure>)> {
    let row = row(id, min, chosen);
    let mut calls = vec![
        (USER, Ok(documents::full(false))),
        (ROW, Ok(shot::batch(vec![row]))),
    ];
    if min {
        calls.push((READ_POLL, Ok(reply(id, false, chosen, true))))
    }
    calls.push((USER, Ok(documents::full(false))));
    calls
}
fn open(ticket: &Arc<()>, scope: Scope, request: u64) -> Command {
    Command::OpenPoll {
        request,
        scope,
        owner: 5,
        peer: PeerId(6),
        id: MessageId(11),
        ticket: Arc::downgrade(ticket),
    }
}
fn viewed(events: &mut mpsc::Receiver<Event>, request: u64) -> crate::PollView {
    match events.try_recv().unwrap() {
        Event::PollViewed {
            request: actual,
            result: Ok(view),
        } => {
            assert_eq!(actual, request);
            view
        }
        Event::PollViewed {
            request: actual,
            result: Err(error),
        } => {
            panic!("poll request {actual} failed: {error:?}")
        }
        _ => panic!("missing poll result"),
    }
}

#[tokio::test]
async fn explicit_vote_and_retract_use_exact_opaque_answers_and_terminal_results() {
    let poll_id = 71001;
    let (a, mut events) = poll_account();
    let mut script = read(poll_id, true, None);
    script.extend(read(poll_id, false, None));
    script.push((USER, Ok(documents::full(false))));
    script.push((VOTE, Ok(reply(poll_id, false, Some(22), false))));
    script.push((USER, Ok(documents::full(false))));
    script.extend(read(poll_id, false, Some(22)));
    script.push((USER, Ok(documents::full(false))));
    script.push((VOTE, Ok(reply(poll_id, false, None, false))));
    script.push((USER, Ok(documents::full(false))));
    let calls = std::cell::Cell::new(0);
    let script = scripted(script);
    let rpc: Script = Box::new(move |bytes| {
        let id = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        if id == READ_POLL {
            let req = f::messages::GetPollResults::from_boxed_bytes(&bytes).unwrap();
            assert_eq!(req.msg_id, 11);
            assert_eq!(req.poll_hash, 0);
        }
        if id == VOTE {
            let req = f::messages::SendVote::from_boxed_bytes(&bytes).unwrap();
            assert_eq!(req.msg_id, 11);
            assert!(matches!(req.peer,e::InputPeer::User(u) if u.user_id==6));
            let expected = if calls.get() == 0 {
                vec![vec![22]]
            } else {
                vec![]
            };
            assert_eq!(req.options, expected);
            calls.set(calls.get() + 1);
        }
        script(bytes)
    });
    let mut c = active_read_fixture(&a, rpc).await;
    let ticket = Arc::new(());
    c.command(open(&ticket, scope(1), 1)).await.unwrap();
    let view = viewed(&mut events, 1);
    assert_eq!(view.chosen(), Some(&[][..]));
    assert!(view.total().is_none());
    assert!(view.choices().all(|(_, n)| n.is_none()));
    c.command(Command::VotePoll {
        request: 2,
        view,
        indices: vec![1],
        ticket: Arc::downgrade(&ticket),
    })
    .await
    .unwrap();
    let view = viewed(&mut events, 2);
    assert_eq!(view.chosen(), Some(&[1][..]));
    c.command(Command::VotePoll {
        request: 3,
        view,
        indices: vec![],
        ticket: Arc::downgrade(&ticket),
    })
    .await
    .unwrap();
    assert_eq!(viewed(&mut events, 3).chosen(), Some(&[][..]));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn ambiguous_vote_fences_reopened_worker_even_with_matching_fresh_state() {
    let poll_id = 71002;
    let (mut a, mut events) = poll_account();
    let mut script = read(poll_id, false, None);
    script.extend(read(poll_id, false, None));
    script.push((USER, Ok(documents::full(false))));
    script.push((VOTE, Err(RpcFailure::Other(Failure::Timeout))));
    let mut c = active_read_fixture(&a, scripted(script)).await;
    let ticket = Arc::new(());
    c.command(open(&ticket, scope(1), 1)).await.unwrap();
    let view = viewed(&mut events, 1);
    c.command(Command::VotePoll {
        request: 2,
        view,
        indices: vec![0],
        ticket: Arc::downgrade(&ticket),
    })
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::PollViewed {
            request: 2,
            result: Err(Failure::Timeout)
        })
    ));
    drop(c);
    a.generation = Some(2);
    // New worker/generation and independent matching choice are not proof A
    // stopped executing. No new SendVote RPC is allowed.
    let mut c = active_read_fixture(&a, scripted(read(poll_id, false, Some(11)))).await;
    c.command(open(&ticket, scope(2), 3)).await.unwrap();
    let view = viewed(&mut events, 3);
    assert!(view.uncertain() && !view.can_edit());
    assert_eq!(
        c.command(Command::VotePoll {
            request: 4,
            view,
            indices: vec![1],
            ticket: Arc::downgrade(&ticket)
        })
        .await,
        Err(Failure::Input)
    );
}

#[tokio::test]
async fn revoked_ticket_and_private_restriction_do_not_fetch_poll() {
    let (a, mut events) = poll_account();
    let ticket = Arc::new(());
    let command = open(&ticket, scope(1), 1);
    drop(ticket);
    let mut c = active_read_fixture(&a, scripted(vec![(USER, Ok(documents::full(true)))])).await;
    c.command(command).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::PollViewed {
            request: 1,
            result: Err(Failure::Stale)
        })
    ));
    let ticket = Arc::new(());
    c.command(open(&ticket, scope(1), 2)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::PollViewed {
            request: 2,
            result: Err(Failure::Denied)
        })
    ));
}

fn group_chat() -> t::Chat {
    t::Chat {
        creator: true,
        left: false,
        deactivated: false,
        call_active: false,
        call_not_empty: false,
        noforwards: false,
        id: 34,
        title: "Synthetic group".into(),
        photo: e::ChatPhoto::Empty,
        participants_count: 1,
        date: 1,
        version: 1,
        migrated_to: None,
        admin_rights: None,
        default_banned_rights: None,
    }
}
fn group_full(member: bool) -> Vec<u8> {
    let full = t::ChatFull {
        can_set_username: false,
        has_scheduled: false,
        translations_disabled: false,
        has_welcome_messages: false,
        id: 34,
        about: String::new(),
        participants: t::ChatParticipants {
            chat_id: 34,
            participants: vec![
                t::ChatParticipantCreator {
                    user_id: if member { 5 } else { 6 },
                    rank: None,
                }
                .into(),
            ],
            version: 1,
        }
        .into(),
        chat_photo: None,
        notify_settings: t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap().into(),
        exported_invite: None,
        bot_info: None,
        pinned_msg_id: None,
        folder_id: None,
        call: None,
        ttl_period: None,
        groupcall_default_join_as: None,
        theme_emoticon: None,
        requests_pending: None,
        recent_requesters: None,
        available_reactions: None,
        reactions_limit: None,
    };
    e::messages::ChatFull::Full(t::messages::ChatFull {
        full_chat: full.into(),
        chats: vec![group_chat().into()],
        users: vec![],
    })
    .to_bytes()
}
#[tokio::test]
async fn basic_group_requires_current_owner_membership_before_poll_read() {
    const GROUP: u32 = f::messages::GetFullChat::CONSTRUCTOR_ID;
    let (a, mut events) = poll_account();
    let mut group_row = row(71003, false, None);
    group_row.peer_id = t::PeerChat { chat_id: 34 }.into();
    let script = scripted(vec![
        (GROUP, Ok(group_full(false))),
        (GROUP, Ok(group_full(true))),
        (ROW, Ok(shot::batch(vec![group_row]))),
        (GROUP, Ok(group_full(true))),
    ]);
    let mut c = active_read_fixture(&a, script).await;
    let ticket = Arc::new(());
    for req in [1, 2] {
        c.command(Command::OpenPoll {
            request: req,
            scope: scope(1),
            owner: 5,
            peer: PeerId(-34),
            id: MessageId(11),
            ticket: Arc::downgrade(&ticket),
        })
        .await
        .unwrap();
        if req == 1 {
            assert!(matches!(
                events.try_recv(),
                Ok(Event::PollViewed {
                    request: 1,
                    result: Err(Failure::Denied)
                })
            ));
        } else {
            assert!(viewed(&mut events, 2).can_edit());
        }
    }
}

#[tokio::test]
async fn rights_revoked_at_final_preflight_never_dispatch_vote() {
    let poll_id = 71004;
    let (a, mut events) = poll_account();
    let mut script = read(poll_id, false, None);
    script.extend(read(poll_id, false, None));
    // The final permission check after resolution must reject before SendVote.
    script.push((USER, Ok(documents::full(true))));
    let mut c = active_read_fixture(&a, scripted(script)).await;
    let ticket = Arc::new(());
    c.command(open(&ticket, scope(1), 1)).await.unwrap();
    let view = viewed(&mut events, 1);
    c.command(Command::VotePoll {
        request: 2,
        view,
        indices: vec![0],
        ticket: Arc::downgrade(&ticket),
    })
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::PollViewed {
            request: 2,
            result: Err(Failure::Denied)
        })
    ));
}

fn quiz_row(id: i64, min: bool, chosen: Option<u8>) -> t::Message {
    let mut row = row(id, min, chosen);
    let Some(e::MessageMedia::Poll(media)) = &mut row.media else {
        unreachable!()
    };
    let e::Poll::Poll(definition) = &mut media.poll;
    definition.quiz = true;
    row
}

#[tokio::test]
async fn classic_quiz_is_an_interactive_row_and_can_be_opened_in_account() {
    let row = quiz_row(71101, false, None);
    let projected = chats::project(e::Message::Message(row.clone()), None)
        .unwrap()
        .unwrap();
    assert_eq!(projected.text_kind, crate::TextKind::Poll);
    let (a, mut events) = poll_account();
    let script = scripted(vec![
        (USER, Ok(documents::full(false))),
        (ROW, Ok(shot::batch(vec![row]))),
        (USER, Ok(documents::full(false))),
    ]);
    let mut c = active_read_fixture(&a, script).await;
    let ticket = Arc::new(());
    c.command(open(&ticket, scope(1), 1)).await.unwrap();
    let view = viewed(&mut events, 1);
    assert_eq!(view.chosen(), Some(&[][..]));
    assert!(view.can_edit());
}

fn quiz_media(row: &mut t::Message) -> (&mut t::Poll, &mut t::PollResults) {
    let Some(e::MessageMedia::Poll(media)) = &mut row.media else {
        unreachable!()
    };
    let e::Poll::Poll(definition) = &mut media.poll;
    let e::PollResults::Results(results) = &mut media.results;
    (definition, results)
}

fn with_solution(mut row: t::Message) -> t::Message {
    let (_, result) = quiz_media(&mut row);
    result.total_voters = Some(3);
    result.solution = Some("Synthetic explanation".into());
    result.solution_entities = Some(vec![]);
    for r in result.results.as_mut().unwrap() {
        let e::PollAnswerVoters::Voters(r) = r;
        r.correct = r.option == [11];
        // The current TL schema shares flags.2 for count and recent voters.
        r.voters = Some(if r.correct { 2 } else { 1 });
        r.recent_voters = Some(vec![]);
    }
    row
}

fn result_update(row: t::Message) -> Vec<u8> {
    let Some(e::MessageMedia::Poll(media)) = row.media else {
        unreachable!()
    };
    let e::Poll::Poll(definition) = &media.poll;
    e::Updates::UpdateShort(t::UpdateShort {
        update: t::UpdateMessagePoll {
            peer: Some(row.peer_id),
            msg_id: Some(row.id),
            top_msg_id: None,
            poll_id: definition.id,
            poll: None,
            results: media.results,
        }
        .into(),
        date: 123,
    })
    .to_bytes()
}

fn read_quiz(
    row: t::Message,
    full_results: Option<t::Message>,
) -> Vec<(u32, Result<Vec<u8>, RpcFailure>)> {
    let mut calls = vec![
        (USER, Ok(documents::full(false))),
        (ROW, Ok(shot::batch(vec![row]))),
    ];
    if let Some(full) = full_results {
        calls.push((READ_POLL, Ok(result_update(full))));
    }
    calls.push((USER, Ok(documents::full(false))));
    calls
}

fn answer(ticket: &Arc<()>, request: u64, view: crate::PollView, indices: Vec<usize>) -> Command {
    Command::VotePoll {
        request,
        view,
        indices,
        ticket: Arc::downgrade(ticket),
    }
}

fn failed(events: &mut mpsc::Receiver<Event>, request: u64, wanted: Failure) {
    let Event::PollViewed {
        request: actual,
        result: Err(error),
    } = events.try_recv().unwrap()
    else {
        panic!("missing scoped poll error");
    };
    assert_eq!((actual, error), (request, wanted));
}

#[tokio::test]
async fn quiz_hides_early_answers_then_dispatches_once_and_reads_authoritative_wrong_answer() {
    let id = 71102;
    let before = with_solution(quiz_row(id, false, None));
    let after = with_solution(quiz_row(id, false, Some(22)));
    let (a, mut events) = poll_account();
    let mut script = read_quiz(before.clone(), None);
    script.extend(read_quiz(before, None));
    script.push((USER, Ok(documents::full(false))));
    script.push((VOTE, Ok(result_update(after.clone()))));
    // The RPC's apparent result isn't authority on its own. The following
    // exact row is min and misidentifies the vote; a full result is required.
    script.extend(read_quiz(
        with_solution(quiz_row(id, true, Some(11))),
        Some(after.clone()),
    ));
    // A duplicated older displayed view sees the completed vote on fresh read.
    script.extend(read_quiz(after, None));
    let script = scripted(script);
    let rpc: Script = Box::new(move |bytes| {
        let method = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        if method == VOTE {
            let req = f::messages::SendVote::from_boxed_bytes(&bytes).unwrap();
            assert!(matches!(req.peer,e::InputPeer::User(u) if u.user_id==6));
            assert_eq!(req.msg_id, 11);
            assert_eq!(req.options, [vec![22]]);
        } else if method == READ_POLL {
            let req = f::messages::GetPollResults::from_boxed_bytes(&bytes).unwrap();
            assert_eq!((req.msg_id, req.poll_hash), (11, 0));
        }
        script(bytes)
    });
    let mut c = active_read_fixture(&a, rpc).await;
    let ticket = Arc::new(());
    c.command(open(&ticket, scope(1), 1)).await.unwrap();
    let view = viewed(&mut events, 1);
    assert!(view.quiz() && view.can_edit() && !view.can_retract());
    assert_eq!(view.chosen(), Some(&[][..]));
    assert_eq!(view.correct_option(), None);
    assert_eq!(view.explanation(), None);
    assert_eq!(view.total(), None);
    assert!(view.choices().all(|(_, n)| n.is_none()));
    let old = view.clone();

    c.command(answer(&ticket, 2, view, vec![1])).await.unwrap();
    let verified = viewed(&mut events, 2);
    assert_eq!(verified.chosen(), Some(&[1][..]));
    assert_eq!(verified.correct_option(), Some(0));
    assert_eq!(verified.explanation(), Some("Synthetic explanation"));
    assert_eq!(verified.total(), Some(3));
    assert_eq!(
        verified.choices().map(|(_, v)| v).collect::<Vec<_>>(),
        [Some(2), Some(1)]
    );
    assert!(!verified.uncertain() && !verified.can_edit() && !verified.can_retract());
    // Neither a retract nor a second answer using the current view gets RPC.
    for indices in [vec![], vec![0]] {
        assert_eq!(
            c.command(answer(&ticket, 3, verified.clone(), indices))
                .await,
            Err(Failure::Input)
        );
    }
    c.command(answer(&ticket, 4, old, vec![0])).await.unwrap();
    failed(&mut events, 4, Failure::Changed);
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn incomplete_quiz_readback_does_not_confirm_or_allow_a_second_answer() {
    let id = 71103;
    let before = with_solution(quiz_row(id, false, None));
    let after = with_solution(quiz_row(id, false, Some(11)));
    let (mut a, mut events) = poll_account();
    let mut script = read_quiz(before.clone(), None);
    script.extend(read_quiz(before.clone(), None));
    script.push((USER, Ok(documents::full(false))));
    script.push((VOTE, Ok(result_update(after))));
    // Readback has not confirmed the mutation despite the apparent success.
    script.extend(read_quiz(before.clone(), None));
    let mut c = active_read_fixture(&a, scripted(script)).await;
    let ticket = Arc::new(());
    c.command(open(&ticket, scope(1), 1)).await.unwrap();
    let view = viewed(&mut events, 1);
    c.command(answer(&ticket, 2, view, vec![0])).await.unwrap();
    failed(&mut events, 2, Failure::Unconfirmed);
    drop(c);
    a.generation = Some(2);

    let mut c = active_read_fixture(&a, scripted(read_quiz(before, None))).await;
    c.command(open(&ticket, scope(2), 3)).await.unwrap();
    let blocked = viewed(&mut events, 3);
    assert!(blocked.uncertain() && !blocked.can_edit());
    assert_eq!(blocked.correct_option(), None);
    assert_eq!(
        c.command(answer(&ticket, 4, blocked, vec![1])).await,
        Err(Failure::Input)
    );
}

#[tokio::test]
async fn quiz_partial_or_hidden_read_never_reveals_answer_and_server_close_can() {
    let (a, mut events) = poll_account();
    let mut partial = with_solution(quiz_row(71104, false, Some(22)));
    quiz_media(&mut partial).1.results.as_mut().unwrap().pop();
    let min = with_solution(quiz_row(71104, true, None));
    let mut expired_only = with_solution(quiz_row(71105, false, None));
    {
        let def = quiz_media(&mut expired_only).0;
        def.close_date = Some(1);
        def.hide_results_until_close = true;
    }
    let mut hidden_after_vote = with_solution(quiz_row(71106, false, Some(22)));
    quiz_media(&mut hidden_after_vote)
        .0
        .hide_results_until_close = true;
    let mut closed = hidden_after_vote.clone();
    quiz_media(&mut closed).0.closed = true;
    let mut script = read_quiz(min, Some(partial));
    script.extend(read_quiz(expired_only, None));
    script.extend(read_quiz(hidden_after_vote, None));
    script.extend(read_quiz(closed, None));
    let mut c = active_read_fixture(&a, scripted(script)).await;
    let ticket = Arc::new(());
    for request in 1..=4 {
        c.command(open(&ticket, scope(1), request)).await.unwrap();
        let view = viewed(&mut events, request);
        assert!(view.quiz() && !view.can_edit() && !view.can_retract());
        if request < 4 {
            assert_eq!(
                (view.correct_option(), view.explanation(), view.total()),
                (None, None, None)
            );
            assert!(view.choices().all(|(_, n)| n.is_none()));
        } else {
            assert!(view.closed());
            assert_eq!(view.correct_option(), Some(0));
            assert_eq!(view.explanation(), Some("Synthetic explanation"));
        }
    }
}

#[tokio::test]
async fn malformed_or_wrong_identity_quiz_never_publishes_answer() {
    let (a, mut events) = poll_account();
    let mut duplicate_correct = with_solution(quiz_row(71107, false, None));
    let e::PollAnswerVoters::Voters(second) = &mut quiz_media(&mut duplicate_correct)
        .1
        .results
        .as_mut()
        .unwrap()[1];
    second.correct = true;
    let mut wrong_peer = with_solution(quiz_row(71108, false, Some(22)));
    wrong_peer.peer_id = t::PeerUser { user_id: 7 }.into();
    let script = scripted(vec![
        (USER, Ok(documents::full(false))),
        (ROW, Ok(shot::batch(vec![duplicate_correct]))),
        (USER, Ok(documents::full(false))),
        (ROW, Ok(shot::batch(vec![wrong_peer]))),
    ]);
    let mut c = active_read_fixture(&a, script).await;
    let ticket = Arc::new(());
    c.command(open(&ticket, scope(1), 1)).await.unwrap();
    failed(&mut events, 1, Failure::Protocol);
    c.command(open(&ticket, scope(1), 2)).await.unwrap();
    failed(&mut events, 2, Failure::Denied);
}

#[tokio::test]
async fn quiz_waits_for_ordered_transport_recovery_and_dropped_ticket() {
    let (a, mut events) = poll_account();
    let script = read_quiz(quiz_row(71109, false, None), None);
    let mut c = active_read_fixture(&a, scripted(script)).await;
    let ticket = Arc::new(());
    c.command(open(&ticket, scope(1), 1)).await.unwrap();
    let view = viewed(&mut events, 1);
    let dropped = Arc::new(());
    let command = answer(&dropped, 2, view.clone(), vec![0]);
    drop(dropped);
    c.command(command).await.unwrap();
    failed(&mut events, 2, Failure::Stale);

    // Empty raw queue does not authorize either a new quiz read or a write.
    c.wire.doubt();
    assert_eq!(c.wire.waiting(), 0);
    c.command(open(&ticket, scope(1), 3)).await.unwrap();
    failed(&mut events, 3, Failure::Stale);
    c.command(answer(&ticket, 4, view, vec![0])).await.unwrap();
    failed(&mut events, 4, Failure::Stale);
}

#[test]
fn unsupported_quiz_variants_and_restricted_rows_are_not_interactive() {
    for case in 0..6 {
        let mut row = quiz_row(71120 + case, false, None);
        let definition = quiz_media(&mut row).0;
        match case {
            0 => definition.multiple_choice = true,
            1 => definition.subscribers_only = true,
            2 => definition.open_answers = true,
            3 => row.noforwards = true,
            4 => definition.answers.clear(),
            _ => definition.answers[1] = definition.answers[0].clone(),
        }
        assert!(!crate::polls::row_marker(&row));
    }
}

#[tokio::test]
async fn basic_group_quiz_uses_current_membership_and_exact_group_vote() {
    const GROUP: u32 = f::messages::GetFullChat::CONSTRUCTOR_ID;
    let id = 71130;
    let mut before = quiz_row(id, false, None);
    before.peer_id = t::PeerChat { chat_id: 34 }.into();
    let mut after = with_solution(quiz_row(id, false, Some(11)));
    after.peer_id = before.peer_id.clone();
    // A formatted explanation is not a new text-entity interaction path.
    quiz_media(&mut after).1.solution_entities = Some(vec![
        t::MessageEntityBold {
            offset: 0,
            length: 9,
        }
        .into(),
    ]);
    let (a, mut events) = poll_account();
    let script = vec![
        (GROUP, Ok(group_full(false))),
        (GROUP, Ok(group_full(true))),
        (ROW, Ok(shot::batch(vec![before.clone()]))),
        (GROUP, Ok(group_full(true))),
        (GROUP, Ok(group_full(true))),
        (ROW, Ok(shot::batch(vec![before]))),
        (GROUP, Ok(group_full(true))),
        (GROUP, Ok(group_full(true))),
        (VOTE, Ok(result_update(after.clone()))),
        (GROUP, Ok(group_full(true))),
        (ROW, Ok(shot::batch(vec![after]))),
        (GROUP, Ok(group_full(true))),
    ];
    let body = scripted(script);
    let rpc: Script = Box::new(move |bytes| {
        if u32::from_le_bytes(bytes[..4].try_into().unwrap()) == VOTE {
            let req = f::messages::SendVote::from_boxed_bytes(&bytes).unwrap();
            assert!(matches!(req.peer,e::InputPeer::Chat(g) if g.chat_id==34));
            assert_eq!(req.msg_id, 11);
            assert_eq!(req.options, [vec![11]]);
        }
        body(bytes)
    });
    let mut c = active_read_fixture(&a, rpc).await;
    // The UI can only open a poll from a current dialog: cache the peer as
    // normal dialog ingestion does, not a fictional access hash.
    chats::cache(&c.wire, &[], &[group_chat().into()])
        .await
        .unwrap();
    let ticket = Arc::new(());
    for request in 1..=2 {
        c.command(Command::OpenPoll {
            request,
            scope: scope(1),
            owner: 5,
            peer: PeerId(-34),
            id: MessageId(11),
            ticket: Arc::downgrade(&ticket),
        })
        .await
        .unwrap();
        if request == 1 {
            failed(&mut events, request, Failure::Denied);
        }
    }
    let view = viewed(&mut events, 2);
    assert!(view.quiz() && view.can_edit());
    c.command(answer(&ticket, 3, view, vec![0])).await.unwrap();
    let verified = viewed(&mut events, 3);
    assert_eq!(
        (verified.peer(), verified.message()),
        (PeerId(-34), MessageId(11))
    );
    assert_eq!(
        (verified.chosen(), verified.correct_option()),
        (Some(&[0][..]), Some(0))
    );
    assert_eq!(verified.explanation(), None);
    assert!(!verified.can_edit() && !verified.can_retract());
}

#[tokio::test]
async fn ambiguous_quiz_mutation_or_cross_message_receipt_cannot_be_retried() {
    for case in 0..2 {
        let id = 71140 + case;
        let before = quiz_row(id, false, None);
        let mut wrong_message = with_solution(quiz_row(id, false, Some(11)));
        wrong_message.id = 12;
        let (mut a, mut events) = poll_account();
        let mut script = read_quiz(before.clone(), None);
        script.extend(read_quiz(before.clone(), None));
        script.push((USER, Ok(documents::full(false))));
        if case == 0 {
            script.push((VOTE, Err(RpcFailure::Other(Failure::Timeout))));
        } else {
            script.push((VOTE, Ok(result_update(wrong_message))));
        }
        let mut c = active_read_fixture(&a, scripted(script)).await;
        let ticket = Arc::new(());
        c.command(open(&ticket, scope(1), 1)).await.unwrap();
        let view = viewed(&mut events, 1);
        c.command(answer(&ticket, 2, view, vec![0])).await.unwrap();
        failed(
            &mut events,
            2,
            if case == 0 {
                Failure::Timeout
            } else {
                Failure::Protocol
            },
        );
        drop(c);
        a.generation = Some(2);
        let mut c = active_read_fixture(&a, scripted(read_quiz(before, None))).await;
        c.command(open(&ticket, scope(2), 3)).await.unwrap();
        let blocked = viewed(&mut events, 3);
        assert!(blocked.uncertain() && !blocked.can_edit());
        assert_eq!(
            c.command(answer(&ticket, 4, blocked, vec![1])).await,
            Err(Failure::Input)
        );
    }
}

#[tokio::test]
async fn stale_quiz_owner_is_rejected_before_any_sensitive_rpc() {
    let (a, mut events) = poll_account();
    let mut c =
        active_read_fixture(&a, scripted(read_quiz(quiz_row(71150, false, None), None))).await;
    let ticket = Arc::new(());
    c.command(open(&ticket, scope(1), 1)).await.unwrap();
    let view = viewed(&mut events, 1);
    c.wire.session.replace_owner(9);
    // The script is exhausted. Not even GetFullUser may run as owner 9.
    c.command(answer(&ticket, 2, view, vec![0])).await.unwrap();
    failed(&mut events, 2, Failure::Stale);
}

#[tokio::test]
async fn owner_changes_while_loading_a_quiz_never_fetch_full_results() {
    let (a, mut events) = poll_account();
    let mut c = active_read_fixture(&a, scripted(vec![])).await;
    let session = c.wire.session.clone();
    let script = scripted(vec![
        (USER, Ok(documents::full(false))),
        (ROW, Ok(shot::batch(vec![quiz_row(71151, true, None)]))),
    ]);
    c.wire = Wire::fixture_active(
        session.clone(),
        Box::new(move |bytes| {
            let method = u32::from_le_bytes(bytes[..4].try_into().unwrap());
            let response = script(bytes);
            if method == ROW {
                session.replace_owner(9);
            }
            response
        }),
    );
    let ticket = Arc::new(());
    c.command(open(&ticket, scope(1), 1)).await.unwrap();
    failed(&mut events, 1, Failure::Stale);
}

#[tokio::test]
async fn revocation_after_reserving_quiz_vote_never_dispatches_and_releases_unsent_fence() {
    let id = 71152;
    let before = quiz_row(id, false, None);
    let (a, mut events) = poll_account();
    let mut script = read_quiz(before.clone(), None);
    script.extend(read_quiz(before, None));
    script.push((USER, Ok(documents::full(false))));
    let mut c = active_read_fixture(&a, scripted(script)).await;
    let ticket = Arc::new(());
    c.command(open(&ticket, scope(1), 1)).await.unwrap();
    let view = viewed(&mut events, 1);
    let command = answer(&ticket, 2, view, vec![0]);
    crate::polls::on_reserve_for_test(5, id, move || {
        assert!(crate::polls::reserved_for_test(5, id));
        drop(ticket);
    });
    c.command(command).await.unwrap();
    failed(&mut events, 2, Failure::Stale);
    assert!(!crate::polls::reserved_for_test(5, id));
}

#[tokio::test]
async fn owner_changes_after_quiz_dispatch_keep_uncertain_lease_and_do_not_read_new_owner() {
    let id = 71153;
    let (a, mut events) = poll_account();
    let before = quiz_row(id, false, None);
    let mut script = read_quiz(before.clone(), None);
    script.extend(read_quiz(before, None));
    script.push((USER, Ok(documents::full(false))));
    script.push((
        VOTE,
        Ok(result_update(with_solution(quiz_row(id, false, Some(11))))),
    ));
    let mut c = active_read_fixture(&a, scripted(vec![])).await;
    let session = c.wire.session.clone();
    let script = scripted(script);
    c.wire = Wire::fixture_active(
        session.clone(),
        Box::new(move |bytes| {
            let method = u32::from_le_bytes(bytes[..4].try_into().unwrap());
            let response = script(bytes);
            if method == VOTE {
                session.replace_owner(9);
            }
            response
        }),
    );
    let ticket = Arc::new(());
    c.command(open(&ticket, scope(1), 1)).await.unwrap();
    let view = viewed(&mut events, 1);
    c.command(answer(&ticket, 2, view, vec![0])).await.unwrap();
    failed(&mut events, 2, Failure::Stale);
    assert!(crate::polls::reserved_for_test(5, id));
}

#[tokio::test]
async fn stale_account_generation_cannot_read_or_vote_in_current_actor() {
    let (mut a, mut events) = poll_account();
    let mut c =
        active_read_fixture(&a, scripted(read_quiz(quiz_row(71160, false, None), None))).await;
    let ticket = Arc::new(());
    for stale in [
        scope(0),
        scope(2),
        Scope {
            account: AccountId(3),
            generation: 1,
        },
    ] {
        assert_eq!(
            c.command(open(&ticket, stale, 1)).await,
            Err(Failure::Stale)
        );
    }
    assert!(events.try_recv().is_err());
    c.command(open(&ticket, scope(1), 2)).await.unwrap();
    let view = viewed(&mut events, 2);
    drop(c);
    // New actual actor generation, old immutable displayed view. No sensitive
    // RPC may run even if owner and poll IDs happen to be equal.
    a.generation = Some(2);
    let mut c = active_read_fixture(&a, scripted(vec![])).await;
    assert_eq!(
        c.command(answer(&ticket, 3, view, vec![0])).await,
        Err(Failure::Stale)
    );
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn reserved_poll_delivery_rechecks_owner_lease_and_recovery_before_revealing_solution() {
    for case in 0..3 {
        let (mut a, _) = poll_account();
        let (tx, mut events) = mpsc::channel(1);
        a.events = tx;
        let row = with_solution(quiz_row(71161 + case, false, Some(22)));
        let mut c = authorized_fixture(&a, scripted(vec![])).await;
        let session = c.wire.session.clone();
        let (updates, receiver) = mpsc::channel(2);
        c.wire = Wire::fixture_with(session.clone(), scripted(read_quiz(row, None)), receiver);
        let mut lease = Some(Arc::new(()));
        c.command(open(lease.as_ref().unwrap(), scope(1), 1))
            .await
            .unwrap();
        // This is a genuine successfully computed worker view, containing
        // server-confirmed quiz data. Test its final delivery path separately.
        let view = viewed(&mut events, 1);
        assert_eq!(view.correct_option(), Some(0));
        assert!(view.explanation().is_some());
        let ticket = Arc::downgrade(lease.as_ref().unwrap());
        a.events.try_send(Event::Auth(Auth::Authorized)).unwrap();
        let mut delivery = Box::pin(c.publish_poll(2, scope(1), &ticket, Ok(view), true));
        tokio::select! {
            biased;
            _ = &mut delivery => panic!("event queue must be full"),
            _ = tokio::task::yield_now() => (),
        }
        match case {
            0 => session.replace_owner(9),
            1 => {
                drop(lease.take());
            }
            _ => updates.try_send(UpdatesLike::ConnectionClosed).unwrap(),
        }
        assert!(matches!(
            events.try_recv(),
            Ok(Event::Auth(Auth::Authorized))
        ));
        delivery.await.unwrap();
        failed(&mut events, 2, Failure::Stale);
        assert!(c.poll_watch.is_none());
        assert!(events.try_recv().is_err());
        if case == 2 {
            assert_eq!(c.wire.waiting(), 1);
        }

        // A genuine failed RPC must not be relabeled as stale by the final
        // positive-result guard, even when the owner/lease/order changed.
        c.publish_poll(3, scope(1), &ticket, Err(Failure::Timeout), false)
            .await
            .unwrap();
        failed(&mut events, 3, Failure::Timeout);
    }
}

#[tokio::test]
async fn stale_open_poll_expected_owner_never_reads_another_authorized_account() {
    let (a, mut events) = poll_account();
    let mut c = active_read_fixture(&a, scripted(vec![])).await;
    let ticket = Arc::new(());
    let mut wrong_owner = open(&ticket, scope(1), 1);
    let Command::OpenPoll { ref mut owner, .. } = wrong_owner else {
        unreachable!()
    };
    *owner = 9;
    c.command(wrong_owner).await.unwrap();
    failed(&mut events, 1, Failure::Stale);

    // An open created by the old UI after the worker's actual owner changed
    // must not issue even GetFullUser under the replacement account.
    let old_open = open(&ticket, scope(1), 2);
    c.wire.session.replace_owner(9);
    c.command(old_open).await.unwrap();
    failed(&mut events, 2, Failure::Stale);
    assert!(events.try_recv().is_err());
    assert!(c.poll_watch.is_none());
}
