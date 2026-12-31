// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic people and answers only.
use super::*;
use crate::model::fixture;
use oblique_telegram::people_search::FoundKind;
use oblique_telegram::{AccountId, Event};
use std::sync::Weak;

const SCOPE: Scope = Scope {
    account: AccountId(2),
    generation: 3,
};
const ANNA: PeerId = PeerId(700_001);
/// This person has a loaded chat in the fixture.
const ELENA: PeerId = PeerId(2);

fn opener() -> Id {
    Id::unique("opener")
}
fn fallback() -> Id {
    Id::unique("fallback")
}

/// A connected account whose list holds Елена and Яна.
fn model() -> Model {
    let mut m = Model::new(SCOPE);
    fixture::load(&mut m, 40, 3);
    m.commands.clear();
    m.notice = None;
    list(&mut m, &[(2, "Елена"), (9, "Яна")]);
    m
}

fn list(m: &mut Model, rows: &[(i64, &str)]) {
    m.request_contacts();
    let commands = std::mem::take(&mut m.commands);
    let [Command::Contacts { request }] = commands[..] else {
        panic!("expected one contact request");
    };
    let contacts = rows
        .iter()
        .map(|&(id, name)| contact(PeerId(id), name))
        .collect();
    m.ingest(SCOPE, Event::Contacts { request, contacts });
}

fn contact(peer: PeerId, name: &str) -> Contact {
    Contact {
        peer,
        name: name.into(),
    }
}

fn found(name: &str) -> Found {
    Found {
        peer: ANNA,
        kind: FoundKind::Person,
        name: "Анна Тест".into(),
        username: name.into(),
    }
}

fn card() -> Card {
    Card {
        peer: ANNA,
        standing: Standing::Stranger,
        first: "Анна".into(),
        last: "Тест".into(),
        asks_phone: true,
    }
}

enum Asked {
    Find(String),
    Card(PeerId),
    Add(String, String, bool, Weak<()>),
    Remove(PeerId, Weak<()>),
}

/// The one queued request about a person.
fn asked(m: &mut Model) -> (u64, Asked) {
    let commands = std::mem::take(&mut m.commands);
    let [Command::Person { request, ask }] = &commands[..] else {
        panic!("expected one request, not {}", commands.len());
    };
    let asked = match ask {
        Ask::Find(name) => Asked::Find(name.as_str().into()),
        Ask::Card(peer) => Asked::Card(*peer),
        Ask::Change {
            peer,
            change,
            ticket,
        } => match change {
            Change::Add {
                first,
                last,
                share_phone,
                ..
            } => {
                assert_eq!(*peer, ANNA);
                let (first, last) = (first.to_string(), last.to_string());
                Asked::Add(first, last, *share_phone, ticket.clone())
            }
            Change::Remove => Asked::Remove(*peer, ticket.clone()),
        },
    };
    (*request, asked)
}

fn reply(m: &mut Model, request: u64, result: Result<Answer, Failure>) {
    m.ingest(SCOPE, Event::Person { request, result });
}

fn settle(m: &mut Model, request: u64, outcome: Outcome) {
    reply(m, request, Ok(Answer::Changed(outcome)));
}

fn stage(m: &Model) -> &Stage {
    &m.contacts.people.window.as_ref().expect("no window").stage
}

fn form(m: &mut Model) -> &mut Form {
    match &mut m.contacts.people.window.as_mut().expect("no window").stage {
        Stage::Add(form) => form,
        _ => panic!("no form"),
    }
}

fn names(m: &mut Model) -> Vec<String> {
    (0..m.contacts.matching())
        .map(|i| m.contacts.row(i).unwrap().name().unwrap().to_owned())
        .collect()
}

/// The form for Анна, not confirmed yet.
fn adding(m: &mut Model) {
    m.begin_adding(ANNA, "Анна Тест", opener(), fallback());
    let (request, Asked::Card(ANNA)) = asked(m) else {
        panic!("expected a card");
    };
    reply(m, request, Ok(Answer::Card(card())));
}

