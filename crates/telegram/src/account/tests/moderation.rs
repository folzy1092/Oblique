// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic basic-group roster and deliberate remove RPC; never a live account.
use super::*;

async fn live_modal_fixture(account: &Account, script: Script) -> Connected<'_> {
    let mut c = authorized_fixture(account, scripted(vec![])).await;
    c.wire = Wire::fixture_active(c.wire.session.clone(), script);
    c
}
use crate::moderation as m;

const READ: u32 = f::messages::GetFullChat::CONSTRUCTOR_ID;
const REMOVE: u32 = f::messages::DeleteChatUser::CONSTRUCTOR_ID;
fn scope(generation: u64) -> Scope {
    Scope {
        account: AccountId(2),
        generation,
    }
}
// Production admission must come from the current ordered worker and UI
// scope, not from the saved roster. These wrappers set the explicit fixture
// admission only for the existing positive/negative scripted scenarios.
fn admitted(scope: Scope, peer: PeerId) -> m::Admission {
    m::Admission {
        scope,
        peer,
        allowed: true,
        ordered: true,
    }
}
async fn open(
    wire: &Wire,
    scope: Scope,
    peer: PeerId,
    ticket: &m::ModerationTicket,
) -> Result<m::ModerationView, Failure> {
    m::open(wire, admitted(scope, peer), ticket).await
}
fn selected(
    view: &m::ModerationView,
    index: usize,
    ticket: &m::ModerationTicket,
) -> m::RemovalIntent<()> {
    m::RemovalIntent::for_test(1, (), view.clone(), index, ticket)
}
async fn remove(
    wire: &Wire,
    view: &m::ModerationView,
    index: usize,
    ticket: &m::ModerationTicket,
) -> Result<m::ModerationOutcome, Failure> {
    m::remove(
        wire,
        &selected(view, index, ticket),
        admitted(view.scope(), view.peer()),
    )
    .await
}
async fn remove_with(
    wire: &Wire,
    view: &m::ModerationView,
    index: usize,
    ticket: &m::ModerationTicket,
    before: impl FnOnce(),
) -> Result<m::ModerationOutcome, Failure> {
    m::remove_with(
        wire,
        &selected(view, index, ticket),
        admitted(view.scope(), view.peer()),
        || {
            before();
            Ok(true)
        },
    )
    .await
}
fn person(id: i64, name: &str) -> e::User {
    let e::User::User(mut u) = user(id, id == 5) else {
        panic!("fixture")
    };
    u.first_name = Some(name.into());
    u.access_hash = Some(id + 10);
    u.into()
}
fn creator(id: i64) -> e::ChatParticipant {
    t::ChatParticipantCreator {
        user_id: id,
        rank: None,
    }
    .into()
}
fn member(id: i64) -> e::ChatParticipant {
    t::ChatParticipant {
        user_id: id,
        inviter_id: 5,
        date: 123,
        rank: None,
    }
    .into()
}
fn admin(id: i64) -> e::ChatParticipant {
    t::ChatParticipantAdmin {
        user_id: id,
        inviter_id: 5,
        date: 123,
        rank: None,
    }
    .into()
}
fn group(
    id: i64,
    owner: bool,
    participants: Vec<e::ChatParticipant>,
    users: Vec<e::User>,
) -> e::messages::ChatFull {
    let count = participants.len() as i32;
    // Layer233 chat / chatFull flags=0 except creator, no optional fields.
    let mut cb = u32::from(owner).to_le_bytes().to_vec();
    cb.extend(id.to_le_bytes());
    cb.extend("Synthetic group".to_owned().to_bytes());
    cb.extend(0x37c1011cu32.to_le_bytes()); // chatPhotoEmpty
    cb.extend(count.to_le_bytes());
    cb.extend(123i32.to_le_bytes());
    cb.extend(1i32.to_le_bytes());
    let chat = t::Chat::from_bytes(&cb).unwrap();
    let participants: e::ChatParticipants = t::ChatParticipants {
        chat_id: id,
        participants,
        version: 1,
    }
    .into();
    let mut fb = vec![0; 4];
    fb.extend(id.to_le_bytes());
    fb.extend(String::new().to_bytes());
    fb.extend(participants.to_bytes());
    fb.extend(0x99622c0cu32.to_le_bytes());
    fb.extend([0; 4]); // peerNotifySettings flags=0
    let info = t::ChatFull::from_bytes(&fb).unwrap();
    t::messages::ChatFull {
        full_chat: info.into(),
        chats: vec![chat.into()],
        users,
    }
    .into()
}
fn roster(id: i64) -> e::messages::ChatFull {
    group(
        id,
        true,
        vec![creator(5), member(6), admin(7)],
        vec![person(5, "Owner"), person(6, "Member"), person(7, "Admin")],
    )
}
fn after(id: i64) -> e::messages::ChatFull {
    group(
        id,
        true,
        vec![creator(5), admin(7)],
        vec![person(5, "Owner"), person(7, "Admin")],
    )
}
fn role_changed(id: i64) -> e::messages::ChatFull {
    group(
        id,
        true,
        vec![creator(5), admin(6), admin(7)],
        vec![person(5, "Owner"), person(6, "Member"), person(7, "Admin")],
    )
}
fn reply(v: e::messages::ChatFull) -> (u32, Result<Vec<u8>, RpcFailure>) {
    (READ, Ok(v.to_bytes()))
}
fn terminal() -> (u32, Result<Vec<u8>, RpcFailure>) {
    (REMOVE, Ok(0xe317af7eu32.to_le_bytes().to_vec()))
} // UpdatesTooLong, refresh is authoritative.

