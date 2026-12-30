use super::*;
use crate::model::fixture;
use oblique_telegram::{AccountId, Event, contact_projection::MAX_CONTACTS};

const SCOPE: Scope = Scope {
    account: AccountId(2),
    generation: 3,
};

fn model() -> Model {
    let mut m = Model::new(SCOPE);
    fixture::load(&mut m, 40, 3);
    m
}

fn contact(id: i64, name: &str) -> Contact {
    Contact {
        peer: PeerId(id),
        name: name.into(),
    }
}

/// The one queued request.
fn asked(m: &mut Model) -> u64 {
    let commands = std::mem::take(&mut m.commands);
    let [Command::Contacts { request }] = commands[..] else {
        panic!("expected one contact request");
    };
    request
}

fn answer(m: &mut Model, request: u64, contacts: Vec<Contact>) {
    m.ingest(SCOPE, Event::Contacts { request, contacts });
}

fn names(m: &mut Model) -> Vec<Option<String>> {
    (0..m.contacts.matching())
        .map(|i| m.contacts.row(i).unwrap().name().map(str::to_owned))
        .collect()
}

#[test]
fn the_page_asks_once_and_shows_the_whole_sorted_reply() {
    let mut m = model();
    m.open_contacts();
    m.open_contacts();
    m.request_contacts();
    let request = asked(&mut m);
    assert_eq!(m.contacts.state(), State::Loading);
    // More than two of the core's pages.
    let mut rows: Vec<_> = (0..1_100)
        .map(|i| contact(10_000 - i, &format!("Контакт {i:04}")))
        .collect();
    rows.push(contact(5, "Анна"));
    rows.push(contact(6, ""));
    answer(&mut m, request, rows);
    assert_eq!(m.contacts.state(), State::Ready);
    let names = names(&mut m);
    assert_eq!(names.len(), 1_102);
    assert_eq!(names[0].as_deref(), Some("Анна"));
    assert_eq!(names[1].as_deref(), Some("Контакт 0000"));
    assert_eq!(names[1_101], None);
    m.open_contacts();
    assert!(m.commands.is_empty());
}

#[test]
fn an_empty_answer_differs_from_a_refusal_and_only_the_user_retries() {
    let mut m = model();
    m.open_contacts();
    let request = asked(&mut m);
    let error = Failure::FloodWait(9);
    m.ingest(SCOPE, Event::ContactsFailed { request, error });
    assert_eq!(m.contacts.state(), State::Failed(error));
    m.open_contacts();
    assert!(m.commands.is_empty());

    m.request_contacts();
    let request = asked(&mut m);
    answer(&mut m, request, vec![]);
    assert_eq!(m.contacts.state(), State::Ready);
    assert_eq!(m.contacts.total(), 0);
}

#[test]
fn late_replies_never_reach_a_newer_request_or_another_account() {
    let mut m = model();
    m.open_contacts();
    let first = asked(&mut m);
    // The connection drops and returns within the same model.
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert_eq!(m.contacts.state(), State::Idle);
    m.open_contacts();
    assert!(m.commands.is_empty(), "nothing is asked without a session");
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    m.commands.clear();
    m.open_contacts();
    let second = asked(&mut m);
    assert!(second > first);
    answer(&mut m, first, vec![contact(5, "Старый")]);
    m.ingest(
        SCOPE,
        Event::ContactsFailed {
            request: first,
            error: Failure::Denied,
        },
    );
    assert_eq!(m.contacts.state(), State::Loading);
    let other = Scope {
        generation: 4,
        ..SCOPE
    };
    m.ingest(
        other,
        Event::Contacts {
            request: second,
            contacts: vec![contact(5, "Чужой")],
        },
    );
    assert_eq!(m.contacts.state(), State::Loading);
    answer(&mut m, second, vec![contact(5, "Свой")]);
    assert_eq!(names(&mut m), [Some("Свой".to_owned())]);
    // A repeated reply changes nothing.
    answer(&mut m, second, vec![]);
    assert_eq!(m.contacts.total(), 1);
}

#[test]
fn losing_the_session_drops_names_search_and_errors() {
    let mut m = model();
    m.open_contacts();
    let request = asked(&mut m);
    answer(&mut m, request, vec![contact(5, "Анна")]);
    m.contacts.query.push_str("ан");
    assert_eq!(m.contacts.matching(), 1);
    m.ingest(SCOPE, Event::Auth(Auth::Login));
    assert_eq!(m.contacts.state(), State::Idle);
    assert_eq!(m.contacts.total(), 0);
    assert_eq!(m.contacts.matching(), 0);
    assert!(m.contacts.row(0).is_none());
    assert!(m.contacts.query.is_empty());
}

#[test]
fn a_failure_which_ends_the_connection_is_still_explained() {
    let mut m = model();
    m.open_contacts();
    let request = asked(&mut m);
    m.notice = None;
    // The worker reports the lost connection first.
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    let error = Failure::Timeout;
    m.ingest(SCOPE, Event::ContactsFailed { request, error });
    assert_eq!(m.notice, Some(crate::errors::network(error).to_owned()));
    assert_eq!(m.contacts.state(), State::Idle);
}

#[test]
fn an_oversized_reply_is_an_error_and_never_a_partial_list() {
    let mut m = model();
    m.open_contacts();
    let request = asked(&mut m);
    let rows = (0..=MAX_CONTACTS as i64)
        .map(|i| contact(i + 1, "Имя"))
        .collect();
    answer(&mut m, request, rows);
    assert_eq!(m.contacts.state(), State::Failed(Failure::Unsupported));
    assert_eq!(m.contacts.total(), 0);
}

#[test]
fn search_ignores_case_and_follows_a_refreshed_list() {
    let mut m = model();
    m.open_contacts();
    let request = asked(&mut m);
    answer(
        &mut m,
        request,
        vec![contact(5, "Анна Тест"), contact(6, "Борис"), contact(7, "")],
    );
    m.contacts.query.push_str("  ТЕСТ ");
    assert_eq!(names(&mut m), [Some("Анна Тест".to_owned())]);
    m.request_contacts();
    assert_eq!(m.contacts.matching(), 0);
    let request = asked(&mut m);
    answer(
        &mut m,
        request,
        vec![contact(6, "Борис"), contact(8, "Тестовый")],
    );
    assert_eq!(names(&mut m), [Some("Тестовый".to_owned())]);
    m.contacts.query.clear();
    assert_eq!(m.contacts.matching(), 2);
}

#[test]
fn a_contact_opens_only_a_loaded_chat_in_its_own_folder() {
    let mut m = model();
    m.open(PeerId(1));
    m.commands.clear();
    assert!(!m.open_contact(PeerId(900_001)));
    assert_eq!(m.primary, Some(PeerId(1)));
    assert!(m.commands.is_empty());

    m.split_pick = true;
    assert!(m.open_contact(PeerId(2)));
    assert_eq!((m.primary, m.secondary), (Some(PeerId(2)), None));

    // The fixture archives every seventeenth chat.
    assert!(m.open_contact(PeerId(17)));
    assert!(m.archived);
    assert_eq!(m.primary, Some(PeerId(17)));
    assert!(m.open_contact(PeerId(2)));
    assert!(!m.archived);
}