/// A confirmed addition and its ticket.
fn added(m: &mut Model) -> (u64, Weak<()>) {
    adding(m);
    m.confirm_contact();
    let (request, Asked::Add(.., ticket)) = asked(m) else {
        panic!("expected an addition");
    };
    (request, ticket)
}

fn removed(m: &mut Model) -> (u64, Weak<()>) {
    m.begin_removing(ELENA, opener(), fallback());
    m.confirm_contact();
    let (request, Asked::Remove(ELENA, ticket)) = asked(m) else {
        panic!("expected a removal");
    };
    (request, ticket)
}

#[test]
fn typing_asks_nothing_and_each_action_asks_once() {
    let mut m = model();
    for end in 1..="@anna_test1".len() {
        m.contacts.query = Zeroizing::new("@anna_test1"[..end].to_owned());
        m.contacts.matching();
        assert!(m.person_search().is_none());
    }
    assert!(m.commands.is_empty());
    m.search_person();
    m.search_person();
    let (request, Asked::Find(name)) = asked(&mut m) else {
        panic!("expected a search");
    };
    assert_eq!(name, "anna_test1");
    assert!(matches!(m.person_search(), Some(Progress::Asking(_))));
    let answer = Answer::Found(Some(found("Anna_Test1")));
    reply(&mut m, request, Ok(answer));
    assert!(matches!(m.person_search(), Some(Progress::Found(_))));
    // Another way to write the same name keeps the answer.
    m.contacts.query = Zeroizing::new("t.me/ANNA_TEST1".into());
    assert!(matches!(m.person_search(), Some(Progress::Found(_))));
    // The result belongs to this name only.
    m.contacts.query.push('2');
    assert!(m.person_search().is_none());
    // Not a public name: nothing can be asked at all.
    for text in ["", "Анна", "@анна_тест", "+79990000000"] {
        m.contacts.query = Zeroizing::new(text.into());
        m.search_person();
    }
    assert!(m.commands.is_empty());
}

#[test]
fn every_answer_to_a_search_is_shown_and_a_late_one_is_dropped() {
    let mut m = model();
    m.contacts.query = Zeroizing::new("first_name".into());
    m.search_person();
    let (first, _) = asked(&mut m);
    m.contacts.query = Zeroizing::new("other_name".into());
    m.search_person();
    let (second, _) = asked(&mut m);
    reply(&mut m, first, Ok(Answer::Found(Some(found("first_name")))));
    assert!(matches!(m.person_search(), Some(Progress::Asking(_))));
    reply(&mut m, second, Ok(Answer::Found(None)));
    assert!(matches!(m.person_search(), Some(Progress::Nobody)));
    // A second answer to the same request changes nothing.
    reply(&mut m, second, Ok(Answer::Found(Some(found("other_name")))));
    assert!(matches!(m.person_search(), Some(Progress::Nobody)));

    for (answer, expected) in [
        (Err(Failure::FloodWait(9)), Failure::FloodWait(9)),
        // An answer to another question is never taken for a result.
        (Ok(Answer::Card(card())), Failure::Unsupported),
    ] {
        m.contacts.leave();
        m.search_person();
        let (request, _) = asked(&mut m);
        reply(&mut m, request, answer);
        assert!(matches!(
            m.person_search(),
            Some(Progress::Failed(error)) if *error == expected
        ));
        assert!(m.commands.is_empty(), "nothing is repeated by itself");
    }
    // Another account's answer and an answer after leaving the page.
    m.search_person();
    let (request, _) = asked(&mut m);
    let foreign = Scope {
        account: AccountId(5),
        ..SCOPE
    };
    let result = Ok(Answer::Found(Some(found("other_name"))));
    m.ingest(foreign, Event::Person { request, result });
    assert!(matches!(m.person_search(), Some(Progress::Asking(_))));
    m.contacts.leave();
    reply(&mut m, request, Ok(Answer::Found(None)));
    assert!(m.person_search().is_none());
}

