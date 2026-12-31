//! Scripted contact replies only. No real address book or network.
use super::*;
use crate::contacts::Contact;

const REQUEST: u64 = 7;

fn named(id: i64, first: &str, last: Option<&str>) -> e::User {
    let e::User::User(mut row) = user(id, false) else {
        unreachable!()
    };
    row.first_name = Some(first.into());
    row.last_name = last.map(Into::into);
    row.into()
}

fn list(ids: &[i64], users: Vec<e::User>) -> (u32, Result<Vec<u8>, RpcFailure>) {
    let reply: e::contacts::Contacts = t::contacts::Contacts {
        contacts: ids
            .iter()
            .map(|&user_id| {
                t::Contact {
                    user_id,
                    mutual: false,
                }
                .into()
            })
            .collect(),
        saved_count: ids.len() as i32,
        users,
    }
    .into();
    reply_with(reply)
}

fn reply_with(reply: e::contacts::Contacts) -> (u32, Result<Vec<u8>, RpcFailure>) {
    (
        f::contacts::GetContacts::CONSTRUCTOR_ID,
        Ok(reply.to_bytes()),
    )
}

async fn ask(
    reply: (u32, Result<Vec<u8>, RpcFailure>),
) -> (Result<(), Failure>, mpsc::Receiver<Event>) {
    let (a, rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![reply])).await;
    let result = c.command(Command::Contacts { request: REQUEST }).await;
    (result, rx)
}

fn rows(rx: &mut mpsc::Receiver<Event>) -> Vec<(i64, String)> {
    let Ok(Event::Contacts { request, contacts }) = rx.try_recv() else {
        panic!("expected the contact list");
    };
    assert_eq!(request, REQUEST);
    assert!(rx.try_recv().is_err());
    contacts
        .into_iter()
        .map(|Contact { peer, name }| (peer.0, name))
        .collect()
}

#[tokio::test]
async fn only_listed_users_become_contacts_and_names_fall_back_to_usernames() {
    let e::User::User(mut nameless) = user(12, false) else {
        unreachable!()
    };
    nameless.first_name = Some(" \u{200f}\u{202e}\u{3164}\u{2800}".into());
    nameless.username = Some("synthetic".into());
    let (result, mut rx) = ask(list(
        &[10, 11, 12, 13],
        vec![
            named(10, " Анна ", Some("Тест")),
            named(11, "Борис", None),
            nameless.into(),
            // Known to Telegram, but not in the contact list.
            named(99, "Посторонний", None),
        ],
    ))
    .await;
    assert_eq!(result, Ok(()));
    assert_eq!(
        rows(&mut rx),
        [
            (10, "Анна Тест".to_owned()),
            (11, "Борис".to_owned()),
            (12, "synthetic".to_owned()),
            // The membership is confirmed even without the user's record.
            (13, String::new()),
        ]
    );
}

#[tokio::test]
async fn deleted_accounts_the_owner_and_repeats_are_left_out() {
    let e::User::User(mut deleted) = user(21, false) else {
        unreachable!()
    };
    deleted.deleted = true;
    let owner = 5;
    let (result, mut rx) = ask(list(
        &[20, 21, 22, owner, 20],
        vec![
            named(20, "Вера", None),
            deleted.into(),
            t::UserEmpty { id: 22 }.into(),
        ],
    ))
    .await;
    assert_eq!(result, Ok(()));
    assert_eq!(rows(&mut rx), [(20, "Вера".to_owned())]);
}

#[tokio::test]
async fn an_empty_list_is_an_answer_but_not_modified_and_refusals_are_not() {
    let (result, mut rx) = ask(list(&[], vec![])).await;
    assert_eq!(result, Ok(()));
    assert!(rows(&mut rx).is_empty());

    let (result, mut rx) = ask(reply_with(e::contacts::Contacts::NotModified)).await;
    assert_eq!(result, Err(Failure::Unsupported));
    assert!(rx.try_recv().is_err());

    let (result, mut rx) = ask((
        f::contacts::GetContacts::CONSTRUCTOR_ID,
        Err(RpcFailure::Other(Failure::Denied)),
    ))
    .await;
    assert_eq!(result, Err(Failure::Denied));
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn an_oversized_list_is_refused_whole() {
    let most = crate::contact_projection::MAX_CONTACTS as i64;
    let ids: Vec<i64> = (1_000..1_000 + most).collect();
    let (result, mut rx) = ask(list(&ids, vec![])).await;
    assert_eq!(result, Ok(()));
    assert_eq!(rows(&mut rx).len(), most as usize);

    let ids: Vec<i64> = (1_000..=1_000 + most).collect();
    let (result, mut rx) = ask(list(&ids, vec![])).await;
    assert_eq!(result, Err(Failure::Unsupported));
    assert!(rx.try_recv().is_err());

    // People who are not contacts do not belong in the reply either.
    for (extra, expected) in [(1, Ok(())), (2, Err(Failure::Unsupported))] {
        let person = |id| e::User::Empty(t::UserEmpty { id });
        let users = (1_000..1_000 + most + extra).map(person).collect();
        assert_eq!(ask(list(&[1_000], users)).await.0, expected);
    }
}

#[tokio::test]
async fn the_list_leaves_no_trace_in_the_saved_session() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![list(&[10], vec![named(10, "Анна", None)])]),
    )
    .await;
    let before = c.wire.session.peer(Id::user(10).unwrap()).await.unwrap();
    c.command(Command::Contacts { request: REQUEST })
        .await
        .unwrap();
    assert_eq!(rows(&mut rx).len(), 1);
    assert!(before.is_none());
    assert!(
        c.wire
            .session
            .peer(Id::user(10).unwrap())
            .await
            .unwrap()
            .is_none()
    );
    assert!(!c.dirty);
}

#[tokio::test]
async fn a_request_cut_off_by_a_reconnect_gets_its_own_answer() {
    let (a, mut rx) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let scope = Command::Contacts { request: 3 }.failure_scope();
    c.process(Input::Stale(scope)).await.unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::ContactsFailed {
            request: 3,
            error: Failure::Stale
        })
    ));
}