#[tokio::test]
async fn owner_removes_only_selected_ordinary_member_without_revoking_history() {
    let id = 71101;
    let (a, _) = account(Arc::new(TestVault::default()));
    let script = scripted(vec![
        reply(roster(id)),
        reply(roster(id)),
        terminal(),
        reply(after(id)),
    ]);
    let rpc: Script = Box::new(move |bytes| {
        let kind = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        if kind == REMOVE {
            let request = f::messages::DeleteChatUser::from_boxed_bytes(&bytes).unwrap();
            assert_eq!(request.chat_id, id);
            assert!(!request.revoke_history);
            assert!(
                matches!(request.user_id,e::InputUser::User(u) if u.user_id==6 && u.access_hash==16)
            );
        } else {
            let request = f::messages::GetFullChat::from_boxed_bytes(&bytes).unwrap();
            assert_eq!(request.chat_id, id);
        }
        script(bytes)
    });
    let c = live_modal_fixture(&a, rpc).await;
    let ticket = m::ModerationConsent::default();
    let weak = ticket.ticket();
    let view = open(&c.wire, scope(1), PeerId(-id), &weak).await.unwrap();
    assert_eq!(view.members().count(), 3);
    assert!(!view.can_remove(0));
    assert!(view.can_remove(1));
    assert!(!view.can_remove(2));
    assert!(matches!(
        remove(&c.wire, &view, 0, &weak).await,
        Err(Failure::Denied)
    ));
    assert!(matches!(
        remove(&c.wire, &view, 2, &weak).await,
        Err(Failure::Denied)
    ));
    let outcome = remove(&c.wire, &view, 1, &weak).await.unwrap();
    assert!(outcome.confirmed_absent);
    assert_eq!(outcome.view.unwrap().members().count(), 2);
}

#[tokio::test]
async fn sealed_second_eligible_member_is_the_only_mutation_and_cannot_replay() {
    let id = 71114;
    let (a, _) = account(Arc::new(TestVault::default()));
    let before = || {
        group(
            id,
            true,
            vec![creator(5), member(6), member(7)],
            vec![person(5, "Owner"), person(6, "First"), person(7, "Second")],
        )
    };
    let after = group(
        id,
        true,
        vec![creator(5), member(6)],
        vec![person(5, "Owner"), person(6, "First")],
    );
    let script = scripted(vec![
        reply(before()),
        reply(before()),
        terminal(),
        reply(after),
    ]);
    let rpc: Script = Box::new(move |bytes| {
        if u32::from_le_bytes(bytes[..4].try_into().unwrap()) == REMOVE {
            let r = f::messages::DeleteChatUser::from_boxed_bytes(&bytes).unwrap();
            assert!(
                matches!(r.user_id, e::InputUser::User(u) if u.user_id == 7 && u.access_hash == 17)
            );
            assert_eq!(r.chat_id, id);
            assert!(!r.revoke_history);
        }
        script(bytes)
    });
    let c = live_modal_fixture(&a, rpc).await;
    let consent = m::ModerationConsent::default();
    let admission = admitted(scope(1), PeerId(-id));
    let view = m::open(&c.wire, admission, &consent.ticket())
        .await
        .unwrap();
    assert!(view.can_remove(1) && view.can_remove(2));
    let (seal, chosen) = consent.select_removal(17, admission.peer, view, 2);
    assert!(seal.admits(&chosen, &consent));
    assert!(
        m::remove(&c.wire, &chosen, admission)
            .await
            .unwrap()
            .confirmed_absent
    );
    assert!(!seal.admits(&chosen, &consent));
    assert!(matches!(
        m::remove(&c.wire, &chosen, admission).await,
        Err(Failure::Stale)
    ));
}

#[tokio::test]
async fn changed_target_permission_and_ambiguous_names_never_dispatch_mutation() {
    let id = 71102;
    let (a, _) = account(Arc::new(TestVault::default()));
    let duplicate_names = group(
        id,
        true,
        vec![creator(5), member(6), member(7)],
        vec![person(5, "Owner"), person(6, "Same"), person(7, "Same")],
    );
    let c = live_modal_fixture(
        &a,
        scripted(vec![
            reply(roster(id)),
            reply(role_changed(id)),
            reply(duplicate_names),
        ]),
    )
    .await;
    let ticket = m::ModerationConsent::default();
    let weak = ticket.ticket();
    let view = open(&c.wire, scope(1), PeerId(-id), &weak).await.unwrap();
    assert!(matches!(
        remove(&c.wire, &view, 1, &weak).await,
        Err(Failure::Changed)
    ));
    let same = open(&c.wire, scope(1), PeerId(-id), &weak).await.unwrap();
    assert!(!same.can_remove(1) && !same.can_remove(2));
}