#[test]
fn a_confirmed_person_joins_the_list_the_result_and_the_chat() {
    let mut m = model();
    m.contacts.query = Zeroizing::new("anna_test1".into());
    m.search_person();
    let (request, _) = asked(&mut m);
    reply(
        &mut m,
        request,
        Ok(Answer::Found(Some(found("anna_test1")))),
    );
    adding(&mut m);
    // The names come from Telegram, and the phone number stays hidden.
    let shown = form(&mut m);
    assert_eq!((&**shown.first, &**shown.last), ("Анна", "Тест"));
    assert!(shown.asks_phone && !shown.share_phone);
    assert!(m.commands.is_empty(), "nothing is sent before the button");
    form(&mut m).first = Zeroizing::new("  Аня\n".into());
    form(&mut m).last.clear();
    m.confirm_contact();
    m.confirm_contact();
    let (request, Asked::Add(first, last, share, ticket)) = asked(&mut m) else {
        panic!("expected an addition");
    };
    assert_eq!((&*first, &*last, share), ("Аня", "", false));
    assert_eq!(ticket.strong_count(), 1);
    assert_eq!(m.contacts.people.changing(ANNA), Some(true));
    // Neither this change nor another one can start now.
    m.begin_adding(PeerId(8), "Мария", opener(), fallback());
    m.begin_removing(ELENA, opener(), fallback());
    assert!(m.commands.is_empty());
    assert!(matches!(stage(&m), Stage::Sending(Some(_))));
    assert_eq!(m.contacts.total(), 2);

    settle(&mut m, request, Outcome::Done(contact(ANNA, "Аня")));
    assert!(m.contacts.people.window.is_none());
    assert_eq!(m.contacts.people.take_focus(), Some(fallback()));
    assert!(!m.contacts.people.blocked() && ticket.strong_count() == 0);
    m.contacts.query.clear();
    assert_eq!(names(&mut m), ["Аня", "Елена", "Яна"]);
    m.contacts.query = Zeroizing::new("anna_test1".into());
    assert!(matches!(
        m.person_search(),
        Some(Progress::Found(found)) if found.name == "Аня"
    ));
    assert_eq!(m.notice.as_deref(), Some("Контакт добавлен."));
    // A repeated answer is nobody's.
    settle(&mut m, request, Outcome::Unknown);
    assert!(!m.contacts.people.unsure());
}

#[test]
fn the_phone_number_is_shared_only_by_an_offered_and_ticked_choice() {
    for (offered, ticked) in [(true, true), (true, false), (false, true)] {
        let mut m = model();
        m.begin_adding(ANNA, "Анна Тест", opener(), fallback());
        let (request, _) = asked(&mut m);
        let card = Card {
            asks_phone: offered,
            ..card()
        };
        reply(&mut m, request, Ok(Answer::Card(card)));
        form(&mut m).share_phone = ticked;
        m.confirm_contact();
        let (_, Asked::Add(_, _, share, _)) = asked(&mut m) else {
            panic!("expected an addition");
        };
        assert_eq!(share, offered && ticked);
    }
}

#[test]
fn a_form_without_any_name_is_not_sent() {
    let mut m = model();
    adding(&mut m);
    form(&mut m).last.clear();
    // The last ones are a zero-width space, a soft hyphen, a Hangul filler and
    // an empty Braille cell.
    for blank in [" \u{202e} ", "\u{200b}", "\u{ad}", "\u{3164}", "\u{2800}"] {
        form(&mut m).first = Zeroizing::new(blank.into());
        assert!(!form(&mut m).complete(), "{blank:?}");
        m.confirm_contact();
        assert!(m.commands.is_empty());
    }
    assert!(matches!(stage(&m), Stage::Add(_)));
    form(&mut m).last.push('Т');
    assert!(form(&mut m).complete());
}

