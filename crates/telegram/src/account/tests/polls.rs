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
        peer: PeerId(6),
        id: MessageId(11),
        ticket: Arc::downgrade(ticket),
    }
}
fn viewed(events: &mut mpsc::Receiver<Event>, request: u64) -> crate::PollView {
    let Event::PollViewed {
        request: actual,
        result: Ok(view),
    } = events.try_recv().unwrap()
    else {
        panic!("missing poll result")
    };
    assert_eq!(actual, request);
    view
}

#[tokio::test]
async fn explicit_vote_and_retract_use_exact_opaque_answers_and_terminal_results() {
    let poll_id = 71001;
    let (a, mut events) = account(Arc::new(TestVault::default()));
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
    let mut c = authorized_fixture(&a, rpc).await;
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
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut script = read(poll_id, false, None);
    script.extend(read(poll_id, false, None));
    script.push((USER, Ok(documents::full(false))));
    script.push((VOTE, Err(RpcFailure::Other(Failure::Timeout))));
    let mut c = authorized_fixture(&a, scripted(script)).await;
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
    // New worker/generation and independent matching choice are not proof A
    // stopped executing. No new SendVote RPC is allowed.
    let mut c = authorized_fixture(&a, scripted(read(poll_id, false, Some(11)))).await;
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
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let ticket = Arc::new(());
    let command = open(&ticket, scope(1), 1);
    drop(ticket);
    let mut c = authorized_fixture(&a, scripted(vec![(USER, Ok(documents::full(true)))])).await;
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
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut group_row = row(71003, false, None);
    group_row.peer_id = t::PeerChat { chat_id: 34 }.into();
    let script = scripted(vec![
        (GROUP, Ok(group_full(false))),
        (GROUP, Ok(group_full(true))),
        (ROW, Ok(shot::batch(vec![group_row]))),
        (GROUP, Ok(group_full(true))),
    ]);
    let mut c = authorized_fixture(&a, script).await;
    let ticket = Arc::new(());
    for req in [1, 2] {
        c.command(Command::OpenPoll {
            request: req,
            scope: scope(1),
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
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut script = read(poll_id, false, None);
    script.extend(read(poll_id, false, None));
    // The final permission check after resolution must reject before SendVote.
    script.push((USER, Ok(documents::full(true))));
    let mut c = authorized_fixture(&a, scripted(script)).await;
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