#[tokio::test]
async fn unknown_remove_outcome_retains_process_fence_across_worker_generation() {
    let id = 71103;
    let (a, _) = account(Arc::new(TestVault::default()));
    let c = live_modal_fixture(
        &a,
        scripted(vec![
            reply(roster(id)),
            reply(roster(id)),
            (REMOVE, Err(RpcFailure::Other(Failure::Timeout))),
        ]),
    )
    .await;
    let ticket = m::ModerationConsent::default();
    let weak = ticket.ticket();
    let old = open(&c.wire, scope(1), PeerId(-id), &weak).await.unwrap();
    assert!(matches!(
        remove(&c.wire, &old, 1, &weak).await,
        Err(Failure::Unconfirmed)
    ));
    drop(c);
    let c = live_modal_fixture(&a, scripted(vec![reply(roster(id))])).await;
    let next_consent = m::ModerationConsent::default();
    let weak = next_consent.ticket();
    let next = open(&c.wire, scope(2), PeerId(-id), &weak).await.unwrap();
    assert!(!next.can_remove(1));
    assert!(matches!(
        remove(&c.wire, &next, 1, &weak).await,
        Err(Failure::Denied)
    ));
}

#[tokio::test]
async fn mismatched_roster_and_lost_ticket_fail_closed_before_remove() {
    let id = 71104;
    let (a, _) = account(Arc::new(TestVault::default()));
    let duplicate = group(
        id,
        true,
        vec![creator(5), member(6), member(6)],
        vec![person(5, "Owner"), person(6, "Member")],
    );
    let c = live_modal_fixture(&a, scripted(vec![reply(duplicate), reply(roster(id))])).await;
    let ticket = m::ModerationConsent::default();
    let weak = ticket.ticket();
    assert!(matches!(
        open(&c.wire, scope(1), PeerId(-id), &weak).await,
        Err(Failure::Unconfirmed)
    ));
    let view = open(&c.wire, scope(1), PeerId(-id), &weak).await.unwrap();
    drop(ticket);
    assert!(matches!(
        remove(&c.wire, &view, 1, &weak).await,
        Err(Failure::Stale)
    ));
}

#[tokio::test]
async fn ordinary_member_can_read_but_not_remove_and_channels_are_rejected() {
    let id = 71105;
    let (a, _) = account(Arc::new(TestVault::default()));
    let other_owner = group(
        id,
        false,
        vec![member(5), creator(6), member(7)],
        vec![person(5, "Me"), person(6, "Owner"), person(7, "Member")],
    );
    let c = live_modal_fixture(&a, scripted(vec![reply(other_owner)])).await;
    let ticket = m::ModerationConsent::default();
    let weak = ticket.ticket();
    assert!(matches!(
        open(&c.wire, scope(1), PeerId(-1_000_000_000_001), &weak).await,
        Err(Failure::Unsupported)
    ));
    let view = open(&c.wire, scope(1), PeerId(-id), &weak).await.unwrap();
    assert_eq!(view.members().count(), 3);
    assert!(!view.can_remove(2));
    assert!(matches!(
        remove(&c.wire, &view, 2, &weak).await,
        Err(Failure::Denied)
    ));
}

#[tokio::test]
async fn newer_roster_same_member_requires_fresh_confirmation() {
    let id = 71106;
    let (a, _) = account(Arc::new(TestVault::default()));
    let e::messages::ChatFull::Full(mut newer) = roster(id);
    let e::ChatFull::Full(ref mut details) = newer.full_chat else {
        panic!()
    };
    let e::ChatParticipants::Participants(ref mut participants) = details.participants else {
        panic!()
    };
    participants.version = 2;
    let e::Chat::Chat(ref mut chat) = newer.chats[0] else {
        panic!()
    };
    chat.version = 2;
    let c = live_modal_fixture(&a, scripted(vec![reply(roster(id)), reply(newer.into())])).await;
    let ticket = m::ModerationConsent::default();
    let weak = ticket.ticket();
    let view = open(&c.wire, scope(1), PeerId(-id), &weak).await.unwrap();
    assert!(matches!(
        remove(&c.wire, &view, 1, &weak).await,
        Err(Failure::Changed)
    ));
}