#[test]
fn only_a_stranger_gets_the_form() {
    for standing in [
        Standing::Listed,
        Standing::Bot,
        Standing::Own,
        Standing::Deleted,
    ] {
        let mut m = model();
        m.begin_adding(ANNA, "Анна Тест", opener(), fallback());
        let (request, _) = asked(&mut m);
        let card = Card { standing, ..card() };
        reply(&mut m, request, Ok(Answer::Card(card)));
        assert!(matches!(stage(&m), Stage::Barred(found) if *found == standing));
        m.confirm_contact();
        assert!(m.commands.is_empty());
    }
    let mut m = model();
    // Somebody in the list already, or not a person at all.
    for peer in [ELENA, PeerId(-7), PeerId(0)] {
        m.begin_adding(peer, "Елена", opener(), fallback());
    }
    assert!(m.commands.is_empty() && m.contacts.people.window.is_none());
}

#[test]
fn a_card_of_somebody_else_never_fills_the_form() {
    let mut m = model();
    m.begin_adding(ANNA, "Анна Тест", opener(), fallback());
    let (first, _) = asked(&mut m);
    let foreign = Card {
        peer: PeerId(8),
        ..card()
    };
    reply(&mut m, first, Ok(Answer::Card(foreign)));
    assert!(matches!(stage(&m), Stage::Unread(Failure::Unsupported)));
    m.confirm_contact();
    assert!(m.commands.is_empty());
    // Only the button asks again, and the older answer has no meaning.
    m.reread_contact();
    m.reread_contact();
    let (second, Asked::Card(ANNA)) = asked(&mut m) else {
        panic!("expected a card");
    };
    reply(&mut m, first, Ok(Answer::Card(card())));
    assert!(matches!(stage(&m), Stage::Reading(_)));
    m.close_contact_window();
    assert_eq!(m.contacts.people.take_focus(), Some(opener()));
    reply(&mut m, second, Ok(Answer::Card(card())));
    assert!(m.contacts.people.window.is_none());
}

#[test]
fn a_confirmed_removal_takes_one_row_and_leaves_the_chat() {
    let mut m = model();
    let title = m.dialog(ELENA).unwrap().title.clone();
    m.begin_removing(ELENA, opener(), fallback());
    assert!(matches!(stage(&m), Stage::Remove(None)));
    assert!(m.commands.is_empty(), "nothing is sent before the button");
    m.confirm_contact();
    m.confirm_contact();
    let (request, Asked::Remove(ELENA, ticket)) = asked(&mut m) else {
        panic!("expected a removal");
    };
    assert_eq!(ticket.strong_count(), 1);
    assert_eq!(m.contacts.people.changing(ELENA), Some(false));
    assert_eq!(names(&mut m), ["Елена", "Яна"]);
    settle(&mut m, request, Outcome::Done(contact(ELENA, &title)));
    assert_eq!(names(&mut m), ["Яна"]);
    assert_eq!(m.contacts.people.take_focus(), Some(fallback()));
    assert_eq!(m.dialog(ELENA).unwrap().title, title);
    let notice = m.notice.take().unwrap();
    assert!(notice.contains("Чат с ним остался") && !notice.contains("Елена"));
}

#[test]
fn only_the_answer_to_this_request_settles_a_change() {
    let mut m = model();
    let (request, ticket) = added(&mut m);
    for other in [request - 1, request + 1] {
        settle(&mut m, other, Outcome::Done(contact(ANNA, "Анна")));
        reply(&mut m, other, Err(Failure::Denied));
    }
    assert_eq!(ticket.strong_count(), 1);
    assert_eq!(m.contacts.people.changing(ANNA), Some(true));
    assert!(matches!(stage(&m), Stage::Sending(_)));
    assert_eq!(m.contacts.total(), 2);
}

#[test]
fn a_new_name_reaches_the_loaded_chat() {
    let mut m = model();
    let (request, _) = removed(&mut m);
    settle(&mut m, request, Outcome::Done(contact(ELENA, "Её имя")));
    assert_eq!(m.dialog(ELENA).unwrap().title, "Её имя");
}

