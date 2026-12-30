// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic basic-group roster and deliberate remove RPC; never a live account.
use super::*;
use crate::moderation as m;

const READ: u32 = f::messages::GetFullChat::CONSTRUCTOR_ID;
const REMOVE: u32 = f::messages::DeleteChatUser::CONSTRUCTOR_ID;
fn scope(generation: u64) -> Scope {
    Scope {
        account: AccountId(2),
        generation,
    }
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
    let c = authorized_fixture(&a, rpc).await;
    let ticket = Arc::new(());
    let weak = Arc::downgrade(&ticket);
    let view = m::open(&c.wire, scope(1), PeerId(-id), &weak)
        .await
        .unwrap();
    assert_eq!(view.members().count(), 3);
    assert!(!view.can_remove(0));
    assert!(view.can_remove(1));
    assert!(!view.can_remove(2));
    assert!(matches!(
        m::remove(&c.wire, &view, 0, &weak).await,
        Err(Failure::Denied)
    ));
    assert!(matches!(
        m::remove(&c.wire, &view, 2, &weak).await,
        Err(Failure::Denied)
    ));
    let outcome = m::remove(&c.wire, &view, 1, &weak).await.unwrap();
    assert!(outcome.confirmed_absent);
    assert_eq!(outcome.view.unwrap().members().count(), 2);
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
    let c = authorized_fixture(
        &a,
        scripted(vec![
            reply(roster(id)),
            reply(role_changed(id)),
            reply(duplicate_names),
        ]),
    )
    .await;
    let ticket = Arc::new(());
    let weak = Arc::downgrade(&ticket);
    let view = m::open(&c.wire, scope(1), PeerId(-id), &weak)
        .await
        .unwrap();
    assert!(matches!(
        m::remove(&c.wire, &view, 1, &weak).await,
        Err(Failure::Changed)
    ));
    let same = m::open(&c.wire, scope(1), PeerId(-id), &weak)
        .await
        .unwrap();
    assert!(!same.can_remove(1) && !same.can_remove(2));
}

#[tokio::test]
async fn unknown_remove_outcome_retains_process_fence_across_worker_generation() {
    let id = 71103;
    let (a, _) = account(Arc::new(TestVault::default()));
    let c = authorized_fixture(
        &a,
        scripted(vec![
            reply(roster(id)),
            reply(roster(id)),
            (REMOVE, Err(RpcFailure::Other(Failure::Timeout))),
        ]),
    )
    .await;
    let ticket = Arc::new(());
    let weak = Arc::downgrade(&ticket);
    let old = m::open(&c.wire, scope(1), PeerId(-id), &weak)
        .await
        .unwrap();
    assert!(matches!(
        m::remove(&c.wire, &old, 1, &weak).await,
        Err(Failure::Unconfirmed)
    ));
    drop(c);
    let c = authorized_fixture(&a, scripted(vec![reply(roster(id))])).await;
    let next = m::open(&c.wire, scope(2), PeerId(-id), &weak)
        .await
        .unwrap();
    assert!(!next.can_remove(1));
    assert!(matches!(
        m::remove(&c.wire, &next, 1, &weak).await,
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
    let c = authorized_fixture(&a, scripted(vec![reply(duplicate), reply(roster(id))])).await;
    let ticket = Arc::new(());
    let weak = Arc::downgrade(&ticket);
    assert!(matches!(
        m::open(&c.wire, scope(1), PeerId(-id), &weak).await,
        Err(Failure::Denied)
    ));
    let view = m::open(&c.wire, scope(1), PeerId(-id), &weak)
        .await
        .unwrap();
    drop(ticket);
    assert!(matches!(
        m::remove(&c.wire, &view, 1, &weak).await,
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
    let c = authorized_fixture(&a, scripted(vec![reply(other_owner)])).await;
    let ticket = Arc::new(());
    let weak = Arc::downgrade(&ticket);
    assert!(matches!(
        m::open(&c.wire, scope(1), PeerId(-1_000_000_000_001), &weak).await,
        Err(Failure::Unsupported)
    ));
    let view = m::open(&c.wire, scope(1), PeerId(-id), &weak)
        .await
        .unwrap();
    assert_eq!(view.members().count(), 3);
    assert!(!view.can_remove(2));
    assert!(matches!(
        m::remove(&c.wire, &view, 2, &weak).await,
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
    let c = authorized_fixture(&a, scripted(vec![reply(roster(id)), reply(newer.into())])).await;
    let ticket = Arc::new(());
    let weak = Arc::downgrade(&ticket);
    let view = m::open(&c.wire, scope(1), PeerId(-id), &weak)
        .await
        .unwrap();
    assert!(matches!(
        m::remove(&c.wire, &view, 1, &weak).await,
        Err(Failure::Changed)
    ));
}

#[tokio::test]
async fn registered_worker_opens_one_roster_and_reset_blocks_buffered_commands() {
    let id = 71107;
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![reply(roster(id))])).await;
    let ticket = Arc::new(());
    let open = || Command::OpenModeration {
        request: 17,
        scope: scope(1),
        peer: PeerId(-id),
        ticket: Arc::downgrade(&ticket),
    };
    c.command(open()).await.unwrap();
    let Event::ModerationViewed {
        request: 17,
        result: Ok(view),
    } = rx.recv().await.unwrap()
    else {
        panic!("expected scoped roster");
    };
    let remove = || Command::RemoveBasicMember {
        request: 18,
        view: view.clone(),
        index: 1,
        ticket: Arc::downgrade(&ticket),
    };
    let mut barrier = ReadBarrier::default();
    let mut pre_open = disconnected(open());
    let mut pre_remove = disconnected(remove());
    assert!(!barrier.stale(&pre_open));
    assert!(!barrier.stale(&pre_remove));
    barrier.reset(Some(PeerId(-id - 1))).unwrap();
    assert!(!barrier.stale(&pre_remove));
    barrier.reset(Some(PeerId(-id))).unwrap();
    assert!(barrier.stale(&pre_open));
    assert!(barrier.stale(&pre_remove));
    pre_open.history_seen = 2;
    pre_remove.history_seen = 2;
    assert!(!barrier.stale(&pre_open));
    assert!(!barrier.stale(&pre_remove));
    barrier.reset(None).unwrap();
    assert!(barrier.stale(&pre_remove));
    c.process(Input::Stale(remove().failure_scope()))
        .await
        .unwrap();
    assert!(matches!(
        rx.recv().await.unwrap(),
        Event::ModerationRemoved {
            request: 18,
            result: Err(Failure::Stale)
        }
    ));
}