#[tokio::test]
async fn visually_ambiguous_names_need_distinct_verified_public_handles() {
    fn named(id: i64, name: &str, username: &str) -> e::User {
        let e::User::User(mut user) = person(id, name) else {
            panic!("fixture")
        };
        user.username = Some(username.into());
        user.into()
    }
    let id = 71108;
    let (a, _) = account(Arc::new(TestVault::default()));
    let make = |users| group(id, true, vec![creator(5), member(6), member(7)], users);
    let initial = make(vec![
        person(5, "Owner"),
        person(6, "Member"),
        person(7, "Mem\u{200b}ber"),
    ]);
    let normalized = make(vec![
        person(5, "Owner"),
        person(6, "Same Name"),
        person(7, "same  name"),
    ]);
    let canonical = make(vec![
        person(5, "Owner"),
        person(6, "Café"),
        person(7, "Cafe\u{301}"),
    ]);
    let distinct = make(vec![
        person(5, "Владелец"),
        named(6, "Участник", "member_first"),
        named(7, "Участник", "member_second"),
    ]);
    let changed = make(vec![
        person(5, "Владелец"),
        named(6, "Участник", "member_changed"),
        named(7, "Участник", "member_second"),
    ]);
    let unrelated = make(vec![
        person(5, "Владелец"),
        named(6, "Участник", "member_first"),
        person(7, "Уча\u{200b}стник"),
    ]);
    let duplicate = make(vec![
        person(5, "Owner"),
        named(6, "Same", "member_first"),
        named(7, "Same", "MEMBER_FIRST"),
    ]);
    let c = live_modal_fixture(
        &a,
        scripted(vec![
            reply(initial),
            reply(normalized),
            reply(canonical),
            reply(distinct),
            reply(changed),
            reply(unrelated),
            reply(duplicate),
        ]),
    )
    .await;
    let ticket = m::ModerationConsent::default();
    let weak = ticket.ticket();
    for _ in 0..3 {
        let v = open(&c.wire, scope(1), PeerId(-id), &weak).await.unwrap();
        assert!(!v.can_remove(1) && !v.can_remove(2));
    }
    let v = open(&c.wire, scope(1), PeerId(-id), &weak).await.unwrap();
    assert_eq!(v.action_identity(1).as_deref(), Some("@member_first"));
    assert_eq!(v.action_identity(2).as_deref(), Some("@member_second"));
    assert!(v.can_remove(1) && v.can_remove(2));
    assert!(matches!(
        remove(&c.wire, &v, 1, &weak).await,
        Err(Failure::Changed)
    ));
    let v = open(&c.wire, scope(1), PeerId(-id), &weak).await.unwrap();
    assert!(v.can_remove(1) && !v.can_remove(2));
    let v = open(&c.wire, scope(1), PeerId(-id), &weak).await.unwrap();
    assert!(!v.can_remove(1) && !v.can_remove(2));
}

#[tokio::test]
async fn cancellation_at_reserved_fence_prevents_delete_rpc() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let id = 71109;
    // Exactly two read replies. Any DELETE or retry panics the scripted endpoint.
    let c = live_modal_fixture(&a, scripted(vec![reply(roster(id)), reply(roster(id))])).await;
    let consent = m::ModerationConsent::default();
    let ticket = consent.ticket();
    let v = open(&c.wire, scope(1), PeerId(-id), &ticket).await.unwrap();
    assert!(matches!(
        remove_with(&c.wire, &v, 1, &ticket, || consent.cancel()).await,
        Err(Failure::Stale)
    ));
    assert!(v.can_remove(1)); // canceled reservation released; no ambiguous mutation.
    assert!(matches!(
        remove(&c.wire, &v, 1, &ticket).await,
        Err(Failure::Stale)
    ));
}

#[tokio::test]
async fn explicit_current_scope_and_ordered_admission_required_before_any_rpc() {
    let id = 71110;
    let (a, _) = account(Arc::new(TestVault::default()));
    let c = live_modal_fixture(&a, scripted(vec![reply(roster(id))])).await;
    let consent = m::ModerationConsent::default();
    let ticket = consent.ticket();
    let yes = admitted(scope(1), PeerId(-id));
    assert!(matches!(
        m::open(
            &c.wire,
            m::Admission {
                allowed: false,
                ..yes
            },
            &ticket
        )
        .await,
        Err(Failure::Denied)
    ));
    assert!(matches!(
        m::open(
            &c.wire,
            m::Admission {
                ordered: false,
                ..yes
            },
            &ticket
        )
        .await,
        Err(Failure::Stale)
    ));
    let view = m::open(&c.wire, yes, &ticket).await.unwrap();
    for stale in [
        m::Admission {
            scope: scope(2),
            ..yes
        },
        m::Admission {
            peer: PeerId(-id - 1),
            ..yes
        },
        m::Admission {
            ordered: false,
            ..yes
        },
    ] {
        assert!(matches!(
            m::remove(&c.wire, &selected(&view, 1, &ticket), stale).await,
            Err(Failure::Stale)
        ));
    }
    assert!(matches!(
        m::remove(
            &c.wire,
            &selected(&view, 1, &ticket),
            m::Admission {
                allowed: false,
                ..yes
            }
        )
        .await,
        Err(Failure::Denied)
    ));
    assert!(view.can_remove(1));
}

fn queued_packet() -> UpdatesLike {
    UpdatesLike::Updates(e::Updates::Updates(t::Updates {
        updates: vec![],
        users: vec![],
        chats: vec![],
        date: 5,
        seq: 0,
    }))
}