#[test]
fn a_refusal_returns_to_the_window_and_only_the_button_tries_again() {
    let refusals = [
        Failure::Denied,
        Failure::FloodWait(30),
        Failure::Busy,
        Failure::Unsupported,
        Failure::Stale,
        Failure::UnknownPeer,
    ];
    for error in refusals {
        let mut m = model();
        adding(&mut m);
        form(&mut m).first = Zeroizing::new("Аня".into());
        form(&mut m).share_phone = true;
        m.confirm_contact();
        let (request, _) = asked(&mut m);
        reply(&mut m, request, Err(error));
        let shown = form(&mut m);
        assert_eq!(shown.note, Some(Note::Refused(error)));
        // What the user has typed and chosen is still there.
        assert!(&**shown.first == "Аня" && shown.share_phone);
        assert!(m.commands.is_empty() && !m.contacts.people.blocked());
        assert_eq!(m.contacts.total(), 2);
        m.confirm_contact();
        assert!(matches!(asked(&mut m), (_, Asked::Add(..))));

        let mut m = model();
        let (request, _) = removed(&mut m);
        reply(&mut m, request, Err(error));
        assert!(matches!(
            stage(&m),
            Stage::Remove(Some(Note::Refused(shown))) if *shown == error
        ));
        assert!(m.commands.is_empty() && m.contacts.total() == 2);
    }
    let mut m = model();
    let (request, _) = added(&mut m);
    settle(&mut m, request, Outcome::Unsent);
    assert_eq!(form(&mut m).note, Some(Note::Unsent));
    assert!(m.commands.is_empty() && !m.contacts.people.blocked());
}

#[test]
fn a_state_which_changed_on_another_device_ends_the_confirmation() {
    let mut m = model();
    let (request, _) = added(&mut m);
    reply(&mut m, request, Err(Failure::Changed));
    assert!(matches!(stage(&m), Stage::Outdated));
    m.confirm_contact();
    assert!(m.commands.is_empty() && !m.contacts.people.unsure());
}

/// The list of an account with too many contacts never loads.
#[test]
fn a_new_look_at_the_person_settles_an_unknown_result_without_the_list() {
    for standing in [Standing::Stranger, Standing::Listed] {
        let mut m = model();
        let (request, _) = added(&mut m);
        settle(&mut m, request, Outcome::Unknown);
        m.close_contact_window();
        m.request_contacts();
        let Some(Command::Contacts { request }) = m.commands.pop() else {
            panic!("expected a request for the list");
        };
        let error = Failure::Unsupported;
        m.ingest(SCOPE, Event::ContactsFailed { request, error });
        assert!(m.contacts.people.unsure());
        // Nobody else may be changed or looked at meanwhile.
        m.begin_adding(PeerId(8), "Мария", opener(), fallback());
        assert!(m.commands.is_empty() && !m.may_ask_about(PeerId(8)));
        m.begin_adding(ANNA, "Анна Тест", opener(), fallback());
        let (request, Asked::Card(ANNA)) = asked(&mut m) else {
            panic!("expected a card");
        };
        assert!(m.contacts.people.unsure());
        let card = Card { standing, ..card() };
        reply(&mut m, request, Ok(Answer::Card(card)));
        assert!(!m.contacts.people.blocked());
        let form = matches!(stage(&m), Stage::Add(_));
        assert_eq!(form, standing == Standing::Stranger);
    }
}