#[tokio::test]
async fn ordered_packet_arrival_revokes_roster_and_blocks_mutation_before_dispatch() {
    let id = 71111;
    let (a, _) = account(Arc::new(TestVault::default()));
    let mut c = live_modal_fixture(&a, scripted(vec![])).await;
    let (tx, updates) = mpsc::channel(4);
    let count = std::cell::Cell::new(0);
    let tx2 = tx.clone();
    c.wire = Wire::fixture_with(
        c.wire.session.clone(),
        Box::new(move |bytes| {
            assert_eq!(u32::from_le_bytes(bytes[..4].try_into().unwrap()), READ);
            let n = count.get() + 1;
            count.set(n);
            assert!(n <= 2);
            if n == 2 {
                tx2.try_send(queued_packet()).unwrap();
            }
            Ok(roster(id).to_bytes())
        }),
        updates,
    );
    let consent = m::ModerationConsent::default();
    let ticket = consent.ticket();
    let view = open(&c.wire, scope(1), PeerId(-id), &ticket).await.unwrap();
    assert!(matches!(
        remove(&c.wire, &view, 1, &ticket).await,
        Err(Failure::Stale)
    ));
    assert_eq!(c.wire.waiting(), 1);
    // A buffered update also prevents opening another roster.
    assert!(matches!(
        open(&c.wire, scope(1), PeerId(-id), &ticket).await,
        Err(Failure::Stale)
    ));
}

#[tokio::test]
async fn malformed_read_payload_is_scoped_but_transport_protocol_stays_transport() {
    let id = 71112;
    let (a, _) = account(Arc::new(TestVault::default()));
    let c = live_modal_fixture(
        &a,
        scripted(vec![
            (READ, Ok(vec![1, 2])),
            (READ, Err(RpcFailure::Other(Failure::Protocol))),
        ]),
    )
    .await;
    let consent = m::ModerationConsent::default();
    let ticket = consent.ticket();
    assert!(matches!(
        open(&c.wire, scope(1), PeerId(-id), &ticket).await,
        Err(Failure::Unconfirmed)
    ));
    assert!(matches!(
        open(&c.wire, scope(1), PeerId(-id), &ticket).await,
        Err(Failure::Protocol)
    ));
}

#[tokio::test]
async fn accepted_remove_with_failed_refresh_is_not_replayed_or_reported_as_failed() {
    let id = 71113;
    let (a, _) = account(Arc::new(TestVault::default()));
    let c = live_modal_fixture(
        &a,
        scripted(vec![
            reply(roster(id)),
            reply(roster(id)),
            terminal(),
            (READ, Err(RpcFailure::Other(Failure::FloodWait(7)))),
        ]),
    )
    .await;
    let consent = m::ModerationConsent::default();
    let ticket = consent.ticket();
    let view = open(&c.wire, scope(1), PeerId(-id), &ticket).await.unwrap();
    let result = remove(&c.wire, &view, 1, &ticket).await.unwrap();
    assert!(result.view.is_none() && !result.confirmed_absent);
    assert_eq!(result.refresh_wait, Some(7));
    assert!(matches!(
        remove(&c.wire, &view, 1, &ticket).await,
        Err(Failure::Stale)
    ));
}

// Actual registered actor test: history barrier invalidates only affected
// selected peer. No real account or RPC outside the script.
#[tokio::test]
async fn registered_actor_scopes_and_dispatch_history_barriers_preserve_other_chats() {
    let (mut owner, mut events) = account(Arc::new(TestVault::default()));
    owner.generation = Some(1);
    let id = 71115;
    let peer = PeerId(-id);
    owner.shown.send_replace([None, None]);
    let target = m::Target {
        scope: scope(1),
        peer,
        secondary: false,
        epoch: 1,
    };
    let mut c = live_modal_fixture(
        &owner,
        scripted(vec![
            reply(roster(id)),
            reply(roster(id)),
            reply(roster(id)),
            terminal(),
            reply(after(id)),
        ]),
    )
    .await;
    let e::messages::ChatFull::Full(full) = roster(id);
    c.groups.watch(&[crate::Dialog {
        peer,
        group: Some(crate::GroupInfo::project(&full.chats[0]).into()),
        title: "Synthetic".into(),
        preview: String::new(),
        head: Default::default(),
        top_message: MessageId(0),
        read_inbox_max_id: MessageId(0),
        unread: 0,
        unread_mark: None,
        pinned: false,
        mute: crate::dialog_mute::DialogMute::Unknown,
        archived: false,
    }]);
    let consent = m::ModerationConsent::default();
    owner
        .moderation_view
        .send_replace(Some(m::Foreground::pending(target, 1, &consent)));
    let buffered_open = Dispatch {
        observed: 0,
        history_seen: 0,
        command: Command::OpenModeration {
            request: 1,
            target,
            ticket: consent.ticket(),
        },
    };
    let open = Command::OpenModeration {
        request: 1,
        target,
        ticket: consent.ticket(),
    };
    assert_eq!(open.validate(), Ok(()));
    let failure = open.failure_scope();
    c.command(open).await.unwrap();
    let Event::ModerationViewed {
        request: 1,
        result: Ok(view),
    } = events.try_recv().unwrap()
    else {
        panic!("registered roster missing")
    };
    let (_seal, intent) = consent.select_removal(2, target, view, 1);
    let command = Command::RemoveBasicMember { intent };
    let dispatch = Dispatch {
        observed: 0,
        history_seen: 0,
        command,
    };
    c.reads.reset(Some(PeerId(-id - 1))).unwrap();
    assert!(!c.reads.stale(&dispatch) && !c.reads.stale(&buffered_open));
    c.reads.reset(Some(peer)).unwrap();
    assert!(c.reads.stale(&dispatch) && c.reads.stale(&buffered_open));
    c.reads.reset(None).unwrap();
    assert!(c.reads.stale(&dispatch) && c.reads.stale(&buffered_open));
    let removed = dispatch.command.failure_scope();
    c.process(Input::Stale(removed)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::ModerationRemoved {
            request: 2,
            result: Err(Failure::Stale)
        })
    ));
    c.process(Input::Stale(failure)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::ModerationViewed {
            request: 1,
            result: Err(Failure::Stale)
        })
    ));
    consent.cancel();
    drop(dispatch);
    // New explicit roster and newly selected participant after the reset.
    let consent = m::ModerationConsent::default();
    let target = m::Target { epoch: 3, ..target };
    owner
        .moderation_view
        .send_replace(Some(m::Foreground::pending(target, 3, &consent)));
    let open_dispatch = Dispatch {
        observed: 0,
        history_seen: c.reads.issued,
        command: Command::OpenModeration {
            request: 3,
            target,
            ticket: consent.ticket(),
        },
    };
    assert!(!c.reads.stale(&open_dispatch));
    c.command(Command::OpenModeration {
        request: 3,
        target,
        ticket: consent.ticket(),
    })
    .await
    .unwrap();
    let Event::ModerationViewed {
        request: 3,
        result: Ok(view),
    } = events.try_recv().unwrap()
    else {
        panic!("new roster missing")
    };
    let (seal, intent) = consent.select_removal(4, target, view.clone(), 1);
    owner
        .moderation_view
        .send_replace(Some(m::Foreground::removing(target, 4, &consent, &seal)));
    // Raw focus or a closed modal can clear only the dedicated foreground
    // while leaving the exact ticket temporarily live. The command must fail
    // before contacting the transport. Put a deliberate new grant back for
    // the immediately following valid operation.
    owner.moderation_view.send_replace(None);
    let (_wrong, blocked) = consent.select_removal(4, target, view.clone(), 1);
    assert_eq!(
        c.command(Command::RemoveBasicMember { intent: blocked })
            .await,
        Err(Failure::Stale)
    );
    owner
        .moderation_view
        .send_replace(Some(m::Foreground::removing(target, 4, &consent, &seal)));
    // A packet reconstructed with an identical request, target, live consent
    // and eligible member cannot match the exact foreground allocation.
    let (_wrong, blocked) = consent.select_removal(4, target, view, 1);
    assert_eq!(
        c.command(Command::RemoveBasicMember { intent: blocked })
            .await,
        Err(Failure::Stale)
    );
    let dispatch = Dispatch {
        observed: 0,
        history_seen: c.reads.issued,
        command: Command::RemoveBasicMember { intent },
    };
    assert!(!c.reads.stale(&dispatch));
    c.command(dispatch.command).await.unwrap();
    assert!(
        matches!(events.try_recv(),Ok(Event::ModerationRemoved{request:4,result:Ok(outcome)}) if outcome.confirmed_absent)
    );
}

#[tokio::test]
async fn moderation_registered_grant_rejects_refusal_closed_receiver_or_second_foreground() {
    for mode in 0..3 {
        let (mut owner, mut events) = account(Arc::new(TestVault::default()));
        owner.generation = Some(1);
        let id = 71120 + mode;
        let peer = PeerId(-id);
        let target = m::Target {
            scope: scope(1),
            peer,
            secondary: false,
            epoch: 1,
        };
        let mut c = live_modal_fixture(&owner, scripted(vec![reply(roster(id))])).await;
        let e::messages::ChatFull::Full(full) = roster(id);
        c.groups.watch(&[crate::Dialog {
            peer,
            group: Some(crate::GroupInfo::project(&full.chats[0]).into()),
            title: "Synthetic".into(),
            preview: String::new(),
            head: Default::default(),
            top_message: MessageId(0),
            read_inbox_max_id: MessageId(0),
            unread: 0,
            unread_mark: None,
            pinned: false,
            mute: crate::dialog_mute::DialogMute::Unknown,
            archived: false,
        }]);
        let consent = m::ModerationConsent::default();
        owner
            .moderation_view
            .send_replace(Some(m::Foreground::pending(target, 1, &consent)));
        c.command(Command::OpenModeration {
            request: 1,
            target,
            ticket: consent.ticket(),
        })
        .await
        .unwrap();
        let Event::ModerationViewed {
            request: 1,
            result: Ok(view),
        } = events.try_recv().unwrap()
        else {
            panic!("roster")
        };
        drop(consent);
        let consent = m::ModerationConsent::default();
        let (seal, intent) = consent.select_removal(2, target, view, 1);
        owner
            .moderation_view
            .send_replace(Some(m::Foreground::removing(target, 2, &consent, &seal)));
        assert!(c.wire.mutation_clear());
        let reaction = Arc::new(());
        if mode == 0 {
            c.wire.doubt();
        } else if mode == 1 {
            c.wire = Wire::fixture(c.wire.session.clone(), scripted(vec![]));
        } else {
            owner.reaction_view.set(
                scope(1),
                Some(crate::ReactionView::new(
                    scope(1),
                    PeerId(6),
                    MessageId(8),
                    &reaction,
                )),
            );
        }
        assert_eq!(c.wire.waiting(), 0);
        assert_eq!(c.wire.mutation_clear(), mode == 2);
        // No subsequent roster read or DeleteChatUser is permitted at all.
        c.command(Command::RemoveBasicMember { intent })
            .await
            .unwrap();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::ModerationRemoved {
                request: 2,
                result: Err(Failure::Denied | Failure::Stale),
                ..
            })
        ));
        if mode == 0 {
            assert!(matches!(
                c.wire.next().await,
                Ok(UpdatesLike::ConnectionClosed)
            ));
        }
        if mode == 1 {
            assert!(matches!(c.wire.next().await, Err(Failure::Offline)));
        }
    }
}