#[test]
fn the_advice_after_an_unknown_result_outlives_later_messages() {
    let forward = crate::chats::forward::UNCERTAIN;
    let both = |m: &Model| {
        let notice = m.notice.as_deref().unwrap();
        assert!(m.error);
        (notice.contains(forward), notice.contains(UNCERTAIN))
    };
    let mut m = model();
    m.notice = Some(forward.into());
    added(&mut m);
    m.revoke_contact_change();
    assert_eq!(both(&m), (true, true));
    m.fail("Сбой.");
    assert_eq!(both(&m), (true, true));
    m.network_error(Failure::Offline);
    assert_eq!(both(&m), (true, true));
    m.ingest(SCOPE, Event::HistoryReset { peer: None });
    assert_eq!(both(&m), (true, true));
    m.change_mute(ELENA, oblique_telegram::MuteChange::Forever);
    let request = m.next_request;
    let result = Err(Failure::Unconfirmed);
    m.ingest(
        SCOPE,
        Event::Muted {
            request,
            peer: ELENA,
            result,
        },
    );
    assert_eq!(both(&m), (true, true));
    m.notice = None;
    m.fail("Сбой.");
    assert_eq!(m.notice.as_deref(), Some("Сбой."));

    // Even a success keeps the advice about something else.
    let mut m = model();
    m.notice = Some(forward.into());
    let (request, _) = added(&mut m);
    settle(&mut m, request, Outcome::Done(contact(ANNA, "Аня")));
    assert_eq!(both(&m), (true, false));
    assert!(m.notice.unwrap().starts_with("Контакт добавлен."));
}

/// Nothing is left to check once the user has seen a newer state.
#[test]
fn the_advice_goes_away_when_the_result_is_known() {
    let forward = crate::chats::forward::UNCERTAIN;
    let unclear = || {
        let mut m = model();
        m.notice = Some(forward.into());
        added(&mut m);
        m.revoke_contact_change();
        assert_eq!(m.notice, Some(format!("{UNCERTAIN} {forward}")));
        m
    };
    // The list which the user has asked for.
    let mut m = unclear();
    list(&mut m, &[(2, "Елена")]);
    assert_eq!((m.notice.as_deref(), m.error), (Some(forward), true));
    // One which loads by itself after a new connection says nothing yet.
    let mut m = unclear();
    for auth in [Auth::Offline, Auth::Authorized] {
        m.ingest(SCOPE, Event::Auth(auth));
    }
    m.commands.clear();
    list(&mut m, &[(2, "Елена")]);
    assert!(m.notice.as_deref().unwrap().contains(UNCERTAIN));
    // The next change can only start from a known state.
    let (request, _) = added(&mut m);
    settle(&mut m, request, Outcome::Done(contact(ANNA, "Аня")));
    let notice = m.notice.unwrap();
    assert!(notice.starts_with("Контакт добавлен.") && !notice.contains(UNCERTAIN));
    // A look at the person.
    let mut m = unclear();
    m.notice = Some(UNCERTAIN.into());
    m.begin_adding(ANNA, "Анна", opener(), fallback());
    let request = m.next_request;
    reply(&mut m, request, Ok(Answer::Card(card())));
    assert!(m.notice.is_none() && !m.error);
}

#[test]
fn an_unknown_result_blocks_every_change_until_a_new_list() {
    let results = [
        Ok(Answer::Changed(Outcome::Unknown)),
        Err(Failure::Timeout),
        Err(Failure::Server),
        Err(Failure::Protocol),
        // Confirmed for somebody else, or an answer to another question.
        Ok(Answer::Changed(Outcome::Done(contact(PeerId(8), "Мария")))),
        Ok(Answer::Found(None)),
    ];
    for result in results {
        let mut m = model();
        let (request, _) = added(&mut m);
        reply(&mut m, request, result);
        assert!(matches!(stage(&m), Stage::Unknown));
        assert_eq!(names(&mut m), ["Елена", "Яна"]);
        m.confirm_contact();
        m.close_contact_window();
        m.begin_adding(PeerId(8), "Мария", opener(), fallback());
        m.begin_removing(ELENA, opener(), fallback());
        assert!(m.commands.is_empty() && m.contacts.people.unsure());
        // A refused list proves nothing.
        m.request_contacts();
        let Some(Command::Contacts { request }) = m.commands.pop() else {
            panic!("expected the list");
        };
        let error = Failure::Denied;
        m.ingest(SCOPE, Event::ContactsFailed { request, error });
        assert!(m.contacts.people.unsure());
        list(&mut m, &[(700_001, "Анна Тест")]);
        assert!(!m.contacts.people.blocked());
        m.begin_removing(ANNA, opener(), fallback());
        assert!(matches!(stage(&m), Stage::Remove(None)));
    }
}