#[tokio::test]
async fn moderation_refusal_after_reserved_fence_blocks_delete_even_with_empty_queue() {
    let id = 71123;
    let (a, _) = account(Arc::new(TestVault::default()));
    let c = live_modal_fixture(&a, scripted(vec![reply(roster(id)), reply(roster(id))])).await;
    let consent = m::ModerationConsent::default();
    let ticket = consent.ticket();
    let v = open(&c.wire, scope(1), PeerId(-id), &ticket).await.unwrap();
    assert!(matches!(
        remove_with(&c.wire, &v, 1, &ticket, || c.wire.doubt()).await,
        Err(Failure::Stale)
    ));
    assert_eq!(c.wire.waiting(), 0);
    assert!(!c.wire.mutation_clear());
    assert!(v.can_remove(1)); // no lingering ambiguous mutation fence
}

#[tokio::test]
async fn registered_moderation_receipts_recheck_exact_grant_after_backpressure() {
    use std::{
        cell::{Cell, RefCell},
        collections::VecDeque,
        rc::Rc,
    };
    // Prove both paths against a real bounded actor event channel. Every case
    // first receives a valid roster; later revocation happens only while the
    // returned roster/accepted-removal receipt is waiting to publish.
    for removing in [false, true] {
        for mode in 0..6 {
            let (mut owner, _) = account(Arc::new(TestVault::default()));
            owner.generation = Some(1);
            let (tx, mut events) = mpsc::channel(2);
            owner.events = tx;
            let id = 71130 + mode + i64::from(removing) * 10;
            let peer = PeerId(-id);
            let target = m::Target {
                scope: scope(1),
                peer,
                secondary: false,
                epoch: 1,
            };
            let completed = Rc::new(Cell::new(false));
            let observed = completed.clone();
            let mut steps = vec![reply(roster(id))];
            if removing {
                steps.extend([reply(roster(id)), terminal(), reply(after(id))]);
            }
            // Mode 2 is a genuine refusal from another lane, not fabricated
            // actor recovery or an artificial nonempty raw queue.
            if mode == 2 {
                steps.push((
                    f::updates::GetState::CONSTRUCTOR_ID,
                    Err(RpcFailure::Other(Failure::Revoked)),
                ));
            }
            let steps = Rc::new(RefCell::new(VecDeque::from(steps)));
            let script = steps.clone();
            let rpc: Script = Box::new(move |bytes| {
                let (method, result) = script.borrow_mut().pop_front().expect("unexpected RPC");
                assert_eq!(u32::from_le_bytes(bytes[..4].try_into().unwrap()), method);
                if script.borrow().len() == usize::from(mode == 2) {
                    observed.set(true);
                }
                result
            });
            let mut c = authorized_fixture(&owner, scripted(vec![])).await;
            let (raw, updates) = mpsc::channel(2);
            let mut raw = Some(raw);
            c.wire = Wire::fixture_with(c.wire.session.clone(), rpc, updates);
            let courier = c.wire.courier();
            let session = c.wire.session.clone();
            let e::messages::ChatFull::Full(full) = roster(id);
            c.groups.watch(&[crate::Dialog {
                peer,
                group: Some(crate::GroupInfo::project(&full.chats[0]).into()),
                title: "Synthetic".into(),
                preview: String::new(),
                head: Default::default(),
                top_message: MessageId(0),
                read_inbox_max_id: MessageId(0),
                unread: 0,
                unread_mark: None,
                pinned: false,
                mute: crate::dialog_mute::DialogMute::Unknown,
                archived: false,
            }]);
            let consent = m::ModerationConsent::default();
            owner
                .moderation_view
                .send_replace(Some(m::Foreground::pending(target, 1, &consent)));
            let open = Command::OpenModeration {
                request: 1,
                target,
                ticket: consent.ticket(),
            };
            let command = if removing {
                c.command(open).await.unwrap();
                let Event::ModerationViewed {
                    result: Ok(view), ..
                } = events.try_recv().unwrap()
                else {
                    panic!("initial authenticated roster")
                };
                let (seal, intent) = consent.select_removal(2, target, view, 1);
                owner
                    .moderation_view
                    .send_replace(Some(m::Foreground::removing(target, 2, &consent, &seal)));
                Command::RemoveBasicMember { intent }
            } else {
                open
            };
            assert!(c.wire.mutation_clear());
            owner
                .events
                .try_send(Event::Auth(Auth::Authorized))
                .unwrap();
            owner
                .events
                .try_send(Event::Auth(Auth::Authorized))
                .unwrap();
            let release = async {
                while !completed.get() {
                    tokio::task::yield_now().await;
                }
                // The worker has parsed the final reply and reached its
                // blocked publication path before injecting the revocation.
                for _ in 0..8 {
                    tokio::task::yield_now().await;
                }
                assert_eq!(owner.events.capacity(), 0);
                match mode {
                    0 => (), // unchanged exact grant is the positive control
                    1 => raw
                        .as_ref()
                        .unwrap()
                        .try_send(UpdatesLike::Updates(e::Updates::TooLong))
                        .unwrap(),
                    2 => assert!(matches!(
                        courier.ask(&f::updates::GetState {}).await,
                        Err(RpcFailure::Other(Failure::Revoked))
                    )),
                    3 => drop(raw.take()),
                    4 => {
                        owner.moderation_view.send_replace(None);
                    }
                    5 => session.replace_owner(77),
                    _ => unreachable!(),
                }
                assert!(matches!(events.recv().await, Some(Event::Auth(_))));
                assert!(matches!(events.recv().await, Some(Event::Auth(_))));
            };
            let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
                tokio::join!(c.command(command), release)
            })
            .await
            .unwrap();
            result.unwrap();
            if removing {
                let Event::ModerationRemoved {
                    request: 2,
                    result: Ok(outcome),
                } = events.try_recv().unwrap()
                else {
                    panic!("terminal accepted removal must not be relabeled as refused")
                };
                assert_eq!(outcome.confirmed_absent, mode == 0);
                assert_eq!(outcome.view.is_some(), mode == 0);
                // The claim is terminal; no additional destructive request.
                assert!(!consent.owns_pending(&consent.ticket()));
            } else {
                let Event::ModerationViewed { request: 1, result } = events.try_recv().unwrap()
                else {
                    panic!("exact scoped receipt")
                };
                if mode == 0 {
                    assert!(result.is_ok());
                } else {
                    assert!(matches!(result, Err(Failure::Stale)));
                }
            }
            assert!(steps.borrow().is_empty());
            assert!(events.try_recv().is_err());
            if mode == 1 {
                assert_eq!(c.wire.waiting(), 1);
                assert!(matches!(
                    c.wire.next().await,
                    Ok(UpdatesLike::Updates(e::Updates::TooLong))
                ));
            } else if mode == 2 {
                assert_eq!(c.wire.waiting(), 0);
                assert!(matches!(
                    c.wire.next().await,
                    Ok(UpdatesLike::ConnectionClosed)
                ));
            } else if mode == 3 {
                assert!(matches!(c.wire.next().await, Err(Failure::Offline)));
            }
        }
    }
}