#[test]
fn a_lost_connection_voids_the_confirmation_and_calls_the_result_unknown() {
    for auth in [Auth::Offline, Auth::Login] {
        let mut m = model();
        let (request, ticket) = added(&mut m);
        m.ingest(SCOPE, Event::Auth(auth));
        assert_eq!(ticket.strong_count(), 0);
        assert!(m.contacts.people.window.is_none());
        assert_eq!(m.notice.as_deref(), Some(UNCERTAIN));
        if auth == Auth::Offline {
            // The worker names the reason after the state.
            reply(&mut m, request, Err(Failure::Offline));
            let notice = m.notice.clone().unwrap();
            assert!(notice.starts_with(&crate::errors::network(Failure::Offline)));
            assert!(notice.ends_with(UNCERTAIN));
        }
        m.confirm_contact();
        assert!(m.commands.is_empty());
        m.ingest(SCOPE, Event::Auth(Auth::Authorized));
        m.commands.clear();
        assert!(m.contacts.people.blocked());
        // A late answer belongs to nobody.
        settle(&mut m, request, Outcome::Done(contact(ANNA, "Анна")));
        assert_eq!(m.contacts.total(), 0);
        list(&mut m, &[(2, "Елена")]);
        assert!(!m.contacts.people.blocked());
    }
    // A window which has already said so may be gone before it was read.
    let mut m = model();
    let (request, _) = added(&mut m);
    settle(&mut m, request, Outcome::Unknown);
    assert!(m.notice.is_none() && m.contacts.people.window.is_some());
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert_eq!(m.notice.as_deref(), Some(UNCERTAIN));
    // An open window which has sent nothing disappears silently.
    let mut m = model();
    adding(&mut m);
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert!(m.contacts.people.window.is_none());
    assert!(!m.contacts.people.unsure());
    assert_ne!(m.notice.as_deref(), Some(UNCERTAIN));
}

#[test]
fn locking_the_profile_voids_the_ticket_of_a_queued_change() {
    for change in [added, removed] {
        let mut m = model();
        let (request, ticket) = change(&mut m);
        m.revoke_contact_change();
        assert_eq!(ticket.strong_count(), 0);
        assert!(m.contacts.people.window.is_none());
        assert!(m.contacts.people.unsure());
        assert_eq!(m.notice.as_deref(), Some(UNCERTAIN));
        reply(&mut m, request, Err(Failure::Stale));
        assert_eq!(names(&mut m), ["Елена", "Яна"]);
        assert!(m.commands.is_empty());
    }
    let mut m = model();
    adding(&mut m);
    m.revoke_contact_change();
    assert!(m.contacts.people.window.is_none() && m.notice.is_none());
}

#[test]
fn another_account_never_receives_the_answer() {
    let mut m = model();
    let (request, ticket) = added(&mut m);
    // The application replaces the whole model.
    let other = Scope {
        account: AccountId(4),
        generation: 1,
    };
    m = Model::new(other);
    fixture::load(&mut m, 40, 3);
    assert_eq!(ticket.strong_count(), 0);
    m.notice = None;
    settle(&mut m, request, Outcome::Done(contact(ANNA, "Анна")));
    assert!(m.notice.is_none() && m.contacts.total() == 0);
}

#[test]
fn a_list_which_says_something_else_closes_the_window() {
    // Another name, or no such contact any more.
    for rows in [&[(2, "Елена Новая")][..], &[(9, "Яна")][..]] {
        let mut m = model();
        m.begin_removing(ELENA, opener(), fallback());
        list(&mut m, rows);
        m.confirm_contact();
        assert!(m.commands.is_empty());
        assert!(m.contacts.people.window.is_none());
        assert_eq!(m.notice.as_deref(), Some(OUTDATED));
    }
    let mut m = model();
    adding(&mut m);
    list(&mut m, &[(700_001, "Анна Тест")]);
    m.confirm_contact();
    assert!(m.commands.is_empty() && m.contacts.people.window.is_none());

    // The same state after a refresh changes nothing.
    let mut m = model();
    m.begin_removing(ELENA, opener(), fallback());
    list(&mut m, &[(2, "Елена")]);
    m.confirm_contact();
    assert!(matches!(asked(&mut m), (_, Asked::Remove(..))));
}

#[test]
fn nothing_can_be_confirmed_while_a_list_is_on_its_way() {
    let mut m = model();
    m.request_contacts();
    let Some(Command::Contacts { request }) = m.commands.pop() else {
        panic!("expected the list");
    };
    m.begin_adding(ANNA, "Анна Тест", opener(), fallback());
    m.begin_removing(ELENA, opener(), fallback());
    assert!(m.commands.is_empty() && m.contacts.people.window.is_none());
    let contacts = vec![];
    m.ingest(SCOPE, Event::Contacts { request, contacts });
    m.begin_adding(ANNA, "Анна Тест", opener(), fallback());
    assert!(matches!(asked(&mut m), (_, Asked::Card(ANNA))));
}

#[test]
fn a_change_goes_on_after_its_window_was_closed_or_the_page_was_left() {
    type Leave = fn(&mut Model);
    let leave: [Leave; 2] = [|m| m.close_contact_window(), |m| m.contacts.leave()];
    for leave in leave {
        let mut m = model();
        let (request, ticket) = removed(&mut m);
        leave(&mut m);
        assert_eq!(ticket.strong_count(), 1);
        assert!(m.contacts.people.blocked());
        settle(&mut m, request, Outcome::Done(contact(ELENA, "Елена")));
        assert_eq!(names(&mut m), ["Яна"]);

        let mut m = model();
        let (request, _) = removed(&mut m);
        leave(&mut m);
        reply(&mut m, request, Err(Failure::Denied));
        let notice = m.notice.clone().unwrap();
        assert!(notice.starts_with("Контакт не удалён.") && m.error);
        assert!(m.contacts.people.window.is_none());

        let mut m = model();
        let (request, _) = added(&mut m);
        leave(&mut m);
        settle(&mut m, request, Outcome::Unknown);
        assert_eq!(m.notice.as_deref(), Some(UNCERTAIN));
        assert!(m.contacts.people.unsure());
    }
}

/// None of these can be printed by accident.
#[test]
fn names_never_reach_debug_output() {
    use std::{fmt::Debug, marker::PhantomData};
    trait Hidden {
        const PRINTED: bool = false;
    }
    struct Type<T>(PhantomData<T>);
    impl<T> Hidden for Type<T> {}
    impl<T: Debug> Type<T> {
        const PRINTED: bool = true;
    }
    const { assert!(Type::<u8>::PRINTED) }
    const {
        assert!(!Type::<Window>::PRINTED && !Type::<Stage>::PRINTED);
        assert!(!Type::<Form>::PRINTED && !Type::<People>::PRINTED);
        assert!(!Type::<Progress>::PRINTED && !Type::<Contacts>::PRINTED);
        assert!(!Type::<Ask>::PRINTED && !Type::<Answer>::PRINTED);
        assert!(!Type::<Found>::PRINTED && !Type::<Username>::PRINTED);
        assert!(!Type::<Card>::PRINTED && !Type::<Change>::PRINTED);
        assert!(!Type::<Outcome>::PRINTED && !Type::<Contact>::PRINTED);
        assert!(!Type::<Command>::PRINTED && !Type::<Event>::PRINTED);
    }
}