#[tokio::test]
async fn moderation_preserves_preflight_refusal_but_never_replays_unknown_mutation() {
    for mutation_sent in [false, true] {
        let (mut owner, mut events) = account(Arc::new(TestVault::default()));
        owner.generation = Some(1);
        let id = 71160 + i64::from(mutation_sent);
        let peer = PeerId(-id);
        let target = m::Target {
            scope: scope(1),
            peer,
            secondary: false,
            epoch: 1,
        };
        let mut steps = vec![reply(roster(id))];
        if mutation_sent {
            steps.push(reply(roster(id)));
        }
        steps.push((
            if mutation_sent { REMOVE } else { READ },
            Err(RpcFailure::Other(Failure::Revoked)),
        ));
        let mut c = live_modal_fixture(&owner, scripted(steps)).await;
        let e::messages::ChatFull::Full(full) = roster(id);
        c.groups.watch(&[crate::Dialog {
            peer,
            group: Some(crate::GroupInfo::project(&full.chats[0]).into()),
            title: "Synthetic".into(),
            preview: String::new(),
            head: Default::default(),
            top_message: MessageId(0),
            read_inbox_max_id: MessageId(0),
            unread: 0,
            unread_mark: None,
            pinned: false,
            mute: crate::dialog_mute::DialogMute::Unknown,
            archived: false,
        }]);
        let consent = m::ModerationConsent::default();
        owner
            .moderation_view
            .send_replace(Some(m::Foreground::pending(target, 1, &consent)));
        c.command(Command::OpenModeration {
            request: 1,
            target,
            ticket: consent.ticket(),
        })
        .await
        .unwrap();
        let Event::ModerationViewed {
            result: Ok(view), ..
        } = events.try_recv().unwrap()
        else {
            panic!("initial authenticated roster")
        };
        let (seal, intent) = consent.select_removal(2, target, view.clone(), 1);
        owner
            .moderation_view
            .send_replace(Some(m::Foreground::removing(target, 2, &consent, &seal)));
        let result = c.command(Command::RemoveBasicMember { intent }).await;
        if mutation_sent {
            result.unwrap();
            assert!(matches!(
                events.try_recv(),
                Ok(Event::ModerationRemoved {
                    request: 2,
                    result: Err(Failure::Unconfirmed),
                })
            ));
            assert!(!view.can_remove(1)); // terminally ambiguous: never retry
        } else {
            assert_eq!(result, Err(Failure::Revoked));
            assert!(view.can_remove(1)); // no destructive RPC or retained fence
        }
        assert_eq!(consent.owns_pending(&consent.ticket()), !mutation_sent);
        assert!(events.try_recv().is_err());
    }
}
